use crate::support;
use serde_json::Value;
use support::cli;

const ARGMAX: &str = "pure module scans
fn argmax(v: Vec<u64>, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r < v.len(), v.get(r) >= v.get(k) }
{
    let mut best: u64 = 0;
    let mut i: u64 = 1;
    while i < v.len() decreases { v.len() - i } {
        if v.get(i) > v.get(best) { best = i; }
        i += 1;
    }
    best
}
";

const INVERSION: &str = "pure module scans
fn inversion(v: Vec<u64>, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r > 0, r <= v.len(), r == v.len() || v.get(r - 1) > v.get(r), k == 0 || k >= r || v.get(k - 1) <= v.get(k) }
{
    let mut i: u64 = 1;
    while i < v.len() decreases { v.len() - i } {
        if v.get(i - 1) > v.get(i) { return i; }
        i += 1;
    }
    i
}
";

fn infer(source: &str) -> Value {
    let (out, _) = cli(source, &["infer-specs", "--json"], 0);
    serde_json::from_str(&out).unwrap()
}

fn verify_scan(source: &str) {
    let report = infer(source);
    assert_eq!(report["proven_before"], 0, "{report}");
    assert_eq!(report["proven_after"], 1, "{report}");
    let annotated = report["annotated_source"].as_str().unwrap();
    let (prefix, suffix) = source.split_once(" {\n").unwrap();
    assert!(annotated.starts_with(prefix));
    assert!(annotated.ends_with(suffix));
    let clauses = report["inferred"].as_array().unwrap();
    assert!(!clauses.is_empty());
    for clause in clauses {
        assert_eq!(clause["kind"], "invariant");
        assert_eq!(clause["z3_proven"], true);
        assert!(annotated.contains(clause["clause"].as_str().unwrap()));
    }

    let (checked, _) = cli(annotated, &["check", "--json", "--no-cache"], 0);
    let check: Value = serde_json::from_str(&checked).unwrap();
    assert_eq!(check["tier1_verifications"][0]["status"], "PROVEN");
    let again = infer(annotated);
    assert_eq!(again["inferred_count"], 0);
    assert_eq!(again["annotated_source"], annotated);
}

#[test]
fn argmax_returns_a_valid_index_dominating_any_observed_element() {
    verify_scan(ARGMAX);
}

#[test]
fn first_inversion_or_length_certifies_all_earlier_pairs() {
    verify_scan(INVERSION);
}

#[test]
fn wrong_witness_order_or_progress_publishes_nothing() {
    for bad in [
        ARGMAX.replace("> v.get(best)", "< v.get(best)"),
        ARGMAX.replace("best = i", "best = i + 1"),
        INVERSION.replace("> v.get(i)", ">= v.get(i)"),
        INVERSION.replace("return i;", "return i - 1;"),
        INVERSION.replace("v.len() - i", "v.len()"),
    ] {
        let report = infer(&bad);
        assert_eq!(report["proven_after"], 0, "{report}");
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert_eq!(report["annotated_source"], bad);
    }
}
