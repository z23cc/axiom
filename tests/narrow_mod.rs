#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::support;

use axiom::ast::Item;
use axiom::codegen_ssa_arm64::emit_ssa_fn_arm64_obj;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::ssa::build_verified_ssa_fn_for_codegen;

fn kernel(rounds: u64, n: u64, scale: u64, divisor: u64) -> String {
    format!(
        "module mod_fill
         fn main() -> u64 {{
             let mut result: u64 = 0;
             for r in 0..{rounds} {{
                 let mut s: u64 = 0;
                 for j in 0..{n} {{
                     s +%= (j *% {scale} +% r) % {divisor};
                 }}
                 result +%= s;
             }}
             result
         }}"
    )
}

fn check_arm_object(source: &str, vectorized: bool) {
    let mut module = parse_module(source).unwrap();
    specialize_module(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("{source}");
    };
    let ssa = build_verified_ssa_fn_for_codegen(f, &module).expect("direct SSA");
    let arm = emit_ssa_fn_arm64_obj(&ssa).expect("ARM64 object code");
    assert_eq!(
        arm.loops_vectorized > 0,
        vectorized,
        "{source}\n{}",
        ssa.dump()
    );
}

const CASES: &[(u64, u64, u64, u64)] = &[
    (5, 16, 17, 997),
    (7, 17, 7, 31),
    (9, 31, 17, 997),
    // Each inner sum fits u32 but the combined result needs u64.
    (10, 1_000_003, 17, 997),
];

#[test]
fn bounded_modulo_sums_vectorize_with_and_without_a_tail() {
    for &(rounds, n, scale, divisor) in CASES {
        check_arm_object(&kernel(rounds, n, scale, divisor), true);
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn jit_and_fast_include_the_scalar_tail_and_widen_the_outer_sum() {
    for &(rounds, n, scale, divisor) in CASES {
        let source = kernel(rounds, n, scale, divisor);
        let expected: u64 = (0..rounds)
            .flat_map(|r| (0..n).map(move |j| (j * scale + r) % divisor))
            .sum();
        for (args, engine) in [
            (&["run", "--jit"][..], "JIT"),
            (&["build", "--fast", "-o", "./app", "--run"], "Built Direct"),
        ] {
            let (out, err) = support::cli(&source, args, 0);
            assert!(
                out.contains(engine) && out.trim_end().ends_with(&format!(" {expected}")),
                "{engine} expected {expected}: {source}\n{out}\n{err}"
            );
        }
    }
}

#[test]
fn narrowing_requires_both_the_numerator_and_partial_sums_to_fit() {
    // 65535 * 65537 is exactly u32::MAX. Only the second outer iteration goes over.
    check_arm_object(&kernel(2, 65_536, 65_537, 997), false);
    // The numerator fits. Even split over 16 lanes, the sum exceeds u32 per lane.
    check_arm_object(&kernel(2, 160_000_000, 17, 997), false);
}

#[test]
fn narrowing_requires_a_bounded_outer_index_and_unit_inner_stride() {
    let source = kernel(9, 31, 17, 997);
    let unbounded = source
        .replace("main()", "scan(limit: u64)")
        .replace("0..9", "0..limit");
    check_arm_object(&unbounded, false);
    let strided = source
        .replace("for j in 0..31", "let mut j: u64 = 0; while j < 31")
        .replace("% 997;", "% 997; j +%= 2;");
    check_arm_object(&strided, false);
}
