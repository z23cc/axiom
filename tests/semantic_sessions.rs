use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

#[test]
fn sessions_keep_drafts_private_and_recover_after_a_malformed_line() {
    let requests = r#"{"op":"open","source":"module demo\nfn f(x: u64) -> u64 { 0 }\nfn g() -> u64 { 1 }\n"}
{"op":"begin","session":"a"}
{"op":"begin","session":"b"}
{"op":"patch","session":"a","kind":"replace_body","fn_name":"f","code":"{ x }"}
{"op":"patch","session":"b","kind":"replace_body","fn_name":"g","code":"{ 2 }"}
{"op":"head"}
{bad
INVALID_BYTE
{"op":"commit","session":"b"}
{"op":"head"}
{"op":"commit","session":"a"}
{"op":"head"}
"#;
    let mut input = requests.as_bytes().to_vec();
    input[requests.find("INVALID_BYTE").unwrap()] = 0xff;
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.lines().count());
    for (request, reply) in requests.lines().zip(&replies) {
        if matches!(request, "{bad" | "INVALID_BYTE") {
            assert_eq!(reply["ok"], false, "{reply}");
            assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
        } else {
            assert_eq!(reply["ok"], true, "{request} returned {reply}");
        }
    }
    let original = "module demo\nfn f(x: u64) -> u64 { 0 }\nfn g() -> u64 { 1 }\n";
    let after_b = original.replace("{ 1 }", "{ 2 }");
    let after_a = after_b.replace("{ 0 }", "{ x }");
    for (index, revision, source) in [(5, 0, original), (9, 1, &after_b), (11, 2, &after_a)] {
        assert_eq!(replies[index]["revision"], revision);
        assert_eq!(replies[index]["source"], source);
    }
}
