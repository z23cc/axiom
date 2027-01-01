//! A closure is called wherever an expression can be, with the same value on every engine.
use crate::engines;
use crate::support;
use engines::{ALL, ENGINES, agree, refused, runs, wasm_main};
use std::time::{Duration, Instant};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const ITEMS: &str = r#"
struct P { s: str, n: u64, f: f64 }
struct H { v: Vec<u64> }
enum E { A { s: str }, B }
enum F { A { f: f64 }, B }
fn size(v: Vec<u64>) -> u64 { v.len() }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn ap(f: fn(u64) -> u64) -> u64 { f(1) }
"#;

fn program(body: &str) -> String {
    format!("module m\n{ITEMS}fn main() -> u64 uses {{ Task }} {{ {body} }}")
}

/// In one program, checks that a function with each type and body returns the value.
fn all_give(cases: &[(&str, &str, &str)]) {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (ty, body, _))| format!("fn case_{nth}() -> {ty} {{ {body} }}\n"))
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, _, value))| {
            format!("if case_{nth}() == {value} {{ ok = ok + 1; }} else {{ return {nth}000; }}\n")
        })
        .collect();
    let source =
        format!("module m\n{ITEMS}{bodies}fn main() -> u64 {{ let mut ok = 0; {checks} ok }}");
    let ok = cases.len().to_string();
    runs(&source, ENGINES, &ok);
    runs(&source, &[LLVM], &ok);
}

/// Each body is a program of its own.
fn each_gives(cases: &[(&str, &str)]) {
    for (body, value) in cases {
        runs(&program(body), ENGINES, value);
        runs(&program(body), &[LLVM], value);
    }
}

