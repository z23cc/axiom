use axiom::{
    check::check_module,
    parser::parse_module,
    smt::{FnVerification, VerifyStatus, verify_single_fn},
};

fn verify_sum(modulus: u64, requires: &str, claim: &str) -> FnVerification {
    let source = format!(
        "module remainder_sums
        fn f(x: u64) -> u64
            {requires}
            ensures |r| {{ {claim} }}
        {{
            let mut s: u64 = 0;
            for i in 0..x {{ s += i % {modulus}; }}
            s
        }}"
    );
    let module = parse_module(&source).unwrap();
    let check = check_module(&module);
    assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
    verify_single_fn(&module, "f").unwrap()
}

#[test]
fn bounded_remainder_sum_is_safe() {
    for claim in ["r == r", "r <= 2 * x"] {
        let result = verify_sum(3, "requires { x <= 1000 }", claim);
        assert_eq!(result.status, VerifyStatus::Proven, "{claim}: {result:?}");
    }
}

#[test]
fn every_prefix_of_the_mod_three_cycle_sums_to_at_most_its_length() {
    for claim in ["r == r", "r <= x"] {
        let result = verify_sum(3, "", claim);
        assert_eq!(result.status, VerifyStatus::Proven, "{claim}: {result:?}");
    }
}

#[test]
fn mod_three_sum_is_not_always_equal_to_the_prefix_length() {
    let result = verify_sum(3, "", "r == x");
    assert_ne!(result.status, VerifyStatus::Proven, "{result:?}");
}

#[test]
fn bounded_mod_four_sum_is_at_most_twice_the_prefix_length() {
    let result = verify_sum(4, "requires { x <= 1000 }", "r <= 2 * x");
    assert_eq!(result.status, VerifyStatus::Proven, "{result:?}");
}

#[test]
fn unbounded_mod_four_sum_can_overflow() {
    // At x = 2^63 + 2^62, the sum of the complete cycles is 6 * (x / 4) > u64::MAX.
    let result = verify_sum(4, "", "r == r");
    assert_ne!(result.status, VerifyStatus::Proven, "{result:?}");
}

#[test]
fn zero_modulus_is_unsafe_even_with_a_bounded_loop() {
    let result = verify_sum(0, "requires { x <= 1000 }", "r == r");
    assert_ne!(result.status, VerifyStatus::Proven, "{result:?}");
}
