//! Every engine goes through a loop the same number of times, with the same values.
use crate::engines;
use crate::support;
use engines::{ENGINES, no_check};
use support::cli;

fn runs(source: &str, value: &str) {
    engines::runs(&format!("module m\n{source}"), ENGINES, value);
}

#[test]
fn a_range_can_start_or_end_below_zero() {
    for body in ["for i in lo..three { }", "for i in three..lo { }"] {
        let source = format!("module m fn f(lo: i64, three: u64) {{ {body} }}");
        no_check(&source, "SIGN_MISMATCH", "`three` has the type u64");
    }
    for (body, value) in [
        ("let mut n: i64 = 0; for i in -2..2 { n = n + 1; } n", "4"),
        ("let mut s: i64 = 0; for i in -3..2 { s = s + i; } s", "-5"),
        // One of the bounds is enough for a literal.
        ("let mut n: i64 = 0; for i in lo..2 { n = n + 1; } n", "4"),
        ("let mut n: i64 = 0; for i in lo..I64.from_bits(three) { n = n + 1; } n", "5"),
        (
            "let v = [7, 8, 9]; let mut n: i64 = 0; for i in -1..I64.from_bits(v.len()) { n = n + 1; } n",
            "4",
        ),
        // No rounds, not `U64.MAX` ones.
        ("let mut s: i64 = 9; for i in 0..lo { s = s + i; } s", "9"),
        ("let mut n: i64 = 9; for i in -1..-4 { n = n + 1; } n", "9"),
        // The variable is an `i64`.
        (
            "let mut n: i64 = 0; for i in lo..2 { if i < 0 { n = n + 1; } } n",
            "2",
        ),
        (
            "let mut s: i64 = 0; for i in -7..0 { s = s * 2 + i / 2; } s",
            "-342",
        ),
        ("for i in -4..I64.from_bits(three) { if i * i == 4 { return i; } } 9", "-2"),
        // The bounds are read once, before the variable hides `n`.
        (
            "let mut n: i64 = 2; let mut c: i64 = 0; for n in lo..n { c = c * 10 + n; } c * 10 + n",
            "-20988",
        ),
        (
            "let mut e: i64 = 1; let mut c: i64 = 0; for i in lo..e { e = 5; c = c + 1; } c",
            "3",
        ),
        (
            "let mut s: i64 = 0; for i in lo..1 { for j in i..2 { s = s + j; } } s",
            "-1",
        ),
        (
            "let c: Channel<i64> = Channel.new();
             par_for i in lo..2 { c.send(i * i); }
             let mut s: i64 = 0; for i in 0..4 { s = s + c.recv(); } s * 10 + I64.from_bits(c.len())",
            "60",
        ),
        (
            "let c: Channel<i64> = Channel.new();
             spawn { let mut s: i64 = 0; for i in lo..2 { s = s + i; } c.send(s); }
             c.recv()",
            "-2",
        ),
        (
            "let mut s: i64 = 0; for i in p.lo..I64.from_bits(p.hi) { s = s + same(i); } s",
            "-5",
        ),
        ("times(1.5, -2) + times(1, lo)", "10"),
        (
            "let mut s: i64 = 10; par_for i in -300..500 reduce(+: s) { s = s + i; } s",
            "79610",
        ),
        (
            "let mut s: i64 = 0;
             for i in -5..5 { if i == lo { continue; } if i == 3 { break; } s = s + i * 10 + 1; }
             s",
            "-93",
        ),
        (
            "let mut s: i64 = 0;
             for i in -7..9 {
                 for j in -7..0 { if j == i { continue; } if j > i { break; } s = s + j - i * 100; }
             }
             s",
            "-19964",
        ),
        // The size of the vector is known before the loop.
        (
            "let mut v = Vec.with_capacity(9);
             for i in 0..lo { v.push(1); } for i in lo..I64.from_bits(three) { v.push(1); }
             I64.from_bits(v.len())",
            "5",
        ),
    ] {
        runs(
            &format!(
                "struct P {{ lo: i64, hi: u64 }}
                 fn same<T>(x: T) -> T {{ x }}
                 fn times<T>(x: T, a: i64) -> i64 {{ let mut n: i64 = 0; for i in a..3 {{ n = n + 1; }} n }}
                 fn f(lo: i64, three: u64, p: P) -> i64 uses {{ Task }} {{ {body} }}
                 fn main() -> i64 uses {{ Task }} {{ f(-2, 3, new P {{ lo: -3, hi: 2 }}) }}"
            ),
            value,
        );
    }
}

