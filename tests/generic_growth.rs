use crate::support;
use axiom::check::{CheckResult, check_module};
use axiom::incremental::IncrementalDb;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::synth::diff_verify_modules;
use std::{sync::mpsc, thread, time::Duration};
use support::cli;

const GROWING_BOX: &str = "struct Box<T> { v: T, w: Vec<Box<Box<T>>> }";
const BOX_PATH: &str = "Box<T> -> Box<Box<T>>";

fn program(items: &str) -> String {
    format!("module m\n{items}\nfn main() -> u64 {{ 1 }}\n")
}

fn used_box() -> String {
    program(&format!(
        "{GROWING_BOX}\nfn f(b: Box<u64>) -> u64 {{ b.v }}"
    ))
}

fn within_minute(run: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        run();
        let _ = tx.send(());
    });
    if let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(Duration::from_secs(60)) {
        panic!("generic type processing did not finish within 60 seconds");
    }
    worker.join().unwrap();
}

fn assert_growth(check: &CheckResult, line: usize, place: &str, path: &str) {
    assert_eq!(check.diagnostics.len(), 1, "{place}: {path}\n{check:?}");
    let d = &check.diagnostics[0];
    assert_eq!(d.code, "ENDLESS_GENERIC_TYPE", "{d:?}");
    assert_eq!(d.severity, "ERROR", "{d:?}");
    assert_eq!(d.symbol, path.split_once('<').unwrap().0, "{d:?}");
    assert_eq!(d.line, line, "{d:?}");
    assert!(d.message.starts_with(place), "expected {place}: {d:?}");
    assert!(
        d.message.contains(&format!("{path} -> ...")),
        "expected {path}: {d:?}"
    );
}

#[test]
fn endless_growth_points_to_the_field_or_method() {
    within_minute(|| {
        for (items, line, place, path) in [
            (GROWING_BOX, 2, "field `w`", BOX_PATH),
            (
                "struct N<T> { v: T,
                     w: Vec<N<Vec<T>>> }
                 fn f(b: N<u64>) -> u64 { b.v }",
                3,
                "field `w`",
                "N<T> -> N<Vec<T>>",
            ),
            (
                "struct N<T> { v: T, w: Vec<N<Tainted<T>>> }",
                2,
                "field `w`",
                "N<T> -> N<Tainted<T>>",
            ),
            (
                "struct Box<T> { v: T }
                 enum Nest<T> { Nil, Cons { v: T, next: Vec<Nest<Box<T>>> } }",
                3,
                "field `next`",
                "Nest<T> -> Nest<Box<T>>",
            ),
            (
                "struct P<T> { v: T, w: Vec<Q<Vec<T>>> }
                 struct Q<U> { v: U, w: Vec<P<U>> }",
                2,
                "field `w`",
                "P<T> -> Q<Vec<T>> -> P<Vec<T>>",
            ),
            (
                "struct R<X, Y> { x: X, y: Y, w: Vec<R<Y, Vec<X>>> }",
                2,
                "field `w`",
                "R<X,Y> -> R<Y,Vec<X>> -> R<Vec<X>,Vec<Y>>",
            ),
            (
                "struct Box<T> { v: T }
                 impl<T> Box<T> {
                     fn wrap(self) -> Box<Box<T>> { new Box<Box<T>> { v: self } }
                 }",
                4,
                "method `wrap`",
                BOX_PATH,
            ),
            (
                "struct Box<T> { v: T }
                 impl<T> Box<T> {
                     fn n(self) -> u64 { let x: Vec<Box<Box<T>>> = Vec.new(); 1 }
                 }",
                4,
                "method `n`",
                BOX_PATH,
            ),
        ] {
            let m = parse_module(&program(items)).unwrap();
            assert_growth(&check_module(&m), line, place, path);
        }
    });
}

