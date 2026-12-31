use crate::engines;
use axiom::check::check_module;
use axiom::parser::parse_module;
use engines::no_check;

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

const KINDS: &str = "enum Door { Open, Shut }
enum Valve { Shut, Open }
enum Q { A { x: u64 }, S { s: str }, B }
struct P { x: u64 }
type Small = u64 where self < 10;
type Name = str;";

#[test]
fn a_pattern_has_the_type_of_the_value() {
    for (words, items) in [
        (
            "integer pattern",
            "fn f(s: str) -> u64 { match s { 0 => 1, 1 => 9, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(s: str) -> u64 { match s { \"a\" | 0 => 1, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(s: str) -> u64 { match (s, 1) { (0, _) => 1, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(d: Door) -> u64 { match d { 0 => 1, 1 => 9, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(o: Option<u64>) -> u64 { match o { 0 => 1, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(x: bool) -> u64 { match x { 1 => 1, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(x: f64) -> u64 { match x { 1 => 1, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(v: Vec<u64>) -> u64 { match v { 0 => 1, _ => 4 } }",
        ),
        (
            "bool pattern",
            "fn f(x: u64) -> u64 { match x { true => 1, _ => 4 } }",
        ),
        (
            "bool pattern",
            "fn f(x: str) -> u64 { match x { true => 1, _ => 4 } }",
        ),
        (
            "string pattern",
            "fn f(x: u64 | str) -> u64 { match x { \"a\" => 1, _ => 4 } }",
        ),
        (
            "integer pattern",
            "fn f(x: u64 | str) -> u64 { match x { 5 => 1, _ => 4 } }",
        ),
        (
            "bool pattern",
            "fn f(x: u64 | bool) -> u64 { match x { true => 1, _ => 4 } }",
        ),
        (
            "pattern Valve.Shut",
            "fn f() -> u64 { let d = Door.Shut; match d { Valve.Shut => 1, Valve.Open => 9 } }",
        ),
        (
            "pattern Valve.Shut",
            "fn f(d: Door) -> u64 { match d { Valve.Shut => 1, _ => 9 } }",
        ),
        (
            "pattern Q.A",
            "fn f(p: P) -> u64 { match p { Q.A as a => a.x, _ => 4 } }",
        ),
        (
            "pattern Option<u64>.Some",
            "fn f() -> u64 { let v = [1, 2]; match v.find(|x| x > 1) { Option<u64>.Some as s => s.value, Option<u64>.None => 9 } }",
        ),
        (
            "pattern Option<u64>.Some",
            "fn f(o: Option<str>) -> u64 { match o { Option<u64>.Some as s => s.value, _ => 4 } }",
        ),
    ] {
        let source = format!("module m\n{KINDS}\n{items}");
        no_check(
            &source,
            "TYPE_MISMATCH",
            &format!("{words} cannot match a value of type "),
        );
    }
    for (code, words, items) in [
        (
            "UNKNOWN_VARIANT",
            "has no variant 'Ajar'",
            "fn f(d: Door) -> u64 { match d { Door.Ajar => 1, _ => 4 } }",
        ),
        (
            "PATTERN_BINDING",
            "`a` names a value",
            "fn f(q: Q) -> u64 { match q { Q.A as a | Q.S as a => 1, _ => 4 } }",
        ),
        (
            "PATTERN_BINDING",
            "`x` names a value",
            "fn f() -> u64 { match (3, \"a\") { (1, let x) | (let x, \"a\") => 1, _ => 4 } }",
        ),
    ] {
        no_check(&format!("module m\n{KINDS}\n{items}"), code, words);
    }
}

#[test]
fn a_pattern_of_the_right_type_matches_on_every_engine() {
    let items = format!(
        "{KINDS}
         fn int(x: i64) -> u64 {{ match x {{ -1 => 1, 0..=5 => 2, _ => 4 }} }}
         fn max(x: u64) -> u64 {{ match x {{ 18446744073709551615 => 1, 0 => 2, _ => 4 }} }}
         fn opt(o: Option<str>) -> u64 {{ match o {{ Option<str>.Some as s => s.value.len(), Option<str>.None => 9 }} }}
         fn short(o: Option<str>) -> u64 {{ match o {{ Some(s) => s.len(), None => 9 }} }}
         fn door(d: Door) -> u64 {{ match (d, 3) {{ (Door.Shut, let n) => n, _ => 4 }} }}
         fn small(x: Small) -> u64 {{ match x {{ 1 => 1, _ => 2 }} }}
         fn name(s: Name) -> u64 {{ match s {{ \"a\" => 2, _ => 3 }} }}"
    );
    engines::agree_all(
        &items,
        "",
        &[
            ("int(-1) * 100 + int(3) * 10 + int(9)", 124),
            ("max(0) * 10 + max(18446744073709551615)", 21),
            ("opt(Some(\"ab\")) * 10 + opt(None)", 29),
            ("short(Some(\"ab\")) * 10 + short(None)", 29),
            ("door(Door.Shut) * 10 + door(Door.Open)", 34),
            ("small(1) * 10 + small(2)", 12),
            ("name(\"a\") * 10 + name(\"b\")", 23),
            (
                "let v = [1, 2, 3]; match v.find(|x| x > 1) { -1 => 9, let n => 4 }",
                4,
            ),
            (
                "let d = Door.Shut; let v = Valve.Shut; let a = match d { Door.Shut => 1, Door.Open => 9 }; let b = match v { Valve.Shut => 2, Valve.Open => 8 }; a * 10 + b",
                12,
            ),
            (
                "match (1, \"x\", true) { (1, \"x\", true) => 1, _ => 4 }",
                1,
            ),
        ],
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
