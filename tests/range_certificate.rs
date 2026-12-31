use crate::support;

use serde_json::Value;
use support::{cli, workspace};

const SEARCH: &str = include_str!("../examples/partition/search.ax");
const RANGE: &str = include_str!("../examples/partition/range.ax");

#[test]
fn both_searches_and_their_client_must_prove_together() {
    let (out, _) = cli(SEARCH, &["infer-specs", "--json"], 0);
    let report: Value = serde_json::from_str(&out).unwrap();
    let search = report["annotated_source"].as_str().unwrap();
    let check = |source: &str, exit| {
        let (out, _) = workspace(
            source,
            &[("search.ax", search)],
            &["check", "--json", "--no-cache"],
            exit,
        );
        let result: Value = serde_json::from_str(&out).unwrap();
        let rows = result["tier1_verifications"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        for row in rows {
            let client = row["symbol"].as_str().unwrap().contains(".equal_range#");
            assert_eq!(
                row["status"],
                if client && exit != 0 {
                    "PROOF_FAILED"
                } else {
                    "PROVEN"
                },
                "{row}"
            );
        }
    };
    check(RANGE, 0);
    // An unsorted vector can contradict either boundary. Returning no
    // evidence in that case would incorrectly certify the classification.
    check(
        &RANGE.replace("left: k, right: lo - 1", "left: k, right: k"),
        2,
    );
    check(&RANGE.replace("let hi = upper(", "let hi = lower("), 2);
}

#[test]
fn demo_reports_duplicate_range_miss_and_inversion() {
    let demo = include_str!("../examples/partition/demo.ax");
    let (json, _) = cli(SEARCH, &["infer-specs", "--json"], 0);
    let report: Value = serde_json::from_str(&json).unwrap();
    let search = report["annotated_source"].as_str().unwrap();
    let (out, _) = workspace(
        demo,
        &[("range.ax", RANGE), ("search.ax", search)],
        &["run"],
        0,
    );
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}
