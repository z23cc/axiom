//! A program has one meaning: every engine returns the same value or stops at the same fault.
#[path = "support/engines.rs"]
mod engines;
mod support;

use engines::{agree, ALL};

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
