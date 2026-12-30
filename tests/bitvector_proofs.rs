use axiom::acp::analyze_source;
use axiom::smt::{FnVerification, VerifyStatus};

fn check(function: &str, expected: VerifyStatus) -> FnVerification {
    let report = analyze_source(&format!("module bits\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    let v = report.tier1.into_iter().find(|v| v.fn_name == "f").unwrap();
    assert_eq!(v.status, expected, "{function}: {v:?}");
    v
}

#[test]
fn unsigned_or_never_decreases() {
    check(
        "fn f(a: u64, b: u64, debug: bool) -> u64 ensures |r| { r >= a } { a | b }",
        VerifyStatus::Proven,
    );
}

#[test]
fn unsigned_right_shift_never_increases() {
    check(
        "fn f(a: u64, s: u64) -> u64 ensures |r| { r <= a } { a >> s }",
        VerifyStatus::Proven,
    );
}

#[test]
fn unsigned_xor_is_bounded_by_or() {
    check(
        "fn f(a: u64, b: u64) -> u64 ensures |r| { r <= (a | b) } { a ^ b }",
        VerifyStatus::Proven,
    );
}

#[test]
fn unsigned_and_accepts_a_variable_mask() {
    check(
        "fn f(a: u64, b: u64) -> u64 ensures |r| { r <= a } { a & b }",
        VerifyStatus::Proven,
    );
}

#[test]
fn signed_or_with_complement_sets_every_bit() {
    check(
        "fn f(x: i64) -> i64 ensures |r| { r == -1 } { (x ^ -1) | x }",
        VerifyStatus::Proven,
    );
}

#[test]
fn shift_count_uses_only_the_low_six_bits() {
    check(
        "fn f(a: u64, s: u64) -> u64 ensures |r| { r == (a << (s & 63)) } { a << s }",
        VerifyStatus::Proven,
    );
}

#[test]
fn impossible_or_precondition_is_rejected() {
    let v = check(
        "fn f(a: u64, b: u64) -> u64 requires { (a | b) < a } { a }",
        VerifyStatus::ProofFailed,
    );
    assert!(v.note.unwrap().starts_with("UNSATISFIABLE_PRECONDITION"));
    assert!(v.counterexample.is_none());
}

#[test]
fn false_or_bound_has_a_replayable_decimal_counterexample() {
    let v = check(
        "fn f(a: u64, b: u64) -> u64 ensures |r| { r <= a } { a | b }",
        VerifyStatus::ProofFailed,
    );
    let values = v.counterexample.unwrap().values;
    let a = values["a"].parse::<u64>().unwrap();
    let b = values["b"].parse::<u64>().unwrap();
    assert!((a | b) > a, "{values:?}");
}

#[test]
fn contract_addition_does_not_wrap_at_u64_max() {
    let v = check(
        "fn f(x: u64) -> u64 requires { x == 18446744073709551615 }
         ensures |r| { r == x + 1 } { x +% 1 }",
        VerifyStatus::ProofFailed,
    );
    assert_eq!(v.counterexample.unwrap().values["x"], u64::MAX.to_string());
}

#[test]
fn signed_or_counterexample_uses_negative_decimal() {
    let v = check(
        "fn f(x: i64) -> i64 requires { x == -2 }
         ensures |r| { r == x } { x | 1 }",
        VerifyStatus::ProofFailed,
    );
    assert_eq!(v.counterexample.unwrap().values["x"], "-2");
}

#[test]
fn signed_right_shift_masks_the_count_and_preserves_the_sign() {
    check(
        "fn f(x: i64, s: i64) -> i64 requires { x == -7, s == 65 }
         ensures |r| { r == -4 } { x >> s }",
        VerifyStatus::Proven,
    );
}

#[test]
fn right_shift_past_mask_width_cannot_hide_underflow() {
    let v = check(
        "fn f(x: u64) -> u64 requires { x == 1 } ensures |r| { r == 1 }
         { if (((x & 1) >> 4) | 0) == 0 { return 0 - x; } 1 }",
        VerifyStatus::ProofFailed,
    );
    assert!(v.counterexample.unwrap().fault.starts_with("u64_underflow"));
}

#[test]
fn right_shift_past_mask_width_cannot_satisfy_nonzero_entry() {
    let v = check(
        "fn f(x: u64) -> u64 requires { (((x & 1) >> 4) | 0) == 1 } { x }",
        VerifyStatus::ProofFailed,
    );
    assert!(v.note.unwrap().starts_with("UNSATISFIABLE_PRECONDITION"));
}

#[test]
fn right_shift_at_or_beyond_mask_width_clears_all_bits() {
    for (mask, shift) in [(1, 4), (3, 2), (255, 63)] {
        check(
            &format!(
                "fn f(x: u64) -> u64 ensures |r| {{ r == 0 }}
                 {{ ((x & {mask}) >> {shift}) | 0 }}"
            ),
            VerifyStatus::Proven,
        );
    }
}

#[test]
fn oversized_mask_literal_falls_back_instead_of_truncating() {
    check(
        "fn f(a: u64) -> u64 requires { a == 18446744073709551615 }
         ensures |r| { r == 9223372036854775807 } { (a & 36893488147419103230) >> 1 }",
        VerifyStatus::FallbackSim,
    );
}
