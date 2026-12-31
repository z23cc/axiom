//! `par_for .. reduce(op: t)`. Only a loop with more than 1024 turns is split.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{agree, traps, ALL};
use support::outcome;

const DECLS: &str = "struct P { x: u64, d: i64 }
fn eat(take v: Vec<u64>) -> u64 { v.len() }";

/// `sum()` starts with `start`, and the body can add to `t`.
fn sum(ty: &str, start: &str, turns: u64, op: &str, body: &str) -> String {
    format!(
        "module m
{DECLS}
fn sum() -> {ty} uses {{ Task }} {{
    let p = new P {{ x: 3, d: -3 }};
    let mut t: {ty} = {start};
    par_for i in 0..{turns} reduce({op}: t) {{ {body} }}
    t
}}"
    )
}

fn is(sum: &str, total: &str) -> String {
    format!(
        "{sum}\nfn main() -> u64 uses {{ Task }} {{ if sum() == {total} {{ 42 }} else {{ 7 }} }}"
    )
}

#[test]
fn a_signed_sum_is_right_if_the_total_fits() {
    const MAX: &str = "9223372036854775807";
    const MIN: &str = "-9223372036854775808";
    for (start, turns, body, total) in [
        (
            "0",
            3001,
            "if i % 2 == 0 { t += MAX; } else { t += -MAX; }",
            MAX,
        ),
        (
            "0",
            3000,
            "if i < 1500 { t += MAX; } else { t += -MAX; }",
            "0",
        ),
        (
            "0",
            3000,
            "if i < 1500 { t += -MAX; } else { t += MAX; }",
            "0",
        ),
        // The terms alone do not fit.
        (
            "-3000",
            3000,
            "t += if i == 7 { MAX } else { 1 };",
            "9223372036854775806",
        ),
        // The first terms do not fit with the start value.
        (MAX, 3000, "t += if i < 1500 { 1 } else { -1 };", MAX),
        (
            "9223372036854774783",
            2048,
            "t += if i % 2 == 0 { 2 } else { -1 };",
            MAX,
        ),
        ("-9223372036854773760", 2048, "t += -1;", MIN),
        (
            "-9223372036854774784",
            2048,
            "t += if i % 2 == 0 { -2 } else { 1 };",
            MIN,
        ),
        (
            "0",
            1100,
            "par_for j in 0..2 reduce(+: t) { t += if i < 550 { MAX } else { -MAX }; }",
            "0",
        ),
        ("5", 4096, "t += if i % 2 == 0 { MAX } else { -MAX };", "5"),
        // An inner loop alone does not fit.
        (
            "0",
            3,
            "par_for j in 0..2 reduce(+: t) { t += MAX; }
             par_for j in 0..2 reduce(+: t) { t += -MAX; }",
            "0",
        ),
    ] {
        let sum = sum("i64", start, turns, "+", &body.replace("MAX", MAX));
        agree(&is(&sum, total), 42);
    }
}

#[test]
fn a_sum_that_does_not_fit_is_an_overflow() {
    // One less, or one more, is the last value that fits.
    for (ty, start, fits, turns, body, total) in [
        (
            "u64",
            "18446744073709548616",
            "18446744073709548615",
            3000,
            "t += 1;",
            "18446744073709551615",
        ),
        (
            "i64",
            "9223372036854772808",
            "9223372036854772807",
            3000,
            "t += 1;",
            "9223372036854775807",
        ),
        (
            "i64",
            "-9223372036854772809",
            "-9223372036854772808",
            3000,
            "t += -1;",
            "-9223372036854775808",
        ),
    ] {
        agree(&is(&sum(ty, fits, turns, "+", body), total), 42);
        overflows(&sum(ty, start, turns, "+", body));
    }
    for (ty, body) in [
        ("i64", "t += 9223372036854775807;"),
        ("u64", "t += 18446744073709551600;"),
    ] {
        overflows(&sum(ty, "5", 2, "+", body));
    }
    for (ty, body) in [
        // Each part of the sum fits, and the wrapped total is 0.
        ("u64", "t += 9007199254740992;"),
        ("i64", "t += 4503599627370496;"),
        ("i64", "t += -4503599627370496;"),
        ("u64", "t += 9223372036854775808;"),
        (
            "u64",
            "par_for j in 0..2 reduce(+: t) { t += 4503599627370496; }",
        ),
        ("i64", "t += 9223372036854775807;"),
    ] {
        overflows(&sum(ty, "0", 4096, "+", body));
    }
}

fn overflows(sum: &str) {
    let source = format!(
        "{sum}
fn main() -> u64 uses {{ Task }} {{ let total = sum(); if total == 0 {{ 1 }} else {{ 2 }} }}"
    );
    for args in ALL {
        let (status, out, err) = outcome(&source, &[], args);
        let fault = ["arithmetic overflow", "64_overflow on t\n"]
            .iter()
            .any(|text| out.contains(text) || err.contains(text));
        assert!(
            fault && status.code().is_some_and(|code| code != 0),
            "{args:?}: {source}\n{status}\nstdout: {out}\nstderr: {err}"
        );
    }
    traps(&source);
}

