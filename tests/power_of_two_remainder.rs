use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};

fn check(function: &str, expected: VerifyStatus) -> FnVerification {
    let report = analyze_source(&format!("module low_bits\n{function}")).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let [result] = report.tier1.as_slice() else {
        panic!("expected one function");
    };
    assert_eq!(result.status, expected, "{function}: {result:?}");
    result.clone()
}

#[test]
fn z3_proves_the_mask_law_for_every_word_and_shift_count() {
    // Independent of the compiler's integer and bit-vector encoders.
    // Some Z3 versions exhaust the budget on a variable divisor. Prove
    // coverage of the masked count and all constant cases in one query.
    let mut query = String::from(
        "(set-logic QF_BV)
        (set-option :rlimit 5000000)
        (declare-const x (_ BitVec 64))
        (declare-const k (_ BitVec 64))
        (define-fun n () (_ BitVec 64) (bvand k (_ bv63 64)))
        (assert (or (not (or",
    );
    for i in 0..64 {
        query.push_str(&format!(" (= n (_ bv{i} 64))"));
    }
    query.push_str("))");
    for i in 0..64 {
        query.push_str(&format!(
            " (let ((d (bvshl (_ bv1 64) (_ bv{i} 64))))
                (or (= d (_ bv0 64))
                    (distinct (bvurem x d) (bvand x (bvsub d (_ bv1 64))))))"
        ));
    }
    query.push_str("))\n(check-sat)\n");
    let reply = axiom::z3_pool::query_z3(&query, None).unwrap();
    assert_eq!(reply.status, "unsat");
}

#[test]
fn shifted_remainder_matches_the_low_bits_across_guarded_paths() {
    check(
        "fn f(x: u64, n: u64) -> u64
         ensures |r| { if n >= 64 { r == 0 } else { r == (x << n) } }
         { if n == 0 { return x; }
           if n >= 64 { 0 } else { (x % (1 << (64 - n))) << n } }",
        VerifyStatus::Proven,
    );
    let bad = check(
        "fn f(x: u64, n: u64) -> u64 requires { n < 64 }
         ensures |r| { r == (x << n) }
         { (x % (1 << ((64 - n) & 63))) << n }",
        VerifyStatus::ProofFailed,
    );
    let witness = bad.counterexample.unwrap();
    assert_eq!(witness.values["n"], "0");
    assert_ne!(witness.values["x"], "0");
}

#[test]
fn conditional_keeps_the_wider_integer_branch() {
    let bad = check(
        "fn f(x: u64, b: bool) -> u64 requires { x == 18446744073709551615 }
         ensures |r| { r == (if b { x + 1 } else { x & 1 }) }
         { if b { 0 } else { 1 } }",
        VerifyStatus::ProofFailed,
    );
    assert_eq!(bad.counterexample.unwrap().values["b"], "true");
}

#[test]
fn literal_and_variable_counts_agree_up_to_63() {
    for k in [0u64, 1, 62, 63] {
        let expected = u64::MAX % (1 << k);
        let result = check(
            &format!(
                "fn f(x: u64) -> u64 requires {{ x == {} }}
             ensures |r| {{ r == {expected} }} {{ x % (1 << {k}) }}",
                u64::MAX
            ),
            VerifyStatus::Proven,
        );
        assert_eq!(result.obligations_proven, 2);
    }
    // The long expression makes the divisor a named shared SMT definition.
    let count = "k".repeat(128);
    check(
        &format!(
            "fn f(x: u64, {count}: u64) -> u64
         requires {{ {count} < 64 }} ensures |r| {{ r < (1 << {count}) }}
         {{ x % (1 << {count}) }}"
        ),
        VerifyStatus::Proven,
    );
}

#[test]
fn safety_obligations_are_not_absorbed_by_the_mask() {
    let result = check(
        "fn f(x: u64, k: u64) -> u64 requires { k > 0, k <= 64 }
         ensures |r| { r <= x } { x % (1 << (64 - k)) }",
        VerifyStatus::Proven,
    );
    assert_eq!(
        (result.obligations_checked, result.obligations_proven),
        (4, 4)
    );
    for (expr, fault) in [
        ("x % (1 << (k - 1))", "u64_underflow"),
        ("x % (1 << (k + 1))", "u64_overflow"),
        ("(x + 1) % (1 << k)", "u64_overflow"),
        ("x % (1 << k)", "shift_range"),
        ("x % (2 << (k & 63))", "mod_by_zero"),
    ] {
        let bad = check(
            &format!("fn f(x: u64, k: u64) -> u64 ensures |r| {{ r == r }} {{ {expr} }}"),
            VerifyStatus::ProofFailed,
        );
        assert!(
            bad.counterexample.unwrap().fault.starts_with(fault),
            "{expr}"
        );
    }
}

#[test]
fn signed_and_non_power_divisors_do_not_use_the_mask_law() {
    for f in [
        "fn f(x: u64, k: u64) -> u64 requires { x == 3, k == 0 }
         ensures |r| { r == 2 } { x % (3 << k) }",
        "fn f(x: i64) -> i64 requires { x == -3 }
         ensures |r| { r == 1 } { x % (1 << 1) }",
    ] {
        let bad = check(f, VerifyStatus::ProofFailed);
        assert_eq!(bad.counterexample.unwrap().fault, "postcondition_violated");
    }
}

#[test]
fn quotient_by_a_shifted_one_is_a_logical_shift_for_unsigned_words() {
    check(
        "fn word(x: u64, k: u64) -> u64 requires { k < 64 }
         ensures |r| { r == (x >> k) } { x / (1 << k) }",
        VerifyStatus::Proven,
    );
    check(
        "fn word(x: u64, k: u64) -> u64 requires { k < 64 }
         ensures |r| { r == ((x % 2) >> k) } { (x % 2) / (1 << k) }",
        VerifyStatus::Proven,
    );
    for k in [0, 4, 62, 63] {
        check(
            &format!(
                "fn word(x: u64, k: u64) -> u64
             requires {{ k == {k}, x == 18446744073709551615 }}
             ensures |r| {{ r == {} }} {{ x / (1 << k) }}",
                u64::MAX >> k
            ),
            VerifyStatus::Proven,
        );
    }
}

#[test]
fn quotient_shift_preserves_faults_and_rejects_invalid_identities() {
    for f in [
        "fn word(x: u64, k: u64) -> u64
         requires { x == 1, k == 4 }
         ensures |r| { r == 1 } { (x % 2) / (1 << k) }",
        "fn word(x: u64, k: u64) -> u64
         requires { x == 3, k == 0 }
         ensures |r| { r == x } { x / (3 << k) }",
        "fn word(x: i64) -> i64 requires { x == -3 }
         ensures |r| { r == -2 } { x / (1 << 1) }",
    ] {
        check(f, VerifyStatus::ProofFailed);
    }
    let bad = check(
        "fn word(x: u64, k: u64) -> u64 requires { k < 64 }
         ensures |r| { r <= x } { x / (2 << k) }",
        VerifyStatus::ProofFailed,
    );
    assert!(bad.counterexample.unwrap().fault.starts_with("div_by_zero"));
}
