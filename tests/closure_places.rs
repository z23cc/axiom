//! A closure is called wherever an expression can be, with the same value on every engine.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{refused, runs, ENGINES};
use std::time::{Duration, Instant};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const ITEMS: &str = r#"
struct P { s: str, n: u64, f: f64 }
struct H { v: Vec }
enum E { A { s: str }, B }
enum F { A { f: f64 }, B }
fn size(v: Vec) -> u64 { v.len() }
fn eat(take v: Vec) -> u64 { v.len() }
fn ap(f: fn(u64) -> u64) -> u64 { f(1) }
"#;

fn program(body: &str) -> String {
    format!("module m\n{ITEMS}fn main() -> u64 {{ {body} }}")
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
            r#"let g = |x| x + 1; let p = P { s: "a", n: g(1), f: 1.0 }; p.n"#,
            "2",
        ),
        (
            "str",
            r#"let t = "k"; let g = |x| f"{x}{t}"; let p = P { s: g(1.5), n: Str.len(g("abc")), f: 1.0 }; f"{p.s}{p.n}""#,
            r#""1.5k4""#,
        ),
        (
            "f64",
            r#"let t = 2.5; let g = |x| x * t; let p = P { s: "a", n: 1, f: g(1.5) }; p.f"#,
            "3.75",
        ),
        (
            "str",
            r#"let g = |x| f"{x}!"; let e = E.A { s: g("a") }; match e { E.A(a) => a.s, E.B => "z" }"#,
            r#""a!""#,
        ),
        (
            "u64",
            r#"let v = [5]; let g = |x| v[0] + x; let h = |x| g(x) * 2; let mut r = 0;
               for i in 0..3 { let p = P { s: "a", n: h(i), f: 1.0 }; r += p.n; } r"#,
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
        ("u64", "let g = |x| x + 1; match 1 { 1 => g(1), _ => 0 }", "2"),
        ("u64", "let g = |x| x + 1; match g(1) { 2 => 5, _ => 0 }", "5"),
        // The type of the argument is of the field that the pattern binds.
        (
            "str",
            r#"let t = "k"; let g = |x| f"{x}{t}"; let e = E.A { s: "ab" }; match e { E.A(a) => g(a.s), E.B => "z" }"#,
            r#""abk""#,
        ),
        (
            "f64",
            "let t = 2.5; let g = |x| x * t; let e = F.A { f: 3.0 }; match e { F.A(a) if g(a.f) > 5.0 => g(a.f), F.A(a) => 0.5, F.B => 1.0 }",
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
fn a_name_that_is_bound_again_hides_the_closure_or_what_it_captured() {
    all_give(&[
        // `t` in the arm is not the `t` in the closure.
        (
            "u64",
            "let t = 7; let g = |x| x + t; match 9 { t => g(t) * 10 + t }",
            "169",
        ),
        (
            "u64",
            r#"let t = 7; let g = |x| Str.len(x) + t; let e = E.A { s: "ab" }; match e { E.A(t) => g(t.s), E.B => 0 }"#,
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
fn a_loop_sees_what_a_closure_changes_in_every_place() {
    const G: &str = "let mut v = [1]; let g = |x| if x < 9 { v.push(x); x } else { 0 }; let mut r = 0; for i in 0..3 {";
    let of_v = |inner: &str| format!("{G} {inner} r = r * 10 + size(v); }} r");
    let of_pipeline = |call: &str| {
        format!("let w = [1]; let mut v = [1]; let mut r = 0; for i in 0..3 {{ {call} r = r * 10 + size(v); }} r")
    };
    let bodies = [
        of_v(r#"let s = f"{g(i)}";"#),
        of_v("let s = match i { 7 => 0, _ => g(i) };"),
        of_v(r#"let p = P { s: "a", n: g(i), f: 1.0 };"#),
        of_v("let k = g; arena { k(i); }"),
        of_pipeline(
            r#"let p = P { s: "a", n: w.fold(0, |a, x| if x < 9 { v.push(x); x } else { 0 }), f: 1.0 };"#,
        ),
        of_pipeline("let u = w.any(|x| if x < 9 { v.push(x); false } else { false });"),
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
    cli(&source, &["run"], 2);
    for args in &ENGINES[1..] {
        cli(&source, args, 102);
    }
    cli(&source, LLVM, 102);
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
            "let mut h = H { v: [1] }; let g = |x| h.v.push(x); arena { for i in 0..99 { g(i); } } let y = [6, 6]; h.v.get(99) + h.v.len()",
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
        "let h = H { v: [1] }; let g = |x| h.v.get(0) + x; let c = Channel<u64>.new(); spawn { c.send(g(1)); } c.recv()",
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
