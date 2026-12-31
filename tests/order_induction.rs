use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};

const LEMMA: &str = include_str!("../examples/index_lookup/transitive.ax");

fn verify(order: &str, claim: &str) -> FnVerification {
    // Specialize only the value comparisons, keeping both index bounds intact.
    let (steps, end) = LEMMA.rsplit_once("v[ids[a]] <= v[ids[b]]").unwrap();
    let steps = steps.replace("]] <= v[", &format!("]] {order} v["));
    let source = format!("{steps}v[ids[a]] {claim} v[ids[b]]{end}");
    let report = analyze_source(&source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    assert_eq!(report.tier1.len(), 1);
    report.tier1.into_iter().next().unwrap()
}

#[test]
fn adjacent_order_extends_to_any_two_positions() {
    for op in ["<=", ">=", "<", ">"] {
        let proof = verify(op, op);
        assert_eq!(proof.status, VerifyStatus::Proven, "{op}: {proof:?}");
        assert!(proof.obligations_checked > 0);
        assert_eq!(proof.obligations_proven, proof.obligations_checked);
    }
}

#[test]
fn ties_cannot_be_excluded_and_strict_order_cannot_be_reversed() {
    for (op, wrong) in [("<=", "<"), (">=", ">"), ("<", ">"), (">", "<")] {
        let proof = verify(op, wrong);
        assert_eq!(proof.status, VerifyStatus::ProofFailed, "{op}: {proof:?}");
        let witness = proof.counterexample.unwrap();
        assert_eq!(witness.fault, "postcondition_violated");
    }
}

#[test]
fn lifting_requires_the_same_projection_and_a_true_adjacent_premise() {
    let (header, _) = LEMMA.split_once("// At the starting").unwrap();
    for (premise, expected) in [
        ("v[ids[k - 1]] <= v[ids[k]]", true),
        ("v[ids[k - 1]] <= v[ids[k]] || k == 1", false),
        ("v[ids[k - 1]] <= v[ids[k - 1]]", false),
        ("v[ids[k]] <= v[ids[k]]", false),
        ("v[ids[k]] <= v[ids[k - 1]]", false),
    ] {
        let text = header.replace("v[ids[k - 1]] <= v[ids[k]]", premise);
        let source = format!("{text} v[ids[a]] <= v[ids[b]] }}");
        let report = analyze_source(&source).unwrap();
        assert!(!report.tier0.has_errors());
        assert_eq!(
            report.tier1[0].status == VerifyStatus::Proven,
            expected,
            "{source}"
        );
    }
}
