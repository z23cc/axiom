use axiom::{
    parser::parse_module,
    smt::{VerifyStatus, verify_module},
    z3_pool,
};

#[test]
fn local_proofs_skip_solver_and_mixed_queries_keep_their_original_order() {
    if crate::isolated::in_parent(
        local_proofs_skip_solver_and_mixed_queries_keep_their_original_order,
    ) {
        return;
    }
    let simple = parse_module(
        "module simple
        type Positive = u64 where self > 0;
        fn divide(a: u64, b: u64) -> u64 requires { b > 0 } { a / b }
        fn index(v: Vec<u64>, i: u64) -> u64 requires { i < v.len() } { v[i] }
        fn refined(b: Positive) -> u64 { 10 / b }
        fn offset(a: u64, b: u64) -> u64 requires { a < b } ensures |r| { r <= b } { a + 1 }
        fn no_claim(x: u64) -> u64 requires { x >= 3 } { x }
    ",
    )
    .unwrap();
    let results = verify_module(&simple);
    assert_eq!(results.len(), 5);
    for v in &results[..4] {
        assert_eq!(v.status, VerifyStatus::Proven, "{v:?}");
        assert_eq!(v.obligations_proven, v.obligations_checked);
    }
    assert_eq!(results[4].status, VerifyStatus::Unchecked);
    assert_eq!(z3_pool::pool_stats(), (0, 0));
    assert_eq!(z3_pool::pool_worker_count(), 0);

    let mixed = parse_module(
        "module mixed
        fn parity(x: u64, y: u64) -> u64 requires { x == y, x + y == 1 } { x }
        fn nonlinear(x: u64) -> u64 requires { x * x < 0 } { x }
        fn bad(x: u64) -> u64 requires { x == 3 }
            ensures |r| { r == 3 }
            ensures |r| { r * r == 9 }
            ensures |r| { r > 0 }
            ensures |r| { r * r == 8 }
            ensures |r| { r <= 3 }
        { x }
    ",
    )
    .unwrap();
    let results = verify_module(&mixed);
    for v in &results[..2] {
        assert_eq!(v.status, VerifyStatus::ProofFailed);
        assert!(
            v.note
                .as_deref()
                .unwrap()
                .starts_with("UNSATISFIABLE_PRECONDITION")
        );
    }
    let v = &results[2];
    assert_eq!(v.status, VerifyStatus::ProofFailed);
    // Five clauses, and two multiplications that must fit.
    assert_eq!((v.obligations_proven, v.obligations_checked), (5, 7));
    let c = v.counterexample.as_ref().unwrap();
    assert!(c.violated_clause.starts_with("ensures[3]"));
    assert_eq!(c.values["x"], "3");
}
