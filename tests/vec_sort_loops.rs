#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::jit_rt::*;
use axiom::parser::parse_module;
use axiom::ssa::{lower_and_optimize_module, SsaFn, SsaOp, Terminator};

fn check_sort(mut values: Vec<u64>) {
    // SAFETY: the local handle owns exactly the initialized elements read below.
    unsafe {
        let v = axiom_vec_with_capacity(values.len() as u64);
        for &x in &values {
            axiom_vec_push(v, x);
        }
        axiom_vec_sort(v);
        values.sort_unstable();
        assert_eq!(axiom_vec_len(v), values.len() as u64);
        for (i, expected) in values.iter().enumerate() {
            assert_eq!(
                axiom_vec_get(v, i as u64),
                *expected,
                "n={}, i={i}",
                values.len()
            );
        }
        axiom_vec_drop(v);
    }
}

#[test]
fn unsigned_sort_across_the_radix_threshold() {
    for n in [2047, 2048, 2049, 16384] {
        let mut values: Vec<_> = (0..n as u64)
            .map(|i| i.wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .collect();
        values[..5].copy_from_slice(&[u64::MAX, 0, 1 << 63, (1 << 63) - 1, u64::MAX]);
        check_sort(values);
    }
}

#[test]
fn unsigned_sort_with_a_shared_high_word() {
    // Repeated keys with three or four varying bytes exercise both pass parities.
    for high in [0, 0xdead_beef_0000_0000] {
        for mask in [0xff00_ffff, 0xffff_ffff] {
            check_sort(
                (0..2048u64)
                    .map(|i| high | (((i % 997) * 0x9e37_79b9) & mask))
                    .collect(),
            );
        }
    }
    // Only the last key differs in the high word and must sort first.
    let mut values = vec![1 << 63; 2048];
    values.push(u32::MAX as u64);
    check_sort(values);
}

#[test]
fn repeated_and_narrow_unsigned_keys() {
    check_sort(vec![u64::MAX; 2048]);
    check_sort((0..4097).rev().map(|i| i % 17).collect());
    // Three varying, non-adjacent bytes require copying back after the last pass.
    check_sort(
        (0..8192u64)
            .rev()
            .map(|i| ((i % 7) << 56) | (((i / 7) % 11) << 32) | (i % 13))
            .collect(),
    );
}

fn optimized(source: &str) -> SsaFn {
    let module = parse_module(&format!("module vectors\n{source}")).unwrap();
    let mut ssa = lower_and_optimize_module(&module);
    let f = ssa.functions.pop().expect("loop lowered to SSA");
    f.verify_ssa().unwrap();
    f
}

#[test]
fn loop_header_length_is_hoisted_and_strided_reads_are_unchecked() {
    for (start, step) in [("5", "1"), ("2", "3"), ("first", "stride")] {
        let f = optimized(&format!(
            "fn scan(v: Vec<u64>, first: u64, stride: u64) -> u64 {{
                let mut i: u64 = {start};
                let mut s: u64 = 0;
                while i < v.len() {{
                    s = s +% v.get(i);
                    i = i + {step};
                }}
                s
            }}"
        ));
        let lengths: Vec<_> = f
            .blocks
            .iter()
            .flat_map(|bb| {
                bb.insts
                    .iter()
                    .filter(|i| matches!(i.op, SsaOp::VecLen { .. }))
                    .map(|_| bb.id)
            })
            .collect();
        assert_eq!(lengths, [f.entry], "{}", f.dump());
        let reads: Vec<_> = f
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .filter_map(|i| match i.op {
                SsaOp::VecGet { unchecked, .. } => Some(unchecked),
                _ => None,
            })
            .collect();
        assert_eq!(reads, [true], "{}", f.dump());
    }
}

#[test]
fn shrinking_through_an_alias_keeps_the_length_and_read_check_in_the_loop() {
    for (params, setup) in [
        // Two incoming handles can point to the same allocation.
        ("v: Vec<u64>, w: Vec<u64>", "let mut other = w;"),
        // A phi can also merge a private allocation with the scanned vector.
        (
            "choose: bool",
            "let mut v = Vec.new();
            v.push(11); v.push(22);
            let mut other = Vec.new();
            other.push(44);
            if choose { other = v; }",
        ),
    ] {
        let f = optimized(&format!(
            "fn scan({params}) -> u64 {{
                {setup}
                let mut i: u64 = 1;
                let mut s: u64 = 0;
                while i < v.len() {{
                    other.pop();
                    s = s +% v.get(i);
                    i = i + 2;
                }}
                s
            }}"
        ));
        assert!(
            f.blocks.iter().any(|bb| {
                matches!(bb.term, Terminator::Branch { .. })
                    && !bb.phis.is_empty()
                    && bb
                        .insts
                        .iter()
                        .any(|i| matches!(i.op, SsaOp::VecLen { .. }))
            }),
            "{}",
            f.dump()
        );
        assert!(
            f.blocks.iter().flat_map(|bb| &bb.insts).any(|i| matches!(
                i.op,
                SsaOp::VecGet {
                    unchecked: false,
                    ..
                }
            )),
            "{}",
            f.dump()
        );
    }
}

#[test]
fn ordinary_push_preserves_every_element_through_growth() {
    engines::runs(
        "module growth
         fn main() -> u64 {
             let mut v = Vec.with_capacity(1);
             for i in 0..1025 { v.push(i * 13 + 7); }
             let mut i: u64 = 0;
             while i < v.len() {
                 assert(v.get(i) == i * 13 + 7);
                 i += 1;
             }
             v.len()
         }",
        engines::ENGINES,
        "1025",
    );
}
