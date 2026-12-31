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
