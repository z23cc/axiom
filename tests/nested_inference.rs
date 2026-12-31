use crate::support;
use serde_json::Value;
use support::cli;

const GRID: &str = "pure module grid
fn count(n: u64, m: u64) -> u64
    requires { n <= 1000, m <= 1000 }
    ensures |r| { r == n * m }
{
    let mut i: u64 = 0;
    let mut a: u64 = 0;
    while i < n {
        let mut j: u64 = 0;
        while j < m {
            // Count this cell once.
            a += 1;
            j += 1;
        }
        i += 1;
    }
    a
}
";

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
    for entry in report["inferred"].as_array().unwrap() {
        assert_eq!(entry["kind"], "invariant");
        assert!(text.contains(entry["clause"].as_str().unwrap()));
    }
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
fn completed_rows_and_partial_row_are_published_together() {
    let text = verify(GRID, 4);
    let (outer, inner) = text.split_once("while j < m").unwrap();
    assert!(outer.contains("i <= n") && inner.contains("j <= m"));
    let partial = GRID
        .replace("i < n {", "i < n invariant { i <= n } {")
        .replace(
            "j < m {",
            "j < m invariant { j <= m } decreases { m - j } {",
        );
    let text = verify(&partial, 2);
    assert!(text.contains("decreases { m - j }"));
}

#[test]
fn seeded_weighted_grid_preserves_the_parameter_domain() {
    let weighted = GRID
        .replace("m: u64)", "m: u64, seed: u64)")
        .replace("m <= 1000", "m <= 1000, seed <= 1000")
        .replace("a: u64 = 0", "a: u64 = seed")
        .replace("a += 1", "a += 3")
        .replace("r == n * m", "r == seed + n * m * 3");
    verify(&weighted, 4);
}

#[test]
fn bad_inner_or_outer_step_contract_or_measure_never_publishes_a_partial_summary() {
    for bad in [
        GRID.replace("j += 1", "j += 0"),
        GRID.replace("i += 1", "i += 2"),
        GRID.replace("a += 1", "a += 2"),
        GRID.replace("j < m {", "j < m decreases { m } {"),
        GRID.replace("i < n {", "i < n invariant { i < n } {"),
        GRID.replace("1000", "4294967296"),
    ] {
        let report = infer(&bad);
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert_eq!(report["annotated_source"], bad);
    }
}

#[test]
fn quadratic_row_widths_need_a_cubic_prefix() {
    let cube = GRID
        .replace("j < m", "j < 3 * i * i + 3 * i + 1")
        .replace("r == n * m", "r <= n * n * n, r >= n * n * n");
    verify(&cube, 4);
    let squares = GRID
        .replace("j < m", "j < i * i")
        .replace("r == n * m", "6 * r + 3 * n * n == 2 * n * n * n + n");
    verify(&squares, 4);
    for bad in [
        cube.replace("3 * i + 1", "3 * i + 2"),
        squares.replace("i * i", "i * j"),
        squares.replace("1000", "10000000"),
    ] {
        let report = infer(&bad);
        assert_eq!(report["inferred_count"], 0, "{report}");
        assert_eq!(report["annotated_source"], bad);
    }
}
