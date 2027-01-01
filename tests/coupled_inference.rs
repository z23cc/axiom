use axiom::acp::analyze_source;
use axiom::infer_specs::infer_specs_source;
use axiom::smt::VerifyStatus;

const BILL: &str = "pure module charges
fn bill(n: u64, first: u64, base: u64) -> u64
    requires { n <= 1000, first <= 1000, base <= 1000 }
    ensures |r| { 2 * (r - base) + 3 * n <= 2 * n * first + 3 * n * n,
                  2 * (r - base) + 3 * n >= 2 * n * first + 3 * n * n }
{
    let mut i: u64 = 0;
    let mut term: u64 = first;
    let mut sum: u64 = base;
    while i < n invariant { i <= n } {
        sum += term;
        term += 3;
        i += 1;
    }
    sum
}";

const EVEN: &str = "pure module even_steps
fn even_sum(n: u64) -> u64
    requires { n <= 4294967295 }
    ensures |r| { r <= 18446744069414584320 }
{
    let mut i: u64 = 0;
    let mut term: u64 = 0;
    let mut sum: u64 = 0;
    while i < n invariant { i <= n } {
        sum = term + sum;
        term += 2;
        i += 1;
    }
    sum
}";

fn infer_pair(source: &str) {
    let result = infer_specs_source(source).unwrap();
    assert_eq!(
        (result.proven_before, result.proven_after),
        (0, 1),
        "{result:?}"
    );
    assert_eq!(result.inferred.len(), 2);
    for c in &result.inferred {
        assert!(c.z3_proven && c.kind == "invariant" && !c.clause.contains('/'));
        assert!(result.annotated_source.contains(&c.clause));
        let one = source.replace("i <= n }", &format!("i <= n, {} }}", c.clause));
        let alone = analyze_source(&one).unwrap();
        assert!(!alone.tier0.has_errors());
        assert_eq!(alone.tier1[0].status, VerifyStatus::ProofFailed);
    }
    let text = &result.annotated_source;
    // The new facts go behind those of the program.
    assert!(text.starts_with(source.split_once(" } {\n        ").unwrap().0));
    let checked = analyze_source(text).unwrap();
    assert!(!checked.tier0.has_errors());
    assert_eq!(checked.tier1[0].status, VerifyStatus::Proven);
    let again = infer_specs_source(text).unwrap();
    assert!(again.inferred.is_empty());
    assert_eq!(again.annotated_source, *text);
}

fn swap_updates() -> String {
    BILL.replace(
        "sum += term;\n        term += 3;",
        "term += 3;\n        sum += term;",
    )
}

#[test]
fn arithmetic_progression_uses_the_term_at_the_actual_update_point() {
    infer_pair(BILL);
    let prepaid = swap_updates()
        .replace("2 * (r - base) + 3 * n", "2 * (r - base)")
        .replace("3 * n * n", "3 * n * n + 3 * n");
    infer_pair(&prepaid);
}

#[test]
fn cancel_two_before_forming_the_even_stride_invariant() {
    // The end value at n = 2^32 - 1 fits, but doubling it would overflow.
    infer_pair(EVEN);
}

#[test]
fn mismatched_order_stride_and_unsafe_addition_remain_unproved() {
    for source in [
        swap_updates(),
        BILL.replace("term += 3", "term += 4"),
        BILL.replace("i += 1", "i += 2"),
        BILL.replace(", base <= 1000", ""),
        BILL.replace("i <= n }", "i < n }"),
    ] {
        let result = infer_specs_source(&source).unwrap();
        assert_eq!(result.proven_after, 0, "{source}");
        assert!(result.inferred.is_empty(), "{result:?}");
        assert_eq!(result.annotated_source, source);
    }
}

#[test]
fn reject_overflow_in_the_annotation_even_when_the_final_sum_fits() {
    let source = EVEN.replace("4294967295", "4294967296");
    let result = infer_specs_source(&source).unwrap();
    assert!(result.inferred.is_empty());
    assert_eq!(result.annotated_source, source);
    let explicit = source.replace("i <= n }", "i <= n, term == i * 2, sum + i == i * i }");
    let check = analyze_source(&explicit).unwrap();
    let proof = &check.tier1[0];
    assert_eq!(proof.status, VerifyStatus::ProofFailed);
    assert!(
        proof
            .counterexample
            .as_ref()
            .unwrap()
            .fault
            .starts_with("u64_overflow")
    );
}
