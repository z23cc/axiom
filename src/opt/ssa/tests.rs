use super::*;
use crate::parser::parse_module;

fn lower(source: &str) -> SsaFn {
    let module = parse_module(source).unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let ssa = build_ssa_fn(f, &collect_fn_sigs(&module)).unwrap();
    ssa.verify_ssa().unwrap();
    ssa
}

#[test]
fn branch_merge_returns_a_phi_with_one_value_per_predecessor() {
    let ssa = lower(
        "module branches
        fn choose(flag: bool) -> u64 {
            let mut x: u64 = 0;
            if flag { x = 1; } else { x = 2; }
            x
        }",
    );
    let join = ssa.blocks.iter().find(|bb| bb.preds.len() == 2).unwrap();
    let phi = join.phis.iter().find(|p| p.var_name == "x").unwrap();
    assert!(matches!(join.term, Terminator::Return(Some(id)) if id == phi.id));
    assert_eq!(phi.incoming.len(), 2);
    assert_ne!(phi.incoming[0].1, phi.incoming[1].1);
    for pred in &join.preds {
        assert!(phi.incoming.iter().any(|(id, _)| id == pred));
    }
}

#[test]
fn constant_folding_preserves_the_value_returned() {
    let mut ssa = lower("module fold fn answer() -> u64 { 6 * 7 }");
    ssa.run_pipeline();
    ssa.verify_ssa().unwrap();
    let entry = &ssa.blocks[ssa.entry];
    let Terminator::Return(Some(id)) = entry.term else {
        panic!("expected return")
    };
    let value = entry.insts.iter().find(|inst| inst.id == id).unwrap();
    assert!(matches!(value.op, SsaOp::ConstInt(42)));
}

#[test]
fn verifier_rejects_undefined_return_values() {
    let mut ssa = lower("module invalid fn answer() -> u64 { 42 }");
    ssa.blocks[ssa.entry].term = Terminator::Return(Some(ssa.next_val));
    assert!(ssa.verify_ssa().unwrap_err().contains("undefined"));
}

#[test]
fn expanded_inliner_handles_early_return_plain_struct_methods_and_while_predicates() {
    let src = r#"module inl_expand
type Port = u64 where self >= 1 && self <= 65535
struct Vec2 { x: u64, y: u64 }
fn is_small(n: u64) -> bool { n < 10 }
fn safe_next_port(p: Port) -> Port {
    if p < 65535 { return p + 1; }
    1
}
fn vec2_dot(a: Vec2, b: Vec2) -> u64 { a.x * b.x + a.y * b.y }
fn vec2_add(a: Vec2, b: Vec2) -> Vec2 { Vec2 { x: a.x + b.x, y: a.y + b.y } }
fn main() -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    let base = Vec2 { x: 2, y: 3 };
    while is_small(i) {
        let p = safe_next_port(65534 + (i % 2));
        let shifted = vec2_add(base, Vec2 { x: i, y: 1 });
        acc = acc + p + vec2_dot(shifted, base);
        i = i + 1;
    }
    acc
}
"#;
    let orig = parse_module(src).unwrap();
    let mut opt = orig.clone();
    let stats = optimize_module_ssa(&mut opt);
    assert!(
        stats.fns_inlined >= 4,
        "expected is_small, safe_next_port, vec2_add, and vec2_dot to inline, got {}",
        stats.fns_inlined
    );

    let mut i1 = crate::runtime::Interpreter::new(&orig, 0);
    let mut i2 = crate::runtime::Interpreter::new(&opt, 0);
    let expected = i1.call_fn("main", &mut []).unwrap();
    assert_eq!(i2.call_fn("main", &mut []).unwrap(), expected);

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = crate::codegen_x86_64::jit_run_native(&opt).unwrap();
        let crate::runtime::interpreter::Value::U64(v) = expected else {
            panic!("expected u64");
        };
        assert_eq!(res.value, crate::codegen_arm64::JitValue::U64(v));
    }
}

