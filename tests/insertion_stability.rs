use crate::support::changed;
use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus::{ProofFailed, Proven};

const TRACK: &str = include_str!("../examples/insertion_check/stability.ax");

#[test]
fn only_strict_shifts_preserve_all_equal_pairs() {
    for op in [">", "<", ">=", "<="] {
        let source = changed(TRACK, "1] > v[", &format!("1] {op} v["));
        let report = analyze_source(&source).unwrap();
        assert!(!report.tier0.has_errors());
        assert_eq!(report.tier1.len(), 1);
        let f = &report.tier1[0];
        if op.ends_with('=') {
            assert_eq!(f.status, ProofFailed, "{op}: {f:?}");
        } else {
            assert_eq!(f.status, Proven, "{op}: {f:?}");
            assert_eq!(f.obligations_checked, f.obligations_proven);
            assert!(f.obligations_checked > 0);
        }
    }
}

#[test]
fn positions_follow_actual_swaps() {
    for change in ["p = if p == j", "q = if q == j", "v[j] = t;"] {
        let broken = TRACK
            .lines()
            .filter(|line| !line.contains(change))
            .collect::<Vec<_>>()
            .join("\n");
        assert_ne!(broken, TRACK);
        let report = analyze_source(&broken).unwrap();
        assert!(!report.tier0.has_errors());
        assert_eq!(report.tier1[0].status, ProofFailed, "{change}");
    }
}
