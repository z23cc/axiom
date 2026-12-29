use axiom::acp::{analyze_source, render_check_json};
use axiom::incremental::IncrementalDb;
use axiom::infer_specs::infer_specs_source;
use axiom::parser::parse_module;
use axiom::smt::{FnVerification, VerifyStatus};

fn check(function: &str) -> FnVerification {
    let report = analyze_source(&format!("module entry\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    report.tier1.into_iter().find(|v| v.fn_name == "f").unwrap()
}

#[test]
fn contradictory_entry_cannot_prove_a_body_or_hide_behind_no_obligations() {
    for function in [
        "fn f(x: u64) -> u64 requires { x < 3, x >= 3 } ensures |r| { r != x } { x }",
        "fn f(x: u64) -> u64 requires { x < 0 } { x }",
        "fn f() -> u64 requires { false } { 42 }",
        "type Positive = u64 where self > 0;
         fn f(x: Positive) -> u64 requires { x == 0 } { x }",
        "type Impossible = u64 where self < 0;
         fn f(x: Impossible) -> u64 ensures |r| { r == x } { x }",
    ] {
        let v = check(function);
        assert_eq!(v.status, VerifyStatus::ProofFailed, "{function}: {v:?}");
        assert!(v.note.unwrap().starts_with("UNSATISFIABLE_PRECONDITION"));
        assert!(v.counterexample.is_none());
        assert_eq!((v.obligations_checked, v.obligations_proven), (0, 0));
    }
    let report = analyze_source("module m\nfn f() -> u64 requires { false } { 42 }").unwrap();
    let json: serde_json::Value = serde_json::from_str(&render_check_json(&report)).unwrap();
    assert_eq!(json["status"], "PROOF_FAILED");
    let v = &json["tier1_verifications"][0];
    assert!(v["note"]
        .as_str()
        .unwrap()
        .contains("UNSATISFIABLE_PRECONDITION"));
    assert!(v["counterexample"].is_null());
}

#[test]
fn satisfiability_does_not_count_as_proving_a_contract() {
    let v = check("fn f(x: u64) -> u64 requires { x == 5 } { x }");
    assert_eq!(v.status, VerifyStatus::Unchecked);
    assert_eq!((v.obligations_checked, v.obligations_proven), (0, 0));
    let v = check("fn f(x: u64) -> u64 requires { x == 5 } ensures |r| { r == 5 } { x }");
    assert_eq!(v.status, VerifyStatus::Proven);
    assert_eq!((v.obligations_checked, v.obligations_proven), (1, 1));
    let v = check("fn f(x: u64) -> u64 requires { x == 5 } ensures |r| { r == 6 } { x }");
    assert_eq!(v.status, VerifyStatus::ProofFailed);
    assert_eq!(v.counterexample.unwrap().values["x"], "5");
}

#[test]
fn editing_a_precondition_invalidates_the_proof_and_rechecks_failed_entries() {
    let src = "module cached\nfn f(x: u64) -> u64 requires { x > 0 } ensures |r| { r == x } { x }";
    let valid = parse_module(src).unwrap();
    let invalid = parse_module(&src.replace("x > 0", "x > 0, x == 0")).unwrap();
    let mut db = IncrementalDb::new();
    let first = db.check_incremental(&valid);
    assert_eq!(first.verifications[0].status, VerifyStatus::Proven);
    assert_eq!(db.check_incremental(&valid).z3_invocations, 0);
    for _ in 0..2 {
        let result = db.check_incremental(&invalid);
        assert_eq!(result.verifications[0].status, VerifyStatus::ProofFailed);
        assert_eq!((result.cache_hits, result.z3_invocations), (0, 1));
    }
    assert_eq!(db.check_incremental(&valid).cache_hits, 1);
}

#[test]
fn inference_rejects_contradictions_in_existing_and_candidate_requires() {
    let r = infer_specs_source(
        "module infer
         fn impossible(x: u64) -> u64 requires { x == 1, x == 2 } { x }
         test \"between\" { assert_eq(1, 1); }
         fn invalid_div(d: u64) -> u64 requires { d == 0 } { 10 / d }
         fn valid_div(d: u64) -> u64 { 10 / d }",
    )
    .unwrap();
    assert!(r.inferred.iter().all(|c| c.fn_name == "valid_div"), "{r:?}");
    assert!(
        r.inferred
            .iter()
            .any(|c| c.kind == "requires" && c.clause == "d != 0"),
        "{r:?}"
    );
    assert_eq!(r.proven_after, 1);
}

#[test]
fn signed_checked_arithmetic_has_an_independent_safety_obligation() {
    for body in [
        "x + 1",
        "x - 1",
        "x * 2",
        "let mut y = x; y += 1; y",
        "let mut y = x; y -= 1; y",
    ] {
        let v = check(&format!(
            "fn f(x: i64) -> i64 ensures |r| {{ true }} {{ {body} }}"
        ));
        assert_eq!(v.status, VerifyStatus::ProofFailed, "{body}: {v:?}");
        assert!(v.counterexample.unwrap().fault.starts_with("i64_overflow"));
    }
    for (body, expected) in [
        ("x / -1", "-9223372036854775808"),
        ("x % -1", "0"),
        ("x -% 1", "9223372036854775807"),
        ("x *% -1", "-9223372036854775808"),
        ("x +% -1", "9223372036854775807"),
        ("x + 1", "-9223372036854775807"),
    ] {
        let v = check(&format!(
            "fn f(x: i64) -> i64 requires {{ x == -9223372036854775808 }}
             ensures |r| {{ r == {expected} }} {{ {body} }}"
        ));
        assert_eq!(v.status, VerifyStatus::Proven, "{body}: {v:?}");
    }
}
