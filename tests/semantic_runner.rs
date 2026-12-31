//! Run the exact sessions preview, including any replay onto a newer head.
#![cfg(unix)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command};
use std::time::Duration;

const SOURCE: &str = r#"module demo
fn amount() -> u64 { 10 }
test "increased" { assert(amount() > 10); }
test "approved" { assert_eq(amount(), 12); }
"#;

struct Sessions {
    child: Child,
    io: BufReader<UnixStream>,
}

impl Sessions {
    fn start(allow_tests: bool) -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        let timeout = Some(Duration::from_secs(30));
        client.set_read_timeout(timeout).unwrap();
        client.set_write_timeout(timeout).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.arg("sessions");
        if allow_tests {
            command.arg("--allow-tests");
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

    fn edit(&mut self, session: &str, name: &str, code: &str) {
        self.ok(json!({"op":"begin","session":session}));
        self.ok(json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":code}));
    }

    fn test_without_changes(&mut self) -> Value {
        let draft = self.ok(json!({"op":"read","session":"a"}));
        let head = self.ok(json!({"op":"head"}));
        let report = self.request(json!({"op":"test","session":"a"}));
        assert_eq!(self.ok(json!({"op":"head"})), head);
        assert_eq!(self.ok(json!({"op":"read","session":"a"})), draft);
        report
    }

    fn test_preview(&mut self) -> Value {
        let report = self.test_without_changes();
        assert_eq!(report["ok"], true, "{report}");
        let preview = self.ok(json!({"op":"preview","session":"a"}));
        assert_eq!(report["head_revision"], preview["head_revision"]);
        assert_eq!(report["digest"], preview["digest"]);
        report
    }

    fn commit_tested(&mut self, report: &Value) {
        let committed = self.ok(json!({
            "op":"commit","session":"a",
            "expected_head":report["head_revision"],"expected_digest":report["digest"]
        }));
        assert_eq!(committed["digest"], report["digest"]);
        assert_eq!(
            committed["revision"],
            report["head_revision"].as_u64().unwrap() + 1
        );
    }
}

impl Drop for Sessions {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn tests_require_explicit_opt_in() {
    let mut cli = Sessions::start(false);
    cli.ok(json!({"op":"open","source":SOURCE}));
    cli.edit("a", "amount", "{ 12 }");
    let reply = cli.test_without_changes();
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "tests_disabled");
}

#[test]
fn a_failed_test_leaves_the_draft_available_for_repair_retest_and_guarded_commit() {
    let mut cli = Sessions::start(true);
    cli.ok(json!({"op":"open","source":SOURCE}));
    cli.edit("a", "amount", "{ 11 }");
    let failed = cli.test_preview();
    assert_eq!(failed["success"], false);
    assert_eq!(failed["total"], 2);
    assert_eq!(failed["passed"], json!(["increased"]));
    assert_eq!(failed["empty"], json!([]));
    let failures = failed["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].as_str().unwrap().contains("approved"));

    cli.ok(json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"amount","code":"{ 12 }"}));
    let passed = cli.test_preview();
    assert_eq!(passed["success"], true);
    assert_eq!(passed["head_revision"], 0);
    assert_ne!(passed["digest"], failed["digest"]);
    assert_eq!(passed["total"], 2);
    assert_eq!(passed["passed"], json!(["increased", "approved"]));
    assert_eq!(passed["failures"], json!([]));
    assert_eq!(passed["empty"], json!([]));
    cli.commit_tested(&passed);
    assert_eq!(
        cli.ok(json!({"op":"head"}))["source"],
        SOURCE.replace("{ 10 }", "{ 12 }")
    );
}

#[test]
fn no_tests_and_tests_without_checks_are_not_successes() {
    for (tests, total, passed, empty) in [
        ("", 0, json!([]), json!([])),
        (
            r#"test "unchecked" { }"#,
            1,
            json!([]),
            json!(["unchecked"]),
        ),
        (
            r#"test "unchecked" { }
test "checked" { assert_eq(amount(), 11); }"#,
            2,
            json!(["checked"]),
            json!(["unchecked"]),
        ),
    ] {
        let mut cli = Sessions::start(true);
        let source = format!("module demo\nfn amount() -> u64 {{ 10 }}\n{tests}\n");
        cli.ok(json!({"op":"open","source":source}));
        cli.edit("a", "amount", "{ 11 }");
        let report = cli.test_preview();
        assert_eq!(report["success"], false, "{report}");
        assert_eq!(report["total"], total);
        assert_eq!(report["passed"], passed);
        assert_eq!(report["empty"], empty);
        assert_eq!(report["failures"], json!([]));
    }
}

#[test]
fn a_stale_multi_file_draft_runs_against_the_combined_preview() {
    let mut cli = Sessions::start(true);
    let files = json!({
        "main.ax":r#"module app
import left;
import right;
fn total() -> u64 { left::amount() + right::amount() }
test "combined" { assert_eq(total(), 33); }
"#,
        "left.ax":"module left\npub fn amount() -> u64 { 10 }\n",
        "right.ax":"module right\npub fn amount() -> u64 { 20 }\n",
    });
    cli.ok(json!({"op":"open","entry":"main.ax","files":files}));
    cli.edit("a", "left::amount", "{ 11 }");
    cli.edit("b", "right::amount", "{ 22 }");
    cli.ok(json!({"op":"commit","session":"b"}));

    // The private draft totals 31 and the published head totals 32.
    let report = cli.test_preview();
    assert_eq!(report["head_revision"], 1);
    assert_eq!(report["success"], true, "{report}");
    assert_eq!(report["total"], 1);
    assert_eq!(report["passed"], json!(["combined"]));
    cli.commit_tested(&report);
}

#[test]
fn an_overlapping_publication_returns_the_preview_conflict_and_keeps_the_draft() {
    let mut cli = Sessions::start(true);
    cli.ok(json!({"op":"open","source":SOURCE}));
    cli.edit("a", "amount", "{ 12 }");
    cli.edit("b", "amount", "{ 11 }");
    cli.ok(json!({"op":"commit","session":"b"}));
    let reply = cli.test_without_changes();
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "conflict");
    assert_eq!(reply["error"]["symbol"], "amount");
}
