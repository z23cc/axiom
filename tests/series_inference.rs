use axiom::acp::analyze_source;
use axiom::infer_specs::infer_specs_source;
use axiom::smt::VerifyStatus;

const SQUARE: &str = "pure module series
fn square(n: u64) -> u64
requires { n <= 4294967295 }
ensures |r| { r <= n * n, r >= n * n }
{
    let mut i: u64 = 0;
    let mut sum: u64 = 0;
    while i < n invariant { i <= n } {
        sum += 2 * i + 1;
        i += 1;
    }
    sum
}";

fn check_series(source: &str) -> String {
    let report = infer_specs_source(source).unwrap();
    assert_eq!(
        (report.proven_before, report.proven_after),
        (0, 1),
        "{source}"
    );
    assert_eq!(report.inferred.len(), 1);
    let clause = &report.inferred[0];
    assert!(clause.z3_proven && clause.kind == "invariant");
    let text = &report.annotated_source;
    assert!(text.starts_with(source.split_once("i <= n } {").unwrap().0));
    assert!(text.contains("invariant { i <= n }"));
    assert!(text.contains(&clause.clause));
    let check = analyze_source(text).unwrap();
    assert!(!check.tier0.has_errors());
    assert_eq!(check.tier1[0].status, VerifyStatus::Proven);
    let again = infer_specs_source(text).unwrap();
    assert!(again.inferred.is_empty());
    assert_eq!(again.annotated_source, *text);
    clause.clause.clone()
}

#[test]
fn odd_terms_do_not_require_twice_the_squared_input_to_fit() {
    assert_eq!(check_series(SQUARE), "sum == (i * i)");
    check_series(&SQUARE.replace("sum += 2 * i + 1", "sum = sum + (1 + i * 2)"));
}

#[test]
fn triangular_numbers_include_zero_and_allow_a_parameter_seed() {
    let base = SQUARE
        .replace("4294967295", "1000000")
        .replace(
            "r <= n * n, r >= n * n",
            "2 * r + n <= n * n, 2 * r + n >= n * n",
        )
        .replace("2 * i + 1", "i");
    check_series(&base);
    let shifted = base
        .replace("square(n: u64)", "square(n: u64, start: u64)")
        .replace("n <= 1000000", "n <= 1000000, start <= 1000000")
        .replace("sum: u64 = 0", "sum: u64 = start")
        .replace("n * n", "n * n + 2 * start");
    check_series(&shifted);
}

#[test]
fn invalid_series_are_not_repaired_by_restricting_the_domain() {
    for source in [
        SQUARE.replace("4294967295", "4294967296"),
        SQUARE.replace("2 * i + 1", "2 * i + 2"),
        SQUARE.replace("i += 1", "i += 0"),
        SQUARE.replace("i <= n", "i < n"),
        SQUARE.replace(
            "sum += 2 * i + 1;\n        i += 1;",
            "i += 1;\n        sum += 2 * i + 1;",
        ),
    ] {
        let report = infer_specs_source(&source).unwrap();
        assert_eq!(report.proven_after, 0);
        assert!(report.inferred.is_empty());
        assert_eq!(source, report.annotated_source);
    }
}

#[test]
fn representable_final_sum_does_not_excuse_overflow_in_the_annotation() {
    // The sum through 2^32 - 1 fits, but the proposed invariant squares 2^32.
    let source = SQUARE
        .replace("4294967295", "4294967296")
        .replace("r <= n * n, r >= n * n", "r <= 9223372036854775808")
        .replace("2 * i + 1", "i");
    let report = infer_specs_source(&source).unwrap();
    assert!(report.inferred.is_empty());
    assert_eq!(report.annotated_source, source);
    let explicit = source.replace("i <= n", "i <= n, 2 * sum + i == i * i");
    let proof = analyze_source(&explicit).unwrap();
    assert_eq!(proof.tier1[0].status, VerifyStatus::ProofFailed);
    assert!(
        proof.tier1[0]
            .counterexample
            .as_ref()
            .unwrap()
            .fault
            .starts_with("u64_overflow")
    );
}