#[test]
fn a_closure_is_called_in_a_format_string() {
    all_give(&[
        ("str", r#"let g = |x| x + 1; f"{g(1)}""#, r#""2""#),
        (
            "str",
            r#"let t = "k"; let a = "a"; let g = |x| f"{x}{t}"; f"{g(a)}{g(1.5)}{g(12)}{g(-3)}""#,
            r#""ak1.5k12k-3k""#,
        ),
        (
            "str",
            r#"let v = [4]; let g = |x| v[0] * x; let mut s = ""; for i in 0..3 { s = f"{s}{g(i)}"; } s"#,
            r#""048""#,
        ),
        (
            "str",
            r#"let g = |x| x + 1; let h = |x| f"{g(x)}{match x { 1 => g(5), _ => 0 }}"; h(1)"#,
            r#""26""#,
        ),
        (
            "str",
            r#"let v = [1, 2, 3]; let k = 2; f"{v.map(|x| x * k).sum()}""#,
            r#""12""#,
        ),
    ]);
}

#[test]
fn a_closure_is_called_in_a_struct_and_a_variant() {
    all_give(&[
        (
            "u64",
            r#"let g = |x| x + 1; let p = new P { s: "a", n: g(1), f: 1.0 }; p.n"#,
            "2",
        ),
        (
            "str",
            r#"let t = "k"; let g = |x| f"{x}{t}"; let p = new P { s: g(1.5), n: Str.len(g("abc")), f: 1.0 }; f"{p.s}{p.n}""#,
            r#""1.5k4""#,
        ),
        (
            "f64",
            r#"let t = 2.5; let g = |x| x * t; let p = new P { s: "a", n: 1, f: g(1.5) }; p.f"#,
            "3.75",
        ),
        (
            "str",
            r#"let g = |x| f"{x}!"; let e = new E.A { s: g("a") }; match e { E.A as a => a.s, E.B => "z" }"#,
            r#""a!""#,
        ),
        (
            "u64",
            r#"let v = [5]; let g = |x| v[0] + x; let h = |x| g(x) * 2; let mut r = 0;
               for i in 0..3 { let p = new P { s: "a", n: h(i), f: 1.0 }; r += p.n; } r"#,
            "36",
        ),
        (
            "u64",
            "let g = |x| x + 1; let v = [g(1), g(2)]; v[0] * 10 + v[1]",
            "23",
        ),
    ]);
}

#[test]
fn a_closure_is_called_in_a_match() {
    all_give(&[
        (
            "u64",
            "let g = |x| x + 1; match 1 { 1 => g(1), _ => 0 }",
            "2",
        ),
        (
            "u64",
            "let g = |x| x + 1; match g(1) { 2 => 5, _ => 0 }",
            "5",
        ),
        // The type of the argument is of the field that the pattern binds.
        (
            "str",
            r#"let t = "k"; let g = |x| f"{x}{t}"; let e = new E.A { s: "ab" }; match e { E.A as a => g(a.s), E.B => "z" }"#,
            r#""abk""#,
        ),
        (
            "f64",
            "let t = 2.5; let g = |x| x * t; let e = new F.A { f: 3.0 }; match e { F.A as a if g(a.f) > 5.0 => g(a.f), F.A as a => 0.5, F.B => 1.0 }",
            "7.5",
        ),
        (
            "u64",
            "let v = [4]; let g = |x| v[0] + x; let h = |x| g(x) * 2; let mut r = 0; for i in 0..3 { r += match i { 1 => h(i), _ => g(i) }; } r",
            "20",
        ),
        // Only the guard and the arm that are reached run.
        (
            "u64",
            r#"let mut v = [0]; let g = |x| if x < 9 { v.push(x); x } else { 0 };
               let r = match 2 { 1 => g(1), 2 => g(2), _ => g(3) };
               let q = match g(4) { 4 if g(5) == 6 => 1, 4 => 2, _ => 3 }; v.len() * 100 + r * 10 + q"#,
            "422",
        ),
    ]);
}

#[test]
fn closures_keep_captures_across_match_arms_and_loop_bindings() {
    all_give(&[
        (
            "u64",
            "let t = 7; let g = |x| x + t; match Some(9) { Some(n) => g(n) * 10 + n, None => 0 }",
            "169",
        ),
        (
            "u64",
            r#"let t = 7; let g = |x| Str.len(x) + t; let e = new E.A { s: "ab" }; match e { E.A as a => g(a.s), E.B => 0 }"#,
            "9",
        ),
        (
            "u64",
            "let g = |x| x + 100; let mut r = 0; for g in 0..4 { r += g; } r + g(1)",
            "107",
        ),
    ]);
}

#[test]
fn a_second_name_of_a_closure_is_the_same_closure() {
    all_give(&[
        ("u64", "let g = |x| x + 1; let k = g; k(1)", "2"),
        (
            "u64",
            "let t = 7; let g = |x| x + t; let k = g; let g = |x| k(x) * 10; let t = 1; k(1) + g(1) + t",
            "89",
        ),
        (
            "u64",
            "let t = 7; let g = |x| x + t; let k = g; if t > 1 { let j = k; ap(j) + [1, 2].map(k).sum() + j(3) } else { 0 }",
            "35",
        ),
        (
            "str",
            r#"let t = "k"; let g = |x| f"{x}{t}"; let k = g; let a = "a"; f"{k(a)}{k(1.5)}""#,
            r#""ak1.5k""#,
        ),
        (
            "u64",
            "let mut v = [1]; let g = |x| v.push(x); let k = g; k(3); g(4); v[1] * 10 + v[2] + v.len()",
            "37",
        ),
    ]);
    refused(
        &program("let v = [1]; let g = |x| v[0] + x; let k = g; let n = eat(take v); k(1) + n"),
        "AFFINE_USE_AFTER_MOVE",
    );
}

#[test]
fn a_closure_takes_its_arguments_in_the_types_of_its_place() {
    const FNS: &str = "fn gg(g: fn(i64) -> i64) -> i64 { g(5) }
        fn gv(g: fn(Vec<i64>) -> i64) -> i64 { g([-7, 8]) }
        fn gr(g: fn(u64) -> i64) -> i64 { g(3) - 9 }
        fn g2(g: fn(i64, u64) -> i64) -> i64 { g(5, 6) }";
    for (body, value) in [
        ("gg(|a| a - 7)", "-2"),
        ("gv(|v| v.get(0) / 2)", "-3"),
        ("gr(|a| I64.from_bits(a))", "-6"),
        ("g2(|a, b| a - 7)", "-2"),
        ("let c: i64 = 7; gg(|a| a - c)", "-2"),
        ("let c = 7; gg(|a| a - I64.from_bits(c))", "-2"),
        ("let h = |a| a - 7; gg(h) * 10 + gg(h)", "-22"),
    ] {
        let source = format!("module m\n{FNS}\nfn main() -> i64 {{ {body} }}");
        runs(&source, ENGINES, value);
        runs(&source, &[LLVM], value);
    }
    let report = refused(
        &format!("module m\n{FNS}\nfn main() -> i64 {{ gr(|a| a) }}"),
        "SIGN_MISMATCH",
    );
    assert!(
        report.contains("hint: write `I64.from_bits(a)`"),
        "{report}"
    );
}

#[test]
fn a_loop_sees_what_a_closure_changes_in_every_place() {
    const G: &str = "let mut v = [1]; let g = |x| if x < 9 { v.push(x); x } else { 0 }; let mut r = 0; for i in 0..3 {";
    let of_v = |inner: &str| format!("{G} {inner} r = r * 10 + size(v); }} r");
    let of_pipeline = |call: &str| {
        format!(
            "let w = [1]; let mut v = [1]; let g = |x| if x < 9 {{ v.push(x); x }} else {{ 0 }}; let mut r = 0; for i in 0..3 {{ {call} r = r * 10 + size(v); }} r"
        )
    };
    let bodies = [
        of_v(r#"let s = f"{g(i)}";"#),
        of_v("let s = match i { 7 => 0, _ => g(i) };"),
        of_v(r#"let p = new P { s: "a", n: g(i), f: 1.0 };"#),
        of_v("let k = g; arena { k(i); }"),
        of_pipeline(r#"let p = new P { s: "a", n: w.fold(g(i), |a, x| a + x), f: 1.0 };"#),
        of_pipeline("let u = g(if w.any(|x| x < 9) { i } else { 9 });"),
    ];
    let cases: Vec<_> = (bodies.iter())
        .map(|body| ("u64", body.as_str(), "234"))
        .collect();
    all_give(&cases);
}

/// The length that the loop reads first is not a bound when a closure in the loop shortens `v`.
#[test]
fn an_index_is_checked_when_a_closure_in_the_loop_pops() {
    let source = program(
        "let mut v = [1, 2, 3, 4]; let g = |x| v.pop() + x; let mut r = 0; for i in 0..v.len() { let s = f\"{g(0)}\"; r += v[i]; } r",
    );
    for (args, exit) in ENGINES.iter().zip([1, 1]).chain([(&LLVM, 102)]) {
        cli(&source, args, exit);
    }
}

#[test]
fn a_closure_is_called_in_an_arena() {
    each_gives(&[
        (
            "let g = |x| x + 1; let mut r = 0; arena { r = g(1); } r",
            "2",
        ),
        (
            r#"let t = "ab"; let mut r = 0; arena { let u = f"{t}{1}"; let g = |s| Str.len(f"{s}{u}"); r = g("xyz") + g(u); } r"#,
            "12",
        ),
        // `v` grows in the arena and is read after it.
        (
            "let mut v = [1]; let g = |x| v.push(x); for k in 0..20 { arena { for i in 0..50 { g(i); } let z = [9, 9, 9]; } } let y = [5, 5, 5, 5]; let mut s = 0; for x in v { s += x; } s + y[0]",
            "24506",
        ),
        (
            "let mut h = new H { v: [1] }; let g = |x| h.v.push(x); arena { for i in 0..99 { g(i); } } let y = [6, 6]; h.v.get(99) + h.v.len()",
            "198",
        ),
    ]);
    refused(
        &program(
            r#"let mut v = Vec.new_str(); let g = |s| v.push(s); arena { let t = f"{1}x"; g(t); } v.len()"#,
        ),
        "ARENA_ESCAPE_VIOLATION",
    );
}

#[test]
fn a_task_calls_a_closure_that_captured_no_container() {
    each_gives(&[
        (
            "let g = |x| x + 1; let c = Channel<u64>.new(); spawn { c.send(g(1)); } c.recv()",
            "2",
        ),
        (
            "let c = Channel<u64>.new(); let g = |x| c.send(x + 1); spawn { g(1); } c.recv()",
            "2",
        ),
        (
            r#"let t = f"{12}"; let k = 5; let f = 1.5; let g = |s| Str.len(f"{t}{s}{f}") + k; let c = Channel<u64>.new(); spawn { c.send(g("abc")); } c.recv()"#,
            "13",
        ),
        // The closure keeps the `t` from where it is made.
        (
            "let mut t = 7; let g = |x| x + t; t = 9; let c = Channel<u64>.new(); let mut r = 0; for i in 0..3 { spawn { let h = |y| g(y) * 2; c.send(h(i)); } } for i in 0..3 { r += c.recv(); } r",
            "48",
        ),
    ]);
    for body in [
        "let v = [1]; let g = |x| v[0] + x; let c = Channel<u64>.new(); spawn { c.send(g(1)); } c.recv()",
        "let h = new H { v: [1] }; let g = |x| h.v.get(0) + x; let c = Channel<u64>.new(); spawn { c.send(g(1)); } c.recv()",
        "let v = [1]; let g = |x| v[0] + x; let k = |x| g(x) + 1; let c = Channel<u64>.new(); spawn { c.send(k(1)); } c.recv()",
        "let v = [1]; let g = |x| v[0] + x; let k = g; let c = Channel<u64>.new(); spawn { c.send(k(1)); } c.recv()",
        // Another `v` hides the captured one.
        "let v = [1]; let g = |x| v[0] + x; let v = 5; let c = Channel<u64>.new(); spawn { c.send(g(1)); } c.recv()",
    ] {
        refused(&program(body), "CONCURRENT_SHARED_OWNED_HANDLE");
    }
}

#[test]
fn a_closure_that_is_reached_in_many_ways_is_checked_once() {
    let mut body = String::from("let v = [1]; let g0 = |x| v[0] + x;");
    for i in 1..=40 {
        let before = i - 1;
        body.push_str(&format!("let g{i} = |x| g{before}(x) + g{before}(0);"));
    }
    body.push_str("let c = Channel<u64>.new(); spawn { c.send(g40(1)); } c.recv()");
    let start = Instant::now();
    refused(&program(&body), "CONCURRENT_SHARED_OWNED_HANDLE");
    let time = start.elapsed();
    assert!(time < Duration::from_secs(5), "{time:?}");
}

#[test]
fn parallel_code_cannot_call_a_closure_that_changes_a_container() {
    each_gives(&[
        (
            "let v = [4]; let g = |x| v[0] + x; let mut s = 0; par_for i in 0..100 reduce(+: s) { s = s + match i { 1 => 0, _ => g(i) }; } s",
            "5345",
        ),
        (
            "let v = [1]; let g = |x| v[0] + x; let c = Channel<u64>.new(4); parallel { c.send(g(1)); c.send(g(2)); } c.recv() + c.recv()",
            "5",
        ),
    ]);
    const G: &str = "let mut v = [1]; let g = |x| v.push(x);";
    refused(
        &program(&format!(
            r#"{G} par_for i in 0..9 {{ let s = f"{{g(i)}}"; }} v.len()"#
        )),
        "DATA_RACE_SHARED_MUT",
    );
    refused(
        &program(&format!(
            "{G} let k = |x| g(x); par_for i in 0..9 {{ k(i); }} v.len()"
        )),
        "DATA_RACE_SHARED_MUT",
    );
    refused(
        &program(&format!("{G} parallel {{ g(1); g(2); }} v.len()")),
        "DATA_RACE_CONFLICT",
    );
}

#[test]
fn turns_of_par_for_cannot_resize_a_shared_container() {
    for body in [
        "let mut v = [1]; par_for i in 0..9 { v.push(i); } v.len()",
        r#"let mut v = [1]; par_for i in 0..9 { let g = |x| v.push(x); let s = f"{g(i)}"; } v.len()"#,
        "let mut v = [1]; par_for i in 0..9 { let g = |x| v.push(x); let k = g; k(i); } v.len()",
    ] {
        refused(&program(body), "DATA_RACE_SHARED_MUT");
    }
    each_gives(&[(
        "let mut s = 0; par_for i in 0..9 reduce(+: s) { let mut v = [1]; let g = |x| v.push(x); g(i); s = s + v.len(); } s",
        "18",
    )]);
}

#[test]
fn parallel_code_can_use_the_name_of_an_outer_closure_again() {
    each_gives(&[
        (
            "let mut v = [1]; let g = |x| v.push(x); g(2); let mut s = 0; par_for i in 0..10 reduce(+: s) { let g = i + 1; s = s + g; } s + v.len()",
            "57",
        ),
        (
            "let mut v = [1]; let g = |x| v.push(x); g(2); let h = |x| x + 1; let mut s = 0; par_for i in 0..10 reduce(+: s) { let g = |y| h(y); s = s + g(i); } s + v.len()",
            "57",
        ),
        // `g` changes the first `v`, the other task the second one.
        (
            "let mut v = [1]; let g = |x| v.push(x); g(1); let mut v = [2]; parallel { g(3); v.push(9); } v.len()",
            "2",
        ),
    ]);
}

#[test]
fn a_generic_function_gets_a_closure_from_a_variable() {
    const FNS: &str = "fn same<T>(f: fn(T) -> T, x: T) -> T { f(x) }
        fn size<T>(x: T, f: fn(T) -> u64) -> u64 { f(x) }";
    for (body, value) in [
        (r#"let h = |s| f"{s}k"; Str.len(same(h, "abc"))"#, "4"),
        (
            "let h = |x| x * 2.0; if same(h, 1.25) == 2.5 { 7 } else { 8 }",
            "7",
        ),
        (
            r#"let h = |s| Str.len(f"{s}k"); let q = h; size("abc", h) * 10 + size("abcd", q)"#,
            "45",
        ),
        (
            r#"let k = 3; let h = |x| x + k; same(h, 4) * 10 + size("ab", |s| Str.len(s) + k)"#,
            "75",
        ),
    ] {
        let source = format!("module m\n{FNS}\nfn main() -> u64 {{ {body} }}");
        runs(&source, ENGINES, value);
        runs(&source, &[LLVM], value);
    }
}

#[test]
fn a_variable_that_holds_a_closure_gets_no_other_one() {
    for body in [
        "let mut g = |x| x + 1; g = |x| x + 2; g(1)",
        "let mut g = |x| x + 1; let h = |x| x + 2; g = h; g(1)",
    ] {
        refused(&program(body), "CLOSURE_ASSIGNMENT");
    }
}

/// Also in a recursive call, in a method, and in a closure around the callback.
#[test]
fn a_function_passes_its_callback_on() {
    const TWICE: &str = "fn ap(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }
        fn twice(f: fn(u64) -> u64, x: u64) -> u64 { ap(f, ap(f, x)) }";
    for (items, body, value) in [
        (TWICE, "twice(|x| x + 1, 3)", 5),
        (
            TWICE,
            "twice(|x| if x > 3 { return 50; } else { x + 1 }, 3) + 1",
            51,
        ),
        (
            "fn rep(f: fn(u64) -> u64, n: u64, x: u64) -> u64 {
                 if n == 0 { x } else { rep(f, n - 1, f(x)) }
             }",
            "rep(|x| x + 1, 3, 3)",
            6,
        ),
        // Each call swaps the callbacks: ((1 + 1) * 10 + 1) * 10.
        (
            "fn swap(f: fn(u64) -> u64, g: fn(u64) -> u64, n: u64, x: u64) -> u64 {
                 if n == 0 { x } else { swap(g, f, n - 1, f(x)) }
             }",
            "swap(|x| x + 1, |x| x * 10, 4, 1)",
            210,
        ),
        // 4 + 3 * 10 + 2
        (
            "fn one(f: fn(u64) -> u64, n: u64) -> u64 {
                 if n == 0 { 0 } else { f(n) + ten(f, n - 1) }
             }
             fn ten(f: fn(u64) -> u64, n: u64) -> u64 {
                 if n == 0 { 0 } else { f(n) * 10 + one(f, n - 1) }
             }",
            "let k = 1; one(|x| x + k, 3)",
            36,
        ),
        // (3 + 4 + 5) * 2, then 4 * 2 + 1 + 5 * 2 + 1.
        (
            "fn each(v: Vec<u64>, i: u64, f: fn(u64) -> u64) -> u64 {
                 if i >= v.len() { return 0; }
                 f(v[i]) + each(v, i + 1, f)
             }
             fn both(v: Vec<u64>, f: fn(u64) -> u64) -> u64 {
                 each(v, 0, f) * 10 + each(v, 1, |x| f(x) + 1)
             }",
            "let log: Vec<u64> = [7, 8];
             let r = both([3, 4, 5], |x| if true { x * log.len() } else { 0 });
             r * 100 + log.len()",
            26002,
        ),
        // (6 + 8) * 2, (12 + 16) * 2 and (1 + 4) * 2
        (
            "struct Bag { v: Vec<u64>, k: u64 }
             trait Mapper { fn total(self, f: fn(u64) -> u64) -> u64; }
             impl Mapper for Bag {
                 fn total(self, f: fn(u64) -> u64) -> u64 {
                     let mut s = 0; for x in self.v { s = s + f(x) * self.k; } s
                 }
             }
             impl Bag {
                 fn both(self, f: fn(u64) -> u64, g: fn(u64) -> u64) -> u64 {
                     self.total(f) * 1000 + self.total(|x| g(f(x)))
                 }
             }
             fn bag(k: u64) -> Bag { new Bag { v: [1, k], k: 2 } }",
            "let q = 5; let b = bag(3);
             b.both(|x| x + q, |x| x * 2) + bag(4).total(|x| x)",
            28066,
        ),
    ] {
        agree(
            &format!("module m\n{items}\nfn main() -> u64 {{ {body} }}"),
            value,
        );
    }
}

#[test]
fn a_callback_gets_and_returns_text_fractions_bools_and_enums() {
    agree(
        r#"module m
        enum Shape { Dot, Sq { n: u64 } }
        fn text(f: fn(str) -> str, s: str) -> str { f(s) }
        fn fraction(f: fn(f64) -> f64, x: f64) -> f64 { f(f(x)) }
        fn signed(f: fn(i64) -> i64, x: i64) -> i64 { f(x) / 2 }
        fn yes(f: fn(u64) -> bool, x: u64) -> u64 { if f(x) { 1 } else { 0 } }
        fn shape(f: fn(u64) -> Shape, n: u64) -> u64 {
            match f(n) { Shape.Dot => 1, Shape.Sq as s => s.n }
        }
        fn main() -> u64 {
            let p = "ab"; let s = text(|t| f"{p}-{t}", "xyz");
            let k = 1.5; let a = fraction(|x| x * k, 2.0);
            let n: i64 = -9; let b = signed(|x| x + n, 2);
            let l = 3;
            let square = |x| new Shape.Sq { n: x };
            let small = |x| if x > 2 { Shape.Dot } else { new Shape.Sq { n: x * 5 } };
            let mut r = s.len() * 10 + yes(|x| x > l, 4);
            r = r * 10 + (if a == 4.5 { 1 } else { 0 });
            r = r * 10 + (if b == -3 { 1 } else { 0 });
            r * 1000 + shape(square, 4) * 100 + shape(small, 3) * 10 + shape(small, 2)
        }"#,
        6111420,
    );
}

/// What a call of the closure changes is gone at the next call, but not what it puts into a vector.
#[test]
fn a_callback_keeps_the_values_from_where_it_is_made() {
    for (items, body, value) in [
        // `g(3)` is (1 + 3) * 10 + 1 + 4.
        (
            "",
            "let mut n = 1; let mut v = [1, 2];
             let f = |x| if true { n = n + x; v.push(n); n } else { 0 };
             let g = |y| f(y) * 10 + f(y + 1);
             n = 50;
             let r = g(3); r * 1000 + n * 10 + v.len()",
            45504,
        ),
        // `c` is 1 for the first closure and 12 for the second one: 1 + 2 * 10 + 2 + 16 * 100 + 3.
        (
            "fn log(mut c: u64, n: u64) -> u64 { c = c * 10 + n; n }
             fn ap(a: u64, f: fn(u64) -> u64, b: u64, g: fn(u64) -> u64, d: u64) -> u64 {
                 a + f(1) * 10 + b + g(2) * 100 + d
             }",
            "let mut c = 0;
             let r = ap(log(mut c, 1), |x| x + c, log(mut c, 2), |x| x * 2 + c, log(mut c, 3));
             r * 1000 + c",
            1626123,
        ),
    ] {
        agree(
            &format!("module m\n{items}\nfn main() -> u64 {{ {body} }}"),
            value,
        );
    }
}

/// Wasm has no channels.
#[test]
fn a_variable_with_a_callback_hides_a_function_also_in_a_task() {
    // 6 * 7 two times, and 1 + 100.
    let source = "module m
        fn f(x: u64) -> u64 { x + 100 }
        fn go(cb: fn(u64) -> u64, x: u64) -> u64 uses { Task } {
            let c: Channel<u64> = Channel.new();
            let f = cb; let a = f(x);
            spawn { let f = cb; c.send(f(x)); }
            Task.join_all();
            a * 1000 + c.recv()
        }
        fn main() -> u64 uses { Task } { let k = 7; go(|y| y * k, 6) + f(1) }";
    runs(source, ALL, "42143");
}

/// The interpreter has a value for a closure and runs these.
#[test]
fn native_code_says_why_it_cannot_follow_a_closure() {
    for (source, reason) in [
        (
            "module m
             fn deep(n: u64, f: fn(u64) -> u64) -> u64 {
                 if n == 0 { f(0) } else { deep(n - 1, |x| f(x) + 1) }
             }
             fn main() -> u64 { deep(5, |x| x) }",
            "there is no last one",
        ),
        (
            "module m
             fn pick(b: bool, f: fn(u64) -> u64, g: fn(u64) -> u64, x: u64) -> u64 {
                 let h = if b { f } else { g }; h(x)
             }
             fn main() -> u64 { pick(true, |x| x + 1, |x| x * 2, 10) }",
            "a closure is only a callee or an argument",
        ),
    ] {
        for args in &ALL[1..] {
            let (out, err) = cli(source, args, 1);
            assert!(err.contains(reason), "{args:?}: {source}\n{out}{err}");
        }
    }
}

/// Each argument has the value from its place in the call, also next to a closure.
#[test]
fn a_call_with_a_closure_runs_its_arguments_from_left_to_right() {
    const LOG: &str = "fn log(mut c: u64, n: u64) -> u64 { c = c * 10 + n; n }";
    for (items, body, value) in [
        // 1, then 2 * 100 + (2 + 2) * 10 + 3
        (
            "fn next(mut id: u64) -> u64 { id = id + 1; id }
             fn call(id: u64, f: fn(u64) -> u64, last: u64) -> u64 {
                 id * 100 + f(id) * 10 + last
             }",
            "let mut id = 0;
             next(mut id) * 1000 + call(next(mut id), |x| x + id, next(mut id))",
            1243,
        ),
        // `c` is 71 for the closure: 7 + 100 + 710 + 2.
        (
            "fn ap(a: u64, f: fn(u64) -> u64, b: u64) -> u64 { a * 100 + f(0) * 10 + b }",
            "let mut c = 0; log(mut c, 7) + ap(log(mut c, 1), |x| x + c, log(mut c, 2))",
            819,
        ),
        (
            "struct S { n: u64 }
             impl S {
                 fn ap(self, a: u64, f: fn(u64) -> u64, b: u64) -> u64 {
                     a * 100 + f(0) * 10 + b + self.n
                 }
             }",
            "let s = new S { n: 0 }; let mut c = 0;
             log(mut c, 7) + s.ap(log(mut c, 1), |x| x + c, log(mut c, 2))",
            819,
        ),
    ] {
        agree(
            &format!("module m\n{LOG}\n{items}\nfn main() -> u64 {{ {body} }}"),
            value,
        );
    }
}

/// Also on a path with `return`. Wasm cannot print, and does not count what is live.
#[test]
fn a_closure_and_an_arm_of_handle_drop_what_they_make() {
    const MADE: &str = "effect Ask { fn get() -> u64; }
        struct Track { id: u64 }
        impl Drop for Track {
            fn drop(self) uses { Console } { Console.print(2000 + self.id); }
        }
        fn mk(id: u64) -> Track uses { Console } { Console.print(1000 + id); new Track { id: id } }
        fn eat(take t: Track) -> u64 uses { Console } { Console.print(4000 + t.id); 0 }
        fn two(a: u64, b: u64) -> u64 { a + b }
        fn sum(v: Vec<u64>) -> u64 { let mut s: u64 = 0; for x in v { s += x; } s }";
    for (body, lines, value) in [
        // The last two digits are the vectors that are left.
        (
            "let live = Mem.live_allocs();
             let f = |x| sum([x, 1]);
             let r = f(4) + f(5);
             r * 100 + Mem.live_allocs() - live",
            &[][..],
            "1100",
        ),
        (
            "let live = Mem.live_allocs();
             let r = handle two(Ask.get(), Ask.get()) with Ask { get() => sum([3, 1]), };
             r * 100 + Mem.live_allocs() - live",
            &[],
            "800",
        ),
        (
            "let f = |x| if x == 1 { let t = mk(x); return 7; } else { let t = mk(x); t.id + 1 };
             let a = f(1); Console.print(a);
             let b = f(2); Console.print(b);
             a + b",
            &["1001", "2001", "7", "1002", "2002", "3"],
            "10",
        ),
        // The arm returns 9 to `two`.
        (
            "let c = true; let t = mk(1);
             let r = handle two(Ask.get(), eat(take t)) with Ask {
                 get() => (if c { return 9; } else { 1 }),
             };
             r",
            &["1001", "4001", "2001"],
            "9",
        ),
    ] {
        let source =
            format!("module m\n{MADE}\nfn main() -> u64 uses {{ Console, Mem }} {{ {body} }}");
        for args in ALL {
            let (out, _) = cli(&source, args, 0);
            let printed: Vec<&str> = (out.lines())
                .filter(|line| line.parse::<u64>().is_ok())
                .collect();
            assert_eq!(printed, lines, "{args:?}: {body}\n{out}");
            assert!(
                out.trim_end().ends_with(&format!(" {value}")),
                "{args:?}: {body}\n{out}"
            );
        }
    }
}

/// The compiler makes a function of each closure, which is not this one.
#[test]
fn a_function_can_have_the_name_that_a_closure_had_before() {
    agree(
        "module m
         fn __ax_closure_1(x: u64) -> u64 { x * 100 }
         fn main() -> u64 { let k = 1; let f = |x| x + k; f(1) + __ax_closure_1(2) }",
        202,
    );
}

/// The calls of a closure give the types to the generic functions that it calls.
#[test]
fn a_closure_can_call_a_generic_function() {
    let items = "fn id<T>(x: T) -> T { x }
        fn half<T>(a: T) -> T { a / 2 }
        fn ap<T, U>(x: T, f: fn(T) -> U) -> U { f(x) }
        fn twice<T>(x: T, f: fn(T) -> T) -> T { f(f(x)) }";
    let program = |own: &str, ty: &str, body: &str| {
        format!("module m\n{items}\n{own}\nfn main() -> {ty} {{ {body} }}")
    };
    // A program with a generic struct is lowered in another way.
    let bx = "struct Bx<T> { v: T }";
    for (own, ty, body, value) in [
        ("", "u64", "[1, 2, 3].map(|x| id(x)).sum()", "6"),
        ("", "u64", "let f = |x| id(x); f(6)", "6"),
        (
            "fn call(f: fn(u64) -> u64) -> u64 { f(6) }",
            "u64",
            "call(|x| id(x))",
            "6",
        ),
        (
            "fn some(x: u64) -> Option<u64> { new Option<u64>.Some { value: x } }",
            "u64",
            "[6].map(|z| some(z).map(|w| w + 1).unwrap_or(0)).sum()",
            "7",
        ),
        (
            bx,
            "u64",
            "let p = new Bx<u64> { v: 1 }; [1, 2, 3].map(|x| id(x) + p.v).sum()",
            "9",
        ),
        // 4 + 3 letters
        (
            bx,
            "u64",
            "let k = 1.5; let s = \"abc\";
             let f = |x| if id(k) > 1.0 { id(x) + id(s).len() } else { 0 }; f(4)",
            "7",
        ),
        (
            bx,
            "u64",
            "let v = [1, 2, 3]; if v.any(|x| id(x) == 2) && v.all(|x| half(x) < 2) { 1 } else { 0 }",
            "1",
        ),
        // -10 + 2 + 4 + 6
        (
            bx,
            "i64",
            "[1, 2, 3].fold(-10, |a, x| a + I64.from_bits(half(id(x) * 4)))",
            "2",
        ),
        (bx, "u64", "let g = |x| half(x); 7", "7"),
        (bx, "i64", "let g = |x| half(x); g(-8) + ap(-4, g)", "-6"),
        (
            bx,
            "i64",
            "let g = |x| half(x); if g(-8) < -3 { g(-6) } else { g(-2) }",
            "-3",
        ),
        // -100, -50, -25, -12, -6, -3
        (
            bx,
            "i64",
            "let g = |x| half(x); let mut t = -100; while t < -3 { t = g(t); } t",
            "-3",
        ),
        // The closure is in a generic function, or in another closure.
        (
            "struct Bx<T> { v: T }
             fn t<T>(x: T) -> T { let g = |y| half(y); g(x) }",
            "i64",
            "t(8); t(-9)",
            "-4",
        ),
        (bx, "i64", "let g = |x| ap(x, |y| half(y)); g(-9)", "-4"),
        (bx, "i64", "ap(-9, |x| ap(x, |y| half(y) + half(x)))", "-8"),
        // -9 gives -7, and -7 gives -6.
        (bx, "i64", "let k = -3; twice(-9, |x| half(x) + k)", "-6"),
        // What the closure returns has a sign, because its argument has one.
        (
            bx,
            "i64",
            "let g = |x, y| I64.from_bits(x) + y; half(g(1, -7))",
            "-3",
        ),
        (bx, "i64", "let g = |x| -1 + x; half(g(-6))", "-3"),
        (
            bx,
            "i64",
            "let g = |x| if x > 3 { I64.from_bits(x) } else { -1 }; let a = id(g(2)); a / 2 - 3",
            "-3",
        ),
        // h(-2) = g(g(-2)) - 100 = g(2) - 100 = -94
        (
            bx,
            "i64",
            "let g = |x| x * (x + 1); let h = |y| g(g(y)) - 100; half(h(-2))",
            "-47",
        ),
        (
            bx,
            "i64",
            "let v = [1, 2, 3]; let g = |x| v.fold(0, |a, b| a + I64.from_bits(b) * x); half(g(-3))",
            "-9",
        ),
        // half(-4) + half(-8) + half(-12) = -12
        (
            bx,
            "i64",
            "let v = [1, 2, 3]; let g = |x| v.map(|b| half(I64.from_bits(b) * x)).sum(); half(g(-4))",
            "-6",
        ),
        (
            bx,
            "u64",
            "let g = |x| -x; let r = ap(7.5, g); if r < -7.4 && r > -7.6 { 1 } else { 0 }",
            "1",
        ),
    ] {
        let source = program(own, ty, body);
        runs(&source, ALL, value);
        assert_eq!(wasm_main(&source), value, "Wasm: {source}");
    }
    // Two calls give two types, and the call in the closure can have only one of them.
    for body in [
        "let g = |x| half(x); let a = g(8); g(-7)",
        "let g = |x| half(x); let a = ap(9, g); ap(-4, g)",
    ] {
        refused(&program(bx, "i64", body), "TYPE_MISMATCH");
    }
    for (body, name) in [
        ("let g = |x, y| x + y; half(g(1, -7))", "x"),
        ("let g = |x| if x > 3 { x } else { -1 }; g(2)", "x"),
        (
            "let v = [1, 2]; let g = |x| v.fold(0, |a, b| a + b * x); g(-3)",
            "b",
        ),
    ] {
        let report = refused(&program(bx, "i64", body), "SIGN_MISMATCH");
        let fix = format!("hint: write `I64.from_bits({name})`");
        assert!(report.contains(&fix), "{body}\n{report}");
    }
}

#[test]
fn a_call_through_a_closure_parameter_cannot_fall_back_to_a_global_function() {
    let source = "module m
        fn f(x: u64) -> u64 { 9 }
        fn main() -> u64 { let g = |f| f(2); g(|x| x + 1) }";
    refused(source, "UNKNOWN_FUNCTION");
}

/// Only the interpreter has a value for a variable that holds one of several closures.
#[test]
fn an_arm_and_a_closure_reach_a_closure_value_around_them() {
    let one_of = "let g = if n > 2 { || n } else { || 0 };";
    for body in [
        "handle Ask.get(1) with Ask { get(k) => g() }",
        "handle ask() with Ask { get(k) => g() }",
        "handle Ask.get(1) with Ask { get(k) => if k == 1 { g() } else { 3 } }",
        "handle Ask.get(1) with Ask { get(k) => if k == 1 { let h = g; h() } else { 3 } }",
        "let h = g; handle Ask.get(1) with Ask { get(k) => h() }",
        "let q = |x| g() + x; handle Ask.get(1) with Ask { get(k) => q(0) }",
        "let q = || handle Ask.get(1) with Ask { get(k) => g() }; q()",
        "handle Ask.get(1) with Ask { get(k) => handle Ask.get(1) with Ask { get(j) => g() } }",
        "handle Ask.get(1) with Ask {
             get(k) => if k == 1 { let v = [1]; let w = v.map(|x| g()); w.get(0) } else { 3 }
         }",
        "let mut t = 0;
         for i in 0..2 { t += handle Ask.get(1) with Ask { get(k) => g() }; }
         t - n",
        "ap(|x| g() + x - 1)",
        "let m = match n { 5 => || n, _ => || 0 };
         handle Ask.get(1) with Ask { get(k) => m() }",
        "let v = [|| n]; let first = v.get(0);
         handle Ask.get(1) with Ask { get(k) => first() }",
    ] {
        let source = format!(
            "module m
             effect Ask {{ fn get(k: u64) -> u64; }}
             fn ap(f: fn(u64) -> u64) -> u64 {{ f(1) }}
             fn ask() -> u64 uses {{ Ask }} {{ Ask.get(1) }}
             fn f(n: u64) -> u64 {{ {one_of} {body} }}
             fn main() -> u64 {{ f(5) }}"
        );
        runs(&source, &[ENGINES[0]], "5");
    }
}

