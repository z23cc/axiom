use crate::engines;
use crate::support;

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    check_and_run_with_wasm(source);

    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(source, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");
}

fn check_and_run_with_wasm(source: &str) {
    check_and_run(source);
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let target =
        std::env::temp_dir().join(format!("axiom-shorthand-{}-{id}.wasm", std::process::id()));
    let args = ["build", "--target", "wasm", "-o", target.to_str().unwrap()];
    support::cli(source, &args, 0);
    let result = Command::new("node")
        .args([
            "-e",
            r#"
            const bytes = require('node:fs').readFileSync(process.argv[1]);
            const unexpected = () => { throw new Error("unexpected host call"); };
            const env = { rpc_call: unexpected, clock_now: unexpected };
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
    assert!(output.status.success(), "{source}\n{output:?}");
    assert_eq!(output.stdout, b"42", "{source}");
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
    let offset = new Offset { n: fallback(None, 40) };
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
    let entry = new Entry { key: None };
    if entry.key.is_some() { return 2; }
    let reply = new Reply.Ready { item: Ok(x.unwrap_or(3)) };
    match reply { Reply.Ready as r => r.item.unwrap_or(4), Reply.Empty => 5, }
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
fn nested_match_binds_the_inner_payload() {
    check_and_run(
        r#"module nested
fn score(x: Option<Result<u64, str>>) -> u64 {
    match x {
        Some(result) => match result { Ok(v) => v, Err(_) => 2, },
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
fn make() -> Option<Vec<u64>> { Some([41]) }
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
    if c { return new Option<u64>.Some { value: 40 }; }
    Option<u64>.None
}
fn convert(c: bool) -> Result<u64, u64> {
    match lookup(c) { Some(v) => Ok(v), Option<u64>.None => Err(2), }
}
fn score(x: Result<u64, u64>) -> u64 {
    match x { Result<u64, u64>.Ok as s => s.value, Err(e) => e, }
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
    match next { Some(n) => n, None => 2, }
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
fn bare_constructors_do_not_bind_numbers() {
    for pattern in ["Some", "None", "Ok", "Err", "(None, None)"] {
        let value = if pattern.starts_with('(') {
            "(1, 2)"
        } else {
            "42"
        };
        refused(
            &format!("fn main() -> u64 {{ match {value} {{ {pattern} => 1 }} }}"),
            "TYPE_MISMATCH",
            "pattern",
        );
    }
}

#[test]
fn qualified_members_and_lowercase_names_are_distinct_from_constructors() {
    check_and_run(
        r#"module item
enum Maybe { Some { value: u64 }, None }
fn some(x: u64) -> u64 { x + 2 }
fn main() -> u64 {
    let m = new Maybe.Some { value: 40 };
    let o = match m { Maybe.Some as s => Some(s.value), Maybe.None => None };
    match o { Some(v) => some(v), None => 0 }
}
"#,
    );
}

#[test]
fn nested_bindings_cannot_hide_constructors() {
    for item in [
        "struct None { x: u64 }",
        "enum Some { A, B }",
        "fn f<Ok>(x: Ok) {}",
        "fn f() { let (Err, n) = (1, 2); }",
        "fn f() { let f = |Some| 1; }",
        "fn f() { for None in 0..3 {} }",
        "fn f() { match 1 { let Ok => 1 } }",
        "fn f() { match 1 { E.A as Err => 1 } }",
        "fn f() -> u64 ensures |Some| { true } { 1 }",
        "fn f() { handle 1 with E { op(None) => 1 } }",
        "fn f() { match 1 { Option<u64>.Some(Ok) => 1 } }",
    ] {
        let err = axiom::parser::parse_module(&format!("module m\n{item}")).unwrap_err();
        assert!(err.message.contains("reserved for"), "{item}: {err:?}");
    }
}

#[test]
fn shorthand_uses_the_field_declared_by_a_user_option() {
    check_and_run(
        r#"module custom
enum Option<T> { None, Some { inner: T } }
fn main() -> u64 {
    let x: Option<u64> = Some(40);
    let n = match x { Option<u64>.Some as s => s.inner, None => 0, };
    let y = new Option<u64>.Some { inner: n + 2 };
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
    let full = verdict(
        "let y = new Option<u64>.Some { value: x }; match y { Option<u64>.Some as s => s.value, Option<u64>.None => 0, }",
    );
    let short = verdict("let y = Some(x); match y { Some(v) => v, None => 0, }");
    assert!(full.contains("Proven"), "{full}");
    assert_eq!(short, full);
}

#[test]
fn refinement_predicates_check_shorthand_values_and_patterns() {
    let valid = r#"module refined
type Valid = Option<u64> where match self { Some(v) => v > 0, None => false };
fn id(x: Valid) -> u64 { 1 }
fn main() -> u64 { id(None) }
"#;
    let positive = r#"module positive
type V = u64 where match Some(self) { Some(v) => v > 0, None => false };
fn id(x: V) -> u64 { 42 }
fn main() -> u64 { id(3) }
"#;
    check_and_run_with_wasm(positive);
    let zero = positive.replace("id(3)", "id(0)");
    for (source, ty) in [(valid, "Valid"), (zero.as_str(), "V")] {
        let (out, _) = support::cli(source, &["check"], 2);
        assert!(
            out.contains(&format!("refinement_violated({ty})")),
            "{source}\n{out}"
        );
    }
    refused(
        "type V = u64 where match self { Some(v) => v > 0, _ => false };",
        "TYPE_MISMATCH",
        "type Option, found u64",
    );
}

#[test]
fn only_callable_payloads_shadow_functions_in_calls_and_guards() {
    for global in ["", "fn g() -> u64 { 1 }"] {
        for arms in [
            "Some(g) => g(), None => 0",
            "Some(g) if g() == 42 => 42, _ => 0",
        ] {
            let source = format!(
                "module callable\n{global}\nfn main() -> u64 {{ match Some(|| 42) {{ {arms} }} }}"
            );
            engines::runs(&source, &[&["run"]], "42");
        }
    }
    check_and_run_with_wasm(
        r#"module non_callable
fn g() -> u64 { 42 }
fn main() -> u64 { match Some(1) { Some(g) => non_callable::g(), None => 0 } }
"#,
    );
}

fn native_union(source: &str) {
    support::cli(source, &["check"], 0);
    engines::runs(source, engines::ALL, "42");
    let module = axiom::parser::parse_module(source).unwrap();
    let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
    assert!(
        err.contains("use an enum with a variant for each"),
        "{source}\n{err}"
    );
}

#[test]
fn union_members_are_selected_by_payload_type_in_either_order() {
    for ty in ["Option<u64> | Option<str>", "Option<str> | Option<u64>"] {
        native_union(&format!(
            r#"module number
fn f(x: {ty}) -> u64 {{ match x {{ Option<u64>.Some as n => n.value, _ => 0 }} }}
fn main() -> u64 {{ f(Some(42)) }}
"#
        ));
        native_union(&format!(
            r#"module text
fn f(x: {ty}) -> u64 {{
    match x {{ Option<str>.Some as s => if Str.eq(s.value, "yes") {{ 42 }} else {{ 1 }}, _ => 0 }}
}}
fn main() -> u64 {{ f(Some("yes")) }}
"#
        ));
    }
    native_union(
        r#"module typed_number
fn f(x: Option<u64> | Option<i64>) -> u64 {
    match x { Option<u64>.Some as n => n.value, _ => 0 }
}
fn main() -> u64 { let n: u64 = 42; f(Some(n)) }
"#,
    );
    native_union(
        r#"module empty_vec
fn f(x: Option<Vec<str>> | Option<u64>) -> u64 { 42 }
fn main() -> u64 { f(Some([])) }
"#,
    );
}

#[test]
fn scalar_callers_tag_signed_and_unsigned_union_arguments() {
    let source = r#"module ints
fn f(v: u64 | i64) -> u64 { match v { -1 => 42, 0..4 => 1, _ => 0 } }
fn main() -> u64 { let x: i64 = -1; let y: u64 = 2; f(x) + f(y) }
"#;
    engines::runs(source, engines::ALL, "43");
}

#[test]
fn integer_zero_in_a_union_is_not_the_first_enum_tag() {
    let source = r#"module intwithenum
enum E { A { x: u64 }, B }
fn f(v: E | i64) -> u64 { match v { E.A as a => a.x, E.B => 7, _ => 42 } }
fn main() -> u64 { f(0) }
"#;
    engines::runs(source, engines::ALL, "42");
}

#[test]
fn union_dispatch_distinguishes_identical_variant_tags_and_payloads_across_calls() {
    let source = r#"module union_tags
enum E { A { x: u64 }, B }
enum F { A { x: u64 }, B }
fn choose(n: u64) -> E | F {
    if n == 0 { return new E.A { x: 7 }; }
    if n == 1 { return new F.A { x: 7 }; }
    if n == 2 { return E.B; }
    F.B
}
fn score(v: E | F) -> u64 {
    match v { E.A as e => e.x, F.A as f => f.x + 1, E.B => 3, F.B => 4 }
}
fn main() -> u64 {
    score(choose(0)) * 1000 + score(choose(1)) * 100 + score(choose(2)) * 10 + score(choose(3))
}
"#;
    engines::runs(source, engines::ALL, "7834");
}

#[test]
fn unions_reject_ambiguous_values_patterns_and_unrelated_payloads() {
    for (other, arg, code, message) in [
        ("str", "None", "CANNOT_INFER_TYPE", "`None` is ambiguous"),
        ("i64", "Some(1)", "CANNOT_INFER_TYPE", "`Some` is ambiguous"),
        ("str", "Some(true)", "TYPE_MISMATCH", "found `Some` of bool"),
    ] {
        refused(
            &format!(
                "fn f(x: Option<u64> | Option<{other}>) -> u64 {{ 42 }}\nfn main() -> u64 {{ f({arg}) }}"
            ),
            code,
            message,
        );
    }
    for pattern in ["Some(v)", "Some"] {
        refused(
            &format!(
                "fn f(x: Option<u64> | Option<str>) -> u64 {{ match x {{ {pattern} => 1, _ => 0 }} }}"
            ),
            "CANNOT_INFER_TYPE",
            "`Some` is ambiguous",
        );
    }
}

#[test]
fn bare_variants_match_the_only_option_in_a_union() {
    native_union(
        r#"module bare_union
fn f(x: Option<u64> | u64) -> u64 { match x { Some => 1, None => 42, _ => 0 } }
fn main() -> u64 { f(None) }
"#,
    );
}

#[test]
fn the_interpreter_prints_a_type_as_the_program_writes_it() {
    let source = r#"module show
enum E { A { n: u64 }, B }
struct Bx<T> { v: T }
struct R { o: Option<E>, b: Bx<u64> }
fn main() -> R { new R { o: new Option<E>.Some { value: new E.A { n: 4 } }, b: new Bx<u64> { v: 3 } } }
"#;
    let (out, _) = support::cli(source, &["run"], 0);
    let value = "=> R { b: Bx<u64> { v: 3 }, o: Option<E>.Some { value: E.A { n: 4 } } }";
    assert!(out.trim_end().ends_with(value), "{out}");
}

#[test]
fn native_engines_run_mixed_unions_and_wasm_reports_the_source_line() {
    const ENUM: &str = "use an enum with a variant for each";
    // Wasm refuses the value in `main`, before the function that gets it.
    for (source, wasm) in [
        (
            r#"module options
fn f(
    x: Option<u64> | Option<str>,
) -> u64 {
    match x { Option<u64>.Some as n => n.value, _ => 0 }
}
fn main() -> u64 {
    let n = 42;
    f(Some(n))
}
"#,
            ("line 9: a compiled program cannot hold a value", ENUM),
        ),
        (
            r#"module enums
enum E { A { x: u64 }, B { x: u64 } }
enum F { A { x: u64 }, B { x: u64 } }
fn f(
    v: E | F,
) -> u64 {
    match v { E.A as e => e.x, E.B as e => 2, F.A as e => e.x + 1, F.B as e => 4 }
}
fn main() -> u64 {
    let e = new F.A { x: 41 };
    f(e)
}
"#,
            ("line 11: a compiled program cannot hold a value", ENUM),
        ),
        (
            r#"module passed_on
struct P { n: u64 }
fn f(x: u64 | P) -> u64 { 42 }
fn main() -> u64 {
    let p = new P { n: 1 };
    f(p)
}
"#,
            ("line 6: a compiled program cannot hold a value", ENUM),
        ),
    ] {
        support::cli(source, &["check"], 0);
        engines::runs(source, engines::ALL, "42");
        let module = axiom::parser::parse_module(source).unwrap();
        let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
        assert!(
            err.contains(wasm.0) && err.contains(wasm.1),
            "Wasm: {source}\n{err}"
        );
    }
    let words = r#"module words
fn id(x: u64 | f64) -> u64 | f64 { x }
fn f(x: u64 | f64) -> u64 { 21 }
fn main() -> u64 { f(id(2.5)) + f(id(7)) }
"#;
    engines::runs(words, engines::ALL, "42");
}

#[test]
fn vector_elements_supply_the_type_of_none_in_either_order() {
    for body in [
        "let v = [Some(42), None]; match v[1] { Some => 1, _ => 42 }",
        "let v = [None, Some(42)]; match v[1] { Some(x) => x, _ => 1 }",
    ] {
        let source = format!("module elements\nfn main() -> u64 {{ {body} }}");
        engines::runs(&source, &[&["run"]], "42");
    }
}

#[test]
fn shorthand_errors_preserve_other_errors_on_the_same_line_without_duplicates() {
    let source = "module errors\nfn main() -> u64 { let x = None; let b: bool = 42; 0 }";
    let out = engines::refused(source, "CANNOT_INFER_TYPE");
    assert!(
        out.lines()
            .any(|line| line.contains("[TYPE_MISMATCH]") && line.contains("'b'")),
        "{out}"
    );

    let source = "module single\nfn f(x: u64) -> u64 { x }\nfn main() -> u64 { f(None) }";
    let out = engines::refused(source, "TYPE_MISMATCH");
    assert_eq!(out.matches("TYPE_MISMATCH]").count(), 1, "{out}");
}

#[test]
fn none_matches_a_variant_on_an_option() {
    check_and_run_with_wasm(
        "module binding\nfn main() -> u64 { match Some(1) { None => 1, _ => 42 } }",
    );
}

#[test]
fn a_free_function_parameter_named_self_supplies_the_argument_type() {
    check_and_run_with_wasm(
        r#"module parameter
fn f(self: Option<u64>) -> u64 { self.unwrap_or(42) }
fn main() -> u64 { f(None) }
"#,
    );
}

#[test]
fn closure_results_can_constrain_none_without_guessing_arithmetic_types() {
    for call in [
        "None.map(|n| n)",
        "None.map(|n| if n == n { n } else { n })",
        "None.and_then(|n| Some(n))",
    ] {
        check_and_run_with_wasm(&format!(
            "module closures\nfn main() -> u64 {{ let y: Option<u64> = {call}; y.unwrap_or(42) }}"
        ));
    }
    refused(
        "fn main() -> u64 { let y: Option<f64> = None.map(|n| n * 2); 0 }",
        "CANNOT_INFER_TYPE",
        "type of `None`",
    );
}

#[test]
fn full_patterns_decide_the_type_of_none_when_they_agree() {
    for arms in [
        "Option<u64>.Some as s => s.value, None => 42",
        "None => 42, Option<u64>.Some as s => s.value",
    ] {
        check_and_run_with_wasm(&format!(
            "module arms\nfn main() -> u64 {{ match None {{ {arms} }} }}"
        ));
    }
    check_and_run(
        r#"module tuple
fn main() -> u64 {
    match (None, 1) { (None, _) => 42, (Option<u64>.Some as s, _) => 1 }
}
"#,
    );
    refused(
        "fn main() -> u64 { match None { Option<u64>.Some as s => s.value, Option<str>.None => 42 } }",
        "CANNOT_INFER_TYPE",
        "type of `None`",
    );
}

#[test]
fn fmt_preserves_shorthand_patterns() {
    let source = r#"module formatting
fn f(x: Option<u64>) -> u64 { match x { Some(v) if v > 0 => v, Some(_) => 0, None => 1 } }
fn g(x: Result<u64, u64>) -> u64 { match x { Ok(_) => 0, Err(e) => e } }
"#;
    let (out, _) = support::cli(source, &["fmt"], 0);
    for pattern in [
        " Some(v) if",
        " Some(_) =>",
        " None =>",
        " Ok(_) =>",
        " Err(e) =>",
    ] {
        assert!(out.contains(pattern), "{pattern}\n{out}");
    }
}
