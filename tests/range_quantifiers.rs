use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

fn status(function: &str) -> VerifyStatus {
    let report = analyze_source(&format!("pure module quantifiers\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    assert_eq!(report.tier1.len(), 1, "{function}");
    report.tier1.into_iter().next().unwrap().status
}

fn proven(function: &str) {
    assert_eq!(status(function), VerifyStatus::Proven, "{function}");
}

#[test]
fn membership_is_any_match_and_absence_is_all_mismatches() {
    proven(
        "fn f(v: Vec<u64>, x: u64) -> bool
         ensures |r| { r == (0..v.len()).any(|i| v[i] == x) }
         { v.contains(x) }",
    );
    proven(
        "fn f(v: Vec<u64>, x: u64) -> bool
         ensures |r| { r == v.contains(x) }
         { (0..v.len()).any(|i| v[i] == x) }",
    );
    proven(
        "fn f(v: Vec<u64>, x: u64) -> bool
         ensures |r| { r == (0..v.len()).all(|i| v[i] != x) }
         { !v.contains(x) }",
    );
    proven(
        "fn f(v: Vec<u64>) -> bool
         ensures |r| { r == v.contains(18446744073709551615) }
         { (0..v.len()).any(|j| v[j] == 18446744073709551615) }",
    );
}

#[test]
fn neighboring_pairs_are_ordered_exactly_when_no_inversion_exists() {
    proven(
        "fn f(v: Vec<u64>) -> bool
         ensures |r| { r == !(1..v.len()).any(|j| v[j - 1] > v[j]) }
         { (1..v.len()).all(|i| v[i - 1] <= v[i]) }",
    );
    proven(
        "fn f(v: Vec<u64>, k: u64) -> bool
         requires { (1..v.len()).all(|i| v[i - 1] <= v[i]), k > 0, k < v.len() }
         ensures |r| { r }
         { v[k - 1] <= v[k] }",
    );
    proven(
        "fn f(v: Vec<u64>) -> bool
         requires { v.len() >= 2, (1..v.len()).all(|i| v[i - 1] <= v[i]) }
         ensures |r| { r }
         { v[0] <= v[1] }",
    );
}

#[test]
fn boolean_connectives_inside_the_predicate() {
    proven(
        "fn f(v: Vec<u64>, x: u64) -> bool
         ensures |r| { r == (0..v.len()).all(|k| !(v[k] < x || v[k] > x)) }
         { (0..v.len()).all(|j| v[j] >= x && v[j] <= x) }",
    );
}

#[test]
fn empty_and_singleton_ranges_have_no_adjacent_pair() {
    for len in [0, 1] {
        proven(&format!(
            "fn f(v: Vec<u64>) -> bool
             requires {{ v.len() == {len} }}
             ensures |r| {{ r, (1..v.len()).all(|i| v[i - 1] <= v[i]) }}
             {{ !(1..v.len()).any(|i| v[i - 1] > v[i]) }}"
        ));
    }
    proven(
        "fn f(v: Vec<u64>) -> bool
         requires { v.len() == 0 }
         ensures |r| { !r }
         { (0..v.len()).any(|i| v[i] == 0) }",
    );
    proven(
        "fn f(v: Vec<u64>, x: u64) -> bool
         requires { v.len() == 1 }
         ensures |r| { r == (0..v.len()).any(|i| v[i] == x) }
         { v[0] == x }",
    );
}

#[test]
fn wrong_implementations_and_stronger_claims_are_not_proven() {
    for function in [
        "fn f(v: Vec<u64>, x: u64) -> bool
         ensures |r| { r == (0..v.len()).any(|i| v[i] == x) }
         { !v.contains(x) }",
        "fn f(v: Vec<u64>, x: u64) -> bool
         ensures |r| { r == v.contains(x) }
         { (1..v.len()).any(|i| v[i] == x) }",
        "fn f(v: Vec<u64>, x: u64) -> bool
         requires { v.len() == 2 }
         ensures |r| { r == v.contains(x) }
         { (0..v.len()).all(|i| v[i] == x) }",
        "fn f(v: Vec<u64>) -> bool
         requires { v.len() == 2 }
         ensures |r| { r == (1..v.len()).all(|i| v[i - 1] <= v[i]) }
         { v[0] < v[1] }",
        "fn f(v: Vec<u64>) -> bool
         requires { v.len() == 0, (1..v.len()).all(|i| v[i - 1] <= v[i]) }
         ensures |r| { r }
         { false }",
    ] {
        assert_ne!(status(function), VerifyStatus::Proven, "{function}");
    }
}

#[test]
fn unsafe_accesses_cannot_prove_tautologies() {
    for start in ["2", "start"] {
        proven(&format!(
            "fn f(v: Vec<u64>, start: u64) -> bool
             ensures |r| {{ r }} {{ ({start}..v.len()).all(|i| v[i] == v[i]) }}"
        ));
    }
    // Equality to itself must not hide a potentially faulting operand.
    for expression in [
        "Range.new(0, v.len()).all(|i| v[i - 1] == v[i - 1])",
        "Range.new(0, v.len()).all(|i| v[i + 1] == v[i + 1])",
        "Range.new(0, v.len()).all(|i| v[start] == v[start])",
        "Range.new(0, v.len()).all(|i| other[i] == other[i])",
        "Range.new(0, v.len()).all(|i| v[i] + 1 == v[i] + 1)",
        "Range.new(0, start).all(|i| v[i] == v[i])",
    ] {
        let function = format!(
            "fn f(v: Vec<u64>, other: Vec<u64>, start: u64) -> bool
             ensures |r| {{ r }} {{ {expression} }}"
        );
        assert_ne!(status(&function), VerifyStatus::Proven, "{expression}");
    }
    let signed = "fn f(v: Vec<i64>) -> bool
                  ensures |r| { r }
                  { (0..v.len()).all(|i| v[i] == v[i]) }";
    assert_ne!(status(signed), VerifyStatus::Proven);
}

#[test]
fn an_unsupported_quantifier_cannot_disappear_from_the_entry_check() {
    for (any, expected) in [
        ("(0..v.len()).any(|i| v[i] == 0)", VerifyStatus::ProofFailed),
        ("(2..v.len()).any(|i| v[i] == 0)", VerifyStatus::ProofFailed),
        // A proof does not follow `&` at an unknown index.
        (
            "(0..v.len()).any(|i| (v[i] & 1) == 0)",
            VerifyStatus::FallbackSim,
        ),
    ] {
        assert_eq!(
            status(&format!(
                "fn f(v: Vec<u64>) -> u64
            requires {{ v.len() == 0, {any} }}
            ensures |r| {{ r == 1 }} {{ 1 }}"
            )),
            expected,
            "{any}"
        );
    }
    assert_eq!(
        status(
            "fn f(v: Vec<u64>) -> u64
        requires { !(0..v.len()).any(|i| v[i - 1] == 0) }
        ensures |r| { r == 1 } { 1 }"
        ),
        VerifyStatus::ProofFailed
    );
}

#[test]
fn the_binder_is_local_and_the_array_is_current() {
    proven(
        "fn f(v: Vec<u64>, i: u64) -> bool
        requires { i == 7, v.len() == 1, v[0] == 0 }
        ensures |r| { r }
        { (0..v.len()).all(|i| v[i] == i) }",
    );
    proven(
        "fn f(take v: Vec<u64>, x: u64) -> Vec<u64>
        ensures |r| { (0..r.len()).any(|i| r[i] == x) }
        { v.clear(); v.push(x); v }",
    );
    proven(
        "fn f(v: Vec<u64>) -> bool
        ensures |r| { r }
        { (0..v.len()).all(|i| v[i] >= 0 && v[i] <= 18446744073709551615) }",
    );
    assert_eq!(
        status(
            "fn f(v: Vec<u64>, i: u64) -> bool
        requires { i == 7, v.len() == 1, v[0] == 7 }
        ensures |r| { r }
        { (0..v.len()).all(|i| v[i] == i) }"
        ),
        VerifyStatus::ProofFailed
    );
}

#[test]
fn a_quantified_precondition_is_checked_at_the_call() {
    let source = "pure module calls
        fn ordered(v: Vec<u64>) -> u64
            requires { (1..v.len()).all(|i| v[i - 1] <= v[i]) }
            ensures |r| { r == v.len() }
        { v.len() }
        fn invalid() -> u64 ensures |r| { r == 2 } { ordered([2,1]) }
        fn valid() -> u64 ensures |r| { r == 2 } { ordered([1,2]) }";
    let report = analyze_source(source).unwrap();
    assert!(!report.tier0.has_errors());
    assert_eq!(report.tier1.len(), 3);
    for f in report.tier1 {
        if f.fn_name == "invalid" {
            assert_eq!(f.status, VerifyStatus::ProofFailed);
            assert_eq!(
                f.counterexample.unwrap().fault,
                "callee_precondition_violated(ordered)"
            );
        } else {
            assert_eq!(f.status, VerifyStatus::Proven);
        }
    }
}
