use crate::engines;
use crate::support;

fn check_and_run(source: &str) {
    support::cli(source, &["check"], 0);
    engines::runs(source, engines::ENGINES, "42");
}

#[test]
fn option_changes_types_and_propagates_both_sources_of_none() {
    check_and_run(
        r#"module option_chain
fn is_zero(x: u64) -> bool { x == 0 }
fn choose(zero: bool) -> Option<u64> {
    if zero { return None; }
    Some(41)
}
fn chain(input: Option<u64>) -> Option<u64> {
    let mapped: Option<bool> = input.map(is_zero);
    let n = mapped.and_then(choose)?;
    Some(n + 1)
}
fn main() -> u64 {
    let missing: Option<u64> = None;
    if missing.map(is_zero).is_some() { return 1; }
    if chain(missing).is_some() { return 2; }
    if chain(Some(0)).is_some() { return 3; }
    chain(Some(7)).unwrap_or(4)
}
"#,
    );
}

#[test]
fn result_preserves_the_original_error_and_propagates_callback_errors() {
    check_and_run(
        r#"module result_chain
fn is_even(x: u64) -> bool { x % 2 == 0 }
fn choose(even: bool) -> Result<u64, u64> {
    if even { return Ok(41); }
    Err(17)
}
fn chain(input: Result<u64, u64>) -> Result<u64, u64> {
    let mapped: Result<bool, u64> = input.map(is_even);
    let n = mapped.and_then(choose)?;
    Ok(n + 1)
}
fn error_code(r: Result<u64, u64>) -> u64 {
    match r {
        Ok(_) => 0,
        Err(e) => e,
    }
}
fn main() -> u64 {
    let failed: Result<u64, u64> = Err(93);
    if error_code(chain(failed)) != 93 { return 1; }
    if error_code(chain(Ok(7))) != 17 { return 2; }
    chain(Ok(8)).unwrap_or(3)
}
"#,
    );
}

#[test]
fn vec_get_opt_distinguishes_zero_from_an_out_of_bounds_index() {
    check_and_run(
        r#"module vec_lookup
fn main() -> u64 {
    let mut v: Vec<u64> = [];
    if v.get_opt(0).is_some() { return 1; }
    v.push(0);
    v.push(42);
    if v.get_opt(0).unwrap_or(99) != 0 { return 2; }
    if v.get_opt(v.len()).is_some() { return 3; }
    v.get_opt(1).unwrap_or(4)
}
"#,
    );
}

#[test]
fn map_get_opt_distinguishes_zero_from_a_missing_key() {
    check_and_run(
        r#"module map_lookup
fn main() -> u64 {
    let mut m = Map<u64, u64>.new();
    m[7] = 0;
    m[8] = 42;
    if m.get_opt(7).unwrap_or(99) != 0 { return 1; }
    if m.get_opt(9).is_some() { return 2; }
    m.get_opt(8).unwrap_or(3)
}
"#,
    );
}

#[test]
fn find_byte_opt_honors_the_start_and_distinguishes_index_zero_from_a_miss() {
    check_and_run(
        r#"module byte_lookup
fn main() -> u64 {
    let s = ":a:b";
    if s.find_byte(58, 0).unwrap_or(99) != 0 { return 1; }
    if s.find_byte(58, 1).unwrap_or(99) != 2 { return 2; }
    if s.find_byte(58, 3).is_some() { return 3; }
    if s.find_byte(44, 0).is_some() { return 4; }
    42
}
"#,
    );
}

#[test]
fn vec_find_opt_returns_the_first_negative_even_when_it_is_minus_one() {
    check_and_run(
        r#"module signed_find
fn main() -> u64 {
    let mut v: Vec<i64> = [];
    let first: i64 = 5;
    v.push(first);
    v.push(-1);
    v.push(-3);
    let found: Option<i64> = v.find_opt(|x| x < 0);
    if found.unwrap_or(first) != -1 { return 1; }
    if v.find_opt(|x| x < -3).is_some() { return 2; }
    42
}
"#,
    );
}

#[test]
fn map_get_opt_preserves_string_keys_and_values() {
    check_and_run(
        r#"module string_lookup
fn main() -> u64 {
    let mut m = Map<str, str>.new();
    m["lang"] = "Axiom";
    let found: Option<str> = m.get_opt("lang");
    if found.unwrap_or("missing") != "Axiom" { return 1; }
    if m.get_opt("other").is_some() { return 2; }
    42
}
"#,
    );
}

#[test]
fn inline_option_callbacks_infer_each_intermediate_type() {
    check_and_run(
        r#"module inline_option
fn chain(input: Option<bool>) -> Option<bool> {
    input.map(|flag| if flag { 7 } else { 3 })
         .and_then(|n| Some(n == 7))
}
fn main() -> u64 {
    if chain(Some(false)).unwrap_or(true) { return 1; }
    if chain(None).is_some() { return 2; }
    if chain(Some(true)).unwrap_or(false) { 42 } else { 3 }
}
"#,
    );
}

#[test]
fn inline_result_callbacks_change_the_success_type_then_the_error_type() {
    check_and_run(
        r#"module inline_result
fn chain(input: Result<u64, u64>) -> Result<u64, bool> {
    input.map(|x| x == 7)
         .and_then(|ok| Ok(if ok { 42 } else { 0 }))
         .map_err(|code| code == 17)
}
fn check_error(code: u64, expected: bool) -> bool {
    match chain(Err(code)) {
        Ok(_) => false,
        Err(e) => e == expected,
    }
}
fn main() -> u64 {
    if !check_error(17, true) { return 1; }
    if !check_error(93, false) { return 2; }
    chain(Ok(7)).unwrap_or(3)
}
"#,
    );
}

#[test]
fn result_map_cannot_alias_an_owned_error() {
    engines::refused(
        r#"module owned_error
fn main() -> u64 {
    let failed: Result<u64, Vec<u64>> = Err([]);
    let _mapped = failed.map(|x| x);
    0
}
"#,
        "DROP_ALIAS",
    );
}
