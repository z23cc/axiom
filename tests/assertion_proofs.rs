//! An assertion in a body is an obligation where it runs, and a fact after it.

use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};

fn check(functions: &str) -> FnVerification {
    let report = analyze_source(&format!("module assertions\n{functions}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{functions}: {:?}",
        report.tier0.diagnostics
    );
    let f = report.tier1.into_iter().find(|f| f.fn_name == "f");
    f.unwrap_or_else(|| panic!("no proof of f: {functions}"))
}

fn proven(functions: &str) {
    let f = check(functions);
    assert_eq!(f.status, VerifyStatus::Proven, "{functions}: {f:?}");
}

fn refused(functions: &str) {
    let f = check(functions);
    assert_ne!(f.status, VerifyStatus::Proven, "{functions}");
}

#[test]
fn a_true_assertion_is_proven() {
    proven(
        "fn f(lo: u64, hi: u64) -> u64 requires { lo <= hi } ensures |r| { r >= lo, r <= hi } {
            let half: u64 = (hi - lo) / 2;
            assert(half <= hi - lo);
            lo + half
        }",
    );
    proven(
        "fn f(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 1 } {
            let y: u64 = x + 1;
            assert_eq(y, 1 + x);
            y
        }",
    );
    proven(
        "fn f(n: u64) -> u64 ensures |r| { r == n } {
            let mut i: u64 = 0;
            while i < n invariant { i <= n } decreases { n - i } {
                assert(i < n);
                i += 1;
            }
            assert(i == n);
            i
        }",
    );
}

#[test]
fn a_false_assertion_has_a_counterexample() {
    let f = check(
        "fn f(x: u64) -> u64 ensures |r| { r == x } {
            assert(x < 5);
            x
        }",
    );
    assert_eq!(f.status, VerifyStatus::ProofFailed);
    let found = f.counterexample.unwrap();
    assert_eq!(found.fault, "assertion_violated");
    assert_eq!(found.violated_clause, "assertion: (x < 5)");
}

/// The fact holds only where the assertion ran.
#[test]
fn an_assertion_in_a_branch_is_no_fact_outside() {
    for body in [
        "if x < 5 { assert(x < 5); } x",
        "let y: u64 = if x < 5 { assert(x < 5); x } else { x }; y",
        "let mut i: u64 = 0; while i < 1 { if x < 5 { assert(x < 5); } i += 1; } x",
        "let on: bool = x < 5 && { assert(x < 5); true }; x",
    ] {
        let source = format!("fn f(x: u64) -> u64 ensures |r| {{ r < 5 }} {{ {body} }}");
        if analyze_source(&format!("module assertions\n{source}"))
            .is_ok_and(|report| !report.tier0.has_errors())
        {
            refused(&source);
        }
    }
}

/// A call of `part` can stop the program, so `f` has that fault.
#[test]
fn the_caller_does_not_assume_what_a_called_function_asserts() {
    refused(
        "fn part(x: u64) -> u64 { assert(x < 5); x }
         fn f(x: u64) -> u64 ensures |r| { r < 5 } { part(x) }",
    );
}

#[test]
fn a_fault_in_an_assertion_is_a_fault() {
    refused("fn f(v: Vec<u64>, k: u64) -> u64 ensures |r| { r == k } { assert(v[k] == v[k]); k }");
    refused("fn f(x: u64) -> u64 ensures |r| { r == x } { assert(x + 1 > x); x }");
}