#[test]
fn finite_generic_types_are_checked_and_specialized() {
    within_minute(|| {
        for items in [
            "struct L<T> { v: T, next: Vec<L<T>> }
             fn f(b: L<u64>) -> u64 { b.v }",
            "struct L<T> { v: T, next: Vec<L<Vec<u64>>> }
             fn f(b: L<bool>) -> u64 { 1 }",
            "struct R<X, Y> { x: X, w: Vec<R<Y, X>> }
             fn f(b: R<u64, bool>) -> u64 { b.x }",
            "struct Box<T> { v: T }
             struct R<X, Y> { x: X, w: Vec<R<u64, Box<X>>> }
             fn f(b: R<u64, bool>) -> u64 { b.x }",
            "struct Box<T> { v: T }
             struct O<T> { b: Box<Box<Box<T>>> }
             fn f(b: O<u64>) -> u64 { b.b.v.v.v }",
            "struct Duo<A, B> { x: A, y: Vec<Duo<B, u64>> }
             impl<R> Duo<R, Vec<R>> { fn f(self) -> u64 { 1 } }
             fn use0(d: Duo<u64, str>) -> u64 { 1 }",
        ] {
            let mut m = parse_module(&program(items)).unwrap();
            let check = check_module(&m);
            assert!(!check.has_errors(), "{items}\n{check:?}");
            let stats = specialize_module(&mut m);
            assert!(stats.generic_types_monomorphized > 0, "{items}\n{stats:?}");
        }
    });
}

#[test]
fn growth_checks_follow_the_last_place_of_a_type_parameter() {
    use axiom::runtime::{Interpreter, Value};

    within_minute(|| {
        let source = "module m
             struct Duo<A, B> { x: A, y: B }
             impl<T> Duo<T, T> {
                 fn f(self) -> u64 { let z: Vec<Duo<Vec<T>, u64>> = Vec.new(); 1 }
             }
             fn main() -> u64 { let d = new Duo<u64,u64>{x: 1, y: 2}; d.f() }";
        let m = parse_module(source).unwrap();
        let check = check_module(&m);
        assert!(!check.has_errors(), "{source}\n{check:?}");
        let result = Interpreter::new(&m, 0).call_fn("main", &mut []).unwrap();
        assert_eq!(result, Value::U64(1), "{source}");
    });
}

#[test]
fn growth_checks_follow_every_impl_of_a_type() {
    within_minute(|| {
        let source = program(
            "struct Box<T> { v: T }
             impl<T> Box<T> { fn a(self) -> u64 { 1 } }
             impl<T> Box<T> {
                 fn b(self) -> u64 { let x: Vec<Box<Vec<T>>> = Vec.new(); 2 }
             }
             fn f(b: Box<u64>) -> u64 { b.a() }",
        );
        let check = check_module(&parse_module(&source).unwrap());
        let codes: Vec<_> = check.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["ENDLESS_GENERIC_TYPE"], "{check:?}");
    });
}

#[test]
fn long_growth_cycles_have_bounded_diagnostics() {
    use std::fmt::Write;

    within_minute(|| {
        // Catch an unbounded message before the 27-step cycle doubles its type 27 times.
        for count in [10, 27] {
            let mut items = String::from("struct P<A, B> { a: A, b: B }\n");
            for i in 0..count {
                let next = (i + 1) % count;
                writeln!(items, "struct S{i}<T> {{ v: T, w: Vec<S{next}<P<T, T>>> }}").unwrap();
            }
            let m = parse_module(&program(&items)).unwrap();
            let check = check_module(&m);
            assert!(check.has_errors(), "{items}");
            for d in check.diagnostics {
                assert_eq!(d.code, "ENDLESS_GENERIC_TYPE");
                let len = d.message.chars().count();
                assert!(len < 1000, "{}: {len} characters", d.symbol);
            }
        }
    });
}

