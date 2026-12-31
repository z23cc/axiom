#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod support;

use std::fmt::Write;

const JIT: &[&str] = &["run", "--jit"];
const FAST: &[&str] = &["build", "--fast", "-o", "./app", "--run"];

const SUM: &str = r#"module choose
fn sum(mut v: Vec, pivot: u64) -> u64 {
    let mut a = 0;
    let mut j = 0;
    while j < v.len() {
        let x = v.get(j);
        let mut b = pivot;
        if x < pivot { b = x; }
        a +%= b;
        j += 1;
    }
    a
}
fn main() -> u64 {
    let mut v = [1, 15, 2, 14, 3, 13, 4, 12, 5, 11, 6, 10, 7, 9, 8, 8, 0];
    sum(mut v, 8)
}
"#;

fn check(source: &str, expected: u64, simd: Option<usize>) {
    for (args, key) in [(JIT, "simd-loops="), (FAST, "NEON SIMD loops: ")] {
        let (out, err) = support::cli(source, args, 0);
        assert!(
            out.contains(key) && out.trim_end().ends_with(&format!(" {expected}")),
            "{args:?} expected {expected}: {out} {err}"
        );
        if let Some(n) = simd {
            assert!(out.contains(&format!("{key}{n} |")), "{args:?}: {out}");
        }
    }
}

#[test]
fn choose_loop_vectorizes_and_handles_a_tail() {
    check(SUM, 100, Some(1));
}

#[test]
fn checked_sum_and_nonunit_stride_stay_scalar() {
    let checked = SUM.replace("a +%=", "a +=");
    check(&checked, 100, Some(0));
    check(&SUM.replace("j += 1", "j += 2"), 36, Some(0));

    let overflow = checked.replace("let mut a = 0", "let mut a = u64.MAX");
    for (args, exit) in [(JIT, 1), (FAST, 101)] {
        let (out, err) = support::cli(&overflow, args, exit);
        assert!(
            format!("{out}{err}").contains("arithmetic overflow"),
            "{args:?}: {out} {err}"
        );
    }
}

#[test]
fn all_unsigned_conditions_and_both_select_orders_match_every_prefix() {
    const P: u64 = (1 << 63) + 1;
    const M: u64 = u64::MAX;
    let data = [
        M,
        0,
        P,
        P - 1,
        1,
        M - 1,
        P + 1,
        2,
        P,
        M,
        7,
        P - 2,
        0,
        M,
        P,
        9,
        P + 2,
    ];
    for op in ["<", ">", "<=", ">=", "==", "!="] {
        let mut source = String::from("module choose\n");
        for (name, yes, no) in [("direct", "x", "pivot"), ("reverse", "pivot", "x")] {
            writeln!(
                source,
                r#"
fn {name}(mut v: Vec, pivot: u64, start: u64, seed: u64) -> u64 {{
    let mut a = seed;
    let mut j = start;
    while j < v.len() {{
        let x = v.get(j);
        let mut b = {no};
        if x {op} pivot {{ b = {yes}; }}
        a +%= b;
        j += 1;
    }}
    a
}}"#
            )
            .unwrap();
        }
        source.push_str("fn main() -> u64 { let mut v = Vec.with_capacity(17);\n");
        for n in 0..=data.len() {
            if n > 0 {
                writeln!(source, "v.push({});", data[n - 1]).unwrap();
            }
            for (start, seed) in [(0, 0), (3, M - 2)] {
                for (name, reverse) in [("direct", false), ("reverse", true)] {
                    let expected = data[..n].iter().skip(start).fold(seed, |acc, &x| {
                        let take = match op {
                            "<" => x < P,
                            ">" => x > P,
                            "<=" => x <= P,
                            ">=" => x >= P,
                            "==" => x == P,
                            "!=" => x != P,
                            _ => unreachable!(),
                        };
                        acc.wrapping_add(if take ^ reverse { x } else { P })
                    });
                    writeln!(
                        source,
                        "assert({name}(mut v, {P}, {start}, {seed}) == {expected});"
                    )
                    .unwrap();
                }
            }
        }
        source.push_str("1 }");
        check(&source, 1, None);
    }
}
