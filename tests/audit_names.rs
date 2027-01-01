use axiom::{acp::audit_diff_modules, fmt::format_source};

#[test]
fn requires_distinguishes_user_parameters_named_like_tuple_temporaries() {
    let old = "module m\nfn f(__tup_1: bool, __tup_2: bool) -> bool
               requires { __tup_1 } { __tup_1 && __tup_2 }";
    let new = old.replace("requires { __tup_1 }", "requires { __tup_2 }");
    let report = audit_diff_modules(old, &new).unwrap();
    assert!(!report.passed, "{report:?}");
    assert_eq!(report.tier0_errors, 0, "{report:?}");
    assert!(
        report.axiom_violations.iter().any(|v| {
            v.symbol == "f" && v.kind == "REQUIRES_STRENGTHENED" && v.detail.contains("__tup_2")
        }),
        "{report:?}"
    );
}

#[test]
fn generated_tuple_names_can_change_and_formatting_round_trips() {
    let f = "pub fn f(p: (u64, u64)) -> u64 { let (a, b) = p; a }";
    let g = "pub fn g(p: (u64, u64)) -> u64 { let (x, y) = p; y }";
    let old = format!("module m\n{f}\n{g}");
    let moved = format!("module m\n{g}\n{f}");
    let formatted = format_source(&old).unwrap();
    for new in [&moved, &formatted] {
        let report = audit_diff_modules(&old, new).unwrap();
        assert!(report.passed, "{report:?}");
        assert!(report.fns_body_changed.is_empty(), "{report:?}");
    }
}

#[test]
fn an_unrelated_literal_does_not_change_a_helper_used_in_a_contract() {
    let old = "module m
        fn h(a: u64) -> u64 { let (x, y) = (a, 1); x }
        fn f(a: u64) -> u64 ensures |r| { r == h(a) } { a }";
    let new = format!("{old}\nfn other() -> str {{ \"__tup_9\" }}");
    let report = audit_diff_modules(old, &new).unwrap();
    assert!(report.passed, "{report:?}");
    assert!(report.fns_body_changed.is_empty(), "{report:?}");
}
