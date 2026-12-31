use super::emit_ssa_fn_x86_64_obj;
use crate::ast::Item;
use crate::ssa::{SsaLowering, SsaOp};

// The mandatory SSE2 prefix precedes an optional REX byte for extended registers.
fn has_reduction_op(bytes: &[u8], prefix: u8, opcode: u8, has_fill: bool) -> bool {
    bytes.windows(4).any(|w| {
        // IV fills advance XMM0..3 by XMM4. Those PADDQs do not accumulate a sum.
        w[..3] == [prefix, 0x0f, opcode]
            && !(has_fill && opcode == 0xd4 && matches!(w[3], 0xc4 | 0xcc | 0xd4 | 0xdc))
    }) || bytes
        .windows(4)
        .any(|w| w[0] == prefix && w[1] & 0xf0 == 0x40 && w[2..] == [0x0f, opcode])
}

fn check_kernel(source: &str, vectorized: bool) {
    let mut module = crate::parser::parse_module(source).unwrap();
    crate::mono::specialize_module(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let lowering = SsaLowering::new(&module);
    for (path, ssa) in [
        ("direct", lowering.for_codegen(f).unwrap()),
        ("full", lowering.lower_full(f, &mut 0).unwrap().0),
    ] {
        // A standalone fold can lower to a helper call and never exercise the matcher.
        assert!(
            ssa.blocks.iter().flat_map(|b| &b.insts).any(|i| matches!(
                i.op,
                SsaOp::VecGet {
                    unchecked: true,
                    ..
                }
            )),
            "missing unchecked load in {path}: {source}"
        );
        let code = emit_ssa_fn_x86_64_obj(&ssa).unwrap_or_else(|| panic!("{path}: {source}"));
        // Only the first store in each fill loop is MOVDQU [RSI], XMM0.
        let fills = code
            .bytes
            .windows(4)
            .filter(|w| *w == [0xf3, 0x0f, 0x7f, 0x06])
            .count();
        let paddq = has_reduction_op(&code.bytes, 0x66, 0xd4, fills != 0);
        let movdqu = has_reduction_op(&code.bytes, 0xf3, 0x6f, fills != 0);
        assert_eq!(
            (code.loops_vectorized, paddq, movdqu),
            (fills + usize::from(vectorized), vectorized, vectorized),
            "(vectorized loops, PADDQ, MOVDQU) for {path}: {source}"
        );
    }
}

fn check_chain(chain: &str, vectorized: bool) {
    check_kernel(
        &format!(
            "module m
            fn sum(n: u64) -> u64 {{
                let mut v = Vec.with_capacity(n);
                for i in 0..n {{ v.push(i); }}
                v.{chain}
            }}"
        ),
        vectorized,
    );
}

#[test]
fn wrapping_affine_filters_use_sse2() {
    for chain in [
        "filter(|x| x % 2 == 0).map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)",
        "filter(|x| (x & 3) != 1).fold(0, |a, y| a +% y)",
        "filter(|x| x == 8).fold(0, |a, y| a +% y)",
        "filter(|x| x != 8).fold(0, |a, y| a +% y)",
    ] {
        check_chain(chain, true);
    }
}

#[test]
fn unfiltered_affine_sums_use_sse2() {
    check_chain("map(|x| x *% 3 +% 1).fold(0, |a, y| a +% y)", true);
    check_chain("map(|x| x +% 1).fold(7, |a, y| a +% y)", true);
}

#[test]
fn arena_fused_iterator_uses_sse2() {
    check_kernel(
        "module arena_fused_iter
        fn bench() -> u64 {
            let n = 10000;
            let mut v = Vec.with_capacity(n);
            for i in 0..n { v.push((i * 5 + 1) & 1023); }
            let mut total = 0;
            for p in 0..4 {
                let s = v.filter(|x| x % 2 == 0).map(|x| x * 3 + 1)
                         .fold(0, |acc, y| acc +% y);
                total = total +% s;
            }
            total
        }",
        true,
    );
}

#[test]
fn unproven_arithmetic_and_unsupported_operations_stay_scalar() {
    for chain in [
        "filter(|x| x % 2 == 0).map(|x| x * 3 + 1).fold(7, |a, y| a +% y)",
        "filter(|x| x % 2 == 0).fold(7, |a, y| a + y)",
        "filter(|x| x == 8).fold(7, |a, y| a ^ y)",
        "filter(|x| x > 8).fold(7, |a, y| a +% y)",
        "filter(|x| x >= 8).fold(7, |a, y| a +% y)",
    ] {
        check_chain(chain, false);
    }
}

#[test]
fn index_dependent_sum_stays_scalar() {
    check_kernel(
        "module m
        fn sum(n: u64) -> u64 {
            let mut v = Vec.with_capacity(n);
            for i in 0..n { v.push(i); }
            let mut a = 7;
            for i in 0..n { a = a +% (v.get_unchecked(i) +% i); }
            a
        }",
        false,
    );
}

#[test]
fn floating_point_accumulator_stays_scalar() {
    check_kernel(
        "module m
        fn sum(n: u64) -> f64 {
            let mut v = Vec.with_capacity(n);
            for i in 0..n { v.push(i); }
            let mut a = 0.0;
            for i in 0..n {
                if v.get_unchecked(i) == 8 { a = a + 0.25; }
            }
            a
        }",
        false,
    );
}

#[test]
fn materialized_comparisons_only_encode_sign_extendable_immediates() {
    for (ty, n, cc, immediate) in [
        ("u64", 127, 0x92, true),
        ("u64", 128, 0x92, true),
        ("i64", 2147483647, 0x9c, true),
        ("u64", 2147483648i64, 0x92, false),
        ("u64", 4294967295, 0x92, false),
    ] {
        let source = format!("module m\nfn less(x: {ty}) -> bool {{ x < {n} }}");
        let module = crate::parser::parse_module(&source).unwrap();
        let Item::Fn(f) = &module.items[0] else {
            unreachable!()
        };
        let ssa = SsaLowering::new(&module).for_codegen(f).unwrap();
        let code = emit_ssa_fn_x86_64_obj(&ssa).unwrap().bytes;
        let cmp = code
            .windows(3)
            .any(|w| (w[0] & 0xf8) == 0x48 && matches!(w[1], 0x81 | 0x83) && w[2] & 0xf8 == 0xf8);
        assert_eq!(cmp, immediate, "{source}: {code:02x?}");
        assert!(
            code.windows(2).any(|w| w == [0x0f, cc]),
            "{source}: {code:02x?}"
        );
    }
}
