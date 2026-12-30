#[path = "support/engines.rs"]
mod engines;
mod support;

use std::process::Command;

fn check_and_run(source: &str) {
    support::cli(source, &["check"], 0);
    engines::runs(source, engines::ENGINES, "42");
}

#[test]
fn return_tail_and_question_mark_preserve_both_paths_on_every_backend() {
    let source = r#"module paths
fn lookup(found: bool) -> Option<u64> {
    if !found { return None; }
    Some(40)
}
fn read(found: bool) -> Result<u64, u64> {
    match lookup(found) { Some(v) => Ok(v + 2), None => Err(17), }
}
fn forward(found: bool) -> Result<u64, u64> {
    let n = read(found)?;
    Ok(n)
}
fn score(found: bool) -> u64 {
    match forward(found) { Ok(v) if v > 41 => v, Ok(_) => 1, Err(e) => e, }
}
fn main() -> u64 {
    if score(false) != 17 { return 2; }
    score(true)
}
"#;
    check_and_run(source);

    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(source, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");

    let target = std::env::temp_dir().join(format!("axiom-shorthand-{}.wasm", std::process::id()));
    let args = ["build", "--target", "wasm", "-o", target.to_str().unwrap()];
    support::cli(source, &args, 0);
    let result = Command::new("node")
        .args([
            "-e",
            r#"
            const bytes = require('node:fs').readFileSync(process.argv[1]);
            const unexpected = () => { throw new Error("unexpected host call"); };
            const env = { rpc_call: unexpected, clock_now: unexpected, console_i64: unexpected };
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
            const result = require('node:vm').runInNewContext(
                'instance.exports.main()', { instance }, { timeout: 5000 }
            );
            process.stdout.write(result.toString());
        "#,
        ])
        .arg(&target)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"42");
}

#[test]
fn parameters_supply_missing_types_in_function_method_and_generic_calls() {
    check_and_run(
        r#"module calls
struct Offset { n: u64 }
impl Offset {
    fn add(self, x: Result<u64, str>) -> u64 { self.n + x.unwrap_or(0) }
}
fn absent(x: Option<u64>) -> bool { match x { None => true, Some(_) => false, } }
fn fallback<T>(x: Option<T>, other: T) -> T {
    match x { Some(v) => v, None => other, }
}
fn main() -> u64 {
    if !absent(None) { return 1; }
    let offset = Offset { n: fallback(None, 40) };
    offset.add(Ok(2))
}
"#,
    );
}

#[test]
fn annotations_assignments_and_fields_supply_missing_types() {
    check_and_run(
        r#"module places
struct Entry { key: Option<u64> }
enum Reply { Ready { item: Result<u64, str> }, Empty }
fn main() -> u64 {
    let mut x: Result<u64, str> = Err("missing");
    if x.is_ok() { return 1; }
    x = Ok(42);
    let entry = Entry { key: None };
    if entry.key.is_some() { return 2; }
    let reply = Reply.Ready { item: Ok(x.unwrap_or(3)) };
    match reply { Reply.Ready(r) => r.item.unwrap_or(4), Reply.Empty => 5, }
}
"#,
    );
}

#[test]
fn some_infers_its_type_from_the_payload_and_binds_it_in_the_guard() {
    check_and_run(
        r#"module guard
fn main() -> u64 {
    let x = Some(42);
    match x { Some(v) if v > 41 => v, Some(_) => 1, None => 2, }
}
"#,
    );
}

#[test]
fn either_if_or_match_branch_can_supply_the_type_of_none() {
    check_and_run(
        r#"module siblings
fn score(c: bool) -> u64 {
    let a = if c { None } else { Some(2) };
    let b = if c { Some(4) } else { None };
    let d = match c { true => None, false => Some(16), };
    let e = match c { true => Some(20), false => None, };
    a.unwrap_or(0) + b.unwrap_or(0) + d.unwrap_or(0) + e.unwrap_or(0)
}
fn main() -> u64 {
    if score(false) != 18 { return 1; }
    score(true) + score(false)
}
"#,
    );
}

#[test]
fn ok_and_err_infer_each_others_missing_type() {
    check_and_run(
        r#"module result_branches
fn score(c: bool) -> u64 {
    let x = if c { Ok(1) } else { Err("a") };
    match x { Ok(v) => v, Err(e) => if Str.eq(e, "a") { 41 } else { 0 }, }
}
fn main() -> u64 { score(true) + score(false) }
"#,
    );
}

