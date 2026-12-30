//! A program has one meaning: every engine returns the same value or stops at the same fault.
#[path = "support/engines.rs"]
mod engines;
mod support;

use engines::{agree, refused, runs, ALL};

/// The program ends with `fault` on every engine that compiles it.
fn stops(source: &str, fault: &str, native_exit: i32) {
    for args in ALL.iter().rev() {
        let jit = args.contains(&"--jit");
        if args[0] == "run" && !jit {
            continue;
        }
        let (out, err) = support::cli(source, args, if jit { 1 } else { native_exit });
        let text = if jit {
            err.split_once("JIT error:").map_or("", |(_, text)| text)
        } else {
            &format!("{out}{err}")
        };
        assert!(text.contains(fault), "{args:?}: {source}\n{out}{err}");
    }
}

#[test]
fn aggregates_compare_every_field() {
    for (source, value) in [
        // Nested structs. Only the last field of the inner one differs.
        (
            "struct Pair { x: u64, y: u64 }
             struct Item { id: u64, pair: Pair }
             fn item(y: u64) -> Item { Item { id: 1, pair: Pair { x: 2, y: y } } }
             fn main() -> u64 {
                 let a = item(3);
                 let b = item(3);
                 let c = item(4);
                 if a == b && !(a != b) && a != c && !(a == c) { 42 } else { 0 }
             }",
            42,
        ),
        (
            "enum Reply { Empty, Missing, Found { n: u64 } }
             fn found(n: u64) -> Reply { Reply.Found { n: n } }
             fn empty() -> Reply { Reply.Empty }
             fn missing() -> Reply { Reply.Missing }
             fn main() -> u64 {
                 let mut bits = 0;
                 if found(2) == found(2) { bits = bits + 1; }
                 if found(2) != found(3) { bits = bits + 2; }
                 if empty() == empty() { bits = bits + 4; }
                 if empty() != missing() { bits = bits + 8; }
                 if found(0) != empty() { bits = bits + 16; }
                 bits
             }",
            31,
        ),
        (
            "enum Light { Red, Green }
             fn light(n: u64) -> Light { if n == 0 { Light.Red } else { Light.Green } }
             fn main() -> u64 {
                 if light(0) == light(0) && light(0) != light(1) { 42 } else { 0 }
             }",
            42,
        ),
        (
            "fn main() -> u64 {
                 if (1, \"abc\") == (1, \"abc\") && (1, \"abc\") != (1, \"abd\") { 42 } else { 0 }
             }",
            42,
        ),
        (
            "struct Sample { n: u64, value: f64 }
             fn check(z: f64) -> u64 {
                 let a = Sample { n: 1, value: z / z };
                 let b = Sample { n: 1, value: z / z };
                 if a != b && !(a == b) { 42 } else { 0 }
             }
             fn main() -> u64 { check(0.0) }",
            42,
        ),
        // Each operand runs once, the left one first.
        (
            "struct Pair { x: u64, y: u64 }
             fn log(mut v: Vec<u64>, n: u64) -> Pair { v.push(n); Pair { x: 1, y: 2 } }
             fn main() -> u64 {
                 let mut v = Vec.new();
                 let same = log(mut v, 1) == log(mut v, 2);
                 if same && v.len() == 2 { v.get(0) * 10 + v.get(1) } else { 0 }
             }",
            12,
        ),
        (
            "struct Pair { x: u64, y: u64 }
             fn apply(f: fn(u64) -> bool) -> u64 { if f(2) { 1 } else { 0 } }
             fn main() -> u64 {
                 let a = Pair { x: 1, y: 2 };
                 apply(|y| Pair { x: 1, y: y } == a) * 10
                     + apply(|y| Pair { x: 1, y: y + 1 } == a)
             }",
            10,
        ),
        (
            "struct Pair { x: u64, y: u64 }
             fn pick(k: u64, a: Pair, b: Pair) -> u64 {
                 match k { 1 if a == b => 10, 1 if a != b => 20, _ => 0 }
             }
             fn main() -> u64 {
                 let a = Pair { x: 1, y: 2 };
                 let b = Pair { x: 1, y: 3 };
                 pick(1, a, a) + pick(1, a, b)
             }",
            30,
        ),
        (
            "struct Pair { x: u64, y: u64 }
             fn main() -> u64 {
                 let a = Pair { x: 1, y: 2 };
                 let b = Pair { x: 1, y: 3 };
                 assert(a == a);
                 assert(a != b);
                 42
             }",
            42,
        ),
    ] {
        agree(&format!("module equality\n{source}"), value);
    }
}

