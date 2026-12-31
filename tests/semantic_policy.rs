//! Commit-time test policy for `axiom sessions --require-tests`.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;

const SOURCE: &str = r#"module demo
fn left() -> u64 { 0 }
fn right() -> u64 { 0 }
test "budget" { assert(left() + right() <= 1); }
"#;

struct Sessions {
    child: Child,
    io: BufReader<UnixStream>,
}

impl Sessions {
    fn start(flags: &[&str], state: Option<&Path>) -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        let timeout = Some(Duration::from_secs(30));
        client.set_read_timeout(timeout).unwrap();
        client.set_write_timeout(timeout).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.arg("sessions").args(flags);
        if let Some(dir) = state {
            command.arg("--state-dir").arg(dir);
        }
        let child = command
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
        assert!(
            line.ends_with('\n'),
            "incomplete reply for {request}: {line}"
        );
        serde_json::from_str(&line).unwrap()
    }

    fn ok(&mut self, request: Value) -> Value {
        let reply = self.request(request);
        assert_eq!(reply["ok"], true, "{reply}");
        reply
    }

    fn error(&mut self, request: Value, code: &str) {
        let reply = self.request(request);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }

    fn edit(&mut self, session: &str, name: &str, body: &str) {
        self.ok(json!({"op":"begin","session":session}));
        self.ok(json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":body}));
    }

    fn assert_consumed(&mut self) {
        self.error(json!({"op":"read","session":"a"}), "unknown_session");
    }
}

impl Drop for Sessions {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn fresh_unguarded_commit_cannot_skip_tests() {
    let mut cli = Sessions::start(&["--require-tests"], None);
    cli.ok(json!({"op":"open","source":SOURCE}));
    let before = cli.ok(json!({"op":"head"}));
    cli.edit("a", "left", "{ 2 }");
    cli.error(json!({"op":"commit","session":"a"}), "tests_failed");
    cli.assert_consumed();
    assert_eq!(cli.ok(json!({"op":"head"})), before);
}

#[test]
fn ordinary_commit_retests_the_merged_candidate_before_publication_and_persistence() {
    let dir = temp::temp_folder();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("checkpoint.json");
    let mut cli = Sessions::start(&["--require-tests"], Some(&dir));
    cli.ok(json!({"op":"open","source":SOURCE}));
    cli.edit("a", "left", "{ 1 }");
    assert_eq!(cli.ok(json!({"op":"test","session":"a"}))["success"], true);

    // Each draft passes alone. Replaying a on b's revision exceeds the budget.
    cli.edit("b", "right", "{ 1 }");
    assert_eq!(cli.ok(json!({"op":"commit","session":"b"}))["revision"], 1);
    let published = cli.ok(json!({"op":"head"}));
    assert_eq!(
        published["source"],
        SOURCE.replace("right() -> u64 { 0 }", "right() -> u64 { 1 }")
    );
    let saved = fs::read(&path).unwrap();
    cli.error(json!({"op":"commit","session":"a"}), "tests_failed");
    cli.assert_consumed();
    assert_eq!(cli.ok(json!({"op":"head"})), published);
    assert_eq!(fs::read(&path).unwrap(), saved);
    drop(cli);

    let mut restarted = Sessions::start(&["--require-tests"], Some(&dir));
    assert_eq!(restarted.ok(json!({"op":"head"})), published);
}

#[test]
fn head_and_digest_guards_take_precedence_then_tests_decide_the_commit() {
    let mut cli = Sessions::start(&["--require-tests"], None);
    cli.ok(json!({"op":"open","source":SOURCE}));
    let before = cli.ok(json!({"op":"head"}));
    for code in ["stale_head", "digest_mismatch", "tests_failed"] {
        cli.edit("a", "left", "{ 2 }");
        let preview = cli.ok(json!({"op":"preview","session":"a"}));
        let head = if code == "stale_head" { 1 } else { 0 };
        let digest = if code == "tests_failed" {
            preview["digest"].clone()
        } else {
            json!("0".repeat(64))
        };
        cli.error(
            json!({"op":"commit","session":"a","expected_head":head,"expected_digest":digest}),
            code,
        );
        cli.assert_consumed();
        assert_eq!(cli.ok(json!({"op":"head"})), before);
    }

    cli.edit("a", "left", "{ 1 }");
    let preview = cli.ok(json!({"op":"preview","session":"a"}));
    let committed = cli.ok(json!({
        "op":"commit","session":"a",
        "expected_head":preview["head_revision"],"expected_digest":preview["digest"]
    }));
    assert_eq!(committed["revision"], 1);
    assert_eq!(committed["digest"], preview["digest"]);
    cli.assert_consumed();
    assert_eq!(cli.ok(json!({"op":"head"}))["source"], preview["source"]);
}

#[test]
fn a_revision_guard_does_not_bypass_missing_or_unchecked_tests() {
    for tests in [
        "",
        r#"test "unchecked" { }"#,
        r#"test "checked" { assert_eq(left(), 1); }
test "unchecked" { }"#,
    ] {
        let mut cli = Sessions::start(&["--require-tests"], None);
        let source = format!("module demo\nfn left() -> u64 {{ 0 }}\n{tests}\n");
        cli.ok(json!({"op":"open","source":source}));
        let before = cli.ok(json!({"op":"head"}));
        cli.edit("a", "left", "{ 1 }");
        cli.error(
            json!({"op":"commit","session":"a","expected_head":0}),
            "tests_failed",
        );
        cli.assert_consumed();
        assert_eq!(cli.ok(json!({"op":"head"})), before);
    }
}

#[test]
fn default_and_allow_tests_still_permit_a_failing_candidate() {
    for flags in [&[][..], &["--allow-tests"][..]] {
        let mut cli = Sessions::start(flags, None);
        cli.ok(json!({"op":"open","source":SOURCE}));
        cli.edit("a", "left", "{ 2 }");
        let test = json!({"op":"test","session":"a"});
        if flags.is_empty() {
            cli.error(test, "tests_disabled");
        } else {
            assert_eq!(cli.ok(test)["success"], false);
        }
        let committed = cli.ok(json!({"op":"commit","session":"a"}));
        assert_eq!(committed["revision"], 1);
        assert_eq!(
            cli.ok(json!({"op":"head"}))["source"],
            SOURCE.replacen("{ 0 }", "{ 2 }", 1)
        );
    }
}
