use crate::engines;
use crate::support;

use axiom::ast::Item;
use axiom::codegen_arm64::compile_to_arm64_jit_words;
use axiom::codegen_ssa_arm64::emit_ssa_fn_arm64_obj;
use axiom::codegen_ssa_x86_64::emit_ssa_fn_x86_64_obj;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::ssa::build_verified_ssa_fn_for_codegen;

const FILL: &str = "
    fn fill(n: u64) -> u64 {
        let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(i); }
        for j in 0..n { if v.get(j) != j { return 0; } }
        1
    }";

const PUSH: &str = "
    fn append(n: u64) -> u64 {
        let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(37); }
        if v.len() != n { return 0; }
        for j in 0..n { if v.get(j) != 37 { return 0; } }
        1
    }";

// Include the index so this exercises generic unrolling, not a SIMD sum.
const REDUCE: &str = "
    fn reduce(v: Vec<u64>) -> u64 {
        let mut acc: u64 = 18446744073709551612;
        for i in 0..v.len() { acc +%= v.get(i) +% i; }
        acc
    }";

// Keep another allocation live so the arena cannot extend v in place.
const GROW: &str = "
    fn add(mut other: Vec<u64>, x: u64) { other.push(x); }
    fn grow(n: u64) -> u64 {
        let mut v = Vec.with_capacity(1);
        let blocker = Vec.with_capacity(64);
        let mut acc: u64 = 0;
        for i in 0..n {
            add(mut v, i + 1);
            acc +%= v.get(i);
        }
        acc + blocker.len()
    }";

#[test]
fn arm64_full_ssa_hoists_partition_data_only_when_stable() {
    // Keep the recursive calls so sort takes the Full SSA path.
    for (push, len, hoist) in [("v.push(x);", "9", false), ("", "5", true)] {
        let source = format!(
            "module partition
            fn sort(mut v: Vec<u64>, lo: u64, hi: u64) {{
                if lo + 1 < hi {{
                    let pivot = v.get(hi - 1);
                    let mut i = lo;
                    let mut j = lo;
                    while j < hi - 1 {{
                        let x = v.get(j);
                        if x < pivot {{
                            let y = v.get(i);
                            {push}
                            v.set(i, x);
                            v.set(j, y);
                            i = i + 1;
                        }}
                        j = j + 1;
                    }}
                    let last = v.get(i);
                    v.set(i, pivot);
                    v.set(hi - 1, last);
                    sort(mut v, lo, i);
                    sort(mut v, i + 1, hi);
                }}
            }}
            fn main() -> u64 {{
                let mut v: Vec<u64> = Vec.with_capacity(5);
                v.push(4); v.push(1); v.push(5); v.push(2); v.push(3);
                let blocker = Vec.with_capacity(64);
                sort(mut v, 0, 5);
                assert(v.get(0) == 1 && v.get(1) == 2 && v.get(2) == 3);
                assert(v.get(3) == 4 && v.get(4) == 5);
                v.len() + blocker.len()
            }}"
        );
        engines::runs(&source, engines::ALL, len);
        let words = compile_to_arm64_jit_words(&parse_module(&source).unwrap())
            .unwrap()
            .words;
        // LDR X19, [X9], then LDR/STR Xt, [X19, Xm, LSL #3] ignoring Rt and Rm.
        let indexed = |op| words.iter().any(|w| w & 0xffe0_ffe0 == op);
        assert_eq!(
            (
                words.iter().filter(|&&w| w == 0xf940_0133).count(),
                indexed(0xf860_7a60),
                indexed(0xf820_7a60)
            ),
            (usize::from(hoist), hoist, hoist),
            "partition with {push:?}"
        );
    }
}

