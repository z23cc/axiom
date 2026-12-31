use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus::{ProofFailed, Proven};

const LEMMAS: &str = include_str!("../examples/insertion_check/induction.ax");

#[test]
fn each_induction_case_is_proven_and_the_bridge_is_necessary() {
    let report = analyze_source(LEMMAS).unwrap();
    assert!(!report.tier0.has_errors());
    assert_eq!(report.tier1.len(), 5);
    for f in report.tier1 {
        assert_eq!(f.status, Proven, "{f:?}");
        assert!(f.obligations_proven > 0);
    }
    for (name, from, to) in [
        ("shift", "j == i || v.get(j - 1) <= v.get(j + 1),", ""),
        ("shift", "v.set(j, t);", "v.set(j, v.get(j - 1));"),
        (
            "shift",
            "v.set(j, t);",
            "v.set(j, t); if j > 2 { v.set(0, t); }",
        ),
        ("advance", "    i + 1", "    i"),
        ("advance", "!(j > 0 && v.get(j - 1) > v.get(j))", "true"),
    ] {
        let bad = LEMMAS.replace(from, to);
        let report = analyze_source(&bad).unwrap();
        assert!(!report.tier0.has_errors());
        let failed = report.tier1.iter().find(|f| f.fn_name == name).unwrap();
        assert_eq!(failed.status, ProofFailed, "{from}: {failed:?}");
    }
}
