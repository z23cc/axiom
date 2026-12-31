#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::support;

use axiom::ast::BinOp;
use axiom::ssa::{SsaOp, SsaType, lower_and_optimize_module};

const JIT: &[&str] = &["run", "--jit"];
const FAST: &[&str] = &["build", "--fast", "-o", "./app", "--run"];

const CHOOSE: &str = r#"module choose
fn cap(mut v: Vec<u64>, pivot: u64) {
    let mut i = 0;
    while i < v.len() {
        let x = v.get(i);
        let mut y = pivot;
        if x < pivot { y = x; }
        v.set(i, y);
        i += 1;
    }
}

fn floor_signed(mut v: Vec<i64>, pivot: i64) {
    let mut i = 0;
    while i < v.len() {
        let x = v.get(i);
        let mut y = pivot;
        if x > pivot { y = x; }
        v.set(i, y);
        i += 1;
    }
}

fn order(mut v: Vec<u64>, pivot: u64) {
    let x = v.get(0);
    let mut low = pivot;
    let mut high = x;
    if x < pivot { low = x; high = pivot; }
    v.set(0, low);
    v.set(1, high);
}

fn main() -> u64 {
    let mut v: Vec<u64> = [0, 9223372036854775807, 9223372036854775808, U64.MAX];
    cap(mut v, 9223372036854775808);
    assert(v.get(0) == 0 && v.get(1) == 9223372036854775807);
    assert(v.get(2) == 9223372036854775808 && v.get(3) == 9223372036854775808);

    let mut w: Vec<i64> = [-9223372036854775808, -7, -1, 0, 23];
    floor_signed(mut w, -7);
    assert(w.get(0) == -7 && w.get(1) == -7 && w.get(2) == -1);
    assert(w.get(3) == 0 && w.get(4) == 23);

    order(mut v, U64.MAX);
    assert(v.get(0) == 0 && v.get(1) == U64.MAX);
    v.set(0, U64.MAX);
    order(mut v, 5);
    assert(v.get(0) == 5 && v.get(1) == U64.MAX);
    1
}
"#;

#[test]
fn full_ssa_compares_immediately_before_single_and_shared_selects() {
    let mut m = axiom::parser::parse_module(CHOOSE).unwrap();
    axiom::mono::specialize_module(&mut m);
    let ssa = lower_and_optimize_module(&m);
    for (name, op, ty, uses) in [
        ("cap", BinOp::Lt, SsaType::U64, 1),
        ("floor_signed", BinOp::Gt, SsaType::I64, 1),
        ("order", BinOp::Lt, SsaType::U64, 2),
    ] {
        let f = ssa.functions.iter().find(|f| f.name == name).unwrap();
        assert!(f.is_full_ssa);
        let cond = f
            .blocks
            .iter()
            .flat_map(|bb| bb.insts.windows(2))
            .find_map(|w| match (&w[0].op, &w[1].op) {
                (SsaOp::BinOp { op: cmp, .. }, SsaOp::Select { cond, .. })
                    if *cmp == op && *cond == w[0].id && w[1].ty == ty =>
                {
                    Some(*cond)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{}", f.dump()));
        let selects = f
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .filter(|i| matches!(i.op, SsaOp::Select { cond: c, .. } if c == cond))
            .count();
        assert_eq!(selects, uses, "{}", f.dump());
    }
}

fn runs(source: &str, expected: u64) {
    for (args, marker) in [(JIT, "JIT"), (FAST, "Built Direct")] {
        let (out, err) = support::cli(source, args, 0);
        assert!(
            out.contains(marker) && out.trim_end().ends_with(&format!(" {expected}")),
            "{args:?} expected {expected}: {out} {err}"
        );
    }
}

#[test]
fn signed_unsigned_and_reused_conditions_keep_both_results() {
    runs(CHOOSE, 1);
}

#[test]
fn only_the_taken_arm_can_fault_on_a_vector_read() {
    let program = |limit| {
        format!(
            "module guarded
        fn pick(mut v: Vec<u64>, i: u64, limit: u64) -> u64 {{
            let mut y = 42;
            if i < limit {{ y = v.get(i); }}
            y
        }}
        fn main() -> u64 {{
            let mut v = [7, 11];
            pick(mut v, 2, {limit})
        }}"
        )
    };
    runs(&program(2), 42);
    for (args, exit) in [(JIT, 1), (FAST, 102)] {
        let (out, err) = support::cli(&program(3), args, exit);
        assert!(
            format!("{out}{err}").contains("Vec index 2 out of bounds (len=2)"),
            "{args:?}: {out} {err}"
        );
    }
}
