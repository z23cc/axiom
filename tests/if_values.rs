//! An `if` that ends a block is its value, and a function that returns one always gives one.
use crate::engines;
use crate::support;
use engines::{ENGINES, refused, runs};
use support::cli;

/// One program with every item and the sum of all `mains`, which have different digits.
fn all_in_one(cases: &[(&str, &str, u64)]) -> (String, String) {
    let items: String = cases
        .iter()
        .map(|(items, _, _)| format!("{items}\n"))
        .collect();
    let mains: Vec<String> = cases
        .iter()
        .map(|(_, main, value)| format!("if {main} == {value} {{ ok += 1; }}"))
        .collect();
    let source = format!(
        "module m\n{items}\nfn main() -> u64 {{ let mut ok = 0; {} return ok; }}",
        mains.join("\n")
    );
    (source, cases.len().to_string())
}

#[test]
fn an_else_if_chain_is_the_value_of_its_block() {
    let cases = [
        (
            "fn a(n: u64) -> u64 { if n == 1 { 10 } else if n == 2 { 20 } else { 30 } }",
            "a(1) * 10000 + a(2) * 100 + a(3)",
            102030,
        ),
        (
            "fn b(n: u64) -> u64 {
                 if n == 1 { 10 } else if n == 2 { 20 } else if n == 3 { 30 } else { 25 }
             }",
            "((b(1) * 100 + b(2)) * 100 + b(3)) * 100 + b(4)",
            10203025,
        ),
        (
            "fn c(n: u64) -> u64 {
                 let x = if n == 1 { 10 } else if n == 2 { 20 } else { 30 };
                 x + if n > 2 { 3 } else if n > 1 { 2 } else { 1 }
             }",
            "(c(1) * 100 + c(2)) * 100 + c(3)",
            112233,
        ),
        (
            "fn d(n: u64) -> u64 {
                 match n {
                     0 => if n == 5 { 1 } else if n == 0 { 2 } else { 3 },
                     _ => if n == 5 { 5 } else if n == 7 { 6 } else { 7 },
                 }
             }",
            "d(0) * 100 + d(5) * 10 + d(7)",
            256,
        ),
        (
            "fn e() -> u64 {
                 let size = |x| if x < 2 { 1 } else if x < 4 { 10 } else { 100 };
                 let mut s = 0;
                 for i in 0..5 { s += size(i); }
                 s
             }",
            "e()",
            122,
        ),
        // The value has the type of the function in every branch.
        (
            "fn sign(x: i64) -> i64 { if x > 0 { 1 } else if x < 0 { -1 } else { 0 } }
             fn f() -> u64 {
                 if sign(-5) == -1 && sign(7) == 1 && sign(0) == 0 { 1 } else { 0 }
             }",
            "f()",
            1,
        ),
        (
            "fn half(x: u64) -> f64 { if x == 1 { 0.5 } else if x == 2 { 1.5 } else { 2.5 } }
             fn g() -> u64 { if half(1) + half(2) + half(3) == 4.5 { 1 } else { 0 } }",
            "g()",
            1,
        ),
        (
            "fn name(n: u64) -> str {
                 if n == 1 { \"11\" } else if n == 2 { f\"{n}2\" } else { \"3344\".slice(0, 2) }
             }",
            "name(1).parse_u64().unwrap_or(0) * 10000 + name(2).parse_u64().unwrap_or(0) * 100 + name(3).parse_u64().unwrap_or(0)",
            112233,
        ),
        (
            "fn list(n: u64) -> Vec<u64> {
                 if n == 1 { [1, 2] } else if n == 2 { [3, 4, 5] } else { let mut v: Vec<u64> = []; v.push(n); v }
             }
             fn h(n: u64) -> u64 { let v = list(n); v.wrapping_sum() * 10 + v.len() }",
            "(h(1) * 1000 + h(2)) * 1000 + h(9)",
            32123091,
        ),
        (
            "struct P { a: u64, s: str }
             fn make(n: u64) -> P {
                 if n == 1 { new P { a: 1, s: \"5\" } } else if n == 2 { new P { a: 2, s: \"6\" } } else { new P { a: 3, s: \"7\" } }
             }
             fn i(n: u64) -> u64 { let p = make(n); p.a * 10 + p.s.parse_u64().unwrap_or(0) }",
            "(i(1) * 100 + i(2)) * 100 + i(3)",
            152637,
        ),
        (
            "fn pick<T>(n: u64, a: T, b: T, c: T) -> T {
                 if n == 0 { a } else if n == 1 { b } else { c }
             }",
            "pick(1, 10, 20, 30) + pick(2, \"1\", \"2\", \"3\").parse_u64().unwrap_or(0)",
            23,
        ),
    ];
    let (source, all) = all_in_one(&cases);
    runs(&source, ENGINES, &all);
}

