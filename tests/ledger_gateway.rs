#[path = "support/engines.rs"]
mod engines;
mod support;

use std::{fs, process::Command};

const NATIVE: &[&str] = &["build", "--target", "native", "-o", "./program", "--run"];

const FILES: &[(&str, &str)] = &[
    ("ledger.ax", include_str!("../examples/ledger/ledger.ax")),
    ("gateway.ax", include_str!("../examples/ledger/gateway.ax")),
];

const REQUESTS: &str = r#"pure module demo
import ledger;
import gateway;

fn matches_reply(reply: Reply, expected: str) -> bool {
    let s = reply.state;
    Str.eq(reply.body, expected) && s.left == 58 && s.right == 42
        && s.last_id == 1 && s.last_from == 0 && s.last_amount == 42
}

fn main() -> u64 {
    let request = "{\"id\":1,\"from\":0,\"amount\":42}";
    let applied = dispatch_request(initial(100, 0), 0, request);
    if !matches_reply(applied, "{\"code\":0,\"left\":58,\"right\":42,\"event\":true}") { return 1; }

    let retry = dispatch_request(applied.state, 0, request);
    if !matches_reply(retry, "{\"code\":0,\"left\":58,\"right\":42,\"event\":false}") { return 2; }

    let conflict = dispatch_request(retry.state, 0, "{\"id\":1,\"from\":0,\"amount\":41}");
    if !matches_reply(conflict, "{\"code\":2,\"left\":58,\"right\":42,\"event\":false}") { return 3; }

    let invalid = "{\"code\":7,\"left\":58,\"right\":42,\"event\":false}";
    let malformed = dispatch_request(conflict.state, 0, "{");
    if !matches_reply(malformed, invalid) { return 4; }
    let missing = dispatch_request(malformed.state, 0, "{\"id\":2,\"from\":0}");
    if !matches_reply(missing, invalid) { return 5; }
    let wrong_type = dispatch_request(missing.state, 0, "{\"id\":2,\"from\":0,\"amount\":\"1\"}");
    if !matches_reply(wrong_type, invalid) { return 6; }

    let denied = dispatch_request(wrong_type.state, 1, "{\"id\":2,\"from\":0,\"amount\":1}");
    if !matches_reply(denied, "{\"code\":8,\"left\":58,\"right\":42,\"event\":false}") { return 7; }
    42
}
"#;

#[test]
fn pure_gateway_applies_once_and_preserves_state_on_rejection() {
    for args in engines::ENGINES.iter().copied().chain([NATIVE]) {
        let (out, err) = support::workspace(REQUESTS, FILES, args, 0);
        assert!(out.trim_end().ends_with(" 42"), "{args:?}\n{out}\n{err}");
    }
}

#[test]
fn strict_json_reads_distinguish_zero_false_and_empty_from_errors() {
    let source = r#"pure module strict_reads
import std_json_value;

fn check_fields(doc: JsonValue) -> u64 {
    let number = json_field(doc, "n");
    let flag = json_field(doc, "b");
    let text = json_field(doc, "s");
    let n: Result<u64, JsonReadError> = json_read_u64(number);
    let b: Result<bool, JsonReadError> = json_read_bool(flag);
    let s: Result<str, JsonReadError> = json_read_str(text);
    if n.unwrap_or(1) != 0 { return 3; }
    if b.unwrap_or(true) { return 4; }
    if !Str.eq(s.unwrap_or("missing"), "") { return 5; }

    let absent = json_field(doc, "missing");
    if !json_read_u64(absent).is_err() { return 6; }
    if !json_read_bool(absent).is_err() { return 7; }
    if !json_read_str(absent).is_err() { return 8; }
    if !json_read_u64(flag).is_err() { return 9; }
    if !json_read_bool(number).is_err() { return 10; }
    if !json_read_str(number).is_err() { return 11; }
    42
}

fn main() -> u64 {
    if !json_parse_value("{").is_err() { return 1; }
    let parsed: Result<JsonValue, JsonReadError> = json_parse_value("{\"n\":0,\"b\":false,\"s\":\"\"}");
    match parsed {
        Result<JsonValue, JsonReadError>.Err => 2,
        Result<JsonValue, JsonReadError>.Ok as v => check_fields(v.value),
    }
}
"#;
    engines::runs(source, engines::ENGINES, "42");
    engines::runs(source, &[NATIVE], "42");
}

#[test]
fn ledger_edge_runs_on_wasi_preview1() {
    let root = std::env::temp_dir().join(format!("axiom-ledger-edge-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let wasm = root.join("edge.wasm");
    support::workspace(
        include_str!("../examples/ledger/edge.ax"),
        FILES,
        &["build", "--target", "wasi", "-o", wasm.to_str().unwrap()],
        0,
    );
    let script = r#"
        const { WASI } = require('node:wasi');
        const wasi = new WASI({ version: 'preview1' });
        const bytes = require('node:fs').readFileSync(process.argv[1]);
        const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), wasi.getImportObject());
        process.exitCode = wasi.start(instance);
    "#;
    let run = Command::new("node")
        .args(["-e", script])
        .arg(&wasm)
        .output();
    fs::remove_file(wasm).unwrap();
    fs::remove_dir(root).unwrap();
    let output = run.expect("run Node WASI preview1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.trim() == "42",
        "{stdout}\n{stderr}"
    );
}
