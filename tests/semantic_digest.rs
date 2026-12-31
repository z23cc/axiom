//! Bind a sessions commit to the exact candidate reviewed by the client.
#[cfg(unix)]
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::ai::semantic::Workspace;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Duration;

const SOURCE: &str = "module demo
fn left() -> u64 { 10 }
fn right() -> u64 { 20 }
";

struct Sessions {
    child: Child,
    lines: Receiver<String>,
}

impl Sessions {
    fn start(dir: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.arg("sessions");
        if let Some(dir) = dir {
            command.arg("--state-dir").arg(dir);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = channel();
        thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn request(&mut self, request: Value) -> Value {
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(15))
            .unwrap_or_else(|e| panic!("no reply for {request}: {e}"));
        serde_json::from_str(&line).unwrap()
    }

    fn ok(&mut self, request: Value) -> Value {
        let reply = self.request(request);
        assert_eq!(reply["ok"], true, "{reply}");
        reply
    }

    fn error(&mut self, request: Value, code: &str) -> Value {
        let reply = self.request(request);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
        reply["error"].clone()
    }

    fn open_draft(&mut self) {
        self.ok(json!({"op":"open","source":SOURCE}));
        self.ok(json!({"op":"begin","session":"a"}));
        self.ok(json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"left","code":"{ 11 }"}));
    }

    fn advance_right(&mut self) {
        self.ok(json!({"op":"begin","session":"b"}));
        self.ok(json!({"op":"patch","session":"b","kind":"replace_body","fn_name":"right","code":"{ 21 }"}));
        self.ok(json!({"op":"commit","session":"b","expected_head":0}));
    }
}

impl Drop for Sessions {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn reviewed_commit(preview: &Value) -> Value {
    json!({"op":"commit","session":"a","expected_head":preview["head_revision"],
           "expected_digest":preview["digest"]})
}

#[test]
fn invalid_digest_or_missing_or_invalid_head_preserves_the_draft() {
    let mut cli = Sessions::start(None);
    cli.open_draft();
    let preview = cli.ok(json!({"op":"preview","session":"a"}));
    let valid = reviewed_commit(&preview);
    for digest in [
        json!(null),
        json!(false),
        json!(42),
        json!(""),
        json!("a".repeat(63)),
        json!("a".repeat(65)),
        json!("A".repeat(64)),
        json!(format!("{}g", "a".repeat(63))),
        json!(format!("{} ", "a".repeat(63))),
    ] {
        let mut request = valid.clone();
        request["expected_digest"] = digest;
        cli.error(request, "invalid_request");
    }
    cli.error(
        json!({"op":"commit","session":"a","expected_digest":preview["digest"]}),
        "invalid_request",
    );
    for head in [json!(null), json!("0"), json!(-1), json!(false), json!(0.5)] {
        let mut request = valid.clone();
        request["expected_head"] = head;
        cli.error(request, "invalid_request");
    }
    assert_eq!(cli.ok(json!({"op":"preview","session":"a"})), preview);
    assert_eq!(cli.ok(valid)["digest"], preview["digest"]);
}

fn reject_changed_draft(cli: &mut Sessions) -> Value {
    cli.open_draft();
    let head = cli.ok(json!({"op":"head"}));
    let preview = cli.ok(json!({"op":"preview","session":"a"}));
    cli.ok(
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"left","code":"{ 12 }"}),
    );
    let error = cli.error(reviewed_commit(&preview), "digest_mismatch");
    let actual = Workspace::new(SOURCE.replace("10", "12"))
        .unwrap()
        .snapshot();
    assert_eq!(error["actual"], actual.content_digest());
    assert_ne!(error["actual"], preview["digest"]);
    cli.error(json!({"op":"read","session":"a"}), "unknown_session");
    assert_eq!(cli.ok(json!({"op":"head"})), head);
    head
}

#[test]
fn patch_after_preview_at_the_same_head_consumes_the_session_without_publishing() {
    reject_changed_draft(&mut Sessions::start(None));
}

#[cfg(unix)]
#[test]
fn digest_mismatch_leaves_the_durable_head_unchanged_on_restart() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp::temp_folder();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let head = reject_changed_draft(&mut Sessions::start(Some(&dir)));
    let mut restarted = Sessions::start(Some(&dir));
    assert_eq!(restarted.ok(json!({"op":"head"})), head);
}

#[test]
fn digest_matches_the_replayed_candidate_including_disjoint_publications() {
    let mut cli = Sessions::start(None);
    cli.open_draft();
    cli.advance_right();
    let preview = cli.ok(json!({"op":"preview","session":"a"}));
    assert_eq!(preview["head_revision"], 1);
    assert_eq!(
        preview["source"],
        SOURCE.replace("10", "11").replace("20", "21")
    );
    assert_eq!(
        cli.ok(json!({"op":"read","session":"a"}))["base_revision"],
        0
    );
    let committed = cli.ok(reviewed_commit(&preview));
    assert_eq!(committed["revision"], 2);
    assert_eq!(committed["digest"], preview["digest"]);
    let head = cli.ok(json!({"op":"head"}));
    assert_eq!(head["source"], preview["source"]);
    assert_eq!(head["digest"], preview["digest"]);
}

#[test]
fn updating_only_the_head_guard_does_not_approve_a_replayed_candidate() {
    let mut cli = Sessions::start(None);
    cli.open_draft();
    let mut request = reviewed_commit(&cli.ok(json!({"op":"preview","session":"a"})));
    cli.advance_right();
    let head = cli.ok(json!({"op":"head"}));
    let replayed = cli.ok(json!({"op":"preview","session":"a"}));
    request["expected_head"] = head["revision"].clone();
    let error = cli.error(request, "digest_mismatch");
    assert_eq!(error["actual"], replayed["digest"]);
    cli.error(json!({"op":"read","session":"a"}), "unknown_session");
    assert_eq!(cli.ok(json!({"op":"head"})), head);
}

#[test]
fn stale_head_takes_precedence_over_a_wrong_digest() {
    let mut cli = Sessions::start(None);
    cli.open_draft();
    let preview = cli.ok(json!({"op":"preview","session":"a"}));
    cli.advance_right();
    let head = cli.ok(json!({"op":"head"}));
    let mut request = reviewed_commit(&preview);
    request["expected_digest"] = json!("0".repeat(64));
    let error = cli.error(request, "stale_head");
    assert_eq!(error["expected"], 0);
    assert_eq!(error["actual"], 1);
    cli.error(json!({"op":"read","session":"a"}), "unknown_session");
    assert_eq!(cli.ok(json!({"op":"head"})), head);
}

#[test]
fn missing_head_is_invalid_even_before_open() {
    let mut cli = Sessions::start(None);
    let mut request = json!({"op":"commit","session":"a","expected_digest":"0".repeat(64)});
    cli.error(request.clone(), "invalid_request");
    request["expected_head"] = json!(0);
    cli.error(request, "not_open");
}
