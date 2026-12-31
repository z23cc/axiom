use axiom::acp::analyze_source;
use axiom::infer_specs::infer_specs_source;
use axiom::smt::VerifyStatus;

const LOOPS: &str = "module loops
fn converge(n: u64, low: u64) -> u64
requires { low <= n }
ensures |r| { r == low }
{
    let mut i: u64 = 0;
    while i < n { i += 1; }
    while i > low { i -= 1; }
    i
}";

#[test]
fn sequential_loops_need_both_exit_bounds() {
    let result = infer_specs_source(LOOPS).unwrap();
    assert_eq!((result.proven_before, result.proven_after), (0, 1));
    let bounds: Vec<_> = result
        .inferred
        .iter()
        .filter(|c| c.kind == "invariant")
        .map(|c| c.clause.as_str())
        .collect();
    assert_eq!(bounds, ["i <= n", "i >= low"]);
    let report = analyze_source(&result.annotated_source).unwrap();
    assert!(!report.tier0.has_errors());
    assert_eq!(report.tier1[0].status, VerifyStatus::Proven);
    assert_eq!(
        infer_specs_source(&result.annotated_source)
            .unwrap()
            .annotated_source,
        result.annotated_source
    );
}

#[test]
fn overshooting_a_bound_must_not_publish_unproved_candidates() {
    let result = infer_specs_source(&LOOPS.replace("i -= 1", "i -= 2")).unwrap();
    assert_eq!(result.proven_after, 0);
    assert!(!result.annotated_source.contains("invariant"));
}