#[test]
fn a_branch_can_leave_the_function_instead() {
    let cases = [
        (
            "fn a(n: u64) -> u64 { if n == 1 { 10 } else { return 20; } }",
            "a(1) * 100 + a(2)",
            1020,
        ),
        (
            "fn dead(n: u64, x: i64) -> i64 { if n == 1 { return 1; } else { return x; } x }
             fn part(n: u64) -> u64 { let v = [n]; let m = if n == 1 { return 1; } else { return v[0]; }; v[0] }",
            "if dead(1, 5) == 1 && dead(2, 5) == 5 { part(1) * 100 + part(2) } else { 0 }",
            102,
        ),
        (
            "fn b(n: u64) -> u64 { if n == 1 { return 10; } else { 20 } }",
            "b(1) * 100 + b(2)",
            1020,
        ),
        (
            "fn c(n: u64) -> u64 {
                 if n == 1 { 10 } else if n == 2 { return 20; } else if n == 3 { 30 } else { return 40; }
             }",
            "((c(1) * 100 + c(2)) * 100 + c(3)) * 100 + c(4)",
            10203040,
        ),
        (
            "fn d(n: u64) -> u64 {
                 let x = if n == 1 { 1 } else if n == 2 { return 90; } else { 3 };
                 x + 10
             }",
            "(d(1) * 100 + d(2)) * 100 + d(3)",
            119013,
        ),
    ];
    let (source, all) = all_in_one(&cases);
    runs(&source, ENGINES, &all);
}

#[test]
fn a_function_that_can_end_without_its_value_is_refused() {
    for body in [
        "",
        "let x = n + 1;",
        "if n == 1 { return 10; }",
        "if n == 1 { 10 } else if n == 2 { 20 }",
        "if n == 1 { 10 } else if n == 2 { let x = 20; } else { 30 }",
        "if n == 1 { 10 } else { while n > 2 { return 3; } }",
        "while true { if n > 3 { break; } return 6; }",
        "for i in 0..n { return i; }",
        "arena { n + 1 }",
    ] {
        for ret in ["u64", "str", "Vec<u64>"] {
            if ret == "u64" || !body.contains(char::is_numeric) {
                let source = format!("fn f(n: u64) -> {ret} {{ {body} }}\nfn main() {{ f(1); }}");
                refused(&source, "MISSING_RETURN");
            }
        }
    }
    let in_method = "struct P { a: u64 }
         impl P { fn get(self) -> u64 { let x = self.a; } }
         fn main() -> u64 { let p = new P { a: 1 }; p.get() }";
    refused(in_method, "MISSING_RETURN");
}

#[test]
fn a_function_that_never_reaches_its_end_needs_no_value() {
    let cases = [
        (
            "fn a(n: u64) -> u64 { while true { if n > 3 { return 5; } return 6; } }",
            "a(9) * 10 + a(1)",
            56,
        ),
        (
            "fn b(n: u64) -> u64 {
                 let mut i = n;
                 while true { i += 1; for k in 0..9 { break; } if i % 10 == 0 { return i; } }
             }",
            "b(33)",
            40,
        ),
        (
            "fn c(n: u64) -> u64 { arena { let t = f\"{n}\"; return t.parse_u64().unwrap_or(0) + 1; } }",
            "c(3)",
            4,
        ),
        (
            "fn d(n: u64) -> u64 {
                 if n == 1 { return 1; } else if n == 2 { arena { return 2; } } else { while true { return 3; } }
             }",
            "d(1) * 100 + d(2) * 10 + d(3)",
            123,
        ),
        ("fn none(n: u64) { if n == 1 { } else if n == 2 { let x = 3; } }", "7", 7),
    ];
    let (source, all) = all_in_one(&cases);
    runs(&source, ENGINES, &all);
}

#[test]
fn a_proof_sees_the_value_of_every_branch() {
    let clamp = "module m
        fn clamp(x: u64, lo: u64, hi: u64) -> u64
            requires { lo <= hi } ensures |r| { r >= lo && r <= hi }
        { if x < lo { lo } else if x > hi { hi } else { x } }
        fn main() -> u64 { clamp(5, 10, 20) }";
    let (out, _) = cli(clamp, &["check"], 0);
    assert!(out.contains("Proven") && !out.contains("Failed"), "{out}");

    let wrong = "module m
        fn f(x: u64) -> u64 ensures |r| { r > 5 }
        { if x > 100 { 10 } else if x > 50 { 5 } else { return 20; } }
        fn main() -> u64 { f(1) }";
    let (out, _) = cli(wrong, &["check"], 2);
    assert!(out.contains("violated: ensures[0]"), "{out}");
}
