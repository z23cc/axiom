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
