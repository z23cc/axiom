use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};

fn verify(expr: &str, bound: u64) -> FnVerification {
    let source = format!(
        "pure module folded_threshold
fn five() -> u64 {{ 5 }}
fn below(x: u64) -> bool
    ensures |r| {{ r == (x < {bound}) }}
{{
    x < comptime({expr})
}}
"
    );
    let report = analyze_source(&source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    report
        .tier1
        .into_iter()
        .find(|v| v.fn_name == "below")
        .unwrap()
}

#[test]
fn closed_natural_arithmetic_folds_to_five() {
    for expr in [
        "2 + 3",
        "5 - 0",
        "1 * 5",
        "11 / 2",
        "17 % 6",
        "comptime(1 + 2) * 2 - 1",
        "9223372036854775806 + 1 - 9223372036854775802",
    ] {
        let proof = verify(expr, 5);
        assert_eq!(proof.status, VerifyStatus::Proven, "{expr}: {proof:?}");
        assert!(proof.obligations_checked > 0);
        assert_eq!(proof.obligations_proven, proof.obligations_checked);

        let wrong = verify(expr, 6);
        assert_eq!(wrong.status, VerifyStatus::ProofFailed, "{expr}: {wrong:?}");
        let witness = wrong.counterexample.unwrap();
        assert_eq!(witness.fault, "postcondition_violated");
        assert_eq!(witness.values["x"], "5", "{expr}");
    }
}

#[test]
fn invalid_or_nonconstant_subexpressions_cannot_justify_a_proof() {
    // A final value of five cannot excuse an out-of-range intermediate.
    for expr in [
        "5 + 0 / 0",
        "5 + 0 % 0",
        "(0 - 1) + 6",
        "(9223372036854775807 + 1) - 9223372036854775803",
        "(4611686018427387904 * 2) - 9223372036854775803",
        "9223372036854775808 - 9223372036854775803",
        "x - x + 5",
        "five()",
    ] {
        let proof = verify(expr, 5);
        assert_ne!(proof.status, VerifyStatus::Proven, "{expr}: {proof:?}");
    }
}
