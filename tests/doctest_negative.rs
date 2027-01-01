use crate::support::process;
use crate::temp;

use std::{fs, process::Command};

const BAD_RETURN: &str = "fn bad() -> u64 { true }";
const BAD_EFFECT: &str = "fn f() -> u64 { let g = |x| Clock.monotonic_ns(); g(1) }";

fn doc(mode: &str, body: &str, extra: &str, exit: i32) -> String {
    let root = temp::temp_folder();
    let source = format!(
        "module guide
/// Example.
/// ```axiom,{mode}
/// {body}
/// ```
fn guide_value() -> u64 {{ 1 }}
{extra}
"
    );
    fs::write(root.join("main.ax"), &source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "-o", "site", "--test"]);
    let (status, out, err) = process::run(command, &root);
    assert_eq!(status.code(), Some(exit), "{source}\n{out}\n{err}");
    if exit == 0 {
        assert!(out.contains("doc tests: 1 passed, 0 ignored"), "{out}");
    }
    err
}

#[test]
fn negative_examples_match_syntax_and_tier_zero_diagnostics() {
    doc("compile_fail", "let x = ;", "", 0);
    doc(
        "compile_fail,expected=expects return type",
        BAD_RETURN,
        "",
        0,
    );
    doc("type_fail,expected=RETURN_TYPE_MISMATCH", BAD_RETURN, "", 0);
    doc(
        "type_fail,expected=SIGN_MISMATCH",
        "fn f(a: u64, b: i64) -> bool { a == b }",
        "",
        0,
    );
    doc(
        "type_fail,expected=CONTAINER_EQUALITY",
        "fn f(a: Vec<u64>, b: Vec<u64>) -> bool { a == b }",
        "",
        0,
    );
    doc("effect_fail,expected=UNDECLARED_EFFECT", BAD_EFFECT, "", 0);
    doc(
        "ownership_fail,expected=MVS_IMMUTABLE_BORROW_AS_MUT",
        "fn f(v: Vec<Vec<u64>>) { let mut w = v[0]; w.push(1); }",
        "",
        0,
    );
    doc(
        "ownership_fail,expected=CONTAINER_ALIAS",
        "fn f(v: Vec<u64>) { let w = v; }",
        "",
        0,
    );
}

#[test]
fn compile_fail_reports_the_parse_error_inside_the_function() {
    let body = "fn f() -> u64 {
///  let y = ;
///   5
/// }";
    doc("compile_fail,expected=unexpected token Semi", body, "", 0);
    doc("compile_fail,expected=PARSE_ERROR", body, "", 0);
    let err = doc("compile_fail,expected=unexpected token Fn", body, "", 1);
    assert!(err.contains("main.ax:5:"), "{err}");
}

#[test]
fn negative_modes_recognize_inference_comptime_and_send_errors() {
    doc(
        "type_fail,expected=CANNOT_INFER_TYPE",
        "let x = None;",
        "",
        0,
    );
    doc(
        "effect_fail,expected=COMPTIME_IMPURE",
        "fn bad() -> u64 uses { Clock } { comptime(Clock.monotonic_ns()) }",
        "",
        0,
    );
    doc(
        "ownership_fail,expected=CONCURRENT_SEND_REQUIRES_TAKE",
        "let c = Channel<Vec<u64>>.new(); let v = [1, 2]; c.send(v);",
        "",
        0,
    );
}

#[test]
fn wrong_category_or_expected_text_points_to_the_example_body() {
    for (mode, body) in [
        ("type_fail", BAD_EFFECT),
        ("effect_fail", BAD_RETURN),
        ("ownership_fail", BAD_RETURN),
        ("type_fail,expected=return_type_mismatch", BAD_RETURN),
    ] {
        let err = doc(mode, body, "", 1);
        assert!(err.contains("main.ax:4:"), "{mode}: {err}");
    }
}

#[test]
fn compile_fail_rejects_valid_code() {
    let err = doc("compile_fail", "let x = 1;", "", 1);
    assert!(err.contains("main.ax:4:"), "{err}");
}

#[test]
fn unrelated_module_error_cannot_satisfy_a_negative_example() {
    doc(
        "type_fail,expected=RETURN_TYPE_MISMATCH",
        "fn good() -> u64 { 1 }",
        BAD_RETURN,
        1,
    );
}
