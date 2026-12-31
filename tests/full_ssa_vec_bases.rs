#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::codegen_arm64::compile_to_arm64_jit_words;
use axiom::parser::parse_module;

// The mut parameter keeps dot on the Full SSA path. Fill a to capacity and keep
// b live after it so a push through an alias has to move a's storage.
fn dot(first: &str, body: &str) -> String {
    format!(
        "module bases
        fn dot(mut a: Vec<u64>, b: Vec<u64>, limit: u64) -> u64 {{
            {first}
            let mut total: u64 = seed +% b.get(limit);
            let mut i: u64 = 0;
            while i < limit {{
                {body}
                total +%= a.get(i) *% b.get(i);
                i +%= 1;
            }}
            total
        }}
        fn main() -> u64 {{
            let mut a: Vec<u64> = Vec.with_capacity(4);
            a.push(2); a.push(3); a.push(5); a.push(1);
            let mut b: Vec<u64> = Vec.with_capacity(4);
            b.push(7); b.push(11); b.push(13); b.push(17);
            dot(mut a, b, 3)
        }}"
    )
}

fn base_loads(source: &str) -> [(usize, usize); 2] {
    let words = compile_to_arm64_jit_words(&parse_module(source).unwrap())
        .unwrap()
        .words;
    [19, 20].map(|base| {
        // LDR Xbase, [X9] and LDR Xt, [Xbase, Xm, LSL #3].
        let init = words.iter().filter(|&&w| w == 0xf940_0120 | base).count();
        let reads = words
            .iter()
            .filter(|&&w| w & 0xffe0_ffe0 == 0xf860_7800 | (base << 5))
            .count();
        (init, reads)
    })
}

#[test]
fn two_checked_reads_seed_distinct_loop_bases() {
    let source = dot("let seed = a.get(limit);", "");
    engines::runs(&source, engines::ALL, "130");
    // Each base serves its checked seed and its unchecked loop read.
    assert_eq!(base_loads(&source), [(1, 2), (1, 2)]);
}

#[test]
fn alias_growth_in_the_loop_prevents_caching() {
    let source = dot(
        "let mut alias = a; let seed = a.get(limit);",
        "alias.push(i); alias.set(i, 20 + i);",
    );
    engines::runs(&source, engines::ALL, "675");
    assert_eq!(base_loads(&source), [(0, 0), (0, 0)]);
}

#[test]
fn a_later_check_on_b_cannot_prove_a_is_still_in_bounds() {
    for first in [
        "let mut alias = a; let seed = a.get(limit); alias.pop(); alias.pop();",
        "a.pop(); a.pop(); let seed = a.get(0);",
    ] {
        let source = dot(first, "");
        for args in engines::ALL {
            let exit = if args[0] == "run" { 1 } else { 102 };
            let (out, err) = support::cli(&source, args, exit);
            let fault = if args.contains(&"--target") {
                "Vec index out of bounds"
            } else {
                "Vec index 2 out of bounds (len=2)"
            };
            assert!(
                format!("{out}{err}").contains(fault),
                "{args:?}: {first}\n{out}{err}"
            );
        }
    }
}

#[test]
fn wrapping_products_keep_both_bounds_and_scalar_tails() {
    let mut src = String::from(
        "module products
        fn dot(mut a: Vec<u64>, b: Vec<u64>, start: u64, end: u64) -> u64 {
            let mut total = a.get(end) +% b.get(end);
            let mut i = start;
            while i < end {
                total +%= a.get(i) *% b.get(i);
                i +%= 1;
            }
            total
        }
        fn main() -> u64 {
            let mut a = Vec.new();
            let mut b = Vec.new();
            for i in 0..20 { a.push(0 -% (i +% 3)); b.push(i +% 5); }
            let mut hits = 0;
        ",
    );
    let mut cases = 0;
    for start in [0u64, 3, 19] {
        for end in 0..19u64 {
            let expected = (start..end).fold(2u64, |s, i| s.wrapping_sub((i + 3) * (i + 5)));
            src.push_str(&format!(
                "if dot(mut a, b, {start}, {end}) == {expected} {{ hits += 1; }}\n"
            ));
            cases += 1;
        }
    }
    src.push_str("hits }");
    engines::runs(&src, engines::ALL, &cases.to_string());
    let words = |s: &str| {
        compile_to_arm64_jit_words(&parse_module(s).unwrap())
            .unwrap()
            .words
    };
    let unrolled = |s: &str| {
        axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&parse_module(s).unwrap())
            .unwrap()
            .bytes
            .windows(6)
            .any(|w| w == [0x48, 0x0f, 0xaf, 0x44, 0xce, 24])
    };
    assert!(unrolled(&src));
    // The four accumulators start with MADD X9, X3, X5, X9.
    assert!(words(&src).contains(&0x9b05_2469));
    for changed in [
        src.replace("i +%= 1", "i +%= 2"),
        src.replace("total +%=", "total +="),
    ] {
        assert!(!unrolled(&changed));
        assert!(!words(&changed).contains(&0x9b05_2469));
    }
}

