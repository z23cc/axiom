#![cfg(unix)]

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn sessions<const N: usize>(flags: &[&str], source: &str, requests: [Value; N]) -> [Value; N] {
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let setup = [
        json!({"op":"open","source":source}),
        json!({"op":"begin","session":"a"}),
    ];
    let mut input = child.stdin.take().unwrap();
    for request in setup.iter().chain(&requests) {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut lines = std::str::from_utf8(&output.stdout).unwrap().lines();
    let mut reply = |request: Value| {
        let line = lines
            .next()
            .unwrap_or_else(|| panic!("no reply to {request}"));
        let response: Value = serde_json::from_str(line).unwrap();
        if request["op"] != "edit_and_verify" {
            assert_eq!(response["ok"], true, "{request} returned {response}");
        }
        response
    };
    for request in setup {
        reply(request);
    }
    let replies = requests.map(reply);
    assert_eq!(lines.next(), None);
    replies
}

#[test]
fn verifies_only_direct_and_transitive_tests_of_the_combined_private_edit() {
    let source = r#"module app
fn left() -> u64 { 1 }
fn right() -> u64 { 2 }
fn sum() -> u64 { left() + right() }
fn total() -> u64 { sum() }
fn spare() -> u64 { 7 }
test "direct" { assert_eq(left(), 2); }
test "transitive" { assert_eq(total(), 3); }
test "unrelated failure" { assert_eq(spare(), 0); }
"#;
    let [verified, preview, head] = sessions(
        &["--allow-tests"],
        source,
        [
            json!({"op":"edit_and_verify","session":"a","edits":[
                {"fn_name":"app::left","code":"{ 2 }"},
                {"fn_name":"right","code":"{ 1 }"}
            ]}),
            json!({"op":"preview","session":"a"}),
            json!({"op":"head"}),
        ],
    );
    assert_eq!(
        verified,
        json!({"ok":true,"cache_hits":1,"tests":{"total":2,"passed":2},
               "head_revision":0,"digest":preview["digest"]})
    );
    assert_eq!(
        preview["source"],
        source
            .replace("left() -> u64 { 1 }", "left() -> u64 { 2 }")
            .replace("right() -> u64 { 2 }", "right() -> u64 { 1 }")
    );
    assert_eq!(head["source"], source);
}

#[test]
fn accepts_a_checked_edit_when_there_are_no_tests() {
    let source = "module app\nfn amount() -> u64 { 1 }\n";
    let [verified, draft] = sessions(
        &["--allow-tests"],
        source,
        [
            json!({"op":"edit_and_verify","session":"a","edits":[{"fn_name":"amount","code":"{ 2 }"}]}),
            json!({"op":"read","session":"a"}),
        ],
    );
    assert_eq!(verified["ok"], true, "{verified}");
    assert_eq!(verified["tests"], json!({"total":0,"passed":0}));
    assert_eq!(draft["source"], source.replace("{ 1 }", "{ 2 }"));
}

#[test]
fn check_and_transitive_test_failures_both_preserve_the_existing_draft() {
    let source = r#"module app
fn amount() -> u64 { 1 }
fn subtotal() -> u64 { amount() }
fn total() -> u64 { subtotal() }
fn spare() -> u64 { 7 }
test "amount via total" { assert_eq(total(), 1); }
"#;
    let read = json!({"op":"read","session":"a"});
    let [_, before, bad_check, after_check, bad_test, after_test] = sessions(
        &["--allow-tests"],
        source,
        [
            json!({"op":"batch","session":"a","edits":[{"fn_name":"spare","code":"{ 8 }"}]}),
            read.clone(),
            json!({"op":"edit_and_verify","session":"a","edits":[
                {"fn_name":"spare","code":"{ true }"}
            ]}),
            read.clone(),
            json!({"op":"edit_and_verify","session":"a","edits":[
                {"fn_name":"spare","code":"{ 9 }"},
                {"fn_name":"amount","code":"{ 2 }"}
            ]}),
            read,
        ],
    );
    assert_eq!(before["source"], source.replace("{ 7 }", "{ 8 }"));
    assert_eq!(bad_check["ok"], false, "{bad_check}");
    assert_eq!(after_check, before);
    assert_eq!(bad_test["ok"], false, "{bad_test}");
    assert_eq!(after_test, before);
}

#[test]
fn verification_requires_explicit_test_execution_permission() {
    let source =
        "module app\nfn amount() -> u64 { 1 }\ntest \"value\" { assert_eq(amount(), 2); }\n";
    let [denied, draft] = sessions(
        &[],
        source,
        [
            json!({"op":"edit_and_verify","session":"a","edits":[{"fn_name":"amount","code":"{ 2 }"}]}),
            json!({"op":"read","session":"a"}),
        ],
    );
    assert_eq!(denied["ok"], false, "{denied}");
    assert_eq!(denied["error"]["code"], "tests_disabled");
    assert_eq!(draft["source"], source);
}