#[test]
fn a_field_of_a_struct_parameter_reaches_a_helper() {
    let text = "fn at(s: str, i: u64) -> u64 { Str.byte_at(s, i) }";
    let list = "fn at(v: Vec<u64>, i: u64) -> u64 { v.get(i) }
                fn list() -> Vec<u64> { let mut v = Vec.new(); v.push(97); v.push(98); v }";
    for (helper, value) in [(text, "\"abc\""), (list, "list()")] {
        for (fields, init, more) in [
            ("n: u64", "n: 1", ""),
            ("n: u64, more: u64", "n: 1, more: 0", " + index.more"),
        ] {
            // An argument that is a variable is passed by another path than a literal.
            agree(
                &format!(
                    "module fields
                     struct Index {{ {fields} }}
                     {helper}
                     fn lookup(index: Index) -> u64 {{ at({value}, index.n){more} }}
                     fn main() -> u64 {{ let index = Index {{ {init} }}; lookup(index) }}"
                ),
                98,
            );
        }
    }
}

#[test]
fn a_proven_function_keeps_its_runtime_checks() {
    let from_vector = "
        fn proven(v: Vec<u64>) -> u64 requires { v.len() > 0 } ensures |r| { r == r } {
            let cell = Cell { n: v.get(0) };
            cell.CALL
        }
        fn main() -> u64 { proven(one(BAD)) }";
    let from_method = "
        fn proven(n: u64) -> u64 ensures |r| { r == r } {
            let cell = Cell { n: n };
            cell.CALL
        }
        fn main() -> u64 { proven(BAD) }";
    let from_value = "
        fn proven(n: u64) -> u64 ensures |r| { r == r } {
            let cell = Cell { n: n };
            cell.CALL
        }
        fn apply(f: fn(u64) -> u64, n: u64) -> u64 { f(n) }
        fn main() -> u64 { apply(proven, BAD) }";
    // The caller breaks the precondition that proves this index.
    let broken_precondition = "
        fn proven(v: Vec<u64>, i: u64) -> u64
            requires { i < v.len() } ensures |r| { r == r } { v.get(i) }
        fn apply(f: fn(Vec<u64>, u64) -> u64, i: u64) -> u64 { f(one(1), i) }
        fn main() -> u64 { apply(proven, BAD) }";
    let next = ("next()", "18446744073709551615", "arithmetic overflow", 101);
    let share = ("share()", "0", "division by zero", 101);
    let pick = ("pick(one(1))", "5000000", "out of bounds", 102);

    for (program, faults) in [
        (from_vector, &[next, share, pick][..]),
        (from_method, &[next, share, pick]),
        (from_value, &[next, share]),
        (broken_precondition, &[pick]),
    ] {
        for (call, bad, fault, exit) in faults {
            let source = format!(
                "module proofs
                 struct Cell {{ n: u64 }}
                 impl Cell {{
                     fn next(self) -> u64 {{ self.n + 1 }}
                     fn share(self) -> u64 {{ 42 / self.n }}
                     fn pick(self, v: Vec<u64>) -> u64 {{ v.get(self.n) }}
                 }}
                 fn one(n: u64) -> Vec<u64> {{ let mut v = Vec.new(); v.push(n); v }}
                 {}",
                program.replace("CALL", call).replace("BAD", bad)
            );
            let (report, _) = support::cli(&source, &["check"], 0);
            assert!(
                report
                    .lines()
                    .any(|l| l.contains("✓ Proven") && l.contains(" proven#")),
                "{source}\n{report}"
            );
            stops(&source, fault, *exit);
        }
    }
}

#[test]
fn concurrent_writes_to_out_stay_whole() {
    let source = r#"module out
        fn main() -> u64 uses { Out, Task } {
            Out.reset();
            for _t in 0..4 { spawn { for _i in 0..5000 { Out.str("abcdefgh"); } } }
            par_for i in 0..20000 { Out.str("ABCDEFGH"); }
            Task.join_all();
            let s = Out.snapshot();
            if Out.len() != 320000 || s.len() != 320000 { return 1; }
            let mut low = 0;
            let mut high = 0;
            for i in 0..40000 {
                if Str.eq_slice(s, i * 8, 8, "abcdefgh") { low = low + 1; }
                if Str.eq_slice(s, i * 8, 8, "ABCDEFGH") { high = high + 1; }
            }
            if low == 20000 && high == 20000 { 42 } else { 2 }
        }"#;
    // The JIT has no `Out`, and this many turns exhaust the fuel of the interpreter.
    for args in ALL.iter().filter(|args| args[0] == "build") {
        runs(source, &[args], "42");
    }
}