#[test]
fn nested_match_rebinds_the_outer_payload_name() {
    check_and_run(
        r#"module nested
fn score(x: Option<Result<u64, str>>) -> u64 {
    match x {
        Some(v) => match v { Ok(v) => v, Err(_) => 2, },
        None => 1,
    }
}
fn main() -> u64 {
    if score(None) != 1 { return 3; }
    if score(Some(Err("a"))) != 2 { return 4; }
    score(Some(Ok(42)))
}
"#,
    );
}

#[test]
fn tuple_patterns_bind_each_payload() {
    check_and_run(
        r#"module pair
fn main() -> u64 {
    let a = Some(40);
    let b: Result<bool, u64> = Err(2);
    match (a, b) { (Some(v), Err(e)) => v + e, _ => 0, }
}
"#,
    );
}

#[test]
fn owned_vec_payload_can_be_read_and_moved_out() {
    check_and_run(
        r#"module owned
fn make() -> Option<Vec> { Some([41]) }
fn main() -> u64 {
    let x = make();
    let n = match x { Some(v) => v.len() + v[0], None => 0, };
    if n != 42 { return 1; }
    let b = match make() { Some(v) => v, None => Vec.new(), };
    b[0] + b.len()
}
"#,
    );
}

#[test]
fn full_patterns_keep_the_variant_and_short_patterns_bind_the_payload() {
    check_and_run(
        r#"module mixed
fn lookup(c: bool) -> Option<u64> {
    if c { return Option<u64>.Some { value: 40 }; }
    Option<u64>.None
}
fn convert(c: bool) -> Result<u64, u64> {
    match lookup(c) { Some(v) => Ok(v), Option<u64>.None => Err(2), }
}
fn score(x: Result<u64, u64>) -> u64 {
    match x { Result<u64, u64>.Ok(s) => s.value, Err(e) => e, }
}
fn main() -> u64 { score(convert(true)) + score(convert(false)) }
"#,
    );
}

#[test]
fn vec_get_opt_and_inline_map_and_then_callbacks_use_shorthand() {
    check_and_run(
        r#"module callbacks
fn main() -> u64 {
    let v = [40];
    if v.get_opt(1).and_then(|n| Some(n)).is_some() { return 1; }
    let nested = v.get_opt(0).map(|n| Some(n + 1));
    let inner = match nested { Some(x) => x, None => None, };
    let next = inner.and_then(|x| Some(x + 1));
    match next { Some(v) => v, None => 2, }
}
"#,
    );
}

#[test]
fn bare_patterns_ignore_payloads_but_still_check_the_variant() {
    check_and_run(
        r#"module bare
fn number(x: Result<u64, str>) -> u64 { match x { Ok => 2, Err => 3, } }
fn main() -> u64 {
    if number(Err("a")) != 3 { return 4; }
    if number(Ok(0)) != 2 { return 5; }
    let o: Option<u64> = None;
    match o { Some => 1, None => 42, }
}
"#,
    );
}

#[test]
fn bare_some_still_binds_a_name_on_a_number() {
    check_and_run(
        r#"module binding
fn main() -> u64 { match 41 { Some => Some + 1, } }
"#,
    );
}

#[test]
fn a_function_named_some_shadows_the_constructor_but_not_the_pattern() {
    check_and_run(
        r#"module item
fn Some(x: u64) -> u64 { x + 2 }
fn main() -> u64 {
    let o = Option<u64>.Some { value: 40 };
    match o { Some(v) => Some(v), None => 0, }
}
"#,
    );
}

#[test]
fn local_bindings_and_parameters_shadow_constructors() {
    check_and_run(
        r#"module shadow
fn apply(Ok: fn(u64) -> u64) -> u64 { Ok(40) }
fn main() -> u64 {
    let None = 42;
    let Some = |x| x + 2;
    if Some(40) != None { return 1; }
    apply(|Err| Err + 2)
}
"#,
    );
}

#[test]
fn shorthand_uses_the_field_declared_by_a_user_option() {
    check_and_run(
        r#"module custom
enum Option<T> { None, Some { inner: T } }
fn main() -> u64 {
    let x: Option<u64> = Some(40);
    let n = match x { Option<u64>.Some(s) => s.inner, None => 0, };
    let y = Option<u64>.Some { inner: n + 2 };
    match y { Some(v) => v, Option<u64>.None => 1, }
}
"#,
    );
}

