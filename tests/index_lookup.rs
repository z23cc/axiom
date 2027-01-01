use crate::support;
use serde_json::Value;
use support::{cli, workspace};

const SEARCH: &str = include_str!("../examples/index_lookup/search.ax");
const SORT: &str = include_str!("../examples/stable_indices/argsort.ax");
const DEMO: &str = include_str!("../examples/index_lookup/demo.ax.in");

fn infer(src: &str) -> Value {
    let (text, _) = cli(src, &["infer-specs", "--json"], 0);
    serde_json::from_str(&text).unwrap()
}

#[test]
fn prove_both_partitions_and_their_client() {
    let report = infer(SEARCH);
    assert_eq!(report["proven_after"], 3, "{report}");
    assert!(
        report["inferred"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["kind"] == "invariant" && r["z3_proven"] == true)
    );
    let written = report["annotated_source"].as_str().unwrap();
    let again = infer(written);
    assert_eq!(again["inferred_count"], 0);
    assert_eq!(again["annotated_source"], written);
    let sorted = infer(SORT);
    let files = [
        ("argsort.ax", sorted["annotated_source"].as_str().unwrap()),
        ("search.ax", written),
    ];
    let (text, _) = workspace(DEMO, &files, &["check", "--no-cache", "--json"], 0);
    let result: Value = serde_json::from_str(&text).unwrap();
    let rows = result["tier1_verifications"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for row in rows {
        if row["symbol"].as_str().unwrap().contains(".main#") {
            continue;
        }
        assert_eq!(row["status"], "PROVEN", "{row}");
        assert_eq!(row["obligations_checked"], row["obligations_proven"]);
    }
    let bad = written.replace("let hi = upper(", "let hi = lower(");
    let (text, _) = cli(&bad, &["check", "--no-cache", "--json"], 2);
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_ne!(result["proof_coverage"]["proven"], 3);
}

#[test]
fn wrong_comparison_missing_order_and_stalls_cannot_certify_the_lower_bound() {
    let (lower, _) = SEARCH.split_once("fn upper").unwrap();
    for bad in [
        lower.replace("v[ids[mid]] < key", "v[ids[mid]] <= key"),
        lower.replace("lo = mid + 1", "lo = mid"),
        lower.replace("v[ids[k - 1]] <= v[ids[k]]", "v[ids[k]] <= v[ids[k]]"),
        lower.replace("ids[k] < v.len()", "ids[k] <= v.len()"),
    ] {
        assert_ne!(lower, bad);
        let report = infer(&bad);
        assert_eq!(report["proven_after"], 0, "{report}");
        assert_eq!(report["annotated_source"], bad);
    }
}
