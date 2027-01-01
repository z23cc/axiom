use crate::support;

use serde_json::Value;
use support::{changed, cli};

const LOWER_BOUND: &str = "pure module partition
fn lower_bound(v: Vec<u64>, key: u64) -> u64
    ensures |r| { r <= v.len(), r == 0 || v[r - 1] < key, r == v.len() || v[r] >= key }
{
    let mut lo: u64 = 0;
    let mut hi = v.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if v[mid] < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
";

fn infer(source: &str) -> Value {
    let (out, _) = cli(source, &["infer-specs", "--json"], 0);
    serde_json::from_str(&out).unwrap()
}

fn check(source: &str, name: &str) {
    let (out, _) = cli(source, &["check", "--json", "--no-cache"], 0);
    let checked: Value = serde_json::from_str(&out).unwrap();
    // Option<u64> also introduces helper functions without contracts.
    let symbol = format!(".{name}#");
    let proofs = checked["tier1_verifications"].as_array().unwrap();
    assert!(
        proofs.iter().any(|proof| {
            proof["symbol"].as_str().unwrap().contains(&symbol) && proof["status"] == "PROVEN"
        }),
        "{checked}"
    );
}

fn verify(source: &str, name: &str) {
    let report = infer(source);
    assert_eq!(report["proven_before"], 0, "{report}");
    assert_eq!(report["proven_after"], 1, "{report}");
    let text = report["annotated_source"].as_str().unwrap();
    let clauses = report["inferred"].as_array().unwrap();
    // Keep the signature, contract, handwritten annotations and entire loop body intact.
    let (prefix, body) = source.split_at(source.find("{\n        let ").unwrap());
    let facts: Vec<_> = clauses
        .iter()
        .map(|c| c["clause"].as_str().unwrap())
        .collect();
    let facts = facts.join(", ");
    let added = if prefix.contains("invariant") {
        assert_eq!(changed(text, &format!(", {facts} }}"), " }"), source);
        &facts
    } else {
        let added = text.strip_prefix(prefix.trim_end()).unwrap();
        added.strip_suffix(body).unwrap()
    };
    assert_eq!(added.contains("invariant"), !prefix.contains("invariant"));
    assert!(!added.contains("decreases"));
    assert!(!clauses.is_empty());
    assert_eq!(report["inferred_count"], clauses.len());
    for clause in clauses {
        assert_eq!(clause["fn"], name);
        assert_eq!(clause["kind"], "invariant");
        assert_eq!(clause["z3_proven"], true);
        let fact = clause["clause"].as_str().unwrap();
        assert!(added.contains(fact), "{report}");
        assert!(
            !prefix.contains(fact),
            "repeated a handwritten fact: {fact}"
        );
    }
    check(text, name);
    let again = infer(text);
    assert_eq!(again["inferred_count"], 0, "{again}");
    assert_eq!(again["annotated_source"], text);
}

#[test]
fn infers_both_boundary_witnesses_without_a_written_measure() {
    verify(LOWER_BOUND, "lower_bound");
    let renamed = LOWER_BOUND
        .replace("lower_bound", "cut")
        .replace("lo", "left")
        .replace("hi ", "right ")
        .replace("mid", "pivot")
        .replace("key", "threshold")
        .replace("v:", "data:")
        .replace("v.", "data.")
        .replace("v[", "data[");
    verify(&renamed, "cut");
    let reversed = changed(
        LOWER_BOUND,
        "if v[mid] < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }",
        "if v[mid] >= key { hi = mid; } else { lo = mid + 1; }",
    );
    verify(&reversed, "lower_bound");
}

#[test]
fn completes_handwritten_bounds_and_keeps_the_measure() {
    let partial = LOWER_BOUND.replace(
        "while lo < hi {",
        "while lo < hi invariant { lo <= hi, hi <= v.len() } decreases { hi - lo } // handwritten\n    {",
    );
    verify(&partial, "lower_bound");
}

#[test]
fn reconstructs_the_invariants_of_the_standard_library_search() {
    let library = include_str!("../src/stdlib/std_collections.ax");
    let start = library.find("pub fn binary_search(").unwrap();
    let (function, _) = library[start..].split_once("\n}").unwrap();
    let original = format!("pure module isolated\n{function}\n}}\n");
    check(&original, "binary_search");
    let stripped: String = original
        .split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with("invariant "))
        .collect();
    assert_ne!(stripped, original);
    assert!(stripped.contains("decreases"));
    verify(&stripped, "binary_search");
}

#[test]
fn wrong_partition_stalled_branches_and_unsafe_reads_publish_nothing() {
    for bad in [
        ("v[mid] < key", "v[mid] <= key"),
        ("lo = mid + 1;", "lo = lo;"),
        ("hi = mid;", "hi = hi;"),
        ("lo = mid + 1;", "lo = mid;"),
        ("v[mid]", "v[hi]"),
        ("(hi - lo) / 2", "(hi - lo) / 1"),
        ("v[r - 1] < key", "v[r - 1] > key"),
        ("while lo < hi {", "while lo < hi invariant { lo < hi } {"),
        ("while lo < hi {", "while lo < hi decreases { v.len() } {"),
    ]
    .map(|(from, to)| changed(LOWER_BOUND, from, to))
    {
        let report = infer(&bad);
        assert_eq!(report["proven_after"], 0, "{report}");
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert!(report["inferred"].as_array().unwrap().is_empty());
        assert_eq!(report["annotated_source"], bad);
    }
}
