use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};

fn verify(body: &str, claim: &str, bound: &str) -> FnVerification {
    let src = format!(
        "module m\nfn apply(x: u64) -> u64 requires {{ {bound} }} ensures |r| {{ {claim} }} {{ {body} }}"
    );
    let r = analyze_source(&src).unwrap();
    assert!(!r.tier0.has_errors(), "{src}: {:?}", r.tier0.diagnostics);
    r.tier1.into_iter().next().unwrap()
}

#[derive(serde::Deserialize)]
struct Pair {
    body: String,
    claim: String,
    wrong: String,
    witness: u64,
}

#[test]
fn immediately_called_words_preserve_proofs_and_refutations() {
    let rows: Vec<Pair> =
        serde_json::from_str(include_str!("../bench/syntax/closures.json")).unwrap();
    assert_eq!(rows.len(), 32);
    for row in rows {
        let body = format!("let f = |v| {}; f(x)", row.body);
        let good = verify(&body, &row.claim, "x <= 100");
        assert_eq!(good.status, VerifyStatus::Proven, "{body}: {good:?}");
        assert!(good.obligations_checked > 0);
        assert_eq!(good.obligations_proven, good.obligations_checked);
        assert!(row.witness <= 100);
        for domain in ["x <= 100".to_owned(), format!("x == {}", row.witness)] {
            let bad = verify(&body, &row.wrong, &domain);
            assert_eq!(bad.status, VerifyStatus::ProofFailed, "{body}: {bad:?}");
            assert_eq!(bad.counterexample.unwrap().fault, "postcondition_violated");
        }
    }
}

#[test]
fn shadowing_is_local_and_unsafe_operations_still_fail() {
    let good = verify("let f = |x| x + 1; f(x)", "r == x + 1", "x <= 10");
    assert_eq!(good.status, VerifyStatus::Proven, "{good:?}");
    for expr in ["1 / v", "v - 1", "v + 1"] {
        let bad = verify(
            &format!("let f = |v| {expr}; f(x)"),
            "r == r",
            "x <= U64.MAX",
        );
        assert_eq!(bad.status, VerifyStatus::ProofFailed, "{expr}: {bad:?}");
    }
    for body in ["let f = |v| x + v; f(x)", "let f = |v| v; let y = x; f(y)"] {
        assert_ne!(
            verify(body, "r == x + 1", "x <= 10").status,
            VerifyStatus::Proven
        );
    }
}

#[test]
fn captured_values_remain_distinct_from_shadowing_parameters() {
    let good = verify(
        "let y = x + 1; let f = |x| x + y; f(y)",
        "r == 2 * (x + 1)",
        "x <= 10",
    );
    assert_eq!(good.status, VerifyStatus::Proven, "{good:?}");
    let unsafe_division = verify(
        "let y = x + 1; let f = |v| v / x; f(y)",
        "r == r",
        "x <= 10",
    );
    assert_eq!(
        unsafe_division.status,
        VerifyStatus::ProofFailed,
        "{unsafe_division:?}"
    );
}
