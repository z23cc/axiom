use super::*;
use crate::parser::parse_module;

fn check(source: &str) -> CheckResult {
    check_module(&parse_module(source).unwrap())
}

#[test]
fn result_binding_uses_the_declared_return_type() {
    let result = check(
        "module predicates
        fn identity(flag: bool) -> bool ensures |out| { out == flag } { flag }",
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
}

#[test]
fn numeric_ensures_is_not_a_predicate() {
    let result = check(
        "module predicates
        fn identity(x: u64) -> u64 ensures |out| { out } { x }",
    );
    assert!(result.has_errors());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "CONTRACT_NOT_BOOL" && d.symbol == "identity"),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn return_type_mismatch_is_local_to_the_bad_function() {
    let result = check(
        "module returns
        fn good() -> bool { true }
        fn bad() -> u64 { true }",
    );
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|d| d.severity == "ERROR")
        .map(|d| (d.symbol.as_str(), d.code.as_str()))
        .collect();
    assert_eq!(errors, [("bad", "RETURN_TYPE_MISMATCH")]);
}

#[test]
fn trait_impl_signature_conformance_and_duplicates_are_enforced() {
    // 1. Valid impl with Self substitution and primitive target passes cleanly
    let ok = check(
        "module tr_ok
        struct Boxed { v: u64 }
        trait Addable { fn add_one(mut self, delta: u64) -> Self; }
        impl Addable for Boxed {
            fn add_one(mut self, delta: u64) -> Boxed {
                self.v = self.v + delta;
                new Boxed { v: self.v }
            }
        }",
    );
    assert!(!ok.has_errors(), "{:?}", ok.diagnostics);

    // 2. Return type mismatch, param mode mismatch, param count mismatch, unknown method, duplicate impl
    let bad = check(
        "module tr_bad
        struct S { v: u64 }
        trait Calc {
            fn bump(mut self, k: u64) -> u64;
        }
        impl Calc for S {
            fn bump(self, k: i64) -> i64 { -1 }
            fn rogue(self) -> u64 { 0 }
        }
        impl Calc for S {
            fn bump(mut self, k: u64) -> u64 { self.v + k }
        }",
    );
    let codes: Vec<&str> = bad
        .diagnostics
        .iter()
        .filter(|d| d.severity == "ERROR")
        .map(|d| d.code.as_str())
        .collect();
    assert!(
        codes.contains(&"TRAIT_SIGNATURE_MISMATCH"),
        "expected TRAIT_SIGNATURE_MISMATCH: {:?}",
        bad.diagnostics
    );
    assert!(
        codes.contains(&"TRAIT_UNKNOWN_METHOD"),
        "expected TRAIT_UNKNOWN_METHOD: {:?}",
        bad.diagnostics
    );
    assert!(
        codes.contains(&"DUPLICATE_TRAIT_IMPL"),
        "expected DUPLICATE_TRAIT_IMPL: {:?}",
        bad.diagnostics
    );
}