#[test]
fn an_index_from_a_range_can_be_out_of_bounds() {
    let dir = std::env::temp_dir().join(format!("axiom-loops-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for body in [
        "for i in -1..v.len() { s = s + v[i]; }",
        // The body makes the vector shorter than the range.
        "for i in 0..v.len() { v = [9]; s = s + v[i]; }",
        "for i in 0..v.len() { s = s + v[i]; if i == 1 { v = [9]; } }",
        "for i in 0..v.len() { v.clear(); s = s + v[i]; }",
        "for i in 0..v.len() { let e = v.pop(); s = s + v[i] + e; }",
        "for i in 0..v.len() { let e = match i { 0 => v.pop(), _ => 0 }; s = s + v[i] + e; }",
        "for i in 0..v.len() { s = s + empty(mut v) + v[i]; }",
    ] {
        let source = format!(
            "module m
             fn empty(mut v: Vec<u64>) -> u64 {{ v.clear(); 0 }}
             fn main() -> u64 {{ let mut v = [7, 8, 9]; let mut s = 0; {body} s }}"
        );
        std::fs::write(dir.join("main.ax"), source).unwrap();
        for args in ENGINES {
            let mut axiom = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
            let axiom = axiom.current_dir(&dir).args([args[0], "main.ax"]);
            let out = axiom.args(&args[1..]).output().unwrap();
            // The native programs have another exit code than the interpreter.
            assert!(!out.status.success(), "{args:?}: {body}\n{out:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_loop_measure_can_have_a_negative_intermediate_value() {
    let source = "module m
        fn f() -> u64 ensures |r| { r == 2 } {
            let mut i = 0;
            while i < 2 invariant { i <= 2 } decreases { 0 - i + 2 } { i = i + 1; }
            i
        }
        fn main() -> u64 { f() }";
    engines::runs(source, &[&["run"]], "2");
    let source = source.replace(
        "0 - i + 2",
        "(if i <= 2 { 0 - i } else { 0 }) + old(0 - 3) + 5",
    );
    engines::runs(&source, &[&["run"]], "2");
}

#[test]
fn the_interpreter_takes_the_measure_before_the_condition_changes_it() {
    let source = "module m
        fn reset(mut n: u64) -> bool ensures |r| { n == 0, r == (old(n) > 0) } {
            let yes = n > 0; n = 0; yes
        }
        fn f() ensures { true } {
            let mut n = 2;
            let mut i = 2;
            while reset(mut n) invariant { i == n } decreases { n } { i -= 1; n = i; }
        }
        fn main() { f() }";
    engines::runs(source, &[&["run"]], "()");
}

#[test]
fn the_interpreter_checks_a_wide_measure_and_still_detects_u64_underflow() {
    let source = "module m
        fn main() -> u64 {
            let big: u64 = 18446744073709551615;
            let mut n: u64 = 3;
            while n > 0 decreases { big * big * n } { n -= 1; }
            n
        }";
    engines::runs(source, &[&["run"]], "0");

    let source = "module m
        @memo fn rem(x: u64) -> u64 { 0 - x + 2 }
        fn f() -> u64 ensures |r| { r == 2 } {
            let mut i = 0;
            while i < 2 invariant { i <= 2 } decreases { rem(i) } { i = i + 1; }
            i
        }
        fn main() -> u64 { f(); rem(1) }";
    let (out, err) = cli(source, &["run"], 1);
    assert!(
        format!("{out}{err}").contains("u64_underflow"),
        "{out}{err}"
    );
}

#[test]
fn multiplying_wide_loop_measures_costs_extra_steps() {
    use axiom::runtime::{Interpreter, RuntimeFault, Value};

    let source = "module m
        fn f(mut x: u64) {
            while x > 0 decreases { (x * x) * (x * x) } { x = 0; }
        }";
    let module = axiom::parser::parse_module(source).unwrap();
    let mut small = Interpreter::new(&module, 0);
    small.call_fn("f", &mut [Value::U64(1)]).unwrap();

    let mut wide = Interpreter::new(&module, 0);
    wide.world.max_steps = small.world.steps;
    assert!(matches!(
        wide.call_fn("f", &mut [Value::U64(u64::MAX)]),
        Err(RuntimeFault::StepLimitExceeded)
    ));
}

/// The proof does not follow `Str.trim(s)`, so only the run can check these conditions.
#[test]
fn the_interpreter_checks_the_conditions_of_a_loop() {
    let count = |start: u64, condition: &str| {
        format!(
            "module m
             fn count(s: str, n: u64) -> u64 {{
                 let mut i: u64 = {start}; while i < n {condition} {{ i += 1; }} i
             }}
             fn main() -> u64 {{ count(\"abc\", 5) }}"
        )
    };
    let walk = |list: &str| {
        format!(
            "module m
             fn walk(w: Vec<i64>, s: str) -> u64 {{
                 let mut i: u64 = 0;
                 while i < w.len() decreases {{ w[i + Str.len(Str.trim(s))] }} {{ i += 1; }} i
             }}
             fn main() -> u64 {{ walk({list}, \" \") }}"
        )
    };
    for (source, fault) in [
        // Before a loop without a round, in a later round, and only at the end.
        (
            count(9, "invariant { i <= Str.len(Str.trim(s)) }"),
            "invariant violated: (i <= Str.len(Str.trim(s)))",
        ),
        (
            count(0, "invariant { i <= Str.len(Str.trim(s)) }"),
            "invariant violated: (i <= Str.len(Str.trim(s)))",
        ),
        (
            count(0, "invariant { i <= Str.len(Str.trim(s)) + 1 }"),
            "invariant violated: (i <= (Str.len(Str.trim(s)) + 1))",
        ),
        (
            count(0, "decreases { Str.len(Str.trim(s)) }"),
            "decreases violated: Str.len(Str.trim(s))",
        ),
        (walk("[1, 0, -1]"), "decreases violated: w["),
    ] {
        let (out, err) = cli(&source, &["run"], 1);
        assert!(
            format!("{out}{err}").contains(fault),
            "{source}\n{out}{err}"
        );
    }
    for (source, value) in [
        (count(0, "invariant { i <= Str.len(Str.trim(s)) + 2 }"), "5"),
        (walk("[2, 1, 0]"), "3"),
    ] {
        engines::runs(&source, &[&["run"]], value);
    }
}

/// The loop goes on with the vector that it started with.
#[test]
fn the_body_can_give_the_variable_another_vector() {
    for (body, value) in [
        ("for e in v { v = mk(7); s = s * 10 + e; }", "123"),
        ("for e in v { v = [9]; s = s * 10 + e; }", "123"),
        (
            "for e in v { s = s * 10 + e; if e == 1 { v = mk(7); } else { v.push(3); } }
             s = s * 10 + v.len();",
            "1235",
        ),
        (
            "for i in 0..2 { for e in v { v = mk(e + i); s = s * 10 + e; } }",
            "123345",
        ),
        (
            "for a in v { for b in v { v = mk(b + 1); s = s * 10 + b; } s = s * 10 + a; }",
            "123145627893",
        ),
        (
            "let mut t = [\"a\", \"bc\"]; for e in t { t = [\"def\"]; s = s * 10 + Str.len(e); }",
            "12",
        ),
        // Another variable with the same name.
        (
            "for e in v { let v = mk(7); s = s * 10 + e + v[0]; }",
            "900",
        ),
    ] {
        runs(
            &format!(
                "fn mk(n: u64) -> Vec<u64> {{ [n, n + 1, n + 2] }}
                 fn main() -> u64 {{ let mut v = mk(1); let mut s = 0; {body} s }}"
            ),
            value,
        );
    }
}

/// The loop goes on with the elements that the vector had at the start.
#[test]
fn the_body_can_change_the_vector_in_place() {
    for (body, value) in [
        ("for e in v { v[2] = 9; s = s * 10 + e; }", "123"),
        ("for e in v { let w = v.clone(); v.set(1, 8); s = s * 10 + e; }", "123"),
        ("for e in v { v.pop(); s = s * 10 + e; }", "123"),
        ("for e in v { v.clear(); v.push(7); s = s * 10 + e; } s = s * 10 + v.len();", "1231"),
        ("for e in v { v.push(e); s = s * 10 + e; } s = s * 10 + v.len();", "1236"),
        ("for e in v { empty(mut v); s = s * 10 + e; }", "123"),
        ("let g = |x| v.pop() + x; for e in v { s = s * 10 + e; g(1); } s = s * 10 + v.len();", "1230"),
        ("for a in v { for b in v { v[2] = b; s = s * 10 + b; } }", "123123123"),
        ("for e in v { v = mk(5); v.clear(); s = s * 10 + e; }", "123"),
        ("let mut h = new H { v: mk(4) }; for e in h.v { h.v.clear(); h.v.push(9); s = s * 10 + e; }", "456"),
        (
            "let mut t = [f\"a{1}\", \"bcd\"]; for e in t { t.clear(); t.push(\"zzzzz\"); s = s * 10 + Str.len(e); }",
            "23",
        ),
        (
            "let mut t = [1.5, 2.5]; let mut f = 0.0; for e in t { t.clear(); f = f + e; } if f == 4.0 { s = 7; }",
            "7",
        ),
        (
            "let before = Mem.live_allocs();
             for i in 0..9 { let mut w = mk(i); for e in w { w.pop(); if e == 3 { break; } s += e; } }
             s = s * 10 + Mem.live_allocs() - before;",
            "1130",
        ),
    ] {
        runs(
            &format!(
                "struct H {{ v: Vec<u64> }}
                 fn mk(n: u64) -> Vec<u64> {{ [n, n + 1, n + 2] }}
                 fn empty(mut v: Vec<u64>) -> u64 {{ v.clear(); 0 }}
                 fn main() -> u64 uses {{ Mem }} {{ let mut v = mk(1); let mut s = 0; {body} s }}"
            ),
            value,
        );
    }
}

/// `main` returns 42, or the number and the value of the first case that is wrong.
fn enumerates(cases: &[(&str, u64)]) -> String {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (body, _))| {
            format!("fn case_{nth}() -> u64 uses {{ Mem }} {{ let mut v = mk(1); let mut s = 0; {body} s }}\n")
        })
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, value))| {
            format!("let got_{nth} = case_{nth}(); if got_{nth} != {value} {{ return {nth}000000000 + got_{nth}; }}\n")
        })
        .collect();
    format!(
        "module m
         struct P {{ a: u64, b: str }}
         struct H {{ v: Vec<u64> }}
         fn mk(n: u64) -> Vec<u64> {{ [n, n + 1, n + 2] }}
         fn empty(mut v: Vec<u64>) -> u64 {{ v.clear(); 0 }}
         {bodies}fn main() -> u64 uses {{ Mem }} {{ {checks} 42 }}"
    )
}

/// `for (i, x) in v.enumerate()` is `for x in v` with a counter.
#[test]
fn enumerate_goes_over_the_elements_that_the_vector_had_at_the_start() {
    let all = [
        (
            "for (i, x) in v.enumerate() { v.clear(); s = s * 100 + i * 10 + x; }",
            11223,
        ),
        (
            "for (i, x) in v.enumerate() { let e = v.pop(); s = s * 100 + i * 10 + x + e; }",
            41424,
        ),
        (
            "for (i, x) in v.enumerate() { v.push(x); s = s * 100 + i * 10 + x; } s = s * 10 + v.len();",
            112236,
        ),
        (
            "for (i, x) in v.enumerate() { v = [9]; s = s * 100 + i * 10 + x; } s = s * 10 + v.len();",
            112231,
        ),
        (
            "for (i, x) in v.enumerate() { v[2] = 9; s = s * 100 + i * 10 + x; }",
            11223,
        ),
        (
            "for (i, x) in v.enumerate() { empty(mut v); s = s * 100 + i * 10 + x; }",
            11223,
        ),
        // An exit does not skip the step of the counter.
        (
            "for (i, x) in v.enumerate() { v.clear(); if i == 1 { continue; } s = s * 100 + i * 10 + x; }",
            123,
        ),
        (
            "for (i, x) in v.enumerate() { v = [9]; if i == 2 { break; } s = s * 100 + i * 10 + x; }",
            112,
        ),
        // The inner loop starts with the vector that the outer body has changed.
        (
            "for (i, a) in v.enumerate() {
                 for (j, b) in v.enumerate() { v.clear(); s = s * 10 + j + b; }
                 s = s * 10 + i + a;
             }",
            135135,
        ),
        (
            "for (i, a) in v.enumerate() { for (j, b) in v.enumerate() { v[2] = i; s = s * 10 + j * b; } s = s + a; }",
            27022025,
        ),
        (
            "for (i, _) in v.enumerate() { v.clear(); s = s * 10 + i + 1; }",
            123,
        ),
        (
            "for (_, x) in v.enumerate() { v.clear(); s = s * 10 + x; }",
            123,
        ),
        ("for (_, _) in v.enumerate() { v.clear(); s = s + 1; }", 3),
        (
            "let mut h = new H { v: mk(5) }; for (i, x) in h.v.enumerate() { h.v.clear(); s = s * 100 + i * 10 + x; }",
            51627,
        ),
        (
            "for (i, x) in mk(5).enumerate() { v.clear(); s = s * 100 + i * 10 + x; }",
            51627,
        ),
        (
            "for (i, x) in [4, 5].enumerate() { s = s * 100 + i * 10 + x; }",
            415,
        ),
        (
            "for (i, x) in v.map(|x| x * 2).enumerate() { v.clear(); s = s * 100 + i * 10 + x; }",
            21426,
        ),
        (
            "let mut t = [new P { a: 3, b: \"xy\" }, new P { a: 4, b: \"z\" }];
             for (i, p) in t.enumerate() { t.push(p); s = s * 100 + i * 10 + p.a + Str.len(p.b); }",
            515,
        ),
        (
            "let mut t = [1.5, 2.5]; for (i, x) in t.enumerate() { t.clear(); if x > 2.0 { s = s + i + 7; } }",
            8,
        ),
    ];
    engines::agree(&enumerates(&all), 42);
    // Wasm has no `Vec<str>` and no `Mem.live_allocs`.
    let native = [
        (
            "let mut t = [f\"a{1}\", \"bcd\"];
             for (i, x) in t.enumerate() { t.clear(); t.push(\"zzzzz\"); s = s * 100 + i * 10 + Str.len(x); }",
            213,
        ),
        (
            "let before = Mem.live_allocs();
             for n in 0..9 { let mut w = mk(n); for (i, x) in w.enumerate() { w.pop(); if x == 3 { break; } s += i; } }
             s = s * 10 + Mem.live_allocs() - before;",
            190,
        ),
    ];
    engines::runs(&enumerates(&native), engines::ALL, "42");
}

#[test]
fn a_signed_range_does_not_give_a_u64() {
    let range = |start: &str| {
        format!(
            "module m\nfn main() -> u64 {{ let mut s: u64 = 0; for i in {start}..3 {{ s = i; }} s }}"
        )
    };
    engines::refused(&range("-1"), "TYPE_MISMATCH");
    cli(&range("1"), &["check"], 0);
}

/// A call can be made once before the loop, unless a round changes what the function reads.
#[test]
fn a_call_in_a_loop_sees_what_the_loop_changes() {
    for (body, value) in [
        ("p.v.push(i); s = s * 10 + size(p.v);", "234"),
        ("grow(mut p.v, i); s = s * 10 + size(p.v);", "234"),
        (
            "let w = [p.v.pop(), 1]; s = s * 10 + size(p.v) + w.len() - 2; p.v.push(i); p.v.push(i);",
            "12",
        ),
        // A channel changes without `mut`.
        ("let x = pull(c); s = s * 10 + pending(c);", "210"),
        ("v.push(i); s = s * 10 + size(v);", "234"),
        // A copy changes alone.
        (
            "let mut u = v.clone(); u.push(i); s = s * 10 + size(v);",
            "111",
        ),
    ] {
        runs(
            &format!(
                "struct P {{ v: Vec<u64> }}
                 fn size(v: Vec<u64>) -> u64 {{ v.len() }}
                 fn grow(mut v: Vec<u64>, x: u64) -> unit {{ v.push(x); }}
                 fn pull(c: Channel<u64>) -> u64 uses {{ Task }} {{ c.recv() }}
                 fn pending(c: Channel<u64>) -> u64 uses {{ Task }} {{ c.len() }}
                 fn main() -> u64 uses {{ Task }} {{
                     let mut p = new P {{ v: [7] }};
                     let mut v = [7];
                     let c: Channel<u64> = Channel.new(); for i in 0..3 {{ c.send(i); }}
                     let mut s: u64 = 0;
                     for i in 0..3 {{ {body} }}
                     s
                 }}"
            ),
            value,
        );
    }
}

/// `at(v, k)` is out of bounds.
#[test]
fn a_call_that_a_loop_does_not_reach_is_not_made() {
    for (body, value) in [
        (
            "let ok = k < v.len() && at(v, k) > 0; if ok { s = 100; } s = s + i;",
            "8",
        ),
        (
            "let a = if i == v[0] { return 55; } else { i }; s = s + a + at(v, k);",
            "55",
        ),
    ] {
        runs(
            &format!(
                "fn at(v: Vec<u64>, k: u64) -> u64 {{ v[k] }}
                 fn f(v: Vec<u64>, k: u64) -> u64 {{
                     let mut s: u64 = 5; for i in 0..v.len() {{ {body} }} s
                 }}
                 fn main() -> u64 {{ f([0, 3, 9], 7) }}"
            ),
            value,
        );
    }
}

/// `p` can only have the register of the next `p` when nothing reads it any more.
#[test]
fn a_loop_variable_can_be_read_after_its_next_value_is_made() {
    for (body, value) in [
        // The inner loop starts at the old value.
        (
            "while p < b { let mut q = p; p = p + 1; while q < 5 { s = s + q; q = q + 1; } } s",
            "26",
        ),
        (
            "while p < b {
                 let i = p; p = p + 1; let mut q = 0; let mut r = i;
                 while q < 3 { r = r + q; q = q + 1; }
                 s = s * 10 + r;
             } s",
            "456",
        ),
        (
            "while p < b { let i = p; p = p + 1; if i == 3 { return i; } } 9",
            "3",
        ),
        (
            "while p < b { s = s + o * 10; o = p; p = p + 1; } s * 100 + o",
            "3003",
        ),
        (
            "while p < b { let i = o; o = p; p = i + 2; s = s + 1; } s * 100 + o",
            "303",
        ),
        // The next value lives on after the loop.
        (
            "while p < b { p = p + 1; if p == 3 { let z = b * 5; let w = z * b + 7; return p * w + z; } } 9",
            "281",
        ),
    ] {
        runs(
            &format!(
                "fn f(a: u64, b: u64) -> u64 {{ let mut p = a; let mut o = 0; let mut s = 0; {body} }}
                 fn main() -> u64 {{ f(1, 4) }}"
            ),
            value,
        );
    }
    runs(
        "fn f(a: f64, b: f64) -> f64 {
             let mut p = a; let mut s = 0.0;
             while p < b { let mut q = p; p = p + 1.0; while q < 5.0 { s = s + q; q = q + 1.0; } }
             s
         }
         fn main() -> u64 { if f(1.0, 4.0) == 26.0 { 1 } else { 0 } }",
        "1",
    );
}

/// The JIT keeps some of the variables on the stack, and a call leaves it fewer registers.
#[test]
fn a_loop_can_change_more_variables_than_there_are_registers() {
    for count in [9, 12, 18] {
        for calls in [false, true] {
            let each = |code: &dyn Fn(usize) -> String| (0..count).map(code).collect::<String>();
            let make = each(&|i| format!("let mut a{i} = n + {i}; "));
            let step = each(&|i| match i {
                0 => String::new(),
                _ => format!("a{i} = a{i} + a{} * 3; ", i - 1),
            });
            let call = if calls { "a0 = deep(2, a0); " } else { "" };
            let sum = each(&|i| format!(" + a{i}"));

            let mut a: Vec<u64> = (0..count as u64).map(|i| 5 + i).collect();
            for p in 0..5 {
                a[0] += (p + 1..=5).sum::<u64>();
                for i in 1..count {
                    a[i] += a[i - 1] * 3;
                }
                a[0] += if calls { 4 } else { 0 };
            }
            runs(
                &format!(
                    "fn deep(n: u64, k: u64) -> u64 {{ if n == 0 {{ k }} else {{ deep(n - 1, k + 1) + 1 }} }}
                     fn many(n: u64) -> u64 {{
                         {make} let mut p = 0;
                         while p < n {{
                             let mut q = p; p = p + 1;
                             while q < n {{ q = q + 1; a0 = a0 + q; }}
                             {step} {call}
                         }}
                         0{sum}
                     }}
                     fn main() -> u64 {{ many(5) }}"
                ),
                &a.iter().sum::<u64>().to_string(),
            );
        }
    }
}