#[test]
fn alias_cycle_and_endless_growth_are_reported_together() {
    within_minute(|| {
        let source = program(&format!("type A = B; type B = A;\n{GROWING_BOX}"));
        let check = check_module(&parse_module(&source).unwrap());
        let mut errors: Vec<_> = check
            .diagnostics
            .iter()
            .map(|d| {
                assert_eq!(d.severity, "ERROR", "{d:?}");
                (d.code.as_str(), d.symbol.as_str())
            })
            .collect();
        errors.sort_unstable();
        assert_eq!(
            errors,
            [
                ("ENDLESS_GENERIC_TYPE", "Box"),
                ("RECURSIVE_TYPE_ALIAS", "A")
            ]
        );
    });
}

#[test]
fn diff_verification_terminates_on_endless_growth() {
    within_minute(|| {
        let source = used_box();
        diff_verify_modules(&source, &source).unwrap();
    });
}

#[test]
fn incremental_check_skips_proofs_on_endless_growth() {
    within_minute(|| {
        let m = parse_module(&used_box()).unwrap();
        let report = IncrementalDb::new().check_incremental(&m);
        assert_growth(&report.tier0, 2, "field `w`", BOX_PATH);
        assert!(report.verifications.is_empty(), "{report:?}");
    });
}

#[test]
fn growing_calls_in_generic_struct_modules_are_rejected() {
    for source in [
        "module m
         struct Box<T> { v: T }
         fn f<T>(x: T, n: u64) -> u64 { if n == 0 { 0 } else { g(new Box<T> { v: x }, n - 1) } }
         fn g<U>(x: U, n: u64) -> u64 { if n == 0 { 0 } else { f(x, n - 1) } }
         fn main() -> u64 { f(1, 3) }",
        "module m
         struct Box<T> { v: T }
         struct Opt<T> { v: T }
         fn f<T>(x: T, n: u64) -> u64 { if n == 0 { 0 } else { let a = new Box<T> { v: x }; let b = Vec<T>.new(); f(a, n - 1) + f(b, n - 1) } }
         fn main() -> u64 { f(1, 3) }",
        r#"module m
         struct Box<T> { v: T }
         fn f<A, B, C>(a: A, b: B, c: C, n: u64) -> u64 { if n == 0 { 0 } else { f(b, a, c, n - 1) + f(b, c, a, n - 1) + f(new Box<A> { v: a }, b, c, n - 1) } }
         fn main() -> u64 { f(1, "a", true, 3) }"#,
        "module m
         struct Duo<A, B> { a: A, b: B }
         fn f<T>(x: T, y: T, n: u64) -> u64 { if n == 0 { 0 } else { f(new Duo<T, T> { a: x, b: y }, new Duo<T, T> { a: x, b: y }, n - 1) } }
         fn main() -> u64 { f(1, 2, 3) }",
        r#"module m
         struct Box<T> { v: T }
         fn f<A, B, C, D, E>(a: A, b: B, c: C, d: D, e: E, n: u64) -> u64 { if n == 0 { 0 } else { f(b, a, c, d, e, n - 1) + f(b, c, d, e, a, n - 1) + f(new Box<A> { v: a }, b, c, d, e, n - 1) } }
         fn main() -> u64 { f(1, "a", true, 1.5, Vec<str>.new(), 3) }"#,
        "module m
         struct Box<T> { v: T }
         struct Two<A, B> { a: A, b: B }
         fn div<T>(v: T, c: T) -> T { v / c }
         fn f0<A, B>(a: A, b: B, y: i64, n: u64) -> i64 { if n == 0 { div(y, 2) } else { f1(taint(a), b, y + (4), n - 1) + f2([a], b, y + (9), n - 1) + f2(new Box<B> { v: b }, taint([a]), y + (3), n - 1) } }
         fn f1<A, B>(a: A, b: B, y: i64, n: u64) -> i64 { if n == 0 { div(y, 3) } else { f0(new Box<B> { v: b }, a, y + (7), n - 1) } }
         fn f2<A, B>(a: A, b: B, y: i64, n: u64) -> i64 { if n == 0 { div(y, 5) } else { f2([b], new Two<A, u64> { a: a, b: 1 }, y + (-3), n - 1) + f0(taint([b]), taint([a]), y + (-2), n - 1) + f2(new Two<B, u64> { a: b, b: 1 }, taint([a]), y + (4), n - 1) } }
         fn main() -> i64 { f0(1, true, 24, 5) }",
    ] {
        let (out, _) = cli(source, &["check"], 2);
        assert!(out.contains("[ENDLESS_GENERIC_FN]"), "{source}\n{out}");
    }
}