#[test]
fn a_u64_term_of_an_i64_sum_counts_with_its_value() {
    for (start, turns, body, total) in [
        (
            "0",
            3000,
            "let big: u64 = 9223372036854775808; let low: i64 = -9223372036854775808;
             if i == 0 { t = t + big; } if i == 2999 { t = t + low; }",
            "0",
        ),
        (
            "-9223372036854775808",
            1,
            "let big: u64 = 18446744073709551615; t += big;",
            "9223372036854775807",
        ),
    ] {
        agree(&is(&sum("i64", start, turns, "+", body), total), 42);
    }
    for turns in [1, 3000] {
        let body = "let big: u64 = 18446744073709551615; t = t + big;";
        overflows(&sum("i64", "0", turns, "+", body));
    }
}

#[test]
fn a_variable_that_hides_the_sum_and_a_bound_of_the_loop_are_not_terms() {
    // `1 + t` would not fit.
    const ORDER: &str = "t = 1 + (t + (-1));";
    let hidden = format!(
        "t += 2;
         let mut t: i64 = 9223372036854775807; {ORDER}
         if t != 9223372036854775807 {{ return 0; }}"
    );
    agree(&is(&sum("i64", "1", 1100, "+", &hidden), "2201"), 42);
    let bound = format!(
        "module m
fn sum() -> i64 uses {{ Task }} {{
    let mut t: i64 = 9223372036854775807;
    par_for i in 0..if true {{ {ORDER} 1100 }} else {{ 0 }} reduce(+: t) {{ t += 0; }}
    t
}}"
    );
    agree(&is(&bound, "9223372036854775807"), 42);
}

#[test]
fn a_nested_loop_adds_to_the_same_sum() {
    let xor = (0..1100).fold(1, |t, i| t ^ (i * i) ^ (i * i * 2));
    for (ty, start, op, body, total) in [
        (
            "u64",
            "5",
            "+",
            "par_for j in 0..3 reduce(+: t) { t += i * j; } t += 1;",
            "1814455",
        ),
        (
            "i64",
            "5",
            "+",
            "par_for j in 0..3 reduce(+: t) { t += p.d; } t += 1;",
            "-8795",
        ),
        (
            "u64",
            "1",
            "+%",
            "par_for j in 0..3 reduce(+%: t) { t = t +% 9223372036854775809; }",
            "3301",
        ),
        (
            "u64",
            "1",
            "^",
            "par_for j in 0..3 reduce(^: t) { t = t ^ (i * i * j); }",
            &xor.to_string(),
        ),
        (
            "f64",
            "0.5",
            "+",
            "par_for j in 0..2 reduce(+: t) { t = t + 0.25; }",
            "550.5",
        ),
    ] {
        agree(&is(&sum(ty, start, 1100, op, body), total), 42);
    }
}

#[test]
fn a_term_can_have_every_form() {
    for (ty, body, total) in [
        ("u64", "t += i;", "604451"),
        ("u64", "t = t + i;", "604451"),
        ("u64", "t = i + t;", "604451"),
        ("u64", "t = t + i + 1;", "605551"),
        ("u64", "t = i + t + 1;", "605551"),
        ("u64", "t += if i % 2 == 0 { 3 } else { 5 };", "4401"),
        ("u64", "t += match i { 0 => 7, 1 => 8, _ => 1 };", "1114"),
        ("u64", "let v = [i, 2]; t += eat(take v);", "2201"),
        ("u64", "t = eat(take [i, 2]) + t;", "2201"),
        ("u64", "t += p.x;", "3301"),
        (
            "u64",
            "t += 1; if i == 5 { t = t + 100; } for j in 0..3 { t += j; }",
            "4501",
        ),
        // Another variable with the name.
        ("u64", "t += 2; let t = i; let q = t * 2;", "2201"),
        (
            "u64",
            "if i % 2 == 0 { let mut t = 5; t += i; t = t - 1; } t += 2;",
            "2201",
        ),
        ("i64", "t += p.d;", "-3299"),
        ("i64", "t = t + 2 + -5;", "-3299"),
        ("i64", "t += if i % 2 == 0 { 5 } else { -7 };", "-1099"),
        ("i64", "t += match i { 0 => 5, _ => -1 };", "-1093"),
    ] {
        agree(&is(&sum(ty, "1", 1100, "+", body), total), 42);
    }
}

#[test]
fn a_native_build_refuses_every_other_use_of_the_sum() {
    for (op, body) in [
        ("+", "if t < 10 { t += 1; }"),
        ("+", "t = i;"),
        ("+", "t = t - 1;"),
        ("+", "t -= t + 1;"),
        ("+", "t = t + t;"),
        ("+", "t += t;"),
        ("+", "t = t * 2;"),
        ("+", "t = t +% 1;"),
        ("+%", "t += 1;"),
        ("+%", "t += t +% 5;"),
        ("^", "t += 1;"),
        ("+", "let a = t; t += a;"),
        ("+", "let g = |x| x + t; t += g(1);"),
        ("+", "if i == 1 { return t; } t += 1;"),
        ("+", "par_for j in 0..3 reduce(+%: t) { t = t +% 1; }"),
    ] {
        let source = format!(
            "{}\nfn main() -> u64 uses {{ Task }} {{ sum() }}",
            sum("u64", "3000", 3000, op, body)
        );
        for args in &ALL[1..] {
            let (status, out, err) = outcome(&source, &[], args);
            let report = format!("{args:?}: {source}\n{status}\nstdout: {out}\nstderr: {err}");
            match status.code() {
                Some(1) => assert!(err.contains("can only add to `t`"), "{report}"),
                // `check` refuses the program before the build.
                Some(2) => {}
                _ => panic!("{report}"),
            }
        }
    }
}