fn refused(function: &str, code: &str, message: &str) {
    let source = format!("module rejected\n{function}\n");
    let out = engines::refused(&source, code);
    assert!(out.contains(message), "{source}\n{out}");
}

#[test]
fn inference_stops_at_the_end_of_the_statement() {
    for (statement, missing) in [
        ("let x = None;", "Option<_>"),
        ("let x = Ok(1);", "Result<u64,_>"),
        ("let mut b = None; b = Some(1);", "Option<_>"),
    ] {
        refused(
            &format!("fn main() -> u64 {{ {statement} 0 }}"),
            "CANNOT_INFER_TYPE",
            missing,
        );
    }
}

#[test]
fn constructors_require_one_payload() {
    for (call, count) in [
        ("Some()", 0),
        ("Some(1, 2)", 2),
        ("Ok()", 0),
        ("Err(1, 2)", 2),
    ] {
        refused(
            &format!("fn main() -> u64 {{ let x = {call}; 0 }}"),
            "ARG_COUNT_MISMATCH",
            &format!("takes 1 argument, found {count}"),
        );
    }
}

#[test]
fn constructors_and_patterns_reject_the_wrong_type() {
    for (function, message) in [
        (
            "fn main() -> u64 { let x: u64 = None; x }",
            "expected u64, found `None`",
        ),
        (
            "fn f() -> Option<u64> { Ok(3) }",
            "expected Option<u64>, found `Ok`",
        ),
        (
            "fn f(x: Option<u64>) -> u64 { match x { Ok(v) => v, _ => 0, } }",
            "type Result, found Option<u64>",
        ),
        (
            "fn f(x: u64) -> u64 { match x { Some(v) => v, _ => 0, } }",
            "type Option, found u64",
        ),
    ] {
        refused(function, "TYPE_MISMATCH", message);
    }
}

#[test]
fn alternatives_cannot_bind_different_payloads() {
    refused(
        "fn f(x: Result<u64, u64>) -> u64 { match x { Ok(v) | Err(v) => v, } }",
        "PATTERN_BINDING",
        "`v` names a value",
    );
}

#[test]
fn a_match_with_only_some_is_missing_none() {
    refused(
        "fn f(x: Option<u64>) -> u64 { match x { Some(v) => v, } }",
        "MATCH_NON_EXHAUSTIVE",
        ".None]",
    );
}

#[test]
fn test_blocks_check_the_matched_value_with_and_without_jit() {
    let source = r#"module tests
test "payload" {
    let x = Some(42);
    let y = match x { Some(v) => v, None => 0, };
    assert_eq(y, 42);
}
"#;
    let wrong = source.replace("Some(42)", "Some(41)");
    for args in [
        &["test"][..],
        &["test", "--jit"],
        &["test", "--jit", "--incremental"],
    ] {
        let (out, _) = support::cli(source, args, 0);
        assert!(out.contains("1 passed; 0 failed"), "{args:?}: {out}");
        if args.contains(&"--jit") {
            assert!(out.contains("[JIT]"), "{args:?}: {out}");
        }
        let (out, _) = support::cli(&wrong, args, 1);
        assert!(
            out.contains("0 passed; 1 failed") && out.contains("assertion failed"),
            "{args:?}: {out}"
        );
    }
}

#[test]
fn shorthand_and_full_syntax_prove_the_same_contract() {
    fn verdict(body: &str) -> String {
        let source = format!(
            "module proof\nfn extract(x: u64) -> u64 ensures |r| {{ r == x }} {{ {body} }}"
        );
        let (out, _) = support::cli(&source, &["check"], 0);
        out.lines()
            .find_map(|line| line.split_once("extract#"))
            .map(|(status, _)| status.trim().to_owned())
            .unwrap_or_else(|| panic!("{out}"))
    }
    let full = verdict("let y = Option<u64>.Some { value: x }; match y { Option<u64>.Some(s) => s.value, Option<u64>.None => 0, }");
    let short = verdict("let y = Some(x); match y { Some(v) => v, None => 0, }");
    assert!(full.contains("Proven"), "{full}");
    assert_eq!(short, full);
}