#[test]
fn other_copies_of_a_function_with_an_endless_call_are_still_checked() {
    let source = "module m
        struct S { v: Vec<u64> }
        fn f<T>(x: T, n: u64) -> u64 {
            let y = x;
            if n == 0 { 0 } else {
                let v: Vec<T> = Vec<T>.new();
                f(v, n - 1) + f(new S { v: Vec.new() }, n - 1)
            }
        }
        fn main() -> u64 { f(1, 2) }";
    let (out, _) = cli(source, &["check"], 2);
    assert!(out.contains("[DROP_ALIAS]"), "{out}");
}

#[test]
fn growing_calls_can_run_without_native_specialization() {
    for source in [
        "module m
         fn f<T>(x: T, n: u64) -> u64 { let v: Vec<T> = Vec.new(); if n == 0 { 0 } else { f(v, n - 1) } }
         fn main() -> u64 { f(1, 3) }",
        "module m
         fn f<T>(x: T, n: u64) -> u64 { if n == 0 { 0 } else { let y: T | str = x; f(y, n - 1) } }
         fn main() -> u64 { f(1, 3) }",
    ] {
        let (out, _) = cli(source, &["run"], 0);
        assert!(out.trim_end().ends_with("=> 0"), "{out}");
        #[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_arch = "x86_64")))]
        {
            let (_, err) = cli(source, &["run", "--jit"], 1);
            assert!(err.contains("unknown fn 'f'"), "{err}");
        }
    }
    for (source, value) in [
        (r#"module m
          struct Box<T> { v: T }
          fn f<T>(x: T, n: u64) -> u64 { if n == 0 { 0 } else { f(new Box<u64> { v: 1 }, n - 1) } }
          fn s<A, B>(a: A, b: B, n: u64) -> u64 { if n == 0 { 7 } else { s(b, a, n - 1) } }
          fn main() -> u64 { f("a", 3) + s(1, "x", 3) }"#, 7),
        ("module m
          struct Box<T> { v: T }
          fn f<T>(x: T, n: u64) -> u64 { if n == 0 { 0 } else { f(new Box<T> { v: x }, n - 1) } }
          fn main() -> u64 { 5 }", 5),
        (r#"module m
          struct Box<T> { v: T }
          fn f<A, B, C, D, E>(a: A, b: B, c: C, d: D, e: E, n: u64) -> u64 { if n == 0 { 0 } else { f(b, a, c, d, e, n - 1) + f(b, c, d, e, a, n - 1) } }
          fn main() -> u64 { f(1, "a", true, 1.5, Vec<str>.new(), 3) }"#, 0),
        ("module m
          fn half<T>(v: T) -> T { v / 2 }
          fn rec<T>(take x: T, y: i64, n: u64) -> i64 {
              if n == 0 { half(y) } else { if n % 2 == 0 { rec(take taint(x), y, n - 1) } else { rec(take [x], y, n - 1) } }
          }
          fn main() -> i64 { rec(take 7, -9, 45) + half(-7) }", -7),
    ] {
        let (out, _) = cli(source, &["run"], 0);
        assert!(out.trim_end().ends_with(&format!("=> {value}")), "{source}\n{out}");
    }
}
