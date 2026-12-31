#[path = "support/process.rs"]
mod process;

use axiom::acp::{handle_mcp_message, McpState};
use serde_json::{json, Value};
use std::{fs, process::Command};

const SOURCE: &str = "module pricing
fn quote(x: u64) -> u64 uses { Console } fails { Bad }
    requires { x > 0 } ensures |r| { r == x }
{
    let private_amount = x;
    private_amount
}
fn checkout() -> u64 uses { Console } fails { Bad } {
    let total = quote(37)?;
    total
}";

#[test]
fn primer_prints_the_published_document_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.arg("primer");
    let (status, stdout, stderr) = process::run(command, dir.path());
    assert!(status.success(), "{status}: {stderr}");
    assert_eq!(stdout, fs::read_to_string("docs/primer.md").unwrap());
}

fn mcp(method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    let reply = handle_mcp_message(&mut McpState::default(), &request.to_string()).unwrap();
    let response: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(response["id"], 1);
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn call(name: &str, arguments: Value) -> Value {
    let result = mcp("tools/call", json!({"name":name, "arguments":arguments}));
    assert_ne!(result["isError"], true, "{result}");
    assert!(!result.to_string().contains("private_amount"), "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn both_context_tools_advertise_bodies() {
    let list = mcp("tools/list", json!({}));
    for name in ["axiom_context_pack", "axiom_slice"] {
        let tool = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(
            tool["inputSchema"]["properties"]["bodies"]["type"], "string",
            "{tool}"
        );
    }
}

fn assert_context(text: &str, show_focus: bool) {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for part in [
        "fn checkout() -> u64",
        "fn quote(x: u64) -> u64 uses { Console } fails { Bad }",
        "requires { (x > 0) }",
        "ensures |r| { (r == x) }",
    ] {
        assert!(flat.contains(part), "missing {part} in {text}");
    }
    assert_eq!(flat.contains("let total = quote(37)"), show_focus, "{text}");
}

#[test]
fn context_pack_expands_the_focus_only_on_request() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pricing.ax"), SOURCE).unwrap();
    let mut args = json!({"root":dir.path(), "focus":"checkout"});
    let default = call("axiom_context_pack", args.clone());
    assert_context(default["skeleton"].as_str().unwrap(), false);

    args["bodies"] = json!("focus_only");
    let focused = call("axiom_context_pack", args);
    assert_context(focused["skeleton"].as_str().unwrap(), true);
}

#[test]
fn slice_expands_only_the_target_by_default_and_with_focus_only() {
    let mut args = json!({"source":SOURCE, "symbol":"checkout"});
    let default = call("axiom_slice", args.clone());
    assert_context(default["slice_source"].as_str().unwrap(), true);

    args["bodies"] = json!("focus_only");
    let focused = call("axiom_slice", args);
    assert_context(focused["slice_source"].as_str().unwrap(), true);
}
