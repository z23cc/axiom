use axiom::check::check_module;
use axiom::parser::parse_module;

#[track_caller]
fn assert_match_codes(items: &str, expected: &[&str]) {
    let module = parse_module(&format!("module m\n{items}\n")).unwrap();
    let check = check_module(&module);
    let codes: Vec<_> = check
        .diagnostics
        .iter()
        .filter(|d| d.code.starts_with("MATCH_") || d.severity == "ERROR")
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, expected, "{items}\n{:?}", check.diagnostics);
}

#[test]
fn bool_requires_both_values() {
    assert_match_codes(
        "fn f(x: bool) -> u64 { match x { true => 1 } }",
        &["MATCH_NON_EXHAUSTIVE"],
    );
    assert_match_codes(
        "fn f(x: bool) -> u64 { match x { true => 1, false => 0 } }",
        &[],
    );
}

#[test]
fn enum_coverage_includes_each_or_alternative() {
    assert_match_codes(
        "enum E { A, B, C }
         fn f(x: E) -> u64 { match x { E.A | E.B => 1, E.C => 2 } }",
        &[],
    );
    assert_match_codes(
        "enum E { A, B, C }
         fn f(x: E) -> u64 { match x { E.A | E.B => 1 } }",
        &["MATCH_NON_EXHAUSTIVE"],
    );
}

#[test]
fn bounded_alias_requires_the_excluded_endpoint() {
    assert_match_codes(
        "type Small = u64 where self >= 1 && self <= 5;
         fn f(x: Small) -> u64 { match x { 1..3 => 1, 3..=5 => 2 } }",
        &[],
    );
    assert_match_codes(
        "type Small = u64 where self >= 1 && self <= 5;
         fn f(x: Small) -> u64 { match x { 1..3 => 1, 4..=5 => 2 } }",
        &["MATCH_NON_EXHAUSTIVE"],
    );
}

#[test]
fn guarded_arm_neither_covers_nor_shadows_its_pattern() {
    assert_match_codes(
        "fn f(x: bool, ok: bool) -> u64 { match x { true if ok => 1, false => 0 } }",
        &["MATCH_NON_EXHAUSTIVE"],
    );
    assert_match_codes(
        "fn f(x: bool, ok: bool) -> u64 { match x { true if ok => 1, true => 2, false => 0 } }",
        &[],
    );
}

#[test]
fn duplicate_or_alternative_is_unreachable_even_when_the_arm_is_useful() {
    assert_match_codes(
        "fn f(x: u64) -> u64 { match x { 1 | 1 | 2 => 1, _ => 0 } }",
        &["MATCH_UNREACHABLE"],
    );
}

#[test]
fn shared_inclusive_endpoint_is_a_partial_overlap() {
    assert_match_codes(
        "fn f(x: u64) -> u64 { match x { 1..=3 => 1, 3..=5 => 2, _ => 0 } }",
        &["MATCH_OVERLAP"],
    );
}

#[test]
fn early_return_leaves_only_one_and_two_to_cover() {
    assert_match_codes(
        "fn f(x: u64) -> u64 {
            if x == 0 || x > 2 { return 0; }
            match x { 1 => 10, 2 => 20 }
        }",
        &[],
    );
    assert_match_codes(
        "fn f(x: u64) -> u64 {
            if x == 0 || x > 2 { return 0; }
            match x { 1 => 10 }
        }",
        &["MATCH_NON_EXHAUSTIVE"],
    );
}
