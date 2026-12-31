#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod support;

const PIVOT: u64 = 1 << 63;
const HIGH: u64 = u64::MAX - 2;
const LOW: u64 = 11;

fn check(rhs: &str, yes: &str, no: &str, require_simd: bool, pick: impl Fn(u64, u64, u64) -> u64) {
    let p = PIVOT;
    let m = u64::MAX;
    let data = [
        m,
        1,
        0,
        p - 1,
        p,
        3,
        p - 3,
        m - 1,
        8,
        7,
        p + 1,
        0,
        p - 2,
        m,
        6,
        p,
        9,
    ];
    let expected = data
        .iter()
        .enumerate()
        .fold(0u64, |a, (j, &x)| a.wrapping_add(pick(x, a, j as u64)));
    let source = format!(
        r#"module masked
fn sum(mut v: Vec<u64>, pivot: u64, high: u64, low: u64) -> u64 {{
    let mut a = 0;
    let mut j = 0;
    while j < v.len() {{
        let x = v.get(j);
        let mut b = {no};
        if x < {rhs} {{ b = {yes}; }}
        a +%= b;
        j += 1;
    }}
    a
}}
fn main() -> u64 {{
    let mut v = {data:?};
    sum(mut v, {PIVOT}, {HIGH}, {LOW})
}}
"#
    );
    let mut misses = Vec::new();
    for source in [&source, &source.replace("(mut v", "(v")] {
        for (args, key) in [
            (&["run", "--jit"][..], "simd-loops="),
            (
                &["build", "--fast", "-o", "./app", "--run"][..],
                "NEON SIMD loops: ",
            ),
        ] {
            let (out, err) = support::cli(source, args, 0);
            assert!(
                out.contains(key) && out.trim_end().ends_with(&format!(" {expected}")),
                "{source}\n{args:?} expected {expected}: {out} {err}"
            );
            if require_simd && !out.contains(&format!("{key}1 |")) {
                misses.push(format!("{source}\n{out}"));
            }
        }
    }
    assert!(misses.is_empty(), "{}", misses.join("\n"));
}

#[test]
fn conditional_count_vectorizes() {
    check("pivot", "1", "0", true, |x, _, _| u64::from(x < PIVOT));
}

#[test]
fn masked_wrapping_sum_vectorizes() {
    check(
        "pivot",
        "x",
        "0",
        true,
        |x, _, _| if x < PIVOT { x } else { 0 },
    );
}

#[test]
fn nonzero_literals_and_invariant_parameters_use_both_arms() {
    check(
        "pivot",
        "7",
        "3",
        false,
        |x, _, _| if x < PIVOT { 7 } else { 3 },
    );
    check("pivot", "high", "low", false, |x, _, _| {
        if x < PIVOT {
            HIGH
        } else {
            LOW
        }
    });
}

#[test]
fn condition_and_selected_value_observe_the_current_sum_and_index() {
    check("a", "1", "3", false, |x, a, _| if x < a { 1 } else { 3 });
    check("j", "1", "3", false, |x, _, j| if x < j { 1 } else { 3 });
    check(
        "pivot",
        "a",
        "3",
        false,
        |x, a, _| if x < PIVOT { a } else { 3 },
    );
    check(
        "pivot",
        "j",
        "3",
        false,
        |x, _, j| if x < PIVOT { j } else { 3 },
    );
}