#[test]
fn both_native_backends_hoist_the_data_pointer_in_unrolled_loops() {
    // STP Q0,Q1 (index) or STP Q0,Q0 (constant), [X3], #64.
    for (source, store) in [
        (FILL, Some(0xac82_0460)),
        (PUSH, Some(0xac82_0060)),
        (REDUCE, None),
    ] {
        let mut module = parse_module(&format!("module m\n{source}")).unwrap();
        specialize_module(&mut module);
        let Item::Fn(f) = &module.items[0] else {
            unreachable!()
        };
        let ssa =
            build_verified_ssa_fn_for_codegen(f, &module).unwrap_or_else(|| panic!("{source}"));
        let arm = emit_ssa_fn_arm64_obj(&ssa).unwrap();
        let x86 = emit_ssa_fn_x86_64_obj(&ssa).unwrap();
        if let Some(stp) = store {
            assert!(arm.words.contains(&stp), "missing NEON fill: {source}");
            // MOVDQU [RSI], XMM0
            assert!(
                x86.bytes.windows(4).any(|w| w == [0xf3, 0x0f, 0x7f, 0x06]),
                "missing SSE2 fill: {source}"
            );
        }
        let expected = (1, 1, usize::from(store.is_some()));
        assert_eq!(
            (
                arm.loops_unrolled,
                arm.loops_data_hoisted,
                arm.loops_vectorized
            ),
            expected,
            "arm64: {}",
            ssa.dump()
        );
        assert_eq!(
            (
                x86.loops_unrolled,
                x86.loops_data_hoisted,
                x86.loops_vectorized
            ),
            expected,
            "x86_64: {}",
            ssa.dump()
        );
    }
}

#[test]
fn empty_short_and_partial_groups_preserve_every_lane_and_the_seed() {
    let mut checks = String::new();
    for n in [0u64, 1, 2, 3, 4, 5, 6, 7, 8, 17, 259] {
        let sum = (0..n).fold(u64::MAX - 3, |acc, i| acc.wrapping_add(14 * i + 7));
        checks += &format!("if check({n}) != {sum} {{ return {}; }}\n", n + 1);
    }
    let source = format!(
        "module m\n{FILL}\n{PUSH}\n{REDUCE}
        fn check(n: u64) -> u64 {{
            if fill(n) != 1 || append(n) != 1 {{ return 0; }}
            let mut v = Vec.with_capacity(n);
            for i in 0..n {{ v.push(i * 13 + 7); }}
            reduce(v)
        }}
        fn main() -> u64 {{ {checks} 0 }}"
    );
    engines::runs(&source, engines::ALL, "0");
}

#[test]
fn reads_see_new_storage_after_a_push_through_another_name() {
    let source = format!(
        "module m\n{GROW}
        fn main() -> u64 {{
            grow(65)
        }}"
    );
    engines::runs(&source, engines::ALL, "2145");
}

#[test]
fn fills_preserve_the_prefix_even_when_the_range_is_empty() {
    let source = "module suffix
        fn check(first: u64, n: u64) -> u64 {
            let mut v = Vec.with_capacity(n);
            for j in 0..n { v.push(j + 100); }
            for i in first..v.len() { v.set(i, i); }
            for j in 0..n {
                let expected = if j < first { j + 100 } else { j };
                if v.get(j) != expected { return 1; }
            }
            for i in first..v.len() { v.set(i, 37); }
            for j in 0..n {
                let expected = if j < first { j + 100 } else { 37 };
                if v.get(j) != expected { return 2; }
            }
            0
        }
        fn main() -> u64 {
            check(3, 35) + check(5, 40) + check(9, 9) + check(19, 8) + check(3, 0)
        }";
    engines::runs(source, engines::ALL, "0");
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn native_fill_and_reduction_share_the_same_function() {
    for n in [8_u64, 15, 16, 37] {
        let source = format!(
            "module mixed
            fn main() -> u64 {{
                let mut v = Vec.with_capacity({n});
                for i in 0..{n} {{ v.push(i); }}
                let mut s = 0;
                for j in 0..{n} {{ s +%= v.get(j); }}
                s
            }}"
        );
        let (out, err) = support::cli(&source, &["run", "--jit"], 0);
        assert!(
            out.trim_end().ends_with(&format!(" {}", n * (n - 1) / 2)),
            "{out}{err}"
        );
        if n == 37 {
            assert!(out.contains("simd-loops=2"), "{out}{err}");
        }
    }
}
