use crate::support;

use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};
use serde_json::Value;

fn check(function: &str, expected: VerifyStatus) -> FnVerification {
    let report = analyze_source(&format!("module floats\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    let v = report.tier1.into_iter().find(|v| v.fn_name == "f").unwrap();
    assert_eq!(v.status, expected, "{function}: {v:?}");
    v
}

#[test]
fn unguarded_identity_has_a_nan_counterexample() {
    let v = check(
        "fn f(x: f64) -> f64 ensures |r| { r == x } { x }",
        VerifyStatus::ProofFailed,
    );
    let model = v.counterexample.unwrap();
    let hex = model.values["x"].strip_prefix("#x").unwrap();
    assert_eq!(hex.len(), 16);
    assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(f64::from_bits(u64::from_str_radix(hex, 16).unwrap()).is_nan());
}

#[test]
fn excluding_nan_restores_numeric_identities() {
    for body in ["x", "x + 0.0", "x - 0.0", "x * 1.0", "-(-x)"] {
        check(
            &format!(
                "fn f(x: f64) -> f64 requires {{ x == x }}
                 ensures |r| {{ r == x }} {{ {body} }}"
            ),
            VerifyStatus::Proven,
        );
    }
}

#[test]
fn branches_keep_unordered_inputs_separate() {
    let v = check(
        "fn f(x: f64) -> f64 ensures |r| { r >= 0.0 } {
            let y = if x != x { 0.0 } else { x };
            if y < 0.0 { return -y; }
            y
        }",
        VerifyStatus::Proven,
    );
    assert_eq!(v.obligations_proven, 2);
}

#[test]
fn reciprocal_counterexample_preserves_the_zero_sign() {
    let v = check(
        "fn f(x: f64) -> f64 requires { x == 0.0 } ensures |r| { r > 0.0 } { 1.0 / x }",
        VerifyStatus::ProofFailed,
    );
    assert_eq!(v.counterexample.unwrap().values["x"], "#x8000000000000000");
}

#[test]
fn contradictory_nan_precondition_is_rejected() {
    let v = check(
        "fn f(x: f64) -> f64 requires { x != x && x == x } { x }",
        VerifyStatus::ProofFailed,
    );
    assert!(v.note.unwrap().starts_with("UNSATISFIABLE_PRECONDITION"));
    assert!(v.counterexample.is_none());
}

#[test]
fn signed_zeros_compare_equal_but_have_opposite_reciprocals() {
    check(
        "fn f() -> f64 ensures |r| { r == 0.0, 1.0 / r < 0.0, 1.0 / 0.0 > 0.0 } { -0.0 }",
        VerifyStatus::Proven,
    );
}

#[test]
fn zero_divided_by_zero_is_unordered() {
    check(
        "fn f() -> f64 ensures |r| { r != r } { 0.0 / 0.0 }",
        VerifyStatus::Proven,
    );
}

#[test]
fn addition_rounds_a_halfway_result_to_even() {
    check(
        "fn f(x: f64) -> f64 requires { x == 9007199254740992.0 }
         ensures |r| { r == x } { x + 1.0 }",
        VerifyStatus::Proven,
    );
}

#[test]
fn unsupported_float_semantics_fall_back() {
    for function in [
        "fn f(x: f64) -> f64 ensures |r| { r == x } { x % 2.0 }",
        "@fast_math\nfn f(x: f64) -> f64 ensures |r| { r == x } { x + 0.0 }",
    ] {
        check(function, VerifyStatus::FallbackSim);
    }
    check(
        "fn f(x: f64) -> f64 ensures |r| { r == x } { x * x + 1.0 }",
        VerifyStatus::ProofFailed,
    );
}

#[test]
fn multiply_and_add_proves_ieee_rounding_unless_fast_math() {
    let source = "module m
        fn f(a: f64, b: f64, c: f64) -> f64
            requires { a == 1.0000000074505806, b == a, c == -1.0000000149011612 }
            ensures |r| { r == 0.0 }
        { a * b + c }
        fn n(a: f64, b: f64, c: f64) -> f64
            requires { a == 1.0000000074505806, b == a, c == -1.0000000149011612 }
            ensures |r| { r != 0.0 }
        { a * b + c }
        @fast_math
        fn k(a: f64, b: f64, c: f64) -> f64
            requires { a == 1.0000000074505806, b == a, c == -1.0000000149011612 }
            ensures |r| { r == 0.0 }
        { a * b + c }";
    let report = analyze_source(source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    for (name, expected) in [
        ("f", VerifyStatus::Proven),
        ("n", VerifyStatus::ProofFailed),
        ("k", VerifyStatus::FallbackSim),
    ] {
        let v = report.tier1.iter().find(|v| v.fn_name == name).unwrap();
        assert_eq!(v.status, expected, "{name}: {v:?}");
    }
}

const GUARDED: &str = "module floats
    fn f(x: f64) -> f64 requires { x == x } ensures |r| { r == x } { x + 0.0 }";

#[test]
fn prove_accepts_pure_float_contracts() {
    let (out, _) = support::cli(GUARDED, &["prove", "--fn", "f", "--json"], 0);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "PROVEN");
    assert_eq!(report["obligations"], 1);
}

#[test]
fn alethe_explicitly_rejects_float_proofs() {
    let args = ["prove", "--fn", "f", "--json", "--alethe", "bundle"];
    let (out, _) = support::cli(GUARDED, &args, 2);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "ERROR");
    let error = report["error"].as_str().unwrap().to_ascii_lowercase();
    assert!(error.contains("f64") || error.contains("float"), "{report}");
}
