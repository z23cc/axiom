use crate::support;

use serde_json::Value;
use support::cli;

const STRICT: &str = "pure module triangle
fn count(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r >= n / 2, r <= n * n }
{
    let mut i: u64 = 0;
    let mut a: u64 = 0;
    while i < n {
        let mut j: u64 = 0;
        while j < i {
            // Count this cell once.
            a += 1;
            j += 1;
        }
        i += 1;
    }
    a
}
";

fn inclusive() -> String {
    STRICT
        .replace("j < i {", "j < i + 1 {")
        .replace("r >= n / 2", "r >= n")
}

fn weighted() -> String {
    inclusive()
        .replace("n: u64)", "n: u64, seed: u64)")
        .replace("n <= 1000", "n <= 1000, seed <= 1000")
        .replace(
            "r >= n, r <= n * n",
            "r >= seed + 3 * n, r <= seed + 3 * n * n",
        )
        .replace("a: u64 = 0", "a: u64 = seed")
        .replace("a += 1", "a += 3")
}

fn infer(source: &str) -> Value {
    let (out, _) = cli(source, &["infer-specs", "--json"], 0);
    serde_json::from_str(&out).unwrap()
}

fn verify(source: &str, count: usize) -> String {
    let report = infer(source);
    assert_eq!(report["proven_before"], 0, "{report}");
    assert_eq!(report["proven_after"], 1, "{report}");
    assert_eq!(report["inferred_count"], count, "{report}");
    let text = report["annotated_source"].as_str().unwrap();
    let (outer, inner) = text.split_once("while j <").unwrap();
    assert!(outer.contains("i <= n") && inner.contains("j <="));
    let mut outer_sum = false;
    let mut inner_sum = false;
    for entry in report["inferred"].as_array().unwrap() {
        assert_eq!(entry["kind"], "invariant");
        let clause = entry["clause"].as_str().unwrap();
        assert!(text.contains(clause));
        if clause
            .split(|c: char| !c.is_alphanumeric())
            .any(|v| v == "a")
        {
            outer_sum |= outer.contains(clause);
            inner_sum |= inner.contains(clause);
        }
    }
    assert!(outer_sum && inner_sum, "{text}");
    assert!(text.starts_with(source.split_once("while").unwrap().0));
    assert!(text.contains("// Count this cell once."));
    assert_eq!(
        text.matches("decreases").count(),
        source.matches("decreases").count()
    );
    let (checked, _) = cli(text, &["check", "--json", "--no-cache"], 0);
    assert_eq!(
        serde_json::from_str::<Value>(&checked).unwrap()["proof_coverage"]["proven"],
        1
    );
    let again = infer(text);
    assert_eq!(again["inferred_count"], 0);
    assert_eq!(again["annotated_source"], text);
    text.to_owned()
}

#[test]
fn empty_and_nonempty_first_rows_prove_result_bounds() {
    for source in [STRICT.to_owned(), inclusive(), weighted()] {
        verify(&source, 4);
    }
}

#[test]
fn handwritten_bounds_and_measure_survive_completion() {
    let partial = inclusive()
        .replace("i < n {", "i < n invariant { i <= n } // user bound\n    {")
        .replace(
            "j < i + 1 {",
            "j < i + 1 invariant { j <= i + 1 } decreases { i + 1 - j } {",
        );
    let text = verify(&partial, 2);
    // The new facts go behind those of the program.
    let (_, outer) = text.split_once("invariant { i <= n, ").unwrap();
    assert!(outer.lines().next().unwrap().ends_with(" } // user bound"));
    let (_, inner) = text.split_once("invariant { j <= i + 1, ").unwrap();
    let inner = inner.lines().next().unwrap();
    assert!(inner.contains(" } decreases { i + 1 - j }"), "{text}");
}

#[test]
fn failed_contract_progress_or_safety_leaves_both_loops_unchanged() {
    let plus = inclusive();
    // Keep the contract arithmetic safe. One cell can overflow a seed near U64.MAX.
    let overflow = weighted()
        .replace("n <= 1000, seed <= 1000", "n <= 2")
        .replace(
            "r >= seed + 3 * n, r <= seed + 3 * n * n",
            "r >= seed, r <= U64.MAX",
        );
    for bad in [
        STRICT.replace("r >= n / 2", "r >= n"),
        plus.replace("r <= n * n", "r <= n"),
        plus.replace("j += 1", "j += 0"),
        plus.replace("i += 1", "i += 0"),
        plus.replace("j < i + 1 {", "j < i + 1 decreases { i + 1 } {"),
        STRICT.replace("j < i {", "j < i invariant { j < i } {"),
        overflow,
    ] {
        let report = infer(&bad);
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert_eq!(report["annotated_source"], bad);
    }
}
