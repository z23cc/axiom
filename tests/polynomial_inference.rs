use axiom::{acp::analyze_source, infer_specs::infer_specs_source, smt::VerifyStatus};

// Separate inequalities keep the existing postcondition equality rule out of the test.
fn prefix(term: &str, left: &str, right: &str, limit: u64) -> String {
    format!(
        "pure module prefix
fn total(n: u64) -> u64
    requires {{ n <= {limit} }}
    ensures |r| {{ {left} <= {right}, {left} >= {right} }}
{{
    let mut i: u64 = 0;
    let mut sum: u64 = 0;
    while i < n invariant {{ i <= n }} {{
        sum += {term};
        i += 1;
    }}
    sum
}}"
    )
}

fn check(source: &str) -> String {
    let result = infer_specs_source(source).unwrap();
    assert_eq!(
        (result.proven_before, result.proven_after),
        (0, 1),
        "{result:?}"
    );
    assert_eq!(result.inferred.len(), 1);
    let clause = &result.inferred[0];
    assert!(clause.z3_proven && clause.kind == "invariant" && !clause.clause.contains('/'));
    let text = &result.annotated_source;
    // The new fact goes behind those of the program.
    assert!(text.starts_with(source.split_once(" } {\n        sum +=").unwrap().0));
    assert!(text.contains(&clause.clause));
    let rechecked = analyze_source(text).unwrap();
    assert!(!rechecked.tier0.has_errors());
    assert_eq!(rechecked.tier1[0].status, VerifyStatus::Proven);
    let again = infer_specs_source(text).unwrap();
    assert!(again.inferred.is_empty());
    assert_eq!(again.annotated_source, *text);
    clause.clause.clone()
}

#[test]
fn quadratic_and_distributed_linear_terms() {
    for (term, left, right) in [
        ("i * i", "6 * r + 3 * n * n", "2 * n * n * n + n"),
        (
            "(i + 1) * (i + 1)",
            "6 * r",
            "2 * n * n * n + 3 * n * n + n",
        ),
        ("(2 * i + 3) * 2", "r", "2 * n * n + 4 * n"),
        ("(i + 1) * 3", "2 * r", "3 * n * n + 3 * n"),
    ] {
        check(&prefix(term, left, right, 1000));
    }
}

#[test]
fn cancel_the_denominator_before_cubing_and_exclude_the_seed_from_scaling() {
    // The cube fits at this boundary, six times the cube does not.
    let cube = prefix("3 * i * i + 3 * i + 1", "r", "n * n * n", 2_642_245);
    assert_eq!(check(&cube), "sum == (i * i * i)");
    let seeded = prefix(
        "i * i",
        "6 * (r - base) + 3 * n * n",
        "2 * n * n * n + n",
        1000,
    )
    .replace("total(n: u64)", "total(n: u64, base: u64)")
    .replace("n <= 1000", "n <= 1000, base <= 18446744072709551615")
    .replace("sum: u64 = 0", "sum: u64 = base");
    check(&seeded);
}

#[test]
fn wrong_terms_bounds_and_steps_do_not_publish_clauses() {
    let source = prefix("i * i", "6 * r + 3 * n * n", "2 * n * n * n + n", 1000);
    for bad in [
        source.replace("sum += i * i", "sum += i * i + 1"),
        source.replace("sum += i * i", "sum += i * i * i"),
        source.replace("i <= n", "i < n"),
        source.replace("i += 1", "i += 2"),
    ] {
        let result = infer_specs_source(&bad).unwrap();
        assert_eq!(result.proven_after, 0);
        assert!(result.inferred.is_empty());
        assert_eq!(result.annotated_source, bad);
    }
}

#[test]
fn refuse_overflow_in_a_correct_mathematical_identity() {
    let source = prefix("i * i", "r", "4000000000000000000", 2_100_000)
        .replace(", r >= 4000000000000000000", "");
    let result = infer_specs_source(&source).unwrap();
    assert!(result.inferred.is_empty());
    assert_eq!(result.annotated_source, source);
    let explicit = source.replace("i <= n", "i <= n, 6 * sum + 3 * i * i == 2 * i * i * i + i");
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
