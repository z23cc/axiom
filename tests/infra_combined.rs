//! Exercise session policies and workspace publication through the CLI.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;

struct Cli {
    child: Child,
    io: BufReader<UnixStream>,
}

impl Cli {
    fn start(args: &[&str]) -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        let timeout = Some(Duration::from_secs(30));
        client.set_read_timeout(timeout).unwrap();
        client.set_write_timeout(timeout).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(args)
            .stdin(OwnedFd::from(server.try_clone().unwrap()))
            .stdout(OwnedFd::from(server))
            .spawn()
            .unwrap();
        Self {
            child,
            io: BufReader::new(client),
        }
    }

    fn request(&mut self, request: Value) -> Value {
        writeln!(self.io.get_mut(), "{request}").unwrap();
        let mut line = String::new();
        self.io.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{request} returned {line:?}: {e}"))
    }

    fn ok(&mut self, request: Value) -> Value {
        let reply = self.request(request);
        assert_eq!(reply["ok"], true, "{reply}");
        reply
    }

    fn mcp_session(&mut self, id: u64, args: Value) -> Value {
        let reply = self.request(json!({
            "jsonrpc":"2.0", "id":id, "method":"tools/call",
            "params":{"name":"axiom_session","arguments":args}
        }));
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let text = &reply["result"]["content"][0]["text"];
        let body: Value = serde_json::from_str(text.as_str().unwrap()).unwrap();
        assert_eq!(body["ok"], true, "{body}");
        body
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sandbox_source(path: &Path) -> String {
    fs::write(path, "host").unwrap();
    format!(
        r#"module app
fn amount() -> u64 {{ 1 }}
test "affected" {{
    assert_eq(amount(), 2);
    assert(Fs.read_text({path}).is_none());
    assert(Fs.write_text({path}, "virtual"));
    assert(Fs.read_text({path}).unwrap_or("") == "virtual");
}}
"#,
        path = json!(path.canonicalize().unwrap())
    )
}

#[test]
fn edit_and_verify_runs_only_affected_tests_with_virtual_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sentinel");
    let source = sandbox_source(&path) + "test \"unrelated\" { assert(false); }\n";
    let mut cli = Cli::start(&["sessions", "--allow-tests", "--sandbox"]);
    cli.ok(json!({"op":"open","source":source}));
    cli.ok(json!({"op":"begin","session":"a"}));
    let verified = cli.ok(json!({
        "op":"edit_and_verify","session":"a","edits":[{"fn_name":"amount","code":"{ 2 }"}]
    }));
    assert_eq!(verified["tests"], json!({"total":1,"passed":1}));
    assert_eq!(fs::read_to_string(path).unwrap(), "host");
    assert_eq!(cli.ok(json!({"op":"head"}))["source"], source);
}

#[test]
fn deletion_policy_precedes_required_sandbox_tests() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sentinel");
    let source = sandbox_source(&path) + "test \"protected\" { assert(true); }\n";
    let mut cli = Cli::start(&[
        "sessions",
        "--require-tests",
        "--sandbox",
        "--forbid-test-deletion",
    ]);
    cli.ok(json!({"op":"open","source":source}));
    let head = cli.ok(json!({"op":"head"}));
    cli.ok(json!({"op":"begin","session":"delete"}));
    cli.ok(json!({
        "op":"patch","session":"delete","kind":"remove_test","test_name":"protected"
    }));
    // The remaining test would fail at runtime because amount() still returns 1.
    let rejected = cli.request(json!({"op":"commit","session":"delete"}));
    assert_eq!(rejected["error"]["code"], "policy_violation", "{rejected}");
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--forbid-test-deletion")
    );
    assert_eq!(cli.ok(json!({"op":"head"})), head);

    for (session, code) in [("fail", "{ 3 }"), ("pass", "{ 2 }")] {
        cli.ok(json!({"op":"begin","session":session}));
        cli.ok(json!({
            "op":"patch","session":session,"kind":"replace_body","fn_name":"amount","code":code
        }));
        let commit = cli.request(json!({"op":"commit","session":session,"expected_head":0}));
        if session == "fail" {
            assert_eq!(commit["error"]["code"], "tests_failed", "{commit}");
            assert_eq!(cli.ok(json!({"op":"head"})), head);
        } else {
            assert_eq!(commit["ok"], true, "{commit}");
            assert_eq!(commit["revision"], 1);
        }
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "host");
}

#[test]
fn core_mcp_verifies_commits_and_flushes_an_import_without_a_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.ax");
    let prices = dir.path().join("prices.ax");
    let entry = r#"module app
import prices;
fn total() -> u64 { prices::amount() }
test "approved" { assert_eq(total(), 2); }
"#;
    let original = "module prices\npub fn amount() -> u64 { 1 }\n";
    fs::write(&main, entry).unwrap();
    fs::write(&prices, original).unwrap();

    let mut cli = Cli::start(&["mcp", "--allow-tests"]);
    let opened = cli.mcp_session(1, json!({"op":"open_workspace","root":dir.path()}));
    assert_eq!(opened["entry"], "main.ax");
    cli.mcp_session(2, json!({"op":"begin","session":"a"}));
    let verified = cli.mcp_session(3, json!({
        "op":"edit_and_verify","session":"a","edits":[{"fn_name":"prices::amount","code":"{ 2 }"}]
    }));
    assert_eq!(verified["tests"], json!({"total":1,"passed":1}));
    assert_eq!(verified["head_revision"], 0);
    let commit = cli.mcp_session(
        4,
        json!({
            "op":"commit","session":"a","expected_head":verified["head_revision"],
            "expected_digest":verified["digest"]
        }),
    );
    assert_eq!(commit["revision"], 1);
    assert_eq!(commit["digest"], verified["digest"]);
    assert_eq!(fs::read_to_string(&prices).unwrap(), original);
    let flushed = cli.mcp_session(5, json!({"op":"flush","expected_head":commit["revision"]}));
    assert_eq!(flushed["revision"], commit["revision"]);
    assert_eq!(flushed["digest"], commit["digest"]);
    assert_eq!(flushed["written"], json!(["prices.ax"]));
    assert_eq!(
        fs::read_to_string(prices).unwrap(),
        original.replace("{ 1 }", "{ 2 }")
    );
    assert_eq!(fs::read_to_string(main).unwrap(), entry);
}
