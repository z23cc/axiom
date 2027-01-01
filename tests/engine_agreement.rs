//! A program has one meaning: every engine returns the same value or stops at the same fault.
use crate::engines;
use crate::support;

use engines::{ALL, ENGINES, agree, no_check, refused, runs, traps, wasm};

/// The program ends with `fault` on every engine that compiles it.
fn stops(source: &str, fault: &str, native_exit: i32) {
    traps(source);
    stops_native(source, fault, native_exit);
}

/// `stops` for a program that Wasm refuses.
fn stops_native(source: &str, fault: &str, native_exit: i32) {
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
fn a_run_keeps_what_it_printed_before_a_fault() {
    let source = "module m
        fn main() -> u64 uses { Console } { Console.print(\"before\"); let v = [1]; v[3] }";
    for args in ENGINES {
        let (out, err) = support::cli(source, args, 1);
        assert_eq!(out, "before\n", "{args:?}: {err}");
        assert!(err.contains("Vec index 3 out of bounds"), "{args:?}: {err}");
    }
}

#[test]
fn io_exit_ends_a_run_with_its_status() {
    for status in [0, 7] {
        let source = format!(
            "module m
             fn main() -> u64 uses {{ Io, Console }} {{
                 Console.print(\"before\"); Io.exit({status}); Console.print(\"after\"); 5
             }}"
        );
        for args in ENGINES {
            let (out, err) = support::cli(&source, args, status);
            assert_eq!(out, "before\n", "{args:?}: {err}");
        }
    }
}

#[test]
fn a_run_that_uses_up_its_steps_is_inconclusive() {
    let source = "module m
        fn main() -> u64 uses { Console } {
            Console.print(\"before\"); let mut i = 0; while i < 10000000 { i += 1; } i
        }";
    let (out, err) = support::cli(source, &["run"], 3);
    assert_eq!(out, "before\n", "{err}");
    assert!(err.contains("Inconclusive"), "{err}");

    let product = "module m
        fn main() -> u64 uses { Gpu } { if Gpu.matmul_f32(400) > 0.0 { 1 } else { 0 } }";
    let (_, err) = support::cli(product, &["run"], 3);
    assert!(err.contains("Inconclusive"), "{err}");
}

#[test]
fn aggregates_compare_every_field() {
    for (source, value) in [
        // Nested structs. Only the last field of the inner one differs.
        (
            "struct Pair { x: u64, y: u64 }
             struct Item { id: u64, pair: Pair }
             fn item(y: u64) -> Item { new Item { id: 1, pair: new Pair { x: 2, y: y } } }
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
             fn found(n: u64) -> Reply { new Reply.Found { n: n } }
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
                 let a = new Sample { n: 1, value: z / z };
                 let b = new Sample { n: 1, value: z / z };
                 if a != b && !(a == b) { 42 } else { 0 }
             }
             fn main() -> u64 { check(0.0) }",
            42,
        ),
        // Each operand runs once, the left one first.
        (
            "struct Pair { x: u64, y: u64 }
             fn log(mut v: Vec<u64>, n: u64) -> Pair { v.push(n); new Pair { x: 1, y: 2 } }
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
                 let a = new Pair { x: 1, y: 2 };
                 apply(|y| new Pair { x: 1, y: y } == a) * 10
                     + apply(|y| new Pair { x: 1, y: y + 1 } == a)
             }",
            10,
        ),
        (
            "struct Pair { x: u64, y: u64 }
             fn pick(k: u64, a: Pair, b: Pair) -> u64 {
                 match k { 1 if a == b => 10, 1 if a != b => 20, _ => 0 }
             }
             fn main() -> u64 {
                 let a = new Pair { x: 1, y: 2 };
                 let b = new Pair { x: 1, y: 3 };
                 pick(1, a, a) + pick(1, a, b)
             }",
            30,
        ),
        (
            "struct Pair { x: u64, y: u64 }
             fn main() -> u64 {
                 let a = new Pair { x: 1, y: 2 };
                 let b = new Pair { x: 1, y: 3 };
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
                     fn main() -> u64 {{ let index = new Index {{ {init} }}; lookup(index) }}"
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
            let cell = new Cell { n: v.get(0) };
            cell.CALL
        }
        fn main() -> u64 { proven(one(BAD)) }";
    let from_method = "
        fn proven(n: u64) -> u64 ensures |r| { r == r } {
            let cell = new Cell { n: n };
            cell.CALL
        }
        fn main() -> u64 { proven(BAD) }";
    let from_value = "
        fn proven(n: u64) -> u64 ensures |r| { r == r } {
            let cell = new Cell { n: n };
            cell.CALL
        }
        fn apply(f: fn(u64) -> u64, n: u64) -> u64 { f(n) }
        fn main() -> u64 { apply(proven, BAD) }";
    // The caller breaks the precondition that proves this index, so the call stops before it.
    let broken_precondition = "
        fn proven(v: Vec<u64>, i: u64) -> u64
            requires { i < v.len() } ensures |r| { r == r } { v.get(i) }
        fn apply(f: fn(Vec<u64>, u64) -> u64, i: u64) -> u64 { f(one(1), i) }
        fn main() -> u64 { apply(proven, BAD) }";
    // The refined parameter proves the precondition of `small`.
    let refined_caller = "
        type Digit = u64 where self < 10;
        fn small(n: u64) -> u64 requires { n < 10 } { n * 2 }
        fn proven(n: Digit) -> u64 ensures |r| { r == r } { small(n) }
        fn apply(f: fn(u64) -> u64, n: u64) -> u64 { f(n) }
        fn main() -> u64 { apply(proven, BAD) }";
    let next = ("next()", "18446744073709551615", "arithmetic overflow", 101);
    let share = ("share()", "0", "division by zero", 101);
    let pick = ("pick(one(1))", "5000000", "out of bounds", 102);
    let entry = ("", "5000000", "assertion failed", 102);

    for (program, faults) in [
        (from_vector, &[next, share, pick][..]),
        (from_method, &[next, share, pick]),
        (from_value, &[next, share]),
        (broken_precondition, &[entry]),
        (refined_caller, &[entry]),
    ] {
        for (call, bad, fault, exit) in faults {
            let source = format!(
                "module proofs
                 struct Cell {{ n: u64 }}
                 impl Cell {{
                     fn next(self) -> u64 {{
                         let mut i: u64 = 0; while i < self.n && i < 1 {{ i += 1; }}
                         self.n + 1
                     }}
                     fn share(self) -> u64 {{
                         let mut i: u64 = 0; while i < self.n && i < 1 {{ i += 1; }}
                         42 / self.n
                     }}
                     fn pick(self, v: Vec<u64>) -> u64 {{
                         let mut i: u64 = 0; while i < self.n && i < 1 {{ i += 1; }}
                         v.get(self.n)
                     }}
                 }}
                 fn one(n: u64) -> Vec<u64> {{ let mut v = Vec.new(); v.push(n); v }}
                 {}",
                program.replace("CALL", call).replace("BAD", bad)
            );
            // The method loops lack invariants. Check that Tier 1 defers them,
            // then exercise the same runtime faults without a blocking contract.
            if !call.is_empty() {
                let (report, _) = support::cli(&source, &["check"], 2);
                assert!(
                    report
                        .lines()
                        .any(|l| l.contains("Needs Tier 2 Sim") && l.contains(" proven#")),
                    "{source}\n{report}"
                );
                let runtime = source
                    .replace("requires { v.len() > 0 } ", "")
                    .replace("ensures |r| { r == r }", "");
                stops(&runtime, fault, *exit);
                continue;
            }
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
    // This many turns exhaust the fuel of the interpreter, which is the first engine.
    runs(source, &ALL[1..], "42");
}

/// The lines that the program prints, without what the command says around them.
fn printed(source: &str, args: &[&str]) -> String {
    let (out, _) = support::cli(source, args, 0);
    let from = out.find("---\n").map_or(0, |at| at + 4);
    let to = out.trim_end().rfind('\n').map_or(0, |at| at + 1);
    out[from..to].to_string()
}

#[test]
fn each_line_of_console_print_is_whole() {
    let source = r#"module lines
        fn main() -> u64 uses { Console, Task } {
            for t in 0..8 {
                spawn { for i in 0..400 { Console.print("task", t, "line", i, "end"); } }
            }
            Task.join_all();
            42
        }"#;
    let mut expected: Vec<String> = (0..8)
        .flat_map(|t| (0..400).map(move |i| format!("task {t} line {i} end")))
        .collect();
    expected.sort();
    for args in ALL {
        let out = printed(source, args);
        let mut lines: Vec<&str> = out.lines().collect();
        lines.sort();
        let other = lines.iter().find(|l| !expected.iter().any(|e| e == *l));
        assert!(
            lines == expected,
            "{args:?}: {} lines, {other:?}",
            lines.len()
        );
    }
}

#[test]
fn console_print_writes_the_same_bytes_on_every_engine() {
    // The runtime has room for 256 bytes of a line with its newline. A longer line moves.
    let source = r#"module bytes
        fn main() -> u64 uses { Console } {
            let negative: i64 = -9223372036854775807;
            Console.print("s", 18446744073709551615, negative, true, 1.5);
            let mut t = StrBuf.new();
            for _i in 0..253 { t.push_byte(120); }
            Console.print(t.as_str(), 1);
            t.push_byte(120);
            Console.print(t.as_str(), 1);
            t.push_byte(120);
            Console.print(t.as_str(), 1);
            for _i in 0..5000 { t.push_byte(120); }
            Console.print(false, t.as_str(), negative, 2.5);
            Console.print("short", 7);
            42
        }"#;
    let x = |n| "x".repeat(n);
    let expected = format!(
        "s 18446744073709551615 -9223372036854775807 true 1.5\n{} 1\n{} 1\n{} 1\n\
         false {} -9223372036854775807 2.5\nshort 7\n",
        x(253),
        x(254),
        x(255),
        x(5255),
    );
    for args in ALL {
        assert_eq!(printed(source, args), expected, "{args:?}");
    }
}

#[test]
fn par_for_covers_a_range_that_ends_at_the_largest_integer() {
    let source = "module near
        fn main() -> u64 uses { Task } {
            let mut n = 0;
            par_for i in 18446744073709549614..18446744073709551615 reduce(+: n) { n = n + 1; }
            n
        }";
    runs(source, ALL, "2001");
    stops_native(
        "module wide
         fn main() -> u64 uses { Task } {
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
    stops_native(
        "module task
         fn main() -> u64 uses { Task } { spawn { assert(false); } Task.join_all(); 0 }",
        "assertion failed",
        102,
    );
    assert!(start.elapsed().as_secs() < 15, "{:?}", start.elapsed());
}

#[test]
fn equality_is_by_value_and_ignores_names() {
    for right in ["a", "b"] {
        let source = format!(
            "module equality
             struct H {{ v: Vec<u64> }}
             fn main() -> bool {{
                 let a = new H {{ v: [1] }}; let b = new H {{ v: [1] }}; a == {right}
             }}"
        );
        no_check(&source, "CONTAINER_EQUALITY", "because they hold a Vec");
    }
    for (source, value) in [
        // Source code can use the names that the compiler once gave its functions.
        (
            r#"struct P { x: u64, y: u64 }

fn main() -> u64 { let a = new P { x: 3, y: 4 }; let b = new P { x: 3, y: 5 }; let __ax_eq_P = |x,y| true;  if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64 }
fn __ax_eq_P(a: P,b: P) -> bool { false }
fn main() -> u64 { let a = new P { x: 4 }; if a == a && __ax_eq_P(a,a) { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64 }
fn __ax_eq_P() -> u64 { 33 }
fn main() -> u64 { let a = new P { x: 4 }; if a == a { __ax_eq_P() } else { 22 } }"#,
            33,
        ),
        (
            r#"struct P { x: f64 }
fn main() -> u64 { let a = new P { x: 1.0 }; let b = new P { x: 1.0000000001 }; if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: f64 }
fn main() -> u64 { let a = new P { x: -0.0 }; let b = new P { x: 0.0 }; if a == b { 11 } else { 22 } }"#,
            11,
        ),
        (
            r#"struct P { x: f64 }
fn main() -> u64 { let a = new P { x: 0.0 / 0.0 }; if a == a { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64, y: u64 }
fn inc(mut a: P) -> P { a.y = a.y + 1; new P { x: 3, y: a.y } }
fn main() -> u64 { let mut a = new P { x: 3, y: 4 }; if a == inc(mut a) { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"enum E { A { x: u64 }, B }
fn main() -> u64 { let a = new E.A { x: 3 }; let b = new E.A { x: 4 }; if a == b { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64, y: u64 }
fn compare(f: fn(P, P) -> bool, a: P, b: P) -> bool { f(a,b) }
fn main() -> u64 { let a = new P { x: 3, y: 4 }; let b = new P { x: 3, y: 5 };  if compare(|x, y| x == y, a, b) { 11 } else { 22 } }"#,
            22,
        ),
        (
            r#"struct P { x: u64, y: u64 }
fn main() -> u64 {
    let eq = comptime(new P { x: 3, y: 4 } == new P { x: 3, y: 5 });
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
                if a == b && c == d && b == I64.from_bits(d) { 42 } else { 0 }
            }",
            42,
        ),
        (
            "enum E { A { x: u64 }, B }
            fn same(a: E, b: E) -> bool { a == b }
            fn main() -> u64 { if same(new E.A { x: 3 }, E.B) { 11 } else { 22 } }",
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
fn make_g<Tag>(t: Tag, n: u64) -> G { new G { tag: n } }
fn main() -> u64 uses { Log } {
    let p1 = new P { x: 1, y: 2 };
    let p2 = new P { x: 1, y: 3 };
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
        fn main() -> u64 { assert_eq(new Pair { x: 1, y: 2 }, new Pair { x: 1, y: 3 }); 42 }";
    stops(source, "assertion failed", 102);
    let (_, err) = support::cli(source, &["run"], 1);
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
        (
            "let a = [1, 2]; let b = ap(|x| x + a[0]); if a[0] != b[0] { a[0] } else { 9 }",
            1,
        ),
    ] {
        agree(
            &format!(
                "module m
                 fn all<T>(x: T) -> Vec<T> {{ let mut v = Vec<T>.new(); v.push(x); v.push(x); v }}
                 fn ap(f: fn(u64) -> u64) -> Vec<u64> {{ [f(5), 2] }}
                 fn main() -> u64 {{ {body} }}"
            ),
            value,
        );
    }
}

/// A `u64` that meets an `i64` is an `i64`, whether the compiler knows the numbers or not.
#[test]
fn numbers_of_mixed_sign_need_a_conversion() {
    let known = "let c: i64 = -1; let d: u64 = 18446744073709551615; CODE";
    let argument = "f(-1, 18446744073709551615)";
    let unknown = "let a = signed(); let b = words(); f(a.get(3), b.get(3))";
    for (code, value) in [
        ("if c == D { 1 } else { 0 }", 1),
        ("if D != c { 1 } else { 0 }", 0),
        ("if D == -1 { 1 } else { 0 }", 1),
        ("if c < D { 1 } else { 0 }", 0),
        ("if c <= D { 1 } else { 0 }", 1),
        ("let s = c + D; if s == -2 { 1 } else { 0 }", 1),
        ("match (c, D) { (let x, let y) if x == y => 1, _ => 0 }", 1),
        ("match c == D { true => 1, _ => 0 }", 1),
    ] {
        for main in [known, argument, unknown] {
            let program = |d: &str| {
                let code = code.replace('D', d);
                format!(
                    "module m
                     fn signed() -> Vec<i64> {{
                         let mut v: Vec<i64> = []; for i in 0..5 {{ v.push(-1); }} v
                     }}
                     fn words() -> Vec<u64> {{
                         let mut v: Vec<u64> = []; for i in 0..5 {{ v.push(18446744073709551615); }} v
                     }}
                     fn f(c: i64, d: u64) -> u64 {{ {code} }}
                     fn main() -> u64 {{ {} }}",
                    main.replace("CODE", &code)
                )
            };
            no_check(&program("d"), "SIGN_MISMATCH", "");
            agree(&program("I64.from_bits(d)"), value);
        }
    }
}

#[test]
fn a_key_compares_with_a_number_as_the_number_of_its_row() {
    // The key is 2: below 3, equal to 2 and above 1.
    runs(
        "module m
         table T { v: u64 }
         fn bits(k: Key<T>, n: u64) -> u64 {
             let mut b = 0;
             if k < n { b += 1; } if k <= n { b += 2; } if k > n { b += 4; } if k >= n { b += 8; }
             if n < k { b += 16; } if n <= k { b += 32; } if n > k { b += 64; } if n >= k { b += 128; }
             b
         }
         fn below(k: Key<T>, n: u64) -> Key<T> requires { k < n, k <= n, n > k, n >= k }
             ensures |r| { r < n, r <= n, n > r, n >= r } { k }
         fn above(k: Key<T>, n: u64) -> Key<T> requires { k > n, k >= n, n < k, n <= k }
             ensures |r| { r > n, r >= n, n < r, n <= r } { k }
         fn main() -> u64 uses { T } {
             T.insert(5); T.insert(6); let k = T.insert(7);
             let b = below(k, 3); let a = above(k, 1);
             bits(k, 3) * 1000000 + bits(k, 2) * 1000 + bits(k, 1) + T[b].v + T[a].v
         }",
        ALL,
        "195170074",
    );
}

#[test]
fn comparisons_without_one_meaning_are_refused() {
    for expr in ["k + 1 < 3", "k < 1.0", "k < -1", "1.0 >= k", "k < j"] {
        let source = format!(
            "module m
             table T {{ v: u64 }}
             table U {{ v: u64 }}
             fn f(k: Key<T>, j: Key<U>) -> bool {{ {expr} }}
             fn main() -> u64 {{ 0 }}"
        );
        refused(&source, "TYPE_MISMATCH");
    }
    for (source, code) in [
        (
            r#"struct P { x: u64, y: u64 }
struct Q { x: u64, y: u64 }
fn main() -> u64 { let a = new P { x: 3, y: 4 }; let b = new Q { x: 3, y: 4 }; if a == b { 11 } else { 22 } }"#,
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
    new P { g: new G { tag: 1 }, y: a.y }
}
fn main() -> u64 {
    let mut a = new P { g: new G { tag: 1 }, y: 4 };
    if a == inc(mut a) { 11 } else { 22 }
}"#,
            "MVS_ALIASING_VIOLATION",
        ),
        (
            r#"struct P { v: Vec<u64>, y: u64 }
fn inc(mut a: P) -> P {
    a.y = a.y + 1;
    let mut v = Vec.new();
    v.push(1);
    new P { v: v, y: a.y }
}
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1);
    let mut a = new P { v: v, y: 4 };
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

#[test]
fn a_helper_in_a_condition_gets_a_converted_argument() {
    no_check(
        "module helper
         fn negative(x: i64) -> bool { x < 0 }
         fn f(n: u64) -> u64 { if n != 5 && negative(n) { 1 } else { 0 } }",
        "SIGN_MISMATCH",
        "`n` has the type u64",
    );
    for (source, value) in [
        (
            "module helper
             fn negative(x: i64) -> bool { x < 0 }
             fn f(n: u64) -> u64 { if n != 5 && negative(I64.from_bits(n)) { 1 } else { 0 } }
             fn main() -> u64 { f(18446744073709551615) }",
            1,
        ),
        (
            "module helper
             fn small(x: i64) -> bool { x / 2 < 10 }
             fn f(n: u64) -> u64 { if n == 5 || small(I64.from_bits(n)) { 1 } else { 0 } }
             fn main() -> u64 { f(18446744073709551615) }",
            1,
        ),
        (
            "module helper
             fn negative(x: i64) -> bool { x < 0 }
             fn f(start: u64) -> u64 {
                 let mut n = start;
                 let mut steps = 0;
                 while negative(I64.from_bits(n)) { n = n +% 1; steps = steps + 1; }
                 steps
             }
             fn main() -> u64 { f(18446744073709551611) }",
            5,
        ),
    ] {
        agree(source, value);
    }
}

#[test]
fn the_right_side_of_a_short_circuit_runs_only_if_needed() {
    let max = "18446744073709551615";
    for (condition, a, b, value) in [
        ("a <= b && b - a > 2", "3", "1", 0),
        ("a > b || b - a > 2", "3", "1", 1),
        ("a < 9 && a + b > 2", "9", max, 0),
        ("a < 9 && a * b > 2", "9", max, 0),
        ("a <= b && b - a >= 2 && 4 <= b - a - 2", "3", "1", 0),
    ] {
        agree(
            &format!(
                "module short
                 fn f(a: u64, b: u64) -> bool {{ {condition} }}
                 fn main() -> u64 {{ if f({a}, {b}) {{ 1 }} else {{ 0 }} }}"
            ),
            value,
        );
    }
}

#[test]
fn a_u64_compares_with_an_i64_after_a_conversion() {
    let program = |big: &str| {
        format!(
            "module mixed
             fn f(p: i64) -> u64 {{
                 let big: u64 = 1 << 63;
                 let zero = p - p;
                 if {big} < zero {{ 1 }} else {{ 0 }}
             }}
             fn main() -> u64 {{ f(3) }}"
        )
    };
    no_check(&program("big"), "SIGN_MISMATCH", "`big` has the type u64");
    agree(&program("I64.from_bits(big)"), 1);
}

#[test]
fn a_crc_loop_keeps_the_bits_above_32() {
    for (ty, shift, main, value) in [
        // The count of a shift is its low six bits, so this is `x >> 6`.
        ("u64", 70, "crc(18446744073709551615)", 1125899151675506),
        ("i64", 32, "if crc(-1) == -755167118 { 1 } else { 0 }", 1),
    ] {
        agree(
            &format!(
                "module crc
                 fn crc(x: {ty}) -> {ty} {{
                     let mut c = x >> {shift};
                     for k in 0..8 {{
                         if (c & 1) == 1 {{ c = (c >> 1) ^ 3988292384; }} else {{ c = c >> 1; }}
                     }}
                     c
                 }}
                 fn main() -> u64 {{ {main} }}"
            ),
            value,
        );
    }
}

#[test]
fn a_second_name_for_a_container_is_refused_and_a_copy_changes_alone() {
    for (made, change, value) in [
        ("[1, 2]", "w[0] = 9;", 12),
        ("[1, 2]", "w.clear();", 12),
        ("[1, 2]", "w.push(9);", 12),
    ] {
        for bind in ["let mut w = NEW;", "let mut w = [5]; w = NEW;"] {
            let program = |new: &str| {
                let bind = bind.replace("NEW", new);
                format!(
                    "module m
                     fn main() -> u64 {{
                         let mut v = {made}; {bind} {change}
                         let mut s = 0; for x in v {{ s = s * 10 + x; }} s
                     }}"
                )
            };
            no_check(&program("v"), "CONTAINER_ALIAS", "'w' and 'v'");
            agree(&program("v.clone()"), value);
        }
    }
}

#[test]
fn a_vector_picked_by_an_if_is_one_of_the_two() {
    agree(
        "module pick
         fn f(k: u64) -> u64 {
             let mut v = Vec.new();
             let mut w = Vec.new();
             v.push(1);
             w.push(2);
             let mut p = if k > 3 { v } else { w };
             p.set(0, 7);
             p.get(0)
         }
         fn main() -> u64 { f(7) * 10 + f(0) }",
        77,
    );
    stops(
        "module pick
         fn f(c: bool, x: u64) -> u64 {
             let mut a = Vec.new();
             let mut b = Vec.new();
             if c { b.push(x); } else { a.push(x); }
             a.get(0) + 1
         }
         fn main() -> u64 { f(false, 18446744073709551615) }",
        "arithmetic overflow",
        101,
    );
    stops(
        "module pick
         fn f(c: bool) -> u64 {
             let mut a = Vec.new();
             a.push(1);
             a.push(2);
             let mut b = Vec.new();
             let mut s = 0;
             let mut i = 0;
             while i < a.len() {
                 if i == 1 { let p = if c { b.pop() } else { a.pop() }; }
                 s = s + a.get(i);
                 i = i + 1;
             }
             s
         }
         fn main() -> u64 { f(false) }",
        "out of bounds",
        102,
    );
}

#[test]
fn a_value_that_moves_through_six_variables_can_overflow() {
    stops(
        "module delay
         fn f(n: u64, z: u64) -> u64 {
             let mut a = 0;
             let mut b = 0;
             let mut c = 0;
             let mut d = 0;
             let mut e = 0;
             let mut g = 0;
             for i in 0..n { a = b; b = c; c = d; d = e; e = g; g = z; }
             a + 1
         }
         fn main() -> u64 { f(6, 18446744073709551615) }",
        "arithmetic overflow",
        101,
    );
}

#[test]
fn a_guard_in_a_loop_does_not_cover_the_code_after_it() {
    stops(
        "module guard
         fn f(n: u64, m: u64) -> u64 {
             let mut t = 0;
             for i in 0..m { if n > 5 { t = t +% (n - 5); } }
             t +% (n - 5)
         }
         fn main() -> u64 { f(3, 4) }",
        "arithmetic underflow",
        101,
    );
}

#[test]
fn a_crc_loop_keeps_the_fault_of_its_condition() {
    stops(
        "module crc
         fn crc(x: u64, y: u64) -> u64 {
             let mut c = x & 4294967295;
             let mut k = 0;
             while k + ((y + 1) - (y + 1)) < 8 {
                 if (c & 1) == 1 { c = (c >> 1) ^ 3988292384; } else { c = c >> 1; }
                 k = k + 1;
             }
             c
         }
         fn main() -> u64 { crc(123, 18446744073709551615) }",
        "arithmetic overflow",
        101,
    );
}

#[test]
fn the_result_of_a_parallel_loop_can_overflow() {
    stops(
        "module reduce
         fn main() -> u64 uses { Task } {
             let mut x: u64 = 0;
             par_for i in 0..1 reduce(+%: x) { x = x +% 18446744073709551615; }
             x + 1
         }",
        "arithmetic overflow",
        101,
    );
}

#[test]
fn a_value_used_after_a_loop_with_continue_is_kept() {
    for (source, value) in [
        (
            "module kept
             fn weigh(n: u64, p: u64) -> u64 {
                 let mut s = 0;
                 let mut k = 0;
                 while k < n {
                     k = k + 1;
                     if k % 3 == 0 { continue; }
                     s = (s +% (k *% p)) ^ k;
                 }
                 s +% p
             }
             fn main() -> u64 { weigh(100, 77) }",
            259497,
        ),
        (
            "module kept
             fn keep(n: u64, bias: u64) -> u64 {
                 let mut i = 0;
                 while i < n { i = i + 1; if i % 2 == 0 { continue; } }
                 bias
             }
             fn main() -> u64 { keep(50, 3) }",
            3,
        ),
        (
            "module kept
             fn sum(v: Vec<u64>, bias: u64) -> u64 {
                 let mut i = 0;
                 let mut t = 0;
                 while i < v.len() {
                     let x = v.get(i);
                     i = i + 1;
                     if x == 0 { continue; }
                     t = t + x;
                 }
                 t * 100 + bias
             }
             fn main() -> u64 { sum([1, 0, 2], 9) }",
            309,
        ),
    ] {
        agree(source, value);
    }
}

#[test]
fn a_reduction_can_have_fewer_rounds_than_lanes() {
    agree(
        "module short
         fn f(p: u64) -> u64 {
             let mut a = 7;
             let mut b = a;
             let mut y = p;
             for i in 0..3 { y = y ^ (a *% b); }
             y
         }
         fn main() -> u64 { f(0) }",
        49,
    );
}

#[test]
fn a_loop_with_negative_products_stops_at_its_limit() {
    agree(
        "module limit
         fn f(start: i64, n: u64) -> i64 {
             let mut j = start;
             let mut t: i64 = 0;
             for i in 0..n { t = t + j * 3; j = j + 1; }
             t
         }
         fn main() -> u64 { if f(-100, 8) == -2316 { 1 } else { 0 } }",
        1,
    );
}

#[test]
fn an_unused_parameter_does_not_replace_a_used_one() {
    for (source, value) in [
        (
            "module unused
             fn fifth(a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 { let mut x = e; x }
             fn main() -> u64 { fifth(1, 2, 3, 4, 50) }",
            50,
        ),
        (
            "module unused
             fn sixth(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
                 let mut x = f;
                 for i in 0..3 { x = x *% e; }
                 x
             }
             fn main() -> u64 { sixth(1, 2, 3, 4, 5, 6) }",
            750,
        ),
    ] {
        agree(source, value);
    }
}

#[test]
fn a_call_in_a_loop_stays_after_what_comes_before_it() {
    let program = |effects: &str, before: &str| {
        format!(
            "module order
             fn share(n: u64) -> u64 {{ 100 / n }}
             fn f(n: u64) -> u64 {effects} {{
                 let mut t = 0;
                 for i in 0..3 {{ {before} t = t +% share(n); }}
                 t
             }}
             fn main() -> u64 {effects} {{ f(0) }}"
        )
    };
    let printed = program("uses { Console }", "Console.print(\"step\", i);");
    let ended = program("uses { Io }", "Io.exit(7);");
    // The key of a row comes before the value that it gets.
    let assigned = "module order
         @server table T { a: u64 }
         fn share(n: u64) -> u64 { 100 / n }
         fn row(i: u64) -> u64 uses { Console } { Console.print(\"step\", i); i - 1 }
         fn main() -> u64 uses { T, Console } {
             T.insert(1);
             let n = 0;
             for i in 0..3 { T[row(i)].a = share(n); }
             0
         }";
    // The interpreter prints nothing on a fault and reports an exit as a fault.
    for args in &ALL[1..] {
        let fault = if args.contains(&"--jit") { 1 } else { 101 };
        for source in [&printed, assigned] {
            let (out, err) = support::cli(source, args, fault);
            assert!(out.contains("step 0"), "{args:?}: {out}{err}");
        }
        support::cli(&ended, args, 7);
    }
    stops_native(assigned, "arithmetic underflow", 101);
    stops(&program("", "t -= 1;"), "arithmetic underflow", 101);
    let overflow = program("", "t += 18446744073709551615; t += 1;");
    stops(&overflow, "arithmetic overflow", 101);
    stops(&program("", "assert(n != 0);"), "assertion failed", 102);
    stops(
        "module order
         fn next(b: u64) -> u64 { b + 1 }
         fn f(a: u64, b: u64) -> u64 {
             let mut t = 0;
             for i in 0..3 { t = t +% (7 % a - next(b)); }
             t
         }
         fn main() -> u64 { f(0, 18446744073709551615) }",
        "division by zero",
        101,
    );
}

#[test]
fn a_counter_keeps_its_value_after_a_crc_loop() {
    for steps in [8, 32] {
        agree(
            &format!(
                "module crc
                 fn f(x: u64) -> u64 {{
                     let mut c = x & 4294967295;
                     let mut k = 0;
                     while k < {steps} {{
                         if (c & 1) == 1 {{ c = (c >> 1) ^ 3988292384; }} else {{ c = c >> 1; }}
                         k = k + 1;
                     }}
                     c + k
                 }}
                 fn main() -> u64 {{ f(0) }}"
            ),
            steps,
        );
    }
}

#[test]
fn a_loop_over_a_table_checks_its_arithmetic() {
    let program = |a: &str, b: &str, body: &str| {
        format!(
            "module rows
             @server table T {{ a: u64, b: i64 }}
             fn main() -> u64 uses {{ T }} {{
                 T.insert({a}, {b});
                 T.insert(50, 2);
                 let mut s = 0;
                 for i in 0..T.len() {{ {body} }}
                 for i in 0..T.len() {{ s = s +% T[i].a; }}
                 s
             }}"
        )
    };
    let large = "18446744073709551610";
    for (a, b, body) in [
        (large, "1", "T[i].a += 10;"),
        (large, "1", "T[i].a = T[i].a * 2 + 1;"),
        (large, "1", "s += T[i].a;"),
        ("1", "9223372036854775800", "T[i].b += 10;"),
    ] {
        stops_native(&program(a, b, body), "arithmetic overflow", 101);
    }
    let wraps = program(large, "1", "T[i].a = T[i].a *% 2 +% 1;");
    runs(&wraps, ALL, "90");
}

#[test]
fn a_table_column_can_change_twice_in_a_row() {
    runs(
        "module twice
         @server table T { a: u64 }
         fn main() -> u64 uses { T } {
             T.insert(1);
             T.insert(50);
             T.add_all(a, 10);
             T.add_all(a, 3);
             let s = T.sum(a);
             s
         }",
        ALL,
        "77",
    );
}

/// Only the interpreter and LLVM have GPU maps.
#[test]
fn a_gpu_map_converts_between_the_column_and_the_kernel() {
    let source = "module g
        table D { a: u64, b: i64, c: f64, d: bool }
        @gpu fn big(x: u64) -> bool { x > 10 }
        @gpu fn half(x: f64) -> f64 { x * 0.5 }
        @gpu fn odd(x: bool) -> u64 { if x { 10 } else { 20 } }
        @gpu fn neg(x: f64) -> f64 { 0.0 - x * 1.5 }
        @gpu fn mix(x: f64, y: i64, k: f64) -> f64 { x * k + (if y < 0 { 1.0 } else { 2.0 }) }
        @gpu fn flip(x: bool) -> bool { !x }
        @gpu fn bits(x: u64) -> u64 { x + 1 }
        @gpu fn low(x: bool) -> i64 { if x { -5 } else { 7 } }
        fn main() uses { D, Gpu, Console } {
            D.insert(5, -7, 2.5, true);
            D.insert(18446744073709551615, 9, 1000000000000000000000.0, false);
            MAPS
        }";
    let cases = [
        ("gpu_apply(a, big)", "a", "0 1"),
        ("gpu_apply(a, half)", "a", "2 9223372036854775808"),
        ("gpu_apply(a, odd)", "a", "10 10"),
        ("gpu_apply(a, neg)", "a", "0 0"),
        ("gpu_apply2(a, b, mix, 0.5)", "a", "3 9223372036854775808"),
        ("gpu_apply(b, neg)", "b", "10 -13"),
        ("gpu_apply(b, low)", "b", "-5 -5"),
        ("gpu_apply(c, neg)", "c", "-3.75 -1500000000000000000000"),
        ("gpu_apply(d, flip)", "d", "false true"),
        ("gpu_apply(d, bits)", "d", "false true"),
    ];
    for (map, column, values) in cases {
        let maps = format!("D.{map}; Console.print(D[0].{column}, D[1].{column});");
        for args in [ALL[0], ALL[ALL.len() - 1]] {
            let (out, _) = support::cli(&source.replace("MAPS", &maps), args, 0);
            assert!(
                out.lines().any(|line| line == values),
                "{args:?}: {map}\n{out}"
            );
        }
    }
}

#[test]
fn a_gpu_map_reads_and_writes_the_bits_of_a_column() {
    for (row, map, holds) in [
        ("1, 2, 2.5", "gpu_apply(c, keep)", "D[0].c == 2.5"),
        ("1, 2, 2.5", "gpu_apply(c, signed)", "D[0].c == 2.5"),
        // The bits of a small integer are a tiny number.
        (
            "1, 2, 2.5",
            "gpu_apply(c, three)",
            "D[0].c > 0.0 && D[0].c < 1.0",
        ),
        ("1, 2, 2.5", "gpu_apply(a, add, 5)", "D[0].a == 6"),
        ("5, 0, 0.0", "gpu_apply2(a, b, add)", "D[0].a == 5"),
        ("5, 0, 0.0", "gpu_apply(c, next)", "D[0].c == 1.0"),
    ] {
        let source = format!(
            "module g
             table D {{ a: u64, b: u64, c: f64 }}
             @gpu fn keep(x: u64) -> u64 {{ x }}
             @gpu fn signed(x: i64) -> i64 {{ x }}
             @gpu fn three(x: f64) -> u64 {{ 3 }}
             @gpu fn add(x: u64, y: u64) -> u64 {{ x + y }}
             @gpu fn next(x: f64) -> f64 {{ x + 1.0 }}
             fn main() -> u64 uses {{ D, Gpu }} {{
                 D.insert({row}); D.{map}; if {holds} {{ 42 }} else {{ 7 }}
             }}"
        );
        runs(&source, &[ALL[0], ALL[ALL.len() - 1]], "42");
    }
}

#[test]
fn a_random_number_is_in_its_range() {
    runs(
        "module m
         fn main() -> u64 uses { Rand } {
             let mut seen = 0;
             for _i in 0..1000 {
                 let n = Rand.range(5, 10);
                 assert(n >= 5 && n < 10);
                 seen = seen | (1 << (n - 5));
             }
             seen
         }",
        ALL,
        "31",
    );
    for (low, high) in [(9, 3), (3, 3)] {
        let source =
            format!("module m\nfn main() -> u64 uses {{ Rand }} {{ Rand.range({low}, {high}) }}");
        let fault = format!("Rand.range: no number from {low} to {high}");
        stops_native(&source, &fault, 101);
        let (out, err) = support::cli(&source, &["run"], 1);
        assert!(err.contains(&fault), "{out}{err}");
    }
}

/// Each round adds a digit that shows what `c` was before the update.
#[test]
fn a_comparison_keeps_its_result_when_its_variable_changes() {
    let digit = "if c { 1 } else { 2 }";
    for (init, test, update, digit, n, value) in [
        ("", "i < 2", "i = i + 1;", digit, 4, 1122),
        ("", "(i & 1) == 0", "i = i + 1;", digit, 4, 1212),
        (
            "let mut j = 2;",
            "i < j",
            "i = i + 2; j = j + 1;",
            digit,
            8,
            1122,
        ),
        (
            "let mut x = 0.0;",
            "x < 1.0",
            "i = i + 1; x = x + 0.5;",
            digit,
            4,
            1122,
        ),
        (
            "",
            "i < 3",
            "if i == 1 { i = i + 2; } else { i = i + 1; }",
            digit,
            6,
            11222,
        ),
        (
            "",
            "i < 2",
            "i = i + 1;
             let mut j = 0;
             while j < 2 {
                 let d = j < 1;
                 j = j + 1;
                 t = t * 10 + (if d { 3 } else { 4 });
             }",
            digit,
            4,
            341341342342,
        ),
        (
            "let mut a = 1; let mut b = 2;",
            "a < b",
            "i = i + 1; let next = a + 1; a = b; b = next;",
            "if c { a } else { b }",
            4,
            2334,
        ),
    ] {
        agree(
            &format!(
                "module kept
                 fn f(n: u64) -> u64 {{
                     let mut i = 0;
                     {init}
                     let mut t = 0;
                     while i < n {{ let c = {test}; {update} t = t * 10 + ({digit}); }}
                     t
                 }}
                 fn main() -> u64 {{ f({n}) }}"
            ),
            value,
        );
    }
}

#[test]
fn a_product_is_rounded_before_it_is_added() {
    for source in [
        "module rounded
         fn gap(x: f64) -> f64
             ensures |r| { r != r || r == 0.0 || r >= 0.0000000000000001 || r <= -0.0000000000000001 }
         { x - 1.0 }
         fn main() -> u64 {
             let v = [1.000000000931322574615478515625, 0.999999999068677425384521484375];
             if gap(v.get(0) * v.get(1)) == 0.0 { 1 } else { 0 }
         }",
        "module rounded
         fn sum(xs: Vec<f64>, ys: Vec<f64>, s: f64) -> f64 {
             let mut a = 0.0;
             for i in 0..xs.len() { a = a + (ys.get(i) + xs.get(i) * s); }
             a
         }
         fn main() -> u64 {
             let x = [1.000000000931322574615478515625];
             if sum(x, [-1.0], 0.999999999068677425384521484375) == 0.0 { 1 } else { 0 }
         }",
    ] {
        agree(source, 1);
    }
}

#[test]
fn threads_can_share_a_memo_table() {
    let mut source = String::from("module shared\n");
    let mut loops = String::new();
    // Each function has its own table, which the threads fill once.
    for f in 0..16 {
        source += &format!("@memo fn h{f}(n: u64) -> u64 {{ n | 1 }}\n");
        loops += &format!(
            "par_for i in 0..n reduce(+: bad) {{
                 let k = (i *% 7) % 4096;
                 bad += (if h{f}(k) != (k | 1) {{ 1 }} else {{ 0 }});
             }}\n"
        );
    }
    source += &format!(
        "fn main() -> u64 uses {{ Task }} {{ let n: u64 = 65536; let mut bad: u64 = 0;\n{loops} bad }}"
    );
    let compiled: Vec<_> = ALL[1..]
        .iter()
        .filter(|args| !args.contains(&"--fast"))
        .copied()
        .collect();
    runs(&source, &compiled, "0");
}

#[test]
fn a_memo_table_has_each_key_once() {
    agree(
        "module keys
         @memo fn f(n: u64) -> u64 { n * 3 + 1 }
         @memo fn g(n: i64) -> i64 { if n < 0 { 0 - n } else { n * 2 } }
         fn main() -> u64 {
             let mut t = 0;
             let mut s: i64 = 0;
             for round in 0..2 {
                 for i in 0..4 { t = t + f(i) + f(4094 + i); }
                 for j in -2..2 { s = s * 10 + g(j); }
             }
             if s == 21022102 { t } else { 0 }
         }",
        98344,
    );
}

#[test]
fn a_sum_reports_the_first_fault() {
    let program = |op: &str, call: &str| {
        format!(
            "module sums
             fn total(v: Vec<u64>, from: u64, to: u64, start: u64) -> u64 {{
                 let mut t = start;
                 for i in from..to {{ t = t {op} v.get(i); }}
                 t
             }}
             fn main() -> u64 {{ total([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11], {call}) }}"
        )
    };
    stops(&program("-", "0, 12, 0"), "arithmetic underflow", 101);
    let max = "2, 14, 18446744073709551615";
    stops(&program("+", max), "arithmetic overflow", 101);
    let index = program("+", "2, 14, 0");
    stops(&index, "out of bounds", 102);
    // The message of an LLVM program has no index.
    for args in &ALL[1..ALL.len() - 1] {
        let exit = if args.contains(&"--jit") { 1 } else { 102 };
        let (out, err) = support::cli(&index, args, exit);
        assert!(
            err.contains("index 11 out of bounds"),
            "{args:?}: {out}{err}"
        );
    }
}

#[test]
fn a_function_can_call_itself_twice() {
    agree(
        "module tree
         fn tree(n: u64) -> u64 { if n < 3 { return 1; } tree(n / 2) + tree(n / 3) }
         fn main() -> u64 { let mut v = Vec.new(); v.push(tree(1000)); v.get(0) }",
        151,
    );
}

#[test]
fn a_name_ends_with_its_block() {
    for (body, value) in [
        ("if true { let double = |x| x * 5; } double(2)", 4),
        ("for i in 0..2 { let double = |x| x * 5; } double(2)", 4),
        (
            "let mut i = 0; while i < 2 { let double = |x| x * 5; i += 1; } double(2)",
            4,
        ),
        (
            "for i in 0..5 { let double = |x| x * 5; if i == 1 { break; } } double(2)",
            4,
        ),
        (
            "for i in 0..5 { let double = |x| x * 5; if i < 9 { continue; } } double(2)",
            4,
        ),
        (
            "let five = if true { let double = |x| x * 5; double(1) } else { 0 };
             double(2) * 10 + five",
            45,
        ),
        ("arena { let double = |x| x * 5; } double(2)", 4),
        // A loop variable that has the name of a type.
        (
            "for One in [new Ten { x: 10 }] { let k = One.read(); } One.val()",
            1,
        ),
        ("for One in [new Ten { x: 10 }] { break; } One.val()", 1),
        ("for One in [new Ten { x: 10 }] { continue; } One.val()", 1),
        // The type has no associated read function, so the local is unambiguous.
        (
            "let One = new Ten { x: 10 }; let a = One.read();
             let One = new Ten { x: 42 }; a * 100 + One.read()",
            1042,
        ),
        (
            "let a = if true { let One = new Ten { x: 10 }; One.read() } else { 0 };
             let b = if true { let One = new Ten { x: 42 }; One.read() } else { 0 };
             a * 100 + b",
            1042,
        ),
    ] {
        agree(
            &format!(
                "module names
                 struct One {{ x: u64 }}
                 impl One {{ fn val() -> u64 {{ 1 }} }}
                 struct Ten {{ x: u64 }}
                 impl Ten {{ fn read(self) -> u64 {{ self.x }} }}
                 fn double(x: u64) -> u64 {{ x * 2 }}
                 fn main() -> u64 {{ {body} }}"
            ),
            value,
        );
    }
    // The outer value calls an instance method, the inner block calls the type.
    agree(
        "module names
         enum Op { Inc, Dec }
         impl Op { fn go(self, n: u64) -> u64 { match self { Op.Inc => n + 1, Op.Dec => n - 1 } } }
         struct S { q: u64 }
         impl S { fn go(n: u64) -> u64 { n * 100 } }
         fn main() -> u64 {
             let op = Op.Inc;
             op.go(5) + if true { let n = 3; S.go(n) } else { 0 }
         }",
        306,
    );
}

#[test]
fn a_text_is_read_inside_its_length_and_a_buffer_grows() {
    agree(
        "module digits
         fn at(s: str, p: u64) -> u64 { Str.parse_u64_at(s, p) }
         fn add(t: u64, n: u64) -> u64 { t *% 7 +% n }
         fn read(s: str, empty: str) -> u64 {
             let mut t = add(at(s, 0), at(s, 1));
             t = add(t, at(s, 3));
             t = add(t, at(s, 6));
             t = add(t, at(s, 7));
             t = add(t, at(s, 8));
             t = add(t, at(s, 100000));
             t = add(t, at(s, 18446744073709551615));
             t = add(t, at(empty, 0));
             add(t, at(empty, 5))
         }
         fn main() -> u64 { read(\"917x12\", \"\") +% read(\"555555\", \"\") }",
        22776470982041,
    );
    agree(
        "module push
         fn add(mut sb: StrBuf, s: str) { sb.push_str(s); }
         fn fill(mut sb: StrBuf, empty: str, long: str, short: str) -> u64 {
             add(mut sb, empty);
             add(mut sb, long);
             for i in 0..50 { add(mut sb, short); }
             sb.len()
         }
         fn main() -> u64 {
             let mut sb = StrBuf.new();
             fill(mut sb, \"\", \"0123456789012345678901234567890123456789\", \"abc\")
         }",
        190,
    );
}

#[test]
fn wasm_enum_state_unions_keep_payload_and_refuse_mixed_unions() {
    use axiom::parser::parse_module;
    use axiom::runtime::{Interpreter, Value};

    let cases = [
        (
            r#"module m
enum E { A { x: u64 }, B { y: u64 } }
fn mk(n: u64) -> E<A> | E<B> { if n == 0 { return new E.A { x: 5 }; } new E.B { y: 6 } }
fn g(e: E<A> | E<B>) -> u64 { match e { E.A as a => a.x, E.B as b => b.y } }
fn main() -> u64 { let k = mk(1); let j = mk(0); g(k) + g(j) + 1 }"#,
            12_u64,
        ),
        (
            r#"module m
enum E { A { x: u64 }, B { y: u64 } }
fn mk(n: u64) -> E<A> | E<B> { if n == 0 { return new E.A { x: 5 }; } new E.B { y: 6 } }
fn main() -> u64 { match mk(0) { E.A as a => a.x, E.B as b => b.y } }"#,
            5_u64,
        ),
        (
            r#"module m
enum E { A { x: u64 }, B { y: u64 } }
struct S { e: E<A> | E<B>, n: u64 }
fn main() -> u64 { let s = new S { e: new E.A { x: 5 }, n: 4 }; s.n + (match s.e { E.A as a => a.x, E.B as b => b.y }) }"#,
            9_u64,
        ),
        (
            r#"module m
enum E { A { x: u64 }, B { y: u64 } }
fn mk(n: u64) -> E<A> | E<B> { if n == 0 { return new E.A { x: 5 }; } new E.B { y: 6 } }
fn g(k: u64, e: E<A> | E<B>) -> u64 { match e { E.A as a => a.x, E.B as b => b.y } }
fn main() -> u64 { g(9, mk(1)) }"#,
            6_u64,
        ),
        (
            r#"module m
enum E { A { x: u64 }, B { y: u64 } }
fn mk(n: u64) -> E<B> { new E.B { y: n } }
fn g(k: u64, e: E<B>) -> u64 { e.y }
fn main() -> u64 { g(9, mk(6)) }"#,
            6_u64,
        ),
        (
            r#"module m
enum E { A { x: u64 }, B { y: u64 } }
fn mk(n: u64) -> E<A> | E<B> { if n == 0 { return new E.A { x: 5 }; } new E.B { y: 6 } }
fn pick(n: u64) -> E<A> | E<B> { match n { 0 => mk(0), _ => mk(1) } }
fn g(e: E<A> | E<B>) -> u64 { match e { E.A as a => a.x, E.B as b => b.y + 100 } }
fn main() -> u64 { g(pick(0)) * 1000 + g(pick(1)) }"#,
            5106_u64,
        ),
    ];

    for (source, expected) in cases {
        let module = parse_module(source).unwrap();
        let mut vm = Interpreter::new(&module, 1);
        assert_eq!(
            vm.call_fn("main", &mut []).unwrap(),
            Value::U64(expected),
            "interpreter: {source}"
        );
        assert_eq!(
            engines::wasm_main(source),
            expected.to_string(),
            "wasm: {source}"
        );
    }

    for (mixed, message) in [
        (
            r#"module m
fn pick(b: bool) -> u64 | f64 { if b { return 1; } 1.5 }
fn main() -> u64 { let x: u64 | f64 = pick(true); 0 }
"#,
            "a union of different types",
        ),
        (
            r#"module m
fn f(x: Option<u64> | u64) -> u64 { match x { Some => 1, None => 42, _ => 0 } }
fn main() -> u64 { f(7) }
"#,
            "cannot hold a value of type `Option<u64> | u64`",
        ),
    ] {
        let module = parse_module(mixed).unwrap();
        let check = axiom::check::check_module(&module);
        assert!(!check.has_errors(), "{:?}", check.diagnostics);
        let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
        assert!(
            err.contains(message),
            "unexpected wasm error for {mixed}: {err}"
        );
    }
}

#[test]
fn a_union_of_states_of_one_enum_is_that_enum() {
    let main = "module m
typestate Conn { Open { n: u64 }, Shut { why: str }, Gone }
type Live = Conn<Open> | Conn<Shut>;
type Any = Live | Conn<Gone>;
struct Link { a: u64, c: Any }
fn mk(n: u64) -> Live { if n > 2 { return new Conn.Open { n: n }; } new Conn.Shut { why: \"abc\" } }
fn any(n: u64) -> Any { if n == 0 { return Conn.Gone; } mk(n) }
fn score(c: Any) -> u64 { match c { Conn.Open as o => o.n, Conn.Shut as w => w.why.len(), Conn.Gone => 9 } }
fn field(l: Link) -> u64 { l.a * 10 + score(l.c) }
fn some(o: Option<Live>) -> u64 { match o { Some(c) => score(c), None => 1 } }
fn ok(n: u64) -> Result<Live, str> { if n > 9 { return Err(\"no\"); } let c = mk(n); Ok(c) }";
    for (body, value) in [
        (
            "score(any(7)) * 100 + score(any(1)) * 10 + score(any(0))",
            739,
        ),
        (
            "field(new Link { a: 4, c: any(6) }) * 100 + field(new Link { a: 1, c: any(0) })",
            4619,
        ),
        (
            "some(Some(mk(5))) * 100 + some(Some(mk(1))) * 10 + some(None)",
            531,
        ),
        (
            "match ok(5) { Ok(c) => score(c), Err(e) => 1 } * 10 + match ok(10) { Ok(c) => score(c), Err(e) => Str.len(e) }",
            52,
        ),
    ] {
        agree(&format!("{main}\nfn main() -> u64 {{ {body} }}"), value);
    }

    // The JIT and `--fast` have one word for the fields of a variant.
    let wide = r#"module m
typestate Conn { Open { n: u64, s: str }, Shut { why: str }, Gone }
type Live = Conn<Open> | Conn<Shut>;
type Any = Live | Conn<Gone>;
struct Link { a: u64, c: Any }
fn mk(n: u64) -> Any { if n > 2 { return new Conn.Open { n: n, s: "xy" }; } if n == 2 { return Conn.Gone; } new Conn.Shut { why: "abc" } }
fn score(c: Any) -> u64 { match c { Conn.Open as o => o.n + o.s.len(), Conn.Shut as w => w.why.len(), Conn.Gone => 9 } }
fn field(l: Link) -> u64 { l.a * 10 + score(l.c) }
fn main() -> u64 { score(mk(5)) * 10000 + score(mk(1)) * 1000 + score(mk(2)) * 100 + field(new Link { a: 3, c: mk(4) }) }"#;
    runs(wide, &[ALL[0], ALL[ALL.len() - 1]], "73936");
    engines::wasm_gives(wide, 73936);
}

#[test]
fn a_compiled_union_of_states_frees_what_it_owns() {
    for turn in [
        "t += size(mk(i));",
        "t += match mk(i) { R.Has as h => h.v.len(), R.Not as w => w.why.len() };",
        "let b = new Link { c: mk(i) }; t += size(b.c);",
        "let c = mk(i); if i < 5 { t += i + 1; }",
    ] {
        let source = format!(
            r#"module m
typestate R {{ Has {{ v: Vec<u64> }}, Not {{ why: str }} }}
type Either = R<Has> | R<Not>;
struct Link {{ c: Either }}
fn mk(n: u64) -> R<Has> | R<Not> {{ if n > 2 {{ return new R.Has {{ v: [n, n] }}; }} new R.Not {{ why: "abc" }} }}
fn size(c: Either) -> u64 {{ match c {{ R.Has as h => h.v.len(), R.Not as w => w.why.len() }} }}
fn main() -> u64 uses {{ Mem }} {{ let m = Mem.live_allocs(); let mut t = 0; for i in 0..6 {{ {turn} }} t * 100 + Mem.live_allocs() - m }}"#
        );
        runs(&source, &ALL[1..], "1500");
    }
}

#[test]
fn an_alias_in_a_function_type_is_the_type_that_it_names() {
    let decls = "module m
typestate Conn { Open { n: u64 }, Shut { why: str }, Gone }
enum E { A { x: u64 }, B }
struct P { a: u64, b: u64 }
type Live = Conn<Open> | Conn<Shut>;
type One = E;
type Pair = P;
type Real = f64;
type N = i64;
struct H { n: u64 }
impl H { fn go(self, g: fn(N, Vec<N>) -> N, c: N, v: Vec<N>) -> N { g(c, v) } }
fn whole(g: fn(N) -> N, c: N) -> N { g(c) }
fn live(n: u64) -> Live { if n > 2 { return new Conn.Open { n: n }; } new Conn.Shut { why: \"abc\" } }
fn one(n: u64) -> One { if n > 2 { return new E.A { x: n }; } E.B }
fn state(g: fn(Live) -> u64, n: u64) -> u64 { g(live(n)) }
fn variant(g: fn(One) -> u64, n: u64) -> u64 { g(one(n)) }
fn given(g: fn(Pair) -> u64, p: Pair) -> u64 { g(p) }
fn made(g: fn(u64) -> Pair, n: u64) -> u64 { let p = g(n); p.a * 10 + p.b }
fn real(g: fn(Real) -> Real, x: Real) -> Real { g(x) }";
    for (body, value) in [
        (
            "state(|c| match c { Conn.Open as o => o.n, Conn.Shut as w => w.why.len(), Conn.Gone => 9 }, 5)",
            5,
        ),
        ("variant(|e| match e { E.A as a => a.x, E.B => 1 }, 5)", 5),
        ("given(|p| p.a * 10 + p.b, new P { a: 4, b: 2 })", 42),
        ("made(|n| new P { a: n, b: 2 }, 4)", 42),
        ("if real(|x| x * 2.0, 1.5) == 3.0 { 42 } else { 1 }", 42),
        ("if whole(|c| c / 2, -6) == -3 { 42 } else { 1 }", 42),
        (
            "let h = new H { n: 1 }; if h.go(|c, v| c / 2 + v.get(0) / 2, -9, [-7, 8]) == -7 { 42 } else { 1 }",
            42,
        ),
    ] {
        agree(&format!("{decls}\nfn main() -> u64 {{ {body} }}"), value);
    }
}

#[test]
fn a_vector_of_i64_takes_a_number_without_a_sign() {
    for (body, value) in [
        (
            "let v: Vec<i64> = [2147483647, -5]; v.get(0) + v.get(1)",
            "2147483642",
        ),
        ("let v: Vec<i64> = [-5, 4]; v.get(0) / 2 - v.get(1)", "-6"),
        (
            "let mut v = Vec<i64>.new(); v.push(5); let k: i64 = 3; v.push(k); v.get(0) - v.get(1) * 2",
            "-1",
        ),
        (
            "let mut v: Vec<i64> = [-1, -2]; v[0] = 7; v.set(1, 4); v.get(1) - v.get(0)",
            "-3",
        ),
        (
            "let mut s = new S { v: [-4] }; s.v.push(2); s.v.get(0) + s.v.get(1)",
            "-2",
        ),
        ("first([4, 5]) - first([5, -4])", "-1"),
    ] {
        let source = format!(
            "module m
struct S {{ v: Vec<i64> }}
fn first(v: Vec<i64>) -> i64 {{ v.get(0) }}
fn main() -> i64 {{ {body} }}"
        );
        runs(&source, ALL, value);
        assert_eq!(engines::wasm_main(&source), value, "Wasm: {source}");
    }
}

#[test]
fn a_program_shows_the_result_of_main_or_names_its_line() {
    for (result, body, value) in [
        ("bool", "f(3)", "true"),
        ("bool", "f(6)", "false"),
        ("Yes", "f(3)", "true"),
        ("Tainted<bool>", "taint(f(3))", "true"),
        ("Tainted<i64>", "let x: i64 = -5; taint(x)", "-5"),
    ] {
        let source = format!(
            "module m
type Yes = bool;
fn f(x: u64) -> bool {{ x < 5 }}
fn main() -> {result} {{ {body} }}"
        );
        runs(&source, ALL, value);
    }
    let external = "module m
extern fn labs(x: i64) -> i64;
fn main() -> Tainted<i64> uses { Ffi } { labs(-9223372036854775807 - 1) }";
    for args in ALL.iter().filter(|args| !args.contains(&"--jit")) {
        runs(external, &[args], "-9223372036854775808");
    }

    for (result, body, shown) in [
        ("str", "\"hi\"", "str"),
        ("P", "new P { a: 1, b: 2 }", "P"),
        ("Option<u64>", "Some(3)", ""),
        ("Vec<u64>", "[1, 2]", "Vec"),
    ] {
        let source = format!(
            "module m
struct P {{ a: u64, b: u64 }}
fn main() -> {result} {{ {body} }}"
        );
        support::cli(&source, ALL[0], 0);
        let message = format!("line 3: the entry 'main' has the unsupported return type '{shown}");
        for args in &ALL[1..] {
            let (_, err) = support::cli(&source, args, 1);
            assert!(err.contains(&message), "{args:?}: {source}\n{err}");
        }
    }
}

#[test]
fn the_remainder_of_two_f64_has_the_sign_of_the_first() {
    let source = "module m
fn rem(a: f64, b: f64) -> f64 { a % b }
fn main() -> u64 {
    let zero = 0.0;
    let infinite = 1.0 / zero;
    let k: i64 = 2;
    if rem(7.5, 2.0) != 1.5 || rem(-7.5, 2.0) != -1.5 || rem(7.5, -2.0) != 1.5 || 7.5 % 2.0 != 1.5 { return 1; }
    if rem(123456789012345.0, 3.7) != 0.7940728834720954 { return 2; }
    if 1.0 / rem(-6.0, 2.0) != -infinite { return 3; }
    let none = rem(5.0, zero);
    let other = rem(infinite, 2.0);
    if none == none || other == other { return 4; }
    if rem(5.5, infinite) != 5.5 || rem(-5.5, infinite) != -5.5 { return 5; }
    if 9.25 % k != 1.25 || k % 1.5 != 0.5 { return 6; }
    42
}";
    runs(source, ALL, "42");
    let module = axiom::parser::parse_module(source).unwrap();
    let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
    assert!(
        err.contains("`axiom_f64_rem` is not available on Wasm"),
        "{err}"
    );
}

#[test]
fn every_alternative_of_a_pattern_binds_the_names() {
    agree(
        r#"module m
enum E { A { x: u64 }, B { y: u64 }, C }
fn place(p: (u64, u64, u64)) -> u64 { match p { (1, let x, _) | (_, 1, let x) | (let x, _, 1) => x, _ => 0 } }
fn swap(p: (u64, u64, u64)) -> u64 { match p { (1, let x, let y) | (2, let y, let x) => x * 10 + y, _ => 0 } }
fn guard(p: (u64, u64, u64)) -> u64 { match p { (1, let x, let y) if x > 1 => x * 10 + y, (let x, 1, let y) if x > 1 => x * 10 + y, (_, let x, _) => x } }
fn state(e: E, n: u64) -> u64 { match (e, n) { (E.A as a, 1) | (E.A as a, 2) if a.x > 5 => a.x, (E.A, let k) | (E.C, let k) => k, (E.B as b, let k) => b.y + k } }
fn deep(p: (u64, (u64, u64))) -> u64 { match p { (1, (let x, _)) | (2, (_, let x)) => x, (_, (1, let x) | (let x, 1)) => x * 10, _ => 0 } }
fn hide(p: (u64, u64)) -> u64 {
    let x = 100;
    let y = match p { (1, let v) | (let v, 1) => v, _ => 0 };
    let wrapped: Option<u64> = Some(y);
    let z = match wrapped { Some(n) => n, None => 0 };
    x + z
}
fn lead(p: (u64, u64)) -> u64 { match p { (0 | 1, let x) | (let x, 7..9) => x, _ => 9 } }
fn main() -> u64 {
    if place((1, 5, 6)) * 100 + place((3, 1, 7)) * 10 + place((8, 2, 1)) != 578 { return 1; }
    if swap((1, 5, 6)) * 100 + swap((2, 5, 6)) != 5665 { return 2; }
    if guard((1, 4, 2)) * 1000 + guard((6, 1, 3)) * 10 + guard((1, 1, 5)) != 42631 { return 3; }
    if state(new E.A { x: 7 }, 2) * 1000 + state(new E.A { x: 5 }, 1) * 100 + state(new E.B { y: 3 }, 1) * 10 + state(E.C, 6) != 7146 { return 4; }
    if deep((1, (5, 6))) * 1000 + deep((2, (5, 6))) * 100 + deep((3, (1, 2))) + deep((3, (3, 1))) != 5650 { return 5; }
    if hide((1, 5)) * 1000 + hide((6, 1)) != 105106 { return 6; }
    if lead((1, 5)) * 100 + lead((4, 8)) * 10 + lead((4, 9)) != 549 { return 7; }
    42
}"#,
        42,
    );

    for (score, value) in [
        (
            "(n, n + 1) { (1, let x) | (let x, 1) => size(e) + x, (let a, let b) => a + b }",
            "3600",
        ),
        (
            "(e, n) { (E.A as a, 3) | (E.A as a, 4) => a.v.len() * 10, (_, let z) => z }",
            "4800",
        ),
        (
            "(e, n) { (E.A as a, 3) | (E.A as a, 4) if a.v.get(0) > 3 => a.v.len() * 10, (_, let z) => z }",
            "3100",
        ),
    ] {
        let source = format!(
            r#"module m
enum E {{ A {{ v: Vec<u64> }}, B }}
fn mk(n: u64) -> E {{ if n == 0 {{ E.B }} else {{ new E.A {{ v: [n, n + 1] }} }} }}
fn size(e: E) -> u64 {{ match e {{ E.A as a => a.v.len(), E.B => 0 }} }}
fn score(take e: E, n: u64) -> u64 {{ match {score} }}
fn main() -> u64 uses {{ Mem }} {{ let m = Mem.live_allocs(); let mut t = 0; for i in 0..6 {{ t += score(take mk(i), i); }} t * 100 + Mem.live_allocs() - m }}"#
        );
        runs(&source, ALL, value);
    }
}

#[test]
fn alternatives_of_a_pattern_bind_values_of_one_type() {
    let refused = |source: &str, name: &str| {
        let words = format!("`{name}` names a value that not every alternative of `|` has");
        engines::no_check(source, "PATTERN_BINDING", &words);
    };
    let program = |a: &str, b: &str, arm: &str, main: &str| {
        [
            ("e", "E.A as v | E.B as v"),
            ("(e, n)", "(E.A as v, 1) | (E.B as v, _)"),
        ]
        .map(|(value, alternatives)| {
            format!(
                "module m
enum E {{ A {{ {a} }}, B {{ {b} }}, C }}
fn which(e: E) -> u64 {{ match e {{ E.A as a => 1, E.B as b => 2, E.C => 7 }} }}
fn f(e: E, n: u64) -> u64 {{ match {value} {{ {alternatives} => {arm}, _ => 0 }} }}
fn main() -> u64 {{ {main} }}"
            )
        })
    };
    for source in program(
        "x: u64",
        "x: f64",
        "if v.x > 2 { 1 } else { 2 }",
        "f(new E.A { x: 1 }, 1) * 100 + f(new E.B { x: 0.5 }, 2)",
    ) {
        refused(&source, "v");
    }
    for source in program(
        "n: u64",
        "m: u64",
        "which(v)",
        "f(new E.A { n: 4 }, 1) * 100 + f(new E.B { m: 5 }, 2)",
    ) {
        refused(&source, "v");
    }
    for source in program(
        "x: u64, y: u64",
        "y: u64, x: u64",
        "v.x",
        "f(new E.A { x: 1, y: 2 }, 1) * 100 + f(new E.B { x: 3, y: 4 }, 2)",
    ) {
        refused(&source, "v");
    }
    for (ty, tuple) in [("i64, f64", "5, 2.5"), ("str, u64", "\"abc\", 7")] {
        let source = format!(
            "module m
fn f(t: (u64, {ty})) -> bool {{ match t {{ (1, let x, _) | (_, _, let x) => x == x }} }}
fn main() -> u64 {{ if f((2, {tuple})) {{ 42 }} else {{ 1 }} }}"
        );
        refused(&source, "x");
    }

    for source in program(
        "x: u64",
        "x: u64",
        "which(v) + v.x * 10",
        "f(new E.A { x: 1 }, 1) * 100 + f(new E.B { x: 3 }, 2)",
    ) {
        agree(&source, 1132);
    }
}

#[test]
fn a_number_in_a_pattern_can_be_outside_of_the_type() {
    agree(
        "module m
fn low(x: u64) -> u64 { match x { -1 => 1, -3..5 => 2, _ => 3 } }
fn both(x: u64) -> u64 { match x { -3..=4 => 2, 7..18446744073709551615 => 4, _ => 3 } }
fn high(x: i64) -> u64 { match x { 18446744073709551615 => 1, 0..18446744073709551615 => 3, _ => 2 } }
fn signed(x: i64) -> u64 { match x { -5..-2 => 1, -2..=3 => 2, 18446744073709551615 => 4, _ => 3 } }
fn main() -> u64 {
    let most = 18446744073709551615;
    if low(most) * 1000 + low(0) * 100 + low(4) * 10 + low(5) != 3223 { return 1; }
    if both(most) * 1000 + both(0) * 100 + both(9) * 10 + both(5) != 3243 { return 2; }
    if high(-1) * 100 + high(5) * 10 + high(0) != 233 { return 3; }
    if signed(-5) * 10000 + signed(-2) * 1000 + signed(3) * 100 + signed(-1) * 10 + signed(-6) != 12223 { return 4; }
    42
}",
        42,
    );
}

#[test]
fn par_for_and_parallel_work_in_methods() {
    agree(
        r#"module m
struct A { n: u64 }
impl A { fn go(self) -> u64 uses { Task } { let mut v = Vec.new(); v.push(0); v.push(0); par_for i in 0..2 { v.set(i, i + 5); } v.get(0) + v.get(1) * 10 + self.n } }
trait T { fn t(self) -> u64 uses { Task }; }
impl T for A { fn t(self) -> u64 uses { Task } { parallel { let q = self.n; } self.n + 1 } }
fn main() -> u64 uses { Task } { let a = new A { n: 100 }; a.go() + a.t() }
"#,
        266,
    );
}

#[test]
fn par_for_keeps_range_and_closure_returns_local_and_handles_none_explicitly() {
    agree(
        r#"module m
fn f(n: u64) -> u64 uses { Task } { let mut v = Vec.new(); v.push(0); v.push(0); par_for i in 0..(if n == 0 { return 42; } else { n }) { v.set(i, 7); } v.get(0) + v.get(1) }
fn main() -> u64 uses { Task } { f(0) * 100 + f(2) }
"#,
        4214,
    );
    agree(
        r#"module m
fn main() -> u64 uses { Task } { let mut v = Vec.new(); v.push(0); v.push(0); par_for i in 0..2 { let f = |x| if x == 0 { return 10; } else { x }; v.set(i, f(i)); } v.get(0) + v.get(1) }
"#,
        11,
    );

    agree(
        r#"module m
fn g(i: u64) -> Option<u64> { if i == 1 { None } else { Some(i) } }
fn f(n: u64) -> Option<u64> uses { Task } { let mut v = Vec.new(); v.push(0); v.push(0); v.push(0); par_for i in 0..n { let k = match g(i) { Some(x) => x + 1, None => 0 }; v.set(i, k); } Some(v.get(0) + v.get(1) * 10 + v.get(2) * 100) }
fn main() -> u64 uses { Task } { match f(3) { Some(x) => x, None => 999 } }
"#,
        301,
    );
}

#[test]
fn a_try_in_a_parallel_block_leaves_the_function() {
    agree(
        r#"module m
fn g(i: u64) -> Result<u64, str> { if i == 1 { Err("bad") } else { Ok(i) } }
fn f(n: u64) -> Result<u64, str> uses { Task } { let mut a = 0; let mut b = 0; parallel { a = g(n)? + 1; b = g(5)? * 2; } Ok(a * 100 + b) }
fn value(r: Result<u64, str>) -> u64 { match r { Ok(x) => x, Err(e) => e.len() } }
fn main() -> u64 uses { Task } { value(f(3)) * 10 + value(f(1)) }
"#,
        4103,
    );
}

#[test]
fn uncalled_wasm_only_errors_do_not_block_build() {
    for (bad_fn, reason) in [
        (
            "fn bad(p: P) -> u64 uses { Mem } { Mem.live_allocs() + p.a }",
            "is not available on Wasm",
        ),
        (
            "@client fn bad(p: P) -> u64 uses { Net } { let n = @server { 5 }; n + p.a }",
            "a `@server` block needs `axiom split`",
        ),
    ] {
        let uncalled = format!(
            "module m\nstruct P {{ a: u64 }}\nfn id(x: u64) -> u64 {{ x }}\n{bad_fn}\nfn main() -> u64 {{ id(3) }}\n"
        );
        agree(&uncalled, 3);

        let called = format!(
            "module m\nstruct P {{ a: u64 }}\n{bad_fn}\nfn main() -> u64 uses {{ Net }} {{ bad(new P {{ a: 3 }}) }}\n"
        );
        let module = axiom::parser::parse_module(&called).unwrap();
        let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
        assert!(
            err.contains(reason) && err.contains("bad"),
            "unexpected wasm error for {called}: {err}"
        );
    }
}

#[test]
fn wasm_refuses_nested_mixed_enum_union() {
    let source = r#"module m
enum E1 { A { x: u64 }, B { y: u64 } }
enum E2 { C { z: u64 }, D { w: u64 } }
type U1 = E1<A> | E1<B>;
fn f(x: U1 | E2<C>) -> u64 { match x { E1.A as a => a.x, E1.B as b => b.y, E2.C as c => c.z + 100 } }
fn main() -> u64 { f(new E2.C { z: 7 }) }
"#;
    let module = axiom::parser::parse_module(source).unwrap();
    let check = axiom::check::check_module(&module);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
    assert!(
        err.contains("line 6: a compiled program cannot hold a value of type `E1 | E2`"),
        "unexpected wasm error: {err}"
    );
}

#[test]
fn wasm_unit_fields_do_not_overrun_page() {
    // 9000 iterations cross a 64 KiB page and exceed the interpreter step limit.
    for (source, expected) in [
        (
            r#"module m
enum E { A { x: u64, u: () }, B }
fn mk(n: u64) -> E { new E.A { x: n, u: () } }
fn main() -> u64 { let mut s = 0; for i in 0..9000 { s = s + (match mk(i) { E.A as a => a.x, E.B => 0 }); } s }"#,
            "40495500",
        ),
        (
            r#"module m
struct S { x: u64, u: () }
fn mk(n: u64) -> S { new S { x: n, u: () } }
fn main() -> u64 { let mut s = 0; for i in 0..9000 { let k = mk(i); let q = k.u; s = s + k.x; } s }"#,
            "40495500",
        ),
        (
            r#"module m
fn mk(n: u64) -> Option<()> { if n == 3 { None } else { Some(()) } }
fn main() -> u64 { let mut s = 0; for i in 0..9000 { s = s + (match mk(i) { Some(u) => 1, None => 0 }); } s }"#,
            "8999",
        ),
        (
            r#"module m
struct S { x: u64, u: () }
fn touch(mut s: S) -> u64 { s.u = (); s.x = s.x + 1; s.x }
fn main() -> u64 { let mut t = 0; for i in 0..9000 { let mut k = new S { x: i, u: () }; t = t + touch(mut k); k.u = (); let g = new S { x: 5, u: k.u }; t = t + g.x; } t }"#,
            "40549500",
        ),
    ] {
        assert_eq!(engines::wasm_main(source), expected, "{source}");
    }
}

/// Each program returns `value` for the `good` argument K. For the `bad` one it stops on every
/// engine at the entry of the function, and the interpreter names the `clause`.
fn checks_at_entry(rows: &[(&str, &str, u64, &str, &str)]) {
    for (program, good, value, bad, clause) in rows {
        // The checker refuses a direct call that it can prove wrong. It does not follow a function
        // value or a method.
        let source = |k: &str| {
            format!(
                "module entry
                 struct Host {{ n: u64 }}
                 fn apply(f: fn(u64) -> u64, n: u64) -> u64 {{ f(n) }}
                 {}",
                program.replace("K", k)
            )
        };
        agree(&source(good), *value);
        let broken = source(bad);
        let (_, err) = support::cli(&broken, &["run"], 1);
        let fault = format!("requires violated: {clause}");
        assert!(err.contains(&fault), "{broken}\n{err}");
        stops(&broken, "assertion failed", 102);
    }
}

#[test]
fn a_broken_precondition_stops_whoever_calls() {
    checks_at_entry(&[
        (
            "fn thru<T>(tag: T, f: fn(u64) -> u64, n: u64) -> u64 { f(n) }
             fn small(n: u64) -> u64 requires { n < 10 } { n * 2 }
             fn main() -> u64 { thru(true, small, K) }",
            "4",
            8,
            "20",
            "(n < 10)",
        ),
        (
            "fn count(n: u64, max: u64) -> u64 requires { n <= max } decreases { n } {
                 if n == 0 { 0 } else { 1 +% count(n - 1, max) }
             }
             fn to_three(f: fn(u64, u64) -> u64, n: u64) -> u64 { f(n, 3) }
             fn main() -> u64 { to_three(count, K) }",
            "3",
            3,
            "5",
            "(n <= max)",
        ),
        (
            "@memo fn fib(n: u64) -> u64 requires { n < 50 } {
                 if n < 2 { n } else { fib(n - 1) +% fib(n - 2) }
             }
             fn main() -> u64 { apply(fib, K) }",
            "10",
            55,
            "60",
            "(n < 50)",
        ),
        (
            "enum Op { Add { n: u64 }, Nop }
             fn weight(op: Op) -> u64 { match op { Op.Add as a => a.n, Op.Nop => 0 } }
             fn step(op: Op, x: u64) -> u64 requires { weight(op) < 5 } { weight(op) +% x }
             fn both(f: fn(Op, u64) -> u64, n: u64) -> u64 {
                 f(new Op.Add { n: n }, 1) * 100 + f(Op.Nop, 2)
             }
             fn main() -> u64 { both(step, K) }",
            "4",
            502,
            "9",
            "(weight(op) < 5)",
        ),
        (
            "fn draw(mut host: Host, n: u64) requires { n < 2 } { host.n = host.n -% n; }
             impl Host { fn go(self, n: u64) -> u64 {
                 let mut host = new Host { n: 10 };
                 draw(mut host, n);
                 host.n
             } }
             fn main() -> u64 { let host = new Host { n: 0 }; host.go(K) }",
            "1",
            9,
            "8",
            "(n < 2)",
        ),
        (
            "fn eat(take v: Vec<u64>, n: u64) -> u64 requires { n < 2 } { n +% v.len() }
             impl Host { fn go(self, n: u64) -> u64 { let v = [5, 6, 7]; eat(take v, n) } }
             fn main() -> u64 { let host = new Host { n: 0 }; host.go(K) }",
            "1",
            4,
            "2",
            "(n < 2)",
        ),
    ]);
}

#[test]
fn a_refined_parameter_type_is_a_precondition() {
    checks_at_entry(&[
        // The first condition guards the division in the second one.
        (
            "type Port = u64 where self > 0;
             type Low = Port where 100 / self > 5;
             fn open(p: Low) -> u64 { p +% 1 }
             fn main() -> u64 { apply(open, K) }",
            "4",
            5,
            "0",
            "(p > 0)",
        ),
        (
            "type Port = u64 where self > 0;
             type Low = Port where 100 / self > 5;
             fn open(p: Low) -> u64 { p +% 1 }
             fn main() -> u64 { apply(open, K) }",
            "4",
            5,
            "50",
            "((100 / p) > 5)",
        ),
        (
            "type Port = u64 where self > 0;
             fn open(p: Port) -> u64 requires { 10 / p > 1 } { p }
             fn main() -> u64 { apply(open, K) }",
            "1",
            1,
            "0",
            "(p > 0)",
        ),
        // The condition binds the name of the parameter.
        (
            "type Few = u64 where match self % 4 { 0 => true, let n => self < 50 };
             fn hold(n: Few) -> u64 { n +% 1 }
             fn main() -> u64 { apply(hold, K) }",
            "49",
            50,
            "90",
            "match (n % 4)",
        ),
        (
            "type Port = u64 where self > 0;
             fn open(p: Tainted<Port>) -> u64 ensures |r| { r > 10 } {
                 let clean = sanitize(p);
                 if clean < 1000 { clean + 10 } else { 20 }
             }
             fn main() -> u64 { apply(open, K) }",
            "5",
            15,
            "0",
            "(p > 0)",
        ),
    ]);
    a_direct_call_checks_at_entry(
        "type Two = u64 where self < 2;
         fn pick<T>(a: T, i: Two) -> T { a }",
        ("", "pick(5, K)"),
        ("1", 5),
        ("2", "(i < 2)"),
    );
    a_direct_call_checks_at_entry(
        "type Two = u64 where self < 2;
         struct Pair<T> { a: T }
         impl<T> Pair<T> { fn pick(self, i: Two) -> T { self.a } }",
        ("let pair = new Pair<u64> { a: 3 };", "pair.pick(K)"),
        ("1", 3),
        ("2", "(i < 2)"),
    );
}

/// `check` refuses the bad argument in a function. It does not prove the body of a test, so the
/// run of a test stops at the entry of the callee.
fn a_direct_call_checks_at_entry(
    items: &str,
    (receiver, call): (&str, &str),
    (good, value): (&str, u64),
    (bad, clause): (&str, &str),
) {
    let main = |k: &str| {
        let call = call.replace("K", k);
        format!("module entry\n{items}\nfn main() -> u64 {{ {receiver} {call} }}")
    };
    agree(&main(good), value);
    let (out, _) = support::cli(&main(bad), &["check"], 2);
    assert!(out.contains("violated: refinement"), "{items}\n{out}");

    let call = call.replace("K", bad);
    let test = format!("module entry\n{items}\ntest \"go\" {{ {receiver} let _r = {call}; }}");
    for args in [&["test"][..], &["test", "--jit"]] {
        let (out, _) = support::cli(&test, args, 1);
        let fault = format!("requires violated: {clause}");
        assert!(out.contains(&fault), "{args:?}: {test}\n{out}");
    }
}

#[test]
fn a_type_parameter_hides_only_the_alias_with_its_name() {
    // `A` hides the alias in the parameter list, but not in the definition of `B`.
    a_direct_call_checks_at_entry(
        "type A = u64 where self > 0;
         type B = A where self < 10;
         fn pick<A>(x: B, _tag: A) -> u64 ensures |r| { r > 100 } { x + 100 }",
        ("", "pick(K, 999)"),
        ("3", 103),
        ("0", "(x > 0)"),
    );
    a_direct_call_checks_at_entry(
        "type A = u64 where self > 0;
         type B = A where self < 10;
         struct S<A> { base: A }
         impl<A> S<A> { fn pick(self, x: B, _tag: A) -> u64 { x +% 100 } }",
        ("let s = new S<u64> { base: 0 };", "s.pick(K, 0)"),
        ("3", 103),
        ("0", "(x > 0)"),
    );
    for program in [
        "struct Pair<T> { a: T }
         impl<T> Pair<T> { fn same(self, x: T) -> T { x } }
         fn main() -> u64 { let pair = new Pair<u64> { a: 3 }; pair.same(20) }",
        "struct Host { n: u64 }
         fn same<T>(x: T) -> T { x }
         impl Host { fn go(self) -> u64 { same(self.n) } }
         fn main() -> u64 { let host = new Host { n: 20 }; host.go() }",
    ] {
        agree(
            &format!("module entry\ntype T = u64 where self < 3;\n{program}"),
            20,
        );
    }
}

#[test]
fn a_wasm_export_checks_the_values_from_javascript() {
    for (function, good, value, bad) in [
        (
            "fn price(tier: u64) -> u64 requires { tier < 10 } ensures |r| { r <= 45 } { tier * 5 }",
            9,
            45,
            20,
        ),
        (
            "type Port = u64 where self > 0;
             fn price(port: Port) -> u64 { port +% 1 }",
            4,
            5,
            0,
        ),
    ] {
        let source = format!("module exported\n{function}\nfn main() -> u64 {{ 0 }}");
        let script = format!(
            "require('node:assert/strict').throws(() => exports.price({bad}n), WebAssembly.RuntimeError);
             process.stdout.write(exports.price({good}n).toString());"
        );
        assert_eq!(wasm(&source, &script), value.to_string(), "{source}");
    }
}

#[test]
fn an_assertion_stops_at_its_place_in_the_program() {
    let failed = ("assertion failed", 102);
    for (function, good, value, bad, (fault, exit)) in [
        // The third turn fails before the index that is out of bounds.
        (
            "fn f(v: Vec<u64>, n: u64) -> u64 {
                 let mut out = Vec.new();
                 let mut i = 0;
                 while i < n { assert(out.len() < 2); out.push(v.get(i)); i = i + 1; }
                 out.len()
             }",
            "[1, 2], 2",
            2,
            "[1, 2], 3",
            failed,
        ),
        // `ordered` is from before the swap.
        (
            "fn f(n: u64) -> u64 {
                 let mut a = 1;
                 let mut b = 2;
                 let mut i = 0;
                 while i < n {
                     let ordered = a < b;
                     let first = a;
                     a = b;
                     b = first;
                     i = i + 1;
                     assert(ordered);
                 }
                 a
             }",
            "1",
            2,
            "2",
            failed,
        ),
        (
            "fn f(v: Vec<f64>) -> u64 { let x = v.get(0) / v.get(1); assert(x == x); 7 }",
            "[0.0, 2.0]",
            7,
            "[0.0, 0.0]",
            failed,
        ),
        (
            "fn f(x: i64, max: i64) -> u64 { assert(x < max); 7 }",
            "-5, 1",
            7,
            "5, 1",
            failed,
        ),
        (
            "fn f(n: u64, sum: u64) -> u64 {
                 assert(sum < 5000);
                 if n == 0 { sum } else { f(n - 1, sum + n) }
             }",
            "99, 0",
            4950,
            "100, 0",
            failed,
        ),
        (
            "fn f(a: u64, b: u64) -> u64 { let mixed = a ^ b; assert(a < b); mixed +% a }",
            "5, 9",
            17,
            "9, 9",
            failed,
        ),
        (
            "fn f(a: u64, b: u64) -> u64 { assert(a < 10); assert(100 / b > 1); a }",
            "5, 2",
            5,
            "50, 0",
            failed,
        ),
        // The condition is always true, but its operand can fault.
        (
            "fn f(a: u64, b: u64) -> u64 { assert(a / b >= 0); a }",
            "6, 1",
            6,
            "6, 0",
            ("division by zero", 101),
        ),
        (
            "fn f(a: u64, b: u64) -> u64 { assert(a - b >= 0); a }",
            "6, 1",
            6,
            "6, 7",
            ("arithmetic underflow", 101),
        ),
    ] {
        let source = |args| format!("module place\n{function}\nfn main() -> u64 {{ f({args}) }}");
        agree(&source(good), value);
        stops(&source(bad), fault, exit);
    }
    agree(
        "module place
         fn add(mut v: Vec<u64>) -> u64 { v.push(1); 1 }
         fn main() -> u64 { let mut v = Vec.new(); assert(add(mut v) >= 0); v.len() }",
        1,
    );
}

/// A program with `items` and a `main` that has `body`. `lg` adds the digit `n` to the log `c`.
fn logged(items: &str, body: &str) -> String {
    format!(
        "module order
         fn lg(mut c: u64, n: u64) -> u64 {{ c = c * 10 + n; n }}
         {items}
         fn main() -> u64 {{ let mut c = 0; {body} }}"
    )
}

/// The operands of an expression run from left to right, also when a later one is a literal.
#[test]
fn a_vector_literal_waits_for_the_operands_on_its_left() {
    for (items, body, value) in [
        (
            "",
            "let s = lg(mut c, 1) + [lg(mut c, 2), 5].len() + lg(mut c, 3); c * 10 + s",
            1236,
        ),
        (
            "",
            "let s = lg(mut c, 1) + (lg(mut c, 2) + [lg(mut c, 3), [lg(mut c, 4), 5].len()].len());
             c * 10 + s",
            12345,
        ),
        (
            "struct P { a: u64, v: Vec<u64>, b: u64 }",
            "let p = new P { a: lg(mut c, 1), v: [lg(mut c, 2), 5], b: lg(mut c, 3) };
             c * 1000 + p.a * 100 + p.v.get(0) * 10 + p.b",
            123123,
        ),
        (
            "",
            "let v = [lg(mut c, 1), [lg(mut c, 2), 5].len(), lg(mut c, 3)];
             c * 1000 + v[0] * 100 + v[1] * 10 + v[2]",
            123123,
        ),
        (
            "",
            "let mut n = 0;
             for i in lg(mut c, 1)..[lg(mut c, 2), 5, 6, 7].len() { n = n * 10 + i; }
             c * 1000 + n",
            12123,
        ),
        // A loop makes the literal again in each round.
        (
            "",
            "let mut n = 0;
             while lg(mut c, 1) + n < [lg(mut c, 2), 5, 6].len() { n = n + 1; }
             c * 10 + n",
            1212122,
        ),
    ] {
        agree(&logged(items, body), value);
    }

    // Wasm does not build this program.
    let text = "let s = f\"{lg(mut c, 1)}{[lg(mut c, 2), 5].len()}{lg(mut c, 3)}\";
        c * 1000 + Str.to_u64(s)";
    runs(&logged("", text), ALL, "123123");

    // Only the interpreter and LLVM have a variant with more than one field.
    let variant =
        "let e = new E.Some { a: lg(mut c, 1), n: [lg(mut c, 2), 5].len(), b: lg(mut c, 3) };
        match e { E.Some as s => c * 1000 + s.a * 100 + s.n * 10 + s.b, E.None => 0 }";
    runs(
        &logged("enum E { None, Some { a: u64, n: u64, b: u64 } }", variant),
        &[ALL[0], ALL[ALL.len() - 1]],
        "123123",
    );
}

/// An operand has the value from before a later operand changes the variable, whatever its type.
#[test]
fn an_operand_keeps_its_value_when_a_later_literal_changes_the_variable() {
    for (field, ty, init, left, change, result, value) in [
        (
            "u64",
            "u64",
            "1",
            "x",
            "x = 9",
            "r.left * 100 + r.n * 10 + x",
            129,
        ),
        (
            "f64",
            "f64",
            "1.5",
            "x",
            "x = 9.0",
            "if r.left == 1.5 && x == 9.0 { r.n } else { 0 }",
            2,
        ),
        (
            "i64",
            "i64",
            "-7",
            "x",
            "x = 9",
            "if r.left < 0 && r.left == -7 && x == 9 { r.n } else { 0 }",
            2,
        ),
        (
            "str",
            "str",
            "\"12\"",
            "x",
            "x = \"3\"",
            "Str.to_u64(r.left) * 100 + r.n * 10 + Str.to_u64(x)",
            1223,
        ),
        (
            "P",
            "P",
            "new P { a: 1, b: 2 }",
            "x",
            "x.b = 9",
            "r.left.b * 100 + r.n * 10 + x.b",
            229,
        ),
        (
            "u64",
            "P",
            "new P { a: 1, b: 2 }",
            "x.b",
            "x.b = 9",
            "r.left * 100 + r.n * 10 + x.b",
            229,
        ),
        (
            "u64",
            "Vec<u64>",
            "[1, 2]",
            "x[1]",
            "x[1] = 9",
            "r.left * 100 + r.n * 10 + x[1]",
            229,
        ),
    ] {
        agree(
            &format!(
                "module m
                 struct P {{ a: u64, b: u64 }}
                 struct R {{ left: {field}, n: u64 }}
                 fn change(mut x: {ty}) -> u64 {{ {change}; 7 }}
                 fn main() -> u64 {{
                     let mut x: {ty} = {init};
                     let r = new R {{ left: {left}, n: [change(mut x), 5].len() }};
                     {result}
                 }}"
            ),
            value,
        );
    }
}

/// An `if` that is an operand runs in its place, and what it changes is new only after it.
#[test]
fn an_if_waits_for_the_operands_on_its_left() {
    for (items, body, value) in [
        (
            "",
            "let mut k = 1; let s = k + if k == 1 { k = 50; 2 } else { 0 }; s * 100 + k",
            350,
        ),
        (
            "",
            "let mut k = 1;
             let s = k + if k == 1 { k = 2; 10 } else { 0 }
                 + k * 100 + if k == 2 { k = 3; 1000 } else { 0 };
             s * 10 + k",
            12113,
        ),
        (
            "",
            "let mut x = 1.5;
             let s = x + if x == 1.5 { x = 9.0; 1.0 } else { 0.0 };
             if s == 2.5 && x == 9.0 { 1 } else { 0 }",
            1,
        ),
        (
            "",
            "let mut x: i64 = -7; let one: i64 = 1; let two: i64 = 2;
             let q = x / if x < one { x = one; two } else { one };
             if q == -3 && x == one { 1 } else { 0 }",
            1,
        ),
        (
            "struct P { a: u64, b: u64 }",
            "let mut p = new P { a: 1, b: 2 };
             let s = p.a + if p.a == 1 { p.a = 50; p.b } else { 0 };
             s * 100 + p.a",
            350,
        ),
        (
            "",
            "let mut v = [5, 6];
             let s = v[0] + if v[0] == 5 { v[0] = 9; 1 } else { 0 };
             s * 10 + v[0]",
            69,
        ),
        (
            "",
            "let mut v = [5, 6];
             let s = v.pop() * 10 + if v.len() == 1 { v.push(7); 3 } else { 4 };
             s * 10 + v.len()",
            632,
        ),
        (
            "",
            "let mut v = [5, 6]; let mut k = 1;
             v.set(k, if k == 1 { k = 0; 9 } else { 0 });
             v[0] * 100 + v[1] * 10 + k",
            590,
        ),
        (
            "fn g(a: u64, b: u64) -> u64 { a * 1000 + b }",
            "let mut k = 1; g(k, if k == 1 { k = 50; k } else { 0 })",
            1050,
        ),
    ] {
        agree(&logged(items, body), value);
    }
}

/// The right side of `&&` or `||` runs only if the left side says so, and then in its own order.
#[test]
fn the_right_side_of_and_and_or_runs_only_if_needed() {
    for (body, value) in [
        (
            "let b = lg(mut c, 1) == 1 && lg(mut c, 2) == [lg(mut c, 3), 5].len();
             if b { c } else { 0 }",
            123,
        ),
        (
            "let b = lg(mut c, 1) == 9 || lg(mut c, 2) == [lg(mut c, 3), 5].len();
             if b { c } else { 0 }",
            123,
        ),
        (
            "let b = lg(mut c, 1) == 9 && lg(mut c, 2) == [lg(mut c, 3), 5].len();
             if b { 0 } else { c }",
            1,
        ),
        (
            "let mut k = 1; let b = k == 9 && if k == 1 { k = 5; true } else { false };
             if b { 0 } else { k }",
            1,
        ),
        (
            "let mut k = 1; let b = k == 1 && if k == 1 { k = 5; true } else { false };
             if b { k } else { 0 }",
            5,
        ),
        (
            "let mut k = 1; let b = k == 1 || if k == 1 { k = 5; true } else { false };
             if b { k } else { 0 }",
            1,
        ),
        (
            "let mut k = 1; let b = k == 9 || if k == 1 { k = 5; true } else { false };
             if b { k } else { 0 }",
            5,
        ),
    ] {
        agree(&logged("", body), value);
    }
}

/// `v[i] += e` runs `i` once and first, then `e`, and then reads the old element.
#[test]
fn an_indexed_assignment_runs_its_index_once_and_first() {
    let items = "fn next(mut c: u64) -> u64 { let r = c; c = c + 1; r }
         fn five(mut v: Vec<u64>) -> u64 { v[0] = 5; 3 }
         fn five_in(mut m: Map<u64, u64>) -> u64 { m.set(0, 5); 3 }";
    let vector = "c * 1000 + v[0] * 100 + v[1] * 10 + v[2]";
    let map = "let mut m = Map<u64, u64>.new(); m.set(0, 2); m.set(1, 6);";
    for (body, value) in [
        (
            format!("let mut v = [1, 2, 3]; v[next(mut c)] += 6; {vector}"),
            1723,
        ),
        (
            format!("let mut v = [5, 2, 3]; v[next(mut c)] -= 1; {vector}"),
            1423,
        ),
        (
            format!("{map} m[next(mut c)] += 2; c * 100 + m.get(0) * 10 + m.get(1)"),
            146,
        ),
        // The value changes the element before `+=` reads it.
        (
            format!("let mut v = [1, 2, 3]; v[0] += five(mut v); {vector}"),
            823,
        ),
        (
            format!("{map} m[0] += five_in(mut m); m.get(0) * 10 + m.get(1)"),
            86,
        ),
        // The index stands before the value.
        (
            format!("let mut v = [1, 2, 3]; v[lg(mut c, 1)] += lg(mut c, 2); {vector}"),
            12143,
        ),
        (
            format!("let mut v = [1, 2, 3]; v[lg(mut c, 1)] = [lg(mut c, 2), 5].len(); {vector}"),
            12123,
        ),
        (
            format!(
                "let mut v = [1, 2, 3]; v[c] = if c == 0 {{ c = 2; 7 }} else {{ 0 }}; {vector}"
            ),
            2723,
        ),
        (
            format!("{map} m[lg(mut c, 1)] += lg(mut c, 2); c * 10 + m.get(1)"),
            128,
        ),
    ] {
        agree(&logged(items, &body), value);
    }
}

/// A closure that is an argument has the values from before the arguments after it.
#[test]
fn a_closure_reads_what_it_captures_before_the_later_arguments() {
    let items = "struct S { n: u64 }
         fn ap(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }
         fn mid(a: u64, f: fn(u64) -> u64, x: u64) -> u64 { a * 1000 + f(x) }
         fn two(f: fn(u64) -> u64, x: u64, g: fn(u64) -> u64, y: u64) -> u64 {
             f(x) * 100 + g(y)
         }
         fn half(f: fn(f64) -> f64, x: f64) -> f64 { f(x) }
         fn set(mut s: S) -> u64 { s.n = 50; 3 }
         fn nine(mut k: f64) -> f64 { k = 9.0; 3.0 }
         fn more(mut k: u64) -> u64 { let r = k; k = k + 10; r }";
    for (body, value) in [
        (
            "let mut k = 10; ap(|x| x + k, if k > 1 { k = 50; 3 } else { 4 }) * 100 + k",
            1350,
        ),
        (
            "let mut s = new S { n: 10 }; ap(|x| x + s.n, set(mut s)) * 100 + s.n",
            1350,
        ),
        // The argument before the closure has already changed `k`.
        (
            "let mut k = 10; mid(more(mut k), |x| x + k, more(mut k)) * 100 + k",
            1004030,
        ),
        (
            "let mut k = 1;
             two(|x| x + k, if k == 1 { k = 5; 2 } else { 0 },
                 |y| y * k, if k == 5 { k = 9; 3 } else { 0 }) * 10 + k",
            3159,
        ),
        (
            "let mut k = 1.5; let s = half(|x| x + k, nine(mut k));
             if s == 4.5 && k == 9.0 { 1 } else { 0 }",
            1,
        ),
    ] {
        agree(&logged(items, body), value);
    }
}

/// A name in an inner block hides the outer one only in that block.
#[test]
fn an_inner_vector_does_not_change_the_outer_map_of_its_name() {
    for (inner, value) in [
        ("if m.len() == 2 { let m = [7, 8]; s = m[0]; }", 10),
        (
            "if m.len() == 9 { s = 5; } else { let m = [7, 8]; s = m[1]; }",
            11,
        ),
        ("for k in 0..1 { let m = [7, 8]; s = m[k]; }", 10),
        ("while s == 0 { let m = [7, 8]; s = m[0]; }", 10),
        (
            "s = if m.len() == 2 { let m = [7, 8]; m[1] } else { 0 };",
            11,
        ),
    ] {
        let body = format!(
            "let mut m = Map<u64, u64>.new(); m.set(0, 1); m.set(1, 2);
             let mut s = 0;
             {inner}
             for i in 0..m.len() {{ s += m[i]; }}
             s"
        );
        agree(&logged("", &body), value);
    }
}

/// A call runs the nearest function or closure of that name, not the callback that had it before.
#[test]
fn a_local_name_hides_a_callback_or_a_function() {
    // The digits are the results 400, 1007, 302, 13, 20 and 18 of the calls in `main`.
    agree(
        "module m
         enum O { A { x: u64 }, B }
         fn ap(f: fn(u64) -> u64, x: u64) -> u64 { let y = f(x); let f = |z| z * 100; f(y) }
         fn inner(f: fn(u64) -> u64, x: u64) -> u64 {
             let mut t = 0;
             if x > 0 { let f = |z| z + 1000; t += f(x); }
             t + f(x)
         }
         fn round(f: fn(u64) -> u64) -> u64 {
             let mut t = 0; for f in 0..3 { t += f; } t * 100 + f(1)
         }
         fn param(f: fn(u64) -> u64, x: u64) -> u64 { let g = |f| f * 3; g(x) + f(x) }
         fn arm(f: fn(u64) -> u64, o: O) -> u64 { match o { O.A as row => row.x * 2, O.B => f(5) } }
         fn double(x: u64) -> u64 { x * 2 }
         fn local(double: u64) -> u64 { double + 1 }
         fn main() -> u64 {
             let mut r = ap(|x| x + 1, 3);
             r = r * 10000 + inner(|x| x + 1, 3);
             r = r * 1000 + round(|x| x + 1);
             r = r * 100 + param(|x| x + 1, 3);
             r = r * 100 + arm(|x| x + 1, new O.A { x: 7 }) + arm(|x| x + 1, O.B);
             let k = double(2);
             let double = |x| x * 5;
             r * 100 + double(2) + k + local(3)
         }",
        4001007302132018,
    );
    // The callback is `double`, and the function that gets it has a `double` of its own.
    agree(
        "module m
         fn double(x: u64) -> u64 { x * 2 }
         fn ap(f: fn(u64) -> u64, x: u64) -> u64 { let double = |z| z * 7; f(x) + double(1) }
         fn main() -> u64 { ap(double, 3) }",
        13,
    );
}

/// Module qualification selects the function alongside a numeric binding.
#[test]
fn a_qualified_call_survives_a_loop_or_closure_binding() {
    for (body, value) in [
        ("let mut s = 0; for x in [1, 2, 3] { s += m::x(x); } s", 306),
        (
            "let v = [1, 2]; let mut s = 0;
             for x in v.map(|x| x + 1) { s += m::x(x); }
             for x in Range.new(0, 2) { s += m::x(x); }
             s",
            406,
        ),
        ("let v = [10, 20]; v.map(|x| m::x(x)).sum()", 230),
        ("let f = |x| m::x(x); f(3)", 103),
    ] {
        engines::agree_in(
            &format!(
                "module m
                 fn x(n: u64) -> u64 {{ n + 100 }}
                 fn main() -> u64 {{ {body} }}"
            ),
            &[],
            value,
        );
    }
}

#[test]
fn instance_and_associated_calls_keep_distinct_receivers() {
    let program = |body: &str| {
        format!(
            "module m
             struct Foo {{ v: u64 }}
             impl Foo {{
                 fn make(n: u64) -> Foo {{ new Foo {{ v: n }} }}
                 fn len() -> u64 {{ 77 }}
                 fn val() -> u64 {{ 1 }}
             }}
             struct Bar {{ v: u64 }}
             impl Bar {{ fn val(self) -> u64 {{ self.v }} }}
             fn x(n: u64) -> u64 {{ n * 3 }}
             fn main() -> u64 {{ {body} }}"
        )
    };
    for (body, value) in [
        // The local Foo is gone before the call.
        (
            "if false { let Foo = 123; } let p = Foo.make(7); let x = p.v; m::x(x)",
            21,
        ),
        ("let items = [1, 2]; items.len()", 2),
        ("let n = 123; let p = Foo.make(7); p.v + n", 130),
        (
            "let bar = new Bar { v: 40 }; let p = Foo.make(5); p.v + bar.val()",
            45,
        ),
    ] {
        engines::agree_in(&program(body), &[], value);
    }

    let twice = "let mut r = 0; if true { let Foo = 9; r = Foo; }
        let bar = new Bar { v: 40 }; let p = Foo.make(5); r + p.v + bar.val()";
    agree(&program(twice), 54);
}

/// A literal on the right of a struct with a `Drop` impl does not take its drop away.
#[test]
fn a_struct_beside_a_literal_keeps_its_drop() {
    // Wasm has no tables. Both structs of the comparison are dropped.
    runs(
        "module m
         table Log { v: u64 }
         struct G { tag: u64 }
         impl Drop for G { fn drop(self) uses { Log } { Log.insert(self.tag); } }
         fn main() -> u64 uses { Log } {
             let mut n = 0;
             if true { let g = new G { tag: 2 }; if g == new G { tag: [1, 2].len() } { n = 100; } }
             n + Log.len()
         }",
        ALL,
        "102",
    );
}

/// `get` can be a method of any struct, and then it can change something.
#[test]
fn an_index_that_is_a_method_call_runs_once() {
    agree(
        "module m
         struct Cursor { pos: u64 }
         impl Cursor { fn get(mut self) -> u64 { let p = self.pos; self.pos += 1; p } }
         fn main() -> u64 {
             let mut c = new Cursor { pos: 0 }; let mut v = [10, 20, 30];
             v[c.get()] += 5;
             v[0] * 1000 + v[1] * 10 + c.pos
         }",
        15201,
    );
}

/// `v[i] += e` runs `e` before it reads the element, so a fault of `e` comes first.
#[test]
fn a_fault_of_the_value_comes_before_the_one_of_the_index() {
    let source = "module m
        fn main() -> u64 { let z = 0; let mut v: Vec<u64> = []; v[0] += 1 / z; 1 }";
    stops(source, "division by zero", 101);
    let (out, err) = support::cli(source, &["run"], 1);
    assert!(err.contains("div_by_zero"), "{out}{err}");
}

/// The same order holds for a closure, and in each round of a loop.
#[test]
fn a_closure_reads_before_the_later_arguments() {
    let items = "struct Pair { x: u64, y: u64 }
         fn ap(f: fn(u64) -> u64, x: u64) -> u64 { f(1) + x }
         fn size(f: fn(u64) -> u64, v: Vec<u64>) -> u64 { f(1) + v.len() }
         fn five(a: u64, f: fn(u64) -> u64, b: u64, g: fn(u64) -> u64, d: u64) -> u64 {
             a + f(1) * 10 + b + g(2) * 100 + d
         }
         fn renew(mut s: Pair) -> u64 { s = new Pair { x: 99, y: 99 }; 0 }
         fn set(mut n: u64) -> u64 { n = 50; 3 }";
    for (body, value) in [
        (
            "let mut s = new Pair { x: 10, y: 20 };
             let r = ap(|x| s.x + x, renew(mut s));
             r * 1000 + s.x",
            11099,
        ),
        (
            "let r = five(lg(mut c, 1), |x| x + c, lg(mut c, 2), |x| x * 2 + c, lg(mut c, 3));
             r * 1000 + c",
            1626123,
        ),
        // The first round reads 1 and the second one 50.
        (
            "let mut n = 1; let mut i = 0;
             while i < 3 && ap(|x| x + n, set(mut n)) < 20 { i += 1; }
             i",
            1,
        ),
        (
            "let mut n = 1; let mut i = 0; let mut t = 0;
             while i < 2 && size(|x| x + n, [set(mut n)]) > 0 {
                 i += 1; t += size(|x| x + n, [n, set(mut n)]);
             }
             t",
            106,
        ),
    ] {
        agree(&logged(items, body), value);
    }
}

/// `{1}{2}` calculates two parts, and `{{1}}{2}` has the text `{1}` and one part.
#[test]
fn two_comptime_texts_that_look_alike_have_two_values() {
    agree(
        "module m
         fn main() -> u64 {
             let a = comptime(f\"{1}{2}\"); let b = comptime(f\"{{1}}{2}\");
             a.len() * 10 + b.len()
         }",
        24,
    );
}

/// Each call in `comptime` changes its `mut` argument, also a call with the same values.
#[test]
fn comptime_repeats_a_call_that_changes_its_argument() {
    agree(
        "module m
         fn bump(mut x: u64) -> u64 { x += 10; x }
         fn twice() -> u64 {
             let mut a: u64 = 5; let r = bump(mut a);
             let mut b: u64 = 5; let q = bump(mut b);
             a * 100 + b
         }
         fn main() -> u64 { let c = comptime(twice()); c * 10000 + twice() }",
        15151515,
    );
}

/// The interpreter makes the vector each time, and Wasm has no `Mem`.
#[test]
fn a_vector_in_comptime_is_not_made_at_run_time() {
    runs(
        "module m
         fn main() -> u64 uses { Mem } {
             let live = Mem.live_allocs(); let freed = Mem.freed_allocs(); let mut s: u64 = 0;
             for i in 0..5 { s += comptime([10, 20, 30].wrapping_sum()); }
             (Mem.live_allocs() - live + Mem.freed_allocs() - freed) * 1000 + s
         }",
        &ALL[1..],
        "300",
    );
}

/// `i < v.len()` says nothing about `v[i]` when something else can make the vector shorter.
#[test]
fn an_index_is_checked_when_the_vector_gets_shorter_in_the_loop() {
    for body in [
        "for i in 0..v.len() { s += v[i]; v.clear(); }",
        "for i in 0..v.len() { v.clear(); v[i] = 7; }",
        "for i in 0..v.len() { s += v[i]; cut(mut v); }",
        "for i in 0..v.len() { v[i] = 7; cut(mut v); }",
        "let f = |x| if true { v.clear(); x } else { 0 };
         for i in 0..v.len() { s += f(1) + v[i]; }",
        // Another vector with the name.
        "for i in 0..v.len() { let v = [5]; s += v[i]; }",
    ] {
        let source = format!(
            "module m
             fn cut(mut v: Vec<u64>) {{ v.pop(); }}
             fn main() -> u64 {{ let mut v = [1, 2, 3, 4]; let mut s = 0; {body} s }}"
        );
        stops(&source, "out of bounds", 102);
        let (out, err) = support::cli(&source, &["run"], 1);
        assert!(err.contains("out of bounds"), "{source}\n{out}{err}");
    }
}

/// `for x in v` gives the elements that `v` had before the loop.
#[test]
fn a_loop_over_a_vector_does_not_see_what_its_body_changes() {
    let items = "struct Bytes8 { v: Vec<u8> }
         struct Floats { v: Vec<f32> }
         fn bytes() -> Vec<u8> { let mut v = Vec.new_u8(); for i in 1..5 { v.push(i); } v }
         fn floats() -> Vec<f32> {
             let mut v = Vec.new_f32(); v.push(1.0); v.push(2.0); v.push(3.0); v.push(4.0); v
         }
         fn set(mut v: Vec<u64>) -> u64 { v[3] = 100; 0 }";
    let program = |body: &str| format!("module m\n{items}\nfn main() -> u64 {{ {body} }}");
    let numbers = "let mut v = [1, 2, 3, 4]; let mut s = 0;";
    for body in [
        format!("{numbers} for x in v {{ v[3] = 100; s += x; }} s"),
        format!("{numbers} for x in v {{ if x == 2 {{ v.clear(); }} s += x; }} s"),
        // New elements stand where the old ones were.
        format!(
            "{numbers} 
             for x in v {{ if x == 1 {{ v.clear(); for i in 0..4 {{ v.push(9); }} }} s += x; }}
             s"
        ),
        format!("{numbers} for x in v {{ let mut w = v.clone(); w[3] = 100; s += x; }} s"),
        "let mut s = 0; let mut m = Map<u64, Vec<u64>>.new(); m.set(0, [1, 2, 3, 4]);
             let v = m.get(0); for x in v { let mut w = m.get(0); w[3] = 100; s += x; }
             s"
        .to_string(),
        format!("{numbers} for x in v {{ s += x + set(mut v); }} s"),
        "let mut v = bytes(); let mut s = 0; for x in v { v[3] = 100; s += x; } s".to_string(),
        "let mut h = new Bytes8 { v: bytes() }; let mut s = 0;
         for x in h.v { h.v.set(3, 100); s += x; }
         s"
        .to_string(),
        "let mut v = [\"abc\", \"defghij\"]; let mut s = 0;
         for x in v { v[1] = \"\"; s += x.len(); }
         s"
        .to_string(),
    ] {
        agree(&program(&body), 10);
    }

    // Wasm does not build these.
    for body in [
        "let mut h = new Bytes8 { v: bytes() }; let mut s = 0;
         for x in h.v { h.v.pop(); s += x; }
         s",
        "let mut h = new Floats { v: floats() }; let mut s = 0.0;
         for x in h.v { h.v.set(3, 100.0); s += x; }
         if s == 10.0 { 10 } else { 0 }",
        "let mut h = new Floats { v: floats() }; let mut s = 0.0;
         for x in h.v { h.v.pop(); s += x; }
         if s == 10.0 { 10 } else { 0 }",
        "let mut v = floats(); let mut s = 0.0;
         for x in v { v[3] = 100.0; s += x; }
         if s == 10.0 { 10 } else { 0 }",
        "let mut v = [1.5, 8.5]; let mut s = 0.0;
         for x in v { v[1] = 100.0; s += x; }
         if s == 10.0 { 10 } else { 0 }",
    ] {
        runs(&program(body), ALL, "10");
    }
}

/// The change can come through another name, a map, a method or a closure.
#[test]
fn a_loop_over_a_vector_does_not_see_a_change_from_another_place() {
    let map = "let mut m: Map<u64, Vec<u64>> = Map.new(); m.set(0, [10, 20, 30]);
         let v = m[0]; let mut s = 0;";
    let holder = "let mut h = new Holder { v: [10, 20, 30] }; let mut s = 0;";
    for body in [
        "let mut v: Vec<i64> = [-10, -4]; let f = |k| if true { v[1] = -999; k } else { k }; let mut s: i64 = 0;
         for x in v { f(1); s += x; }
         if s == -14 { 60 } else { 0 }"
            .to_string(),
        format!("{map} for x in m[0] {{ m[0].set(1, 999); s += x; }} s"),
        format!("{map} for x in m[0] {{ m[0].clear(); s += x; }} s"),
        format!("{map} for x in v {{ m[0].set(1, 999); s += x; }} s"),
        format!(
            "{map} let f = |k| if true {{ m[0].set(1, 999); k }} else {{ 0 }};
             for x in v {{ s += f(x); }}
             s"
        ),
        // These methods have the names of methods that only read a vector.
        format!("{holder} for x in h.v {{ s += x + h.sum(); }} s"),
        format!("{holder} for x in h.v {{ s += x + h.len(); }} s"),
        format!("{holder} for x in h.v {{ s += x + h.get(1); }} s"),
    ] {
        let source = format!(
            "module m
             struct Holder {{ v: Vec<u64> }}
             impl Holder {{
                 fn sum(mut self) -> u64 {{ self.v.set(1, 999); 0 }}
                 fn len(mut self) -> u64 {{ self.v.clear(); 0 }}
                 fn get(mut self, i: u64) -> u64 {{ self.v.set(i, 999); 0 }}
             }}
             fn main() -> u64 {{ {body} }}"
        );
        agree(&source, 60);
    }
}

/// The elements that a loop keeps for itself have the type of the vector's elements.
#[test]
fn a_loop_over_a_changed_vector_keeps_the_element_type() {
    agree(
        "module m
         fn main() -> u64 {
             let mut v: Vec<i64> = [-10, -4]; let mut s: i64 = 0;
             for x in v { v[1] = -999; if x < 0 { s += x / 2; } }
             if s == -7 { 1 } else { 0 }
         }",
        1,
    );
}

/// Wasm has no `Mem.live_allocs`.
#[test]
fn a_loop_over_a_changed_vector_frees_the_elements_it_keeps() {
    for (items, work) in [
        (
            "fn len(v: Vec<i64>) -> i64 { I64.from_bits(v.len()) }",
            "let v: Vec<i64> = [-10, -4]; let mut w: Vec<i64> = [-1, -2]; let mut s: i64 = 0;
             for x in v { w[0] = -99 + len(v); if x < 0 { s += x / 2; } }
             if s == -7 { 11111 } else { 0 }",
        ),
        (
            "struct Pair { a: u64, b: u64 }
             fn second<T>(mut v: Vec<T>, new: T) -> T {
                 let mut out = new; let mut i: u64 = 0;
                 for x in v { v[1] = new; if i == 1 { out = x; } i += 1; }
                 out
             }",
            "let mut a: Vec<u64> = [10, 250]; let a = second(mut a, 999);
             let mut b: Vec<i64> = [-10, -250]; let b = second(mut b, -999);
             let mut c: Vec<f64> = [1.5, 3.5]; let c = second(mut c, 9.0);
             let mut d: Vec<str> = [\"hi\", \"world\"]; let d = second(mut d, \"x\");
             let mut e: Vec<Pair> = [new Pair { a: 1, b: 2 }, new Pair { a: 7, b: 8 }];
             let e = second(mut e, new Pair { a: 9, b: 9 });
             let mut r: u64 = 0;
             if a == 250 { r += 1; }
             if b < 0 && b / 2 == -125 { r += 10; }
             if c == 3.5 { r += 100; }
             if d.len() == 5 { r += 1000; }
             if e.a == 7 && e.b == 8 { r += 10000; }
             r",
        ),
    ] {
        let source = format!(
            "module m
             {items}
             fn work() -> u64 {{ {work} }}
             fn main() -> u64 uses {{ Mem }} {{
                 let before = Mem.live_allocs(); let r = work();
                 (Mem.live_allocs() - before) * 100000 + r
             }}"
        );
        runs(&source, ALL, "11111");
    }
}

/// Each alternative of `|` can be a variant of a generic enum.
#[test]
fn an_or_pattern_matches_the_variants_of_a_generic_enum() {
    agree(
        "module m
         enum Box<T> { Full { v: T }, Empty, Off }
         fn short(a: Option<u64>) -> u64 { match a { None | Some(_) => 1, _ => 0 } }
         fn long(a: Option<u64>) -> u64 {
             match a { Option<u64>.None | Option<u64>.Some(_) => 1, _ => 0 }
         }
         fn pair(a: Option<u64>, b: u64) -> u64 { match (a, b) { (None | Some(_), 1) => 1, _ => 2 } }
         fn result(a: Result<u64, u64>) -> u64 { match a { Ok(_) | Err(_) => 1, _ => 0 } }
         fn own(a: Box<u64>) -> u64 { match a { Box<u64>.Full | Box<u64>.Empty => 1, _ => 2 } }
         fn main() -> u64 {
             let mut r = short(Some(3)) * 10 + short(None);
             r = r * 100 + long(Some(3)) * 10 + long(None);
             r = r * 1000 + pair(Some(3), 1) * 100 + pair(None, 1) * 10 + pair(None, 3);
             r = r * 100 + result(Ok(3)) * 10 + result(Err(3));
             r * 1000 + own(new Box<u64>.Full { v: 3 }) * 100 + own(Box<u64>.Empty) * 10
                 + own(Box<u64>.Off)
         }",
        111111211112,
    );
}

/// A name in a tuple pattern has the type of its place in the tuple.
#[test]
fn a_str_in_a_tuple_pattern_is_a_str() {
    for (body, value) in [
        (
            "match (\"hello\", 1) { (let y, _) => if y == \"hello\" { y.len() } else { 0 }, }",
            5,
        ),
        (
            "match (1, \"hello\", \"ab\") { (let n, let y, let z) => y.len() * 10 + z.len() + n }",
            53,
        ),
    ] {
        agree(&format!("module m\nfn main() -> u64 {{ {body} }}"), value);
    }
}

const LOG: &str = "effect Log { fn note(x: u64) -> u64; }
    fn note(n: u64) -> u64 uses { Log } { Log.note(n) }";

/// Checks that `main` with each body returns the value, in a program with `Log` and the items.
fn handled(cases: &[(&str, &str, u64)]) {
    for (items, body, value) in cases {
        agree(
            &format!("module m\n{LOG}\n{items}\nfn main() -> u64 uses {{ Task }} {{ {body} }}"),
            *value,
        );
    }
}

/// `handled` for programs with channels, which Wasm does not have.
fn handled_with_tasks(cases: &[(&str, &str, &str)]) {
    for (items, body, value) in cases {
        let source =
            format!("module m\n{LOG}\n{items}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        runs(&source, ALL, value);
    }
}

#[test]
fn an_effect_is_used_in_arenas_loops_closures_texts_and_tasks() {
    handled(&[
        (
            "fn f(n: u64) -> u64 uses { Log } { let mut s: u64 = 0; arena { s = Log.note(n); } s }",
            "handle f(3) with Log { note(x) => x * 10 }",
            30,
        ),
        (
            "fn f() -> u64 uses { Log } { let g = |x| x + Log.note(x); g(1) + g(2) }",
            "handle f() with Log { note(x) => x * 10 }",
            33,
        ),
        (
            "fn f(v: Vec<u64>) -> u64 uses { Log } {
                 let mut s: u64 = 0; for x in v { s += Log.note(x); } s
             }",
            "handle f([1, 2]) with Log { note(x) => x * 2 }",
            6,
        ),
        (
            "fn f() -> u64 uses { Log, Task } {
                 let mut s: u64 = 0; par_for i in 0..50 reduce(+: s) { s += Log.note(i); } s
             }",
            "handle f() with Log { note(x) => x * 2 }",
            2450,
        ),
        (
            "struct P { a: u64 }
             impl P { fn go(self) -> u64 uses { Log } { Log.note(self.a) } }",
            "let p = new P { a: 4 }; handle p.go() with Log { note(x) => x * 3 }",
            12,
        ),
    ]);
    // Wasm does not make a text of a number.
    let text = format!(
        "module m\n{LOG}
         fn f(n: u64) -> u64 uses {{ Log }} {{ let s = f\"{{Log.note(n)}}\"; s.len() }}
         fn main() -> u64 {{ handle f(3) with Log {{ note(x) => x * 10 }} }}"
    );
    runs(&text, ALL, "2");
    handled_with_tasks(&[
        (
            "fn f() -> u64 uses { Log, Task } {
                 let c = Channel<u64>.new(); spawn { c.send(Log.note(1)); } c.recv()
             }",
            "handle f() with Log { note(x) => x * 2 }",
            "2",
        ),
        (
            "",
            "let c = Channel<u64>.new();
             spawn { let r = handle note(1) + 1 with Log { note(x) => x * 2 }; c.send(r); }
             c.recv()",
            "3",
        ),
    ]);
}

#[test]
fn a_recursive_function_can_use_an_effect() {
    handled(&[
        (
            "fn walk(n: u64) -> u64 uses { Log } {
                 if n == 0 { 0 } else { Log.note(n) + walk(n - 1) }
             }",
            "handle walk(3) with Log { note(x) => x * 10 }",
            60,
        ),
        // 4 + 3 * 2 + 2 + 1 * 2 + 1, then 4 * 2 + 3 + 2 * 2 + 1 with another handler.
        (
            "fn even(n: u64) -> u64 uses { Log } {
                 if n == 0 { 1 } else { Log.note(n) + odd(n - 1) }
             }
             fn odd(n: u64) -> u64 uses { Log } {
                 if n == 0 { 0 } else { Log.note(n) * 2 + even(n - 1) }
             }",
            "(handle even(4) with Log { note(x) => x }) * 1000
                 + handle odd(3) with Log { note(x) => x + 1 }",
            15016,
        ),
        // With a callback, too: 6 + 4 + 2, and 2 for each operation.
        (
            "fn walk(f: fn(u64) -> u64, n: u64) -> u64 uses { Log } {
                 if n == 0 { 0 } else { Log.note(f(n)) + walk(f, n - 1) }
             }",
            "let k = 2; handle walk(|x| x * k, 3) with Log { note(x) => x + k }",
            18,
        ),
    ]);
}

/// The arms read the variables from before the `handle`, and an operation in an arm goes to the
/// next handler outside.
#[test]
fn a_handler_arm_uses_what_is_around_the_handle() {
    handled(&[
        (
            "",
            "let k = 5; handle note(3) + 1 with Log { note(x) => x * 10 + k }",
            36,
        ),
        // `k` is 1, 2, 3 and 4 for the arm and 5 at the end.
        (
            "",
            "let mut s = 0; let mut k = 1;
             for i in 0..4 {
                 let r = handle (if true { k = k + 1; note(i) } else { 0 })
                     with Log { note(x) => x + k };
                 s = s * 10 + r;
             }
             s * 10 + k",
            13575,
        ),
        // Each operation adds an element, but changes only its own `n`: 2 + 1 and 3 + 1.
        (
            "",
            "let mut v = [1]; let mut n = 0;
             let r = handle Log.note(3) + Log.note(4) with Log {
                 note(x) => if true { v.push(x); n = n + 1; v.len() + n } else { 0 }
             };
             r * 100 + v.len() * 10 + n",
            730,
        ),
        // 5 + 1, 5 + 2, 6 + 3 and 6 + 4
        (
            "fn ap(g: fn(u64) -> u64 uses { Log }, n: u64) -> u64 uses { Log } { g(n) + g(n + 1) }
             fn run(n: u64) -> u64 uses { Log } { ap(|x| note(x) + Log.note(x), n) }",
            "let mut t: Vec<u64> = Vec.new();
             let r = handle run(5) with Log {
                 note(x) => if true { t.push(x); x + t.len() } else { 0 }
             };
             r * 10 + t.len()",
            324,
        ),
        // 3 * 10 + 1 and 7 * 10 + 1
        (
            "effect Ask { fn q() -> u64; }
             fn f(n: u64) -> u64 uses { Log, Ask } { Log.note(n) + Ask.q() }
             fn g(n: u64) -> u64 uses { Log } { handle f(n) with Ask { q() => Log.note(7) } }",
            "handle handle g(3) with Log { note(x) => Log.note(x) + 1 }
                 with Log { note(x) => x * 10 }",
            102,
        ),
        // 100 + 12 * 100 * 2, then 4 + 4, and 1 + 4 + 9
        (
            "",
            "let a = handle (note(1) + handle note(2) with Log { note(x) => note(x + 10) * 2 })
                 with Log { note(y) => y * 100 };
             let g = |z| handle note(z) with Log { note(x) => x + z };
             let p = handle (if a > 0 { let h = |x| note(x); h(1) + h(2) + h(3) } else { 0 })
                 with Log { note(x) => x * x };
             a * 1000 + g(4) * 100 + p",
            2500814,
        ),
    ]);
    // The arm sends 6 and 8.
    handled_with_tasks(&[(
        "fn two(n: u64) -> u64 uses { Log } { Log.note(n) + Log.note(n + 1) }",
        "let c: Channel<u64> = Channel.new();
         let r = handle two(3) with Log { note(k) => if true { c.send(k * 2); k } else { 0 } };
         r * 1000 + c.recv() * 10 + c.recv()",
        "7068",
    )]);
}

/// `Log.note` is not a callback `Log_note`, and `A_b.c` is not `A.b_c`.
#[test]
fn an_effect_operation_has_a_name_of_its_own() {
    // (5 + 1) * 100 + 5 + 2, two times
    handled(&[
        (
            "fn go(Log_note: fn(u64) -> u64, n: u64) -> u64 uses { Log } {
                 Log_note(n) * 100 + Log.note(n)
             }",
            "let a = 1; let b = 2; handle go(|x| x + a, 5) with Log { note(x) => x + b }",
            607,
        ),
        (
            "effect A_b { fn c(x: u64) -> u64; }
             effect A { fn b_c(x: u64) -> u64; }
             fn go(n: u64) -> u64 uses { A_b, A } { A_b.c(n) * 100 + A.b_c(n) }",
            "let a = 1; let b = 2;
             handle (handle go(5) with A { b_c(x) => x + b }) with A_b { c(x) => x + a }",
            607,
        ),
    ]);
}

/// The arm reads the field from before the `handle`, and the struct drops with its last value.
/// Wasm has no console.
#[test]
fn a_struct_drops_after_a_handler_arm_reads_its_field() {
    let source = "module m
        effect Ask { fn get(k: u64) -> u64; }
        struct D { n: u64 }
        impl Drop for D { fn drop(self) uses { Console } { Console.print(self.n); } }
        fn go() -> u64 uses { Console } {
            let mut d = new D { n: 4 };
            let r = handle (if true { d.n = 7; Ask.get(1) } else { 0 })
                with Ask { get(x) => x + d.n };
            r
        }
        fn main() -> u64 uses { Console } { let r = go(); Console.print(\"end\"); r }";
    for args in ALL {
        let (out, _) = support::cli(source, args, 0);
        let printed: Vec<&str> = (out.lines())
            .filter(|line| *line == "end" || line.parse::<u64>().is_ok())
            .collect();
        assert_eq!(printed, ["7", "end"], "{args:?}\n{out}");
        assert!(out.trim_end().ends_with(" 5"), "{args:?}\n{out}");
    }
}

#[test]
fn a_loop_without_overflow_checks_still_overflows() {
    // The largest step that fits five times, and the next one.
    let fifth = "3689348814741910323";
    let next = "3689348814741910324";
    let max = "18446744073709551615";
    let step = "assert(a <= 5);
        let mut s = 0;
        let mut i = 0;
        while i < a { s = s + b; i = i + 1; }
        s";
    let elements = "let v = [a, b];
        let mut s = 0;
        let mut i = 0;
        while i < v.len() { s = s + v.get(i); i = i + 1; }
        s";
    let bytes = "let mut v: Vec<u8> = Vec.new();
        for k in 0..a { v.push(255); }
        let mut s = b;
        let mut i = 0;
        while i < v.len() { s = s + v.get(i); i = i + 1; }
        s";
    let filter = "assert(a <= 1000);
        let mut n = b;
        let mut i = 0;
        while i < a { if i % 3 == 0 { n = n + 1; } i = i + 1; }
        n";
    let square = "assert(a <= 4294967296); a * a";
    let early = "let mut i = 0;
        while i < a { if i == b { break; } i = i + 1; }
        i - a";
    let last = "let mut i = 18446744073709551610; while i <= a { i = i + 1; } i";
    let wraps = "let mut s = 18446744073709551610;
        let mut i = 0;
        while i < a { s = s + 1; i = i +% 9223372036854775808; }
        s";
    for (body, args, value) in [
        (step, ["5", fifth], Some(u64::MAX)),
        (step, ["5", next], None),
        (elements, [max, "0"], Some(u64::MAX)),
        (elements, [max, "1"], None),
        (bytes, ["100", "18446744073709526115"], Some(u64::MAX)),
        (bytes, ["100", "18446744073709526116"], None),
        (filter, ["1000", "18446744073709551281"], Some(u64::MAX)),
        (filter, ["1000", "18446744073709551282"], None),
        (square, ["4294967295", "0"], Some(18446744065119617025)),
        (square, ["4294967296", "0"], None),
        (early, ["4", "4"], Some(0)),
        (early, ["4", "3"], None),
        (last, ["18446744073709551614", "0"], Some(u64::MAX)),
        (last, [max, "0"], None),
        (wraps, ["0", "0"], Some(u64::MAX - 5)),
        (wraps, [max, "0"], None),
    ] {
        // The compiler does not see the arguments, which come from a vector.
        let source = format!(
            "module sums
             fn f(a: u64, b: u64) -> u64 {{ {body} }}
             fn main() -> u64 {{
                 let args = [{}];
                 if f(args.get(0), args.get(1)) == {} {{ 42 }} else {{ 7 }}
             }}",
            args.join(", "),
            value.unwrap_or(0)
        );
        if value.is_some() {
            agree(&source, 42);
            continue;
        }
        let fault = if body == early {
            "underflow"
        } else {
            "overflow"
        };
        let (_, err) = support::cli(&source, &["run"], 1);
        assert!(err.contains(fault), "{source}\n{err}");
        stops(&source, fault, 101);
    }
}

#[test]
fn checked_access_through_mut_vec_retains_index_faults() {
    for body in ["v.get(i)", "v.set(i, 99); 0"] {
        let source = format!(
            "module m
            fn access(mut v: Vec<u64>, i: u64) -> u64 {{ {body} }}
            fn main() -> u64 {{
                let mut v = Vec.new();
                v.push(7);
                access(mut v, 1)
            }}"
        );
        for args in ALL {
            let jit = args.contains(&"--jit");
            if args[0] == "run" && !jit {
                continue;
            }
            let (out, err) = support::cli(&source, args, if jit { 1 } else { 102 });
            let fault = if jit || args.contains(&"--fast") {
                "index 1 out of bounds (len=1)"
            } else {
                "Vec index out of bounds"
            };
            assert!(
                format!("{out}{err}").contains(fault),
                "{args:?}: {out}{err}"
            );
        }
    }
}
