use crate::support;

use serde_json::Value;
use support::cli;

const SORT: &str = include_str!("../examples/quantifiers/ordered_sort.ax");

fn infer(source: &str) -> Value {
    let (out, _) = cli(source, &["infer-specs", "--json"], 0);
    serde_json::from_str(&out).unwrap()
}

#[test]
fn sort_order_is_checked_on_the_actual_annotated_function() {
    for op in [">", ">=", "<", "<="] {
        let order = if op.starts_with('<') { ">=" } else { "<=" };
        let source = SORT
            .replace(") > v.get(", &format!(") {op} v.get("))
            .replace("] <= r[k]", &format!("] {order} r[k]"));
        let report = infer(&source);
        assert_eq!(report["proven_after"], 1, "{report}");
        let annotated = report["annotated_source"].as_str().unwrap();
        assert_eq!(annotated.matches(".all(").count(), 3);
        assert!(
            report["inferred"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["z3_proven"] == true && c["kind"] == "invariant")
        );
        let (json, _) = cli(annotated, &["check", "--json", "--no-cache"], 0);
        let check: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(check["proof_coverage"]["proven"], 1);
        let again = infer(annotated);
        assert_eq!(again["inferred_count"], 0);
        assert_eq!(again["annotated_source"], annotated);
    }
}

#[test]
fn no_partial_proof_for_reversed_order_duplicates_or_bad_progress() {
    for source in [
        SORT.replace(") > v.get(", ") < v.get("),
        SORT.replace("] <= r[k]", "] < r[k]"),
        SORT.replace("decreases { j }", "decreases { i }"),
        SORT.replace("v.get(j));", "v.get(j + 1));"),
    ] {
        assert_ne!(source, SORT);
        let report = infer(&source);
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert_eq!(report["annotated_source"], source);
    }
}

const PERMUTATION: &str = include_str!("../examples/quantifiers/permutation_sort.ax");

#[test]
fn preserve_any_key_while_establishing_order() {
    for source in [
        PERMUTATION.to_owned(),
        PERMUTATION
            .replace(") > v.get(", ") <= v.get(")
            .replace("] <= r[k]", "] >= r[k]"),
        PERMUTATION.replace("|x| x == key", "|r| r == key"),
    ] {
        let report = infer(&source);
        assert_eq!(report["proven_after"], 1, "{report}");
        let written = report["annotated_source"].as_str().unwrap();
        assert_eq!(written.matches("old(v.filter(").count(), 3);
        let (json, _) = cli(written, &["check", "--json", "--no-cache"], 0);
        let proof: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(proof["proof_coverage"]["proven"], 1);
        assert_eq!(infer(written)["inferred_count"], 0);
    }
}

#[test]
fn ordered_copy_can_lose_a_duplicate() {
    let broken = PERMUTATION.replace("v.set(j - 1, v.get(j));", "v.set(j - 1, t);");
    assert_ne!(broken, PERMUTATION);
    let weak = broken
        .lines()
        .filter(|line| !line.contains("filter("))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(infer(&weak)["proven_after"], 1);
    let result = infer(&broken);
    assert_eq!(result["inferred_count"], 0);
    assert_eq!(result["annotated_source"], broken);
}
