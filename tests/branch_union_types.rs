use axiom::{check::check_module, parser::parse_module};

#[track_caller]
fn assert_branch_type(input: &str, output: &str, body: &str, accepted: bool) {
    let source = format!("module m\nfn f(c: bool, x: {input}) -> {output} {{ {body} }}\n");
    let module = parse_module(&source).unwrap();
    let check = check_module(&module);
    let errors: Vec<_> = check
        .diagnostics
        .iter()
        .filter(|d| d.severity == "ERROR")
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(
        errors.is_empty(),
        accepted,
        "{source}\n{:?}",
        check.diagnostics
    );
    assert!(
        errors
            .iter()
            .all(|&code| matches!(code, "TYPE_MISMATCH" | "RETURN_TYPE_MISMATCH")),
        "{source}\n{:?}",
        check.diagnostics
    );
}

const UNION_BRANCHES: [&str; 4] = [
    "if c { 1 } else { x }",
    "if c { x } else { 1 }",
    "match c { true => 1, false => x }",
    "match c { true => x, false => 1 }",
];

#[test]
fn if_and_match_cannot_narrow_a_union_to_one_member() {
    for body in UNION_BRANCHES {
        assert_branch_type("u64 | bool", "u64", body, false);
    }
}

#[test]
fn if_and_match_accept_a_union_and_its_member_in_either_order() {
    for body in UNION_BRANCHES {
        assert_branch_type("u64 | bool", "u64 | bool", body, true);
    }
}

#[test]
fn match_rejects_an_arm_outside_the_return_union_in_either_order() {
    for body in [
        "match c { true => 1, false => x }",
        "match c { true => x, false => 1 }",
    ] {
        assert_branch_type("i64", "u64 | bool", body, false);
    }
}