#[test]
fn par_for_covers_a_range_that_ends_at_the_largest_integer() {
    let source = "module near
        fn main() -> u64 {
            let mut n = 0;
            par_for i in 18446744073709549614..18446744073709551615 reduce(+: n) { n = n + 1; }
            n
        }";
    runs(source, ALL, "2001");
    stops(
        "module wide
         fn main() -> u64 {
             let v = [1, 2, 3];
             let mut n = 0;
             par_for i in 0..18446744073709551615 reduce(+: n) { n = n + v[i]; }
             n
         }",
        "out of bounds",
        102,
    );
}

#[test]
fn numbers_and_booleans_have_one_text() {
    let source = r#"module text
        fn main() -> f64 uses { Console } {
            let zero = 0.0;
            Console.print("f64", 0.0015, 0.00001, 1.0 / 3.0, 1234567.0);
            Console.print("bool", 1 == 1, 1 == 2);
            Console.print("str", f"{1000000.0}", f"{1234567.891}", f"{16777217.0}" != f"{16777218.0}");
            Console.print("literal", 1.0 / 0.0, 0.0 / 0.0);
            Console.print("value", 1.0 / zero, 0.0 - 1.0 / zero, zero / zero);
            0.001
        }"#;
    let text = "f64 0.0015 0.00001 0.3333333333333333 1234567
bool true false
str 1000000 1234567.891 true
literal inf NaN
value inf -inf NaN
";
    for args in ALL {
        let (out, _) = support::cli(source, args, 0);
        assert!(out.contains(text), "{args:?}: {out}");
        assert!(out.trim_end().ends_with(" 0.001"), "{args:?}: {out}");
    }
    runs("module nan fn main() -> f64 { 0.0 / 0.0 }", ALL, "NaN");
}

#[test]
fn a_failed_assertion_in_a_task_ends_the_program() {
    let start = std::time::Instant::now();
    stops(
        "module task
         fn main() -> u64 uses { Task } { spawn { assert(false); } Task.join_all(); 0 }",
        "assertion failed",
        102,
    );
    assert!(start.elapsed().as_secs() < 15, "{:?}", start.elapsed());
}