fn optimized(source: &str) -> SsaFn {
    let mut ssa = lower(source);
    ssa.run_pipeline();
    ssa.verify_ssa().unwrap();
    ssa
}

fn instructions(f: &SsaFn) -> impl Iterator<Item = &SsaInst> {
    f.blocks.iter().flat_map(|bb| &bb.insts)
}

#[test]
fn gvn_shares_permutations_without_materializing_another_tree() {
    for ty in ["i64", "u64"] {
        for op in ["+%", "*%", "|", "&", "^"] {
            let src = format!(
                "module assoc
                 fn f(x: {ty}, y: {ty}, z: {ty}) -> {ty} {{
                     let a = (x {op} y) {op} z;
                     let b = y {op} (z {op} x);
                     a ^ b
                 }}"
            );
            let f = optimized(&src);
            let Terminator::Return(Some(v)) = f.blocks[f.entry].term else {
                panic!()
            };
            let inst = instructions(&f).find(|i| i.id == v).unwrap();
            assert!(matches!(inst.op, SsaOp::ConstInt(0)), "{src}: {}", f.dump());
            assert_eq!(inst.ty, f.ret_ty);
            assert!(!instructions(&f).any(|i| matches!(i.op, SsaOp::BinOp { .. })));
        }
    }
}

#[test]
fn gvn_uses_the_original_definition_for_inverse_and_absorption_laws() {
    for expr in [
        "(x +% y) -% y",
        "(y +% x) -% y",
        "y +% (x -% y)",
        "(y ^ x) ^ y",
        "(y | x) & x",
        "x | (x & y)",
        "(x | 0) << 64",
        "(x / 1) ^ (y % 1)",
    ] {
        let src = format!("module inverse fn f(x: u64, y: u64) -> u64 {{ {expr} }}");
        let module = parse_module(&src).unwrap();
        let Item::Fn(f) = &module.items[0] else {
            panic!()
        };
        let (mut full, _) = SsaLowering::new(&module)
            .lower_full(f, false, &mut 0)
            .unwrap();
        full.run_full_ssa_pipeline();
        for ssa in [optimized(&src), full] {
            ssa.verify_ssa().unwrap();
            assert!(
                matches!(ssa.blocks[ssa.entry].term,
                Terminator::Return(Some(v)) if v == ssa.params[0].2),
                "{src}: {}",
                ssa.dump()
            );
        }
    }
}

#[test]
fn gvn_never_reassociates_checked_arithmetic_or_floats() {
    for (ty, op) in [("u64", "*"), ("i64", "+"), ("f64", "+")] {
        let f = optimized(&format!(
            "module sensitive fn f(x: {ty}, y: {ty}, z: {ty}) -> {ty} {{
                let a = (x {op} y) {op} z;
                let b = y {op} (z {op} x);
                a - b
            }}"
        ));
        assert_eq!(
            instructions(&f)
                .filter(|i| matches!(i.op, SsaOp::BinOp { .. }))
                .count(),
            5,
            "{}",
            f.dump()
        );
    }
    let f = optimized("module floats fn f(x: f64, y: f64) -> f64 { (x+y) - (y+x) }");
    assert_eq!(
        instructions(&f)
            .filter(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Add, .. }))
            .count(),
        2
    );
}