#[test]
fn an_arm_that_calls_a_closure_value_drops_what_it_makes_once() {
    let source = r#"module m
        effect Ask { fn get(k: u64) -> u64; }
        struct R { id: u64 }
        impl Drop for R { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
        fn f(n: u64) -> u64 uses { Console } {
            let r = new R { id: 1 };
            let g = if n > 2 { |x| r.id + x } else { |x| x };
            let s = handle Ask.get(3) + Ask.get(4) with Ask {
                get(k) => if k > 0 { let made = new R { id: g(k) }; made.id } else { 0 }
            };
            Console.print("sum", s); s
        }
        fn main() -> u64 uses { Console } { f(5) }"#;
    let (out, _) = support::workspace(source, &[], ENGINES[0], 0);
    let said = out.lines().filter(|line| !line.starts_with('['));
    assert_eq!(
        said.collect::<Vec<_>>(),
        ["drop 4", "drop 5", "sum 9", "drop 1"],
        "{out}"
    );
}

#[test]
fn a_local_closure_cannot_be_called_as_a_builtin() {
    for body in [
        "let comptime = |x| x + 1; comptime(7)",
        "let secret = |x| x + 1; let y = secret(7); 0",
        "let taint = |x| x + 1; let y = taint(7); 0",
        "let assert = |x| x; assert(true); 0",
        "let assert_eq = |x, y| x + y; assert_eq(7, 7); 0",
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        refused(&source, "BUILTIN_SHADOW");
    }
}