#[test]
fn equality_is_by_value_and_ignores_names() {
    for (source, value) in [
        // Source code can use the names that the compiler once gave its functions.
        (
            r#"struct P { x: u64, y: u64 }

fn main() -> u64 { let a = P { x: 3, y: 4 }; let b = P { x: 3, y: 5 }; let __ax_eq_P = |x,y| true;  if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64 }
fn __ax_eq_P(a: P,b: P) -> bool { false }
fn main() -> u64 { let a = P { x: 4 }; if a == a && __ax_eq_P(a,a) { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64 }
fn __ax_eq_P() -> u64 { 33 }
fn main() -> u64 { let a = P { x: 4 }; if a == a { __ax_eq_P() } else { 22 } }"#,
            33,
        ),
        (
            r#"struct P { x: f64 }
fn main() -> u64 { let a = P { x: 1.0 }; let b = P { x: 1.0000000001 }; if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: f64 }
fn main() -> u64 { let a = P { x: -0.0 }; let b = P { x: 0.0 }; if a == b { 11 } else { 22 } }"#,
            11,
        ),
        (
            r#"struct P { x: f64 }
fn main() -> u64 { let a = P { x: 0.0 / 0.0 }; if a == a { 11 } else { 22 } }"#,
            22,
        ),
        // Containers compare by identity.
        (
            r#"struct H { v: Vec }
fn main() -> u64 { let a = H { v: [1] }; let b = H { v: [1] }; if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct H { v: Vec }
fn main() -> u64 { let a = H { v: [1] }; if a == a { 11 } else { 22 } }"#,
            11,
        ),
        (
            r#"struct P { x: u64, y: u64 }
fn inc(mut a: P) -> P { a.y = a.y + 1; P { x: 3, y: a.y } }
fn main() -> u64 { let mut a = P { x: 3, y: 4 }; if a == inc(mut a) { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"enum E { A { x: u64 }, B }
fn main() -> u64 { let a = E.A { x: 3 }; let b = E.A { x: 4 }; if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64, y: u64 }
fn compare(f: fn(P, P) -> bool, a: P, b: P) -> bool { f(a,b) }
fn main() -> u64 { let a = P { x: 3, y: 4 }; let b = P { x: 3, y: 5 };  if compare(|x, y| x == y, a, b) { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64, y: u64 }
fn main() -> u64 {
    let eq = comptime(P { x: 3, y: 4 } == P { x: 3, y: 5 });
    if eq { 11 } else { 22 }
}"#,
            22,
        ),
        // A parameter can have the name of another function.
        (
            r#"fn inc(x: u64) -> u64 { x + 1 }
fn dec(x: u64) -> u64 { x - 1 }
fn app(inc: fn(u64) -> u64, x: u64) -> u64 { inc(x) }
fn main() -> u64 { app(dec, 10) * 100 + app(inc, 10) }"#,
            911,
        ),
        (
            "fn main() -> u64 {
                let a: i32 = 7; let b: i64 = 7; let c: u8 = 7; let d: u64 = 7;
                if a == b && c == d && a == d { 42 } else { 0 }
            }",
            42,
        ),
        (
            "enum E { A { x: u64 }, B }
            fn same(a: E, b: E) -> bool { a == b }
            fn main() -> u64 { if same(E.A { x: 3 }, E.B) { 11 } else { 22 } }",
            22,
        ),
        // A number on the left side keeps the value from before the call.
        (
            "fn bump(mut a: u64) -> u64 { a = a + 1; 4 }
            fn main() -> u64 { let mut a = 4; if a == bump(mut a) { a } else { 99 } }",
            5,
        ),
    ] {
        agree(&format!("module equality\n{source}"), value);
    }
    // Wasm has no tables.
    runs(
        r#"module m
table Log { v: u64 }
struct P { x: u64, y: u64 }
struct G { tag: u64 }
impl Drop for G {
    fn drop(self) uses { Log } {
        Log.insert(self.tag);
    }
}
fn make_g<Tag>(t: Tag, n: u64) -> G { G { tag: n } }
fn main() -> u64 uses { Log } {
    let p1 = P { x: 1, y: 2 };
    let p2 = P { x: 1, y: 3 };
    let eq = make_g(p1 == p2, 1) == make_g(p1 == p2, 2);
    let n = Log.len();
    if !eq { n * 100 } else { 999 }
}"#,
        ALL,
        "200",
    );
}

#[test]
fn assert_eq_compares_like_an_assertion() {
    let source = "module equality
        struct Pair { x: u64, y: u64 }
        fn main() -> u64 { assert_eq(Pair { x: 1, y: 2 }, Pair { x: 1, y: 3 }); 42 }";
    stops(source, "assertion failed", 102);
    let (_, err) = support::cli(source, &["run"], 2);
    assert!(err.contains("assert_eq failed"), "{err}");
}

#[test]
fn a_generic_result_and_a_closure_can_be_compared() {
    for (body, value) in [
        (
            "let v = all(2.5); if v[1] == 2.5 && v[1] != 2.0 { 1 } else { 0 }",
            1,
        ),
        ("if all(2.5).get(1) == 2.5 { 1 } else { 0 }", 1),
        (
            "let v: Vec<f64> = all(2.5); if v[1] == 2.5 { 1 } else { 0 }",
            1,
        ),
        ("let v = all(\"ab\"); if v[1] == \"ab\" { 1 } else { 0 }", 1),
        (
            "let n: i64 = -7; let v = all(n); if v[1] == n { 1 } else { 0 }",
            1,
        ),
        // The closure changes only its own copy of `a`.
        (
            "let mut a = [1, 2];
             if a != ap(|x| if x > 0 { a = [x]; x } else { 0 }) { a[0] } else { 9 }",
            1,
        ),
    ] {
        agree(
            &format!(
                "module m
                 fn all<T>(x: T) -> Vec<T> {{ let mut v = Vec<T>.new(); v.push(x); v.push(x); v }}
                 fn ap(f: fn(u64) -> u64) -> Vec {{ [f(5), 2] }}
                 fn main() -> u64 {{ {body} }}"
            ),
            value,
        );
    }
}

/// A `u64` that meets an `i64` is an `i64`, whether the compiler knows the numbers or not.
#[test]
fn numbers_of_mixed_sign_have_one_meaning() {
    let known = "let c: i64 = -1; let d: u64 = 18446744073709551615; CODE";
    let argument = "f(-1, 18446744073709551615)";
    let unknown = "let a = signed(); let b = words(); f(a.get(3), b.get(3))";
    for (code, value) in [
        ("if c == d { 1 } else { 0 }", 1),
        ("if d != c { 1 } else { 0 }", 0),
        ("if d == -1 { 1 } else { 0 }", 1),
        ("if c < d { 1 } else { 0 }", 0),
        ("if c <= d { 1 } else { 0 }", 1),
        ("let t: u64 = 3; if c < t && t > c { 1 } else { 0 }", 1),
        (
            "let t: u64 = 3; let s = c + t; if s == 2 { 1 } else { 0 }",
            1,
        ),
        ("let s = c + d; if s == -2 { 1 } else { 0 }", 1),
        ("match (c, d) { (x, y) if x == y => 1, _ => 0 }", 1),
        ("match c == d { true => 1, _ => 0 }", 1),
    ] {
        for main in [known, argument, unknown] {
            agree(
                &format!(
                    "module m
                     fn signed() -> Vec<i64> {{
                         let mut v = Vec<i64>.new(); for i in 0..5 {{ v.push(-1); }} v
                     }}
                     fn words() -> Vec {{
                         let mut v = Vec.new(); for i in 0..5 {{ v.push(18446744073709551615); }} v
                     }}
                     fn f(c: i64, d: u64) -> u64 {{ {code} }}
                     fn main() -> u64 {{ {} }}",
                    main.replace("CODE", code)
                ),
                value,
            );
        }
    }
}

#[test]
fn comparisons_without_one_meaning_are_refused() {
    for (source, code) in [
        (
            r#"struct P { x: u64, y: u64 }
struct Q { x: u64, y: u64 }
fn main() -> u64 { let a = P { x: 3, y: 4 }; let b = Q { x: 3, y: 4 }; if a == b { 11 } else { 22 } }"#,
            "TYPE_MISMATCH",
        ),
        (
            "table Log { v: u64 }
             fn same(k: Key<Log>, x: f64) -> bool { k == x }
             fn main() -> u64 { 0 }",
            "TYPE_MISMATCH",
        ),
        (
            "table Log { v: u64 }
             fn main() -> u64 uses { Log } { if 1.5 != Log.insert(4) { 1 } else { 0 } }",
            "TYPE_MISMATCH",
        ),
        (
            "fn main() -> u64 { assert_eq(1, true); 42 }",
            "TYPE_MISMATCH",
        ),
        (
            "fn main() -> u64 { assert_eq(\"1\", 1); 42 }",
            "TYPE_MISMATCH",
        ),
        (
            r#"struct G { tag: u64 }
impl Drop for G {
    fn drop(self) {}
}
struct P { g: G, y: u64 }
fn inc(mut a: P) -> P {
    a.y = a.y + 1;
    P { g: G { tag: 1 }, y: a.y }
}
fn main() -> u64 {
    let mut a = P { g: G { tag: 1 }, y: 4 };
    if a == inc(mut a) { 11 } else { 22 }
}"#,
            "MVS_ALIASING_VIOLATION",
        ),
        (
            r#"struct P { v: Vec, y: u64 }
fn inc(mut a: P) -> P {
    a.y = a.y + 1;
    let mut v = Vec.new();
    v.push(1);
    P { v: v, y: a.y }
}
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1);
    let mut a = P { v: v, y: 4 };
    if a == inc(mut a) { 11 } else { 22 }
}"#,
            "MVS_ALIASING_VIOLATION",
        ),
    ] {
        refused(&format!("module equality\n{source}"), code);
    }
}

#[test]
fn an_exit_ends_the_program_with_its_status() {
    let source = "module exits
        fn main() -> u64 uses { Io, Console } {
            Console.print(\"before\"); Io.exit(7); Console.print(\"after\"); 0
        }";
    // The interpreter reports a fault instead.
    for args in &ALL[1..] {
        let (out, err) = support::cli(source, args, 7);
        assert!(out.trim_end().ends_with("before"), "{args:?}: {out}{err}");
    }
}