#[test]
fn pairwise_simd_sums_keep_operand_order_seed_and_tail() {
    for op in ["+%", "-%", "^", "&", "|"] {
        let mut src = format!(
            "module pairs
        fn reduce(mut a: Vec<u64>, b: Vec<u64>, start: u64, end: u64) -> u64 {{
            let mut total = a.get(end) +% b.get(end);
            let mut i = start;
            while i < end {{
                total +%= (a.get(i) {op} b.get(i));
                i +%= 1;
            }}
            total
        }}
        fn main() -> u64 {{
            let mut a = Vec.new();
            let mut b = Vec.new();
            for i in 0..20 {{ a.push(0 -% (i +% 3)); b.push(i *% 7 +% 5); }}
            let mut hits = 0;
        "
        );
        for start in [0u64, 3, 19] {
            for end in 0..20u64 {
                let expected = (start..end).fold(6 * end + 2, |s, i| {
                    let x = (i + 3).wrapping_neg();
                    let y = i * 7 + 5;
                    s.wrapping_add(match op {
                        "+%" => x.wrapping_add(y),
                        "-%" => x.wrapping_sub(y),
                        "^" => x ^ y,
                        "&" => x & y,
                        "|" => x | y,
                        _ => unreachable!(),
                    })
                });
                src.push_str(&format!(
                    "if reduce(mut a, b, {start}, {end}) == {expected} {{ hits += 1; }}\n"
                ));
            }
        }
        src.push_str("hits }");
        let uses_pairs = |s: &str| {
            compile_to_arm64_jit_words(&parse_module(s).unwrap())
                .unwrap()
                .words
                .contains(&0xacc1_0580)
        };
        assert!(uses_pairs(&src), "{op}");
        assert!(uses_sse_pairs(&src), "{op}");
        assert!(!uses_sse_pairs(&src.replace("total +%=", "total +=")));
        assert!(!uses_pairs(&src.replace("total +%=", "total +=")));
        if op == "+%" {
            assert!(!uses_pairs(&src.replace("a.get(i) +%", "a.get(i) +")));
        }
        engines::runs(&src, engines::ALL, "60");
    }
}

#[test]
fn guarded_pairs_resume_at_the_first_bad_index() {
    let src = "module guarded
        fn pairs(mut a: Vec<u64>, b: Vec<u64>, start: u64, end: u64) -> u64 {
            let mut total = 11;
            let mut i = start;
            while i < end {
                total +%= (a.get(i) ^ b.get(i));
                i +%= 1;
            }
            total
        }
        fn main() -> u64 {
            let mut a = Vec.new();
            let mut b = Vec.new();
            for i in 0..10 { a.push(i); }
            for i in 0..8 { b.push(15 - i); }
            pairs(mut a, b, 1, 8)
        }";
    let words = compile_to_arm64_jit_words(&parse_module(src).unwrap())
        .unwrap()
        .words;
    assert!(words.contains(&0xacc1_0580));
    engines::runs(src, engines::ALL, "116");
    engines::runs(&src.replace("1, 8)", "12, 9)"), engines::ALL, "11");
    for (a, b, first) in [(10, 8, 8), (6, 8, 6), (5, 3, 3)] {
        let bad = src
            .replace("0..10", &format!("0..{a}"))
            .replace("0..8", &format!("0..{b}"))
            .replace("1, 8)", "1, 11)");
        for args in engines::ALL
            .iter()
            .filter(|args| !args.contains(&"--target"))
        {
            let (out, err) = support::cli(&bad, args, if args[0] == "run" { 1 } else { 102 });
            assert!(
                format!("{out}{err}")
                    .contains(&format!("Vec index {first} out of bounds (len={first})")),
                "{args:?} {out}{err}"
            );
        }
    }
}

#[test]
fn bitwise_folds_preserve_each_seed_across_group_boundaries() {
    for (op, seed) in [("&", u64::MAX - 2), ("|", 2), ("^", 7)] {
        let mut src = format!(
            "module folds
        fn fold(mut a: Vec<u64>, b: Vec<u64>, n: u64) -> u64 {{
            let mut acc: u64 = {seed};
            let mut i = 0;
            while i < n {{
                acc = acc {op} (a.get(i) -% b.get(i));
                i +%= 1;
            }}
            acc
        }}
        fn main() -> u64 {{
            let mut a = Vec.new();
            let mut b = Vec.new();
            for i in 0..21 {{ a.push(i); b.push(i *% 8 +% 1); }}
            let mut hits = 0;
        "
        );
        if op == "|" {
            src = src.replace("a.get(i) -% b.get(i)", "b.get(i) -% a.get(i)");
        }
        let mut expected = seed;
        for n in 0..=21u64 {
            src.push_str(&format!(
                "if fold(mut a, b, {n}) == {expected} {{ hits += 1; }}\n"
            ));
            let val = if op == "|" {
                7 * n + 1
            } else {
                (7 * n + 1).wrapping_neg()
            };
            expected = match op {
                "&" => expected & val,
                "|" => expected | val,
                "^" => expected ^ val,
                _ => unreachable!(),
            };
        }
        src.push_str("hits }");
        let words = compile_to_arm64_jit_words(&parse_module(&src).unwrap())
            .unwrap()
            .words;
        assert!(words.contains(&0x6e04_4080), "{op}");
        assert!(uses_sse_pairs(&src), "{op}");
        engines::runs(&src, engines::ALL, "22");
    }
}

fn uses_sse_pairs(src: &str) -> bool {
    // The second MOVDQU from b starts two words beyond the cursor.
    axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&parse_module(src).unwrap())
        .unwrap()
        .bytes
        .windows(6)
        .any(|w| w == [0xf3, 0x0f, 0x6f, 0x4c, 0xce, 16])
}
