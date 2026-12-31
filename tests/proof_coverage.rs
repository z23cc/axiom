use crate::support;
use serde_json::{Value, json};

#[test]
fn coverage_separates_unchecked_and_failed_from_proven() {
    let src = "module coverage
fn identity(x: u64) -> u64 ensures |r| { r == x } { x }
fn wrong(x: u64) -> u64 ensures |r| { r == 0 } { x }
fn bare(x: u64) -> u64 { x }";
    let check =
        |args: &[&str]| -> Value { serde_json::from_str(&support::cli(src, args, 2).0).unwrap() };
    let full = check(&["check", "--json"]);
    let rows = full["tier1_verifications"].as_array().unwrap();
    let sum = |field: &str| rows.iter().map(|r| r[field].as_u64().unwrap()).sum::<u64>();
    let expected = json!({
        "functions": 3, "proven": 1, "unchecked": 1, "proof_failed": 1, "fallback_sim": 0,
        "obligations_checked": sum("obligations_checked"),
        "obligations_proven": sum("obligations_proven"),
    });
    assert_eq!(full["proof_coverage"], expected);
    let incremental = check(&["check", "--json", "--incremental"]);
    assert_eq!(incremental["proof_coverage"], expected);
}