#[test]
fn gvn_respects_branch_scopes_vector_mutations_and_traps() {
    let f = optimized(
        "module scope
        fn f(q: bool, x: u64, y: u64, z: u64) -> u64 {
            let mut r = 0;
            if q { r = (x +% y) +% z; } else { r = x +% (z +% y); }
            r
        }",
    );
    assert_eq!(
        instructions(&f)
            .filter(|i| matches!(i.op, SsaOp::BinOp { .. }))
            .count(),
        4
    );
    let f = optimized(
        "module mutable
        fn f() -> u64 {
            let mut v = Vec.new();
            let before = v.len();
            v.push(5);
            before ^ v.len()
        }",
    );
    assert_eq!(
        instructions(&f)
            .filter(|i| matches!(i.op, SsaOp::VecLen { .. }))
            .count(),
        2
    );
    let f = optimized(
        "module traps
        fn f(x: u64, v: Vec) -> u64 {
            let a = (x + 1) & 0;
            let b = (1 / x) & 0;
            let c = v.get(10) & 0;
            let d = may_fail(x) & 0;
            a +% b +% c +% d
        }
        fn may_fail(x: u64) -> u64 { 1 / x }",
    );
    assert!(instructions(&f).any(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Add, .. })));
    assert!(instructions(&f).any(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Div, .. })));
    assert!(instructions(&f).any(|i| matches!(
        i.op,
        SsaOp::VecGet {
            unchecked: false,
            ..
        }
    )));
    assert!(instructions(&f).any(|i| matches!(i.op, SsaOp::Call { pure: false, .. })));
}

#[test]
fn gvn_reconstructed_code_preserves_results_and_first_faults() {
    use crate::runtime::{Interpreter, Value};
    let module = parse_module(
        "module gvn
        fn wrapped(x: u64, y: u64, z: u64) -> u64 {
            let a = (x +% y) +% z;
            let b = y +% (z +% x);
            (a ^ b) +% ((x +% y) -% y) +% (y | (z & y))
        }
        fn checked(x: u64, y: u64, z: u64) -> u64 {
            let a = (x * y) * z;
            let b = x * (y * z);
            (a ^ b) | ((x - y) & 0) | ((1 / z) & 0)
        }",
    )
    .unwrap();
    let mut output = module.clone();
    assert_eq!(optimize_module_ssa(&mut output).functions_rewritten, 2);
    let mut before = Interpreter::new(&module, 0);
    let mut after = Interpreter::new(&output, 0);
    let values = [0, 1, 2, 1 << 63, u64::MAX];
    for name in ["wrapped", "checked"] {
        for x in values {
            for y in values {
                for z in values {
                    let args = [x, y, z].map(Value::U64);
                    let old = before
                        .call_fn(name, &mut args.clone())
                        .map_err(|e| std::mem::discriminant(&e));
                    let new = after
                        .call_fn(name, &mut args.clone())
                        .map_err(|e| std::mem::discriminant(&e));
                    assert_eq!(old, new, "{name}({x}, {y}, {z})");
                }
            }
        }
    }
}

#[test]
fn dce_drops_only_finite_trap_free_call_chains() {
    let f = optimized(
        "module purity
        fn f(x: u64) -> u64 {
            let a = safe(x);
            let b = risky(x);
            let c = cycle(x);
            let d = loop_forever(x);
            let e = guarded(x);
            let g = update(x);
            7
        }
        fn safe(x: u64) -> u64 { wrap(x) ^ wrap(x) }
        fn wrap(x: u64) -> u64 { x +% 1 }
        fn risky(x: u64) -> u64 { checked(x) }
        fn checked(x: u64) -> u64 { x + 1 }
        fn cycle(x: u64) -> u64 { cycle(x) }
        fn loop_forever(x: u64) -> u64 { while true {} x }
        fn guarded(x: u64) -> u64 requires { x > 0 } { x }
        fn update(x: u64) -> u64 { let mut a = x; a += 1; a }",
    );
    let kept: Vec<_> = instructions(&f)
        .filter_map(|i| match &i.op {
            SsaOp::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kept,
        ["risky", "cycle", "loop_forever", "guarded", "update"]
    );
}

#[test]
fn gvn_only_shares_total_unsigned_constant_divisions() {
    for (divisor, expected) in [("3", 1), ("0", 2), ("y", 2)] {
        let mut ssa = lower(&format!(
            "module divisions fn f(x: u64, y: u64) -> u64 {{
                (x / {divisor}) +% (x / {divisor})
            }}"
        ));
        ssa.run_gvn();
        ssa.verify_ssa().unwrap();
        assert_eq!(
            instructions(&ssa)
                .filter(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Div, .. }))
                .count(),
            expected,
            "{divisor}"
        );
    }
}
