use axiom::check::{check_module, CheckResult};
use axiom::incremental::IncrementalDb;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::synth::diff_verify_modules;
use std::{sync::mpsc, thread, time::Duration};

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
                     fn wrap(self) -> Box<Box<T>> { Box<Box<T>> { v: self } }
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
