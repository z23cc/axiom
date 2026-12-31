use crate::support;

use serde_json::Value;
use support::cli;

const MAXIMUM: &str = "pure module scans
fn maximum(v: Vec<u64>, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r >= v.get(k) }
{
    let mut best: u64 = 0;
    let mut i: u64 = 0;
    while i < v.len() {
        if v.get(i) > best { best = v.get(i); }
        i += 1;
    }
    best
}
";

const LOCATE: &str = "pure module scans
fn locate(v: Vec<u64>, x: u64, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r <= v.len(), r == v.len() || v.get(r) == x, k >= r || v.get(k) != x }
{
    let mut i: u64 = 0;
    while i < v.len() {
        if v.get(i) == x { return i; }
        i += 1;
    }
    i
}
";

const COPY: &str = "pure module scans
fn copy(v: Vec<u64>, k: u64) -> Vec<u64>
    requires { k < v.len() }
    ensures |r| { r.len() == v.len(), r.get(k) == v.get(k) }
{
    let mut out = Vec.new();
    let mut i: u64 = 0;
    while i < v.len() {
        out.push(v.get(i));
        i += 1;
    }
    out
}
";

fn infer(source: &str) -> Value {
    let (out, _) = cli(source, &["infer-specs", "--json"], 0);
    serde_json::from_str(&out).unwrap()
}

fn verify(source: &str, name: &str) {
    let report = infer(source);
    assert_eq!(report["total_fns"], 1);
    assert_eq!(report["proven_before"], 0, "{report}");
    assert_eq!(report["proven_after"], 1, "{report}");
    let added = report["inferred"].as_array().unwrap();
    assert!(!added.is_empty());
    assert_eq!(report["inferred_count"], added.len());

    // Only the gap before the loop body can change, including on partial input.
    let text = report["annotated_source"].as_str().unwrap();
    let (header, body) = source.split_once(" {\n").unwrap();
    let inserted = text
        .strip_prefix(header)
        .unwrap()
        .strip_suffix(body)
        .unwrap();
    assert!(inserted.contains("invariant"));
    assert!(!inserted.contains("decreases"));
    for clause in added {
        assert_eq!(clause["fn"], name);
        assert_eq!(clause["kind"], "invariant");
        assert_eq!(clause["z3_proven"], true);
        assert!(
            inserted.contains(clause["clause"].as_str().unwrap()),
            "{report}"
        );
    }

    let (checked, _) = cli(text, &["check", "--json", "--no-cache"], 0);
    let checked: Value = serde_json::from_str(&checked).unwrap();
    assert_eq!(checked["proof_coverage"]["proven"], 1, "{checked}");
    let again = infer(text);
    assert_eq!(again["inferred_count"], 0);
    assert_eq!(again["annotated_source"], text);
}

#[test]
fn proves_maximum_first_match_and_copy_at_an_arbitrary_index() {
    for (source, name) in [(MAXIMUM, "maximum"), (LOCATE, "locate"), (COPY, "copy")] {
        verify(source, name);
    }
}

#[test]
fn completes_the_copy_proof_without_replacing_handwritten_facts() {
    let partial = COPY.replace(
        "while i < v.len() {",
        "while i < v.len() invariant { i <= v.len(), out.len() == i } decreases { v.len() - i } {",
    );
    verify(&partial, "copy");
}

#[test]
fn invalid_or_stalled_scans_never_publish_partial_facts() {
    for bad in [
        MAXIMUM.replace("> best", "< best"),
        LOCATE.replace("if v.get(i) == x", "if v.get(i) != x"),
        COPY.replace("out.push(v.get(i))", "out.push(0)"),
        COPY.replace("out.push(v.get(i))", "out.push(v.get(i + 1))"),
        MAXIMUM.replace("k < v.len()", "k <= v.len()"),
        MAXIMUM.replace(
            "while i < v.len() {",
            "while i < v.len() invariant { i < v.len() } {",
        ),
        COPY.replace(
            "while i < v.len() {",
            "while i < v.len() decreases { v.len() } {",
        ),
        // On a miss, a stationary index preserves the prefix but never advances.
        LOCATE.replace("i += 1", "i += 0"),
    ] {
        let report = infer(&bad);
        assert_eq!(report["proven_after"], 0, "{report}");
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert!(report["inferred"].as_array().unwrap().is_empty());
        assert_eq!(report["annotated_source"], bad);
    }
}
