#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::ast::Item;
use axiom::codegen_ssa_arm64::emit_ssa_fn_arm64_obj;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::ssa::build_verified_ssa_fn_for_codegen;

const SUM: &str = "module stride
    fn sum(v: Vec<u64>, start: u64) -> u64 {
        let mut acc = 0;
        let mut i = start;
        while i < v.len() { acc +%= v.get(i); i += 3; }
        acc
    }";

fn check_arm64(source: &str, expected: usize) {
    let mut module = parse_module(source).unwrap();
    specialize_module(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        unreachable!()
    };
    let ssa = build_verified_ssa_fn_for_codegen(f, &module).unwrap();
    let code = emit_ssa_fn_arm64_obj(&ssa).unwrap_or_else(|| panic!("{}", ssa.dump()));
    assert_eq!(
        (code.loops_unrolled, code.loops_data_hoisted),
        (expected, expected),
        "{}",
        ssa.dump()
    );
}

#[test]
fn constant_strides_unroll_and_hoist_the_data_pointer() {
    check_arm64(SUM, 1);
    check_arm64(&SUM.replace("i += 3", "i += 5"), 1);
    check_arm64(&SUM.replace("i += 3", "i += 1366"), 1);
}

#[test]
fn checked_sums_and_dynamic_strides_stay_scalar() {
    check_arm64(&SUM.replace("acc +%=", "acc +="), 0);
    check_arm64(&SUM.replace("i += 3", "i += v.len()"), 0);
}

#[test]
fn wrapping_sum_matches_every_tail_and_start() {
    const MIX: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut source = format!(
        "{SUM}
        fn main() -> u64 {{
            let mut v = Vec.with_capacity(35);
            if sum(v, 0) != 0 {{ return 1; }}
            for j in 0..35 {{ v.push((j * j + 1) *% {MIX}); }}"
    );
    // Vary both the number of full groups and the distance from the last read to the end.
    for (case, start) in (0u64..=36).chain([u64::MAX]).enumerate() {
        let expected = (start..35)
            .step_by(3)
            .fold(0u64, |s, i| s.wrapping_add((i * i + 1).wrapping_mul(MIX)));
        source += &format!(
            "\nif sum(v, {start}) != {expected} {{ return {}; }}",
            case + 2
        );
    }
    source += "\n0 }";
    engines::runs(&source, engines::ALL, "0");
}
