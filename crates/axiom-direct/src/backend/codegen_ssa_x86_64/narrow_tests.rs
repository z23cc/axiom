use super::emit_ssa_fn_x86_64_obj;
use crate::ast::{BinOp, Item};
use crate::ssa::{SsaOp, build_verified_ssa_fn_for_codegen};

fn check_mod_sum(rounds: u64, limit: u64, scale: u64, divisor: u64, seed: u64, vectorized: bool) {
    let source = format!(
        "module mod_fill
        fn main() -> u64 {{
            let mut result: u64 = 0;
            for r in 0..{rounds} {{
                let mut sum: u64 = {seed};
                for j in 0..{limit} {{
                    sum +%= (j *% {scale} +% r) % {divisor};
                }}
                result +%= sum;
            }}
            result
        }}"
    );
    let mut module = crate::parser::parse_module(&source).unwrap();
    crate::mono::specialize_module(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("missing function: {source}")
    };
    let ssa = build_verified_ssa_fn_for_codegen(f, &module).unwrap_or_else(|| panic!("{source}"));
    assert!(
        ssa.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Mod, .. })),
        "missing remainder: {}",
        ssa.dump()
    );
    let code = emit_ssa_fn_x86_64_obj(&ssa).unwrap_or_else(|| panic!("{}", ssa.dump()));
    // PMULUDQ xmm, xmm with an optional REX prefix after 66.
    let pmuludq = code
        .bytes
        .windows(4)
        .any(|w| w[..3] == [0x66, 0x0f, 0xf4] && w[3] & 0xc0 == 0xc0)
        || code.bytes.windows(5).any(|w| {
            w[0] == 0x66 && w[1] & 0xf0 == 0x40 && w[2..4] == [0x0f, 0xf4] && w[4] & 0xc0 == 0xc0
        });
    assert_eq!(
        (code.loops_vectorized, pmuludq),
        (usize::from(vectorized), vectorized),
        "(SIMD loops, PMULUDQ): {source}"
    );
}

#[test]
fn bounded_mod_sums_use_sse2_with_an_outer_index_offset() {
    // fusion1 and two different scalar tails, all with a changing offset.
    check_mod_sum(500, 1_000_000, 17, 997, 0, true);
    check_mod_sum(53, 1_003, 31, 101, 0, true);
    check_mod_sum(21, 8_193, 7, 257, 0, true);
}

#[test]
fn mod_sums_require_a_zero_seed_and_proven_u32_bounds() {
    check_mod_sum(500, 1_000_000, 17, 997, 1, false);
    // The last product fits, but the outer index takes the numerator to 2^32.
    check_mod_sum(65_537, 65_537, 65_535, 641, 0, false);
    // The reciprocal is valid over this range, but 5_000_000 * 996 exceeds u32.
    check_mod_sum(500, 5_000_000, 17, 997, 0, false);
}

#[test]
fn mod_sums_need_at_least_sixteen_terms() {
    check_mod_sum(19, 15, 17, 97, 0, false);
    check_mod_sum(19, 16, 17, 97, 0, true);
}
