use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

fn verify(body: &str, claim: &str) -> VerifyStatus {
    let src = format!(
        "module guards\nfn visit(x:u64) -> u64 requires {{ x <= 100 }} ensures |r| {{ {claim} }} {{ let mut s:u64 = 0; {body} s }}"
    );
    let r = analyze_source(&src).unwrap();
    assert!(!r.tier0.has_errors(), "{src}: {:?}", r.tier0.diagnostics);
    r.tier1[0].status.clone()
}

#[test]
fn literal_guards_control_the_exact_prefix() {
    // Expected sums of indices 1..6, after testing against 3 before each addition.
    for (op, stop, skip) in [
        ("==", 3, 12),
        ("!=", 0, 3),
        ("<", 0, 12),
        ("<=", 0, 9),
        (">", 6, 6),
        (">=", 3, 3),
    ] {
        for (action, sum) in [("break", stop), ("continue", skip)] {
            let body = format!("for i in 1..6 {{ if i {op} 3 {{ {action}; }} s += i; }} s += x;");
            assert_eq!(
                verify(&body, &format!("r == x + {sum}")),
                VerifyStatus::Proven,
                "{body}"
            );
            assert_eq!(
                verify(&body, &format!("r == x + {}", sum + 1)),
                VerifyStatus::ProofFailed,
                "{body}"
            );
        }
    }
}

#[test]
fn nested_guards_stop_at_the_current_loop_and_keep_safety_checks() {
    let body =
        "for i in 0..4 { for j in 0..5 { if j == 1 { continue; } if j == 3 { break; } s += x; } }";
    assert_eq!(verify(body, "r == x * 8"), VerifyStatus::Proven);
    assert_eq!(
        verify(
            "for i in 0..3 { if i == 1 { continue; } s += 1 / i; }",
            "r == r"
        ),
        VerifyStatus::ProofFailed
    );
    for body in [
        "for i in 0..2 { let i = x; if i == 0 { break; } s += 1; }",
        "for i in 0..2 { if x == 0 { continue; } s += 1; }",
        "for i in 0..2 { if i == 0 { s += 1; break; } }",
        "for i in 0..2 { if i == 0 { continue; } else { s += 1; } }",
    ] {
        assert_ne!(verify(body, "r == 0"), VerifyStatus::Proven, "{body}");
    }
}

#[test]
fn symbolic_exits_keep_the_suffix_and_the_path_budget() {
    for (body, claim) in [
        (
            "for i in 0..3 { for j in 0..2 { if j == x { break; } s += 1; } } s += 7;",
            "r == 7 + (if x < 2 { x * 3 } else { 6 })",
        ),
        (
            "for i in 0..3 { if i == x { continue; } if i > x { break; } s += 1; } s += 7;",
            "r == 7 + (if x < 3 { x } else { 3 })",
        ),
    ] {
        assert_eq!(verify(body, claim), VerifyStatus::Proven);
    }
    assert_eq!(
        verify(
            "for i in 0..3 { if i == x { continue; } s += 1 / i; }",
            "r == r"
        ),
        VerifyStatus::ProofFailed
    );
    assert_eq!(
        verify(
            "for i in 0..6 { if i == x { continue; } s += 1; }",
            "r == (if x < 6 { 5 } else { 6 })"
        ),
        VerifyStatus::Proven
    );
    assert_eq!(
        verify(
            "for i in 0..6 { if i == x { continue; } s += 1; s += i; }",
            "r == r"
        ),
        VerifyStatus::FallbackSim
    );
}

#[test]
fn joined_writes_only_check_arithmetic_on_the_taken_path() {
    for (guard, expected) in [
        ("==", VerifyStatus::Proven),
        ("!=", VerifyStatus::ProofFailed),
    ] {
        let body = format!("for i in 0..9 {{ if x {guard} 0 {{ continue; }} s += 1 / x; }}");
        assert_eq!(verify(&body, "r <= 9"), expected);
    }
}
