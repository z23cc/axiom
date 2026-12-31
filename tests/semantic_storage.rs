//! Crash and storage failure behavior of `axiom sessions --state-dir` over stdio.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::ai::semantic::Workspace;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(15);
const SOURCE: &str = "module demo
fn left() -> u64 { 10 }
fn right() -> u64 { 20 }
";

fn state_dir() -> temp::TempPath {
    let dir = temp::temp_folder();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn checkpoint(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("checkpoint.json")).unwrap()).unwrap()
}

struct Sessions {
    child: Child,
    io: BufReader<UnixStream>,
}

impl Sessions {
    fn start(dir: &Path) -> Self {
        // A socket pair gives the child's stdin and stdout bounded client-side I/O.
        let (client, server) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        client.set_write_timeout(Some(TIMEOUT)).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(["sessions", "--state-dir"])
            .arg(dir)
            .current_dir(dir)
            .stdin(OwnedFd::from(server.try_clone().unwrap()))
            .stdout(OwnedFd::from(server))
            .spawn()
            .unwrap();
        Self {
            child,
            io: BufReader::new(client),
        }
    }

    fn assert_refused(mut self) {
        // Leave stdin open. Startup must fail without a request or EOF.
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(matches!(status.code(), Some(code) if code != 0), "{status}");
                return;
            }
            assert!(
                start.elapsed() < TIMEOUT,
                "startup did not refuse the state directory"
            );
            thread::sleep(Duration::from_millis(10));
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

    fn edit(&mut self, session: &str, name: &str, code: &str) {
        self.ok(json!({"op":"begin","session":session}));
        self.ok(json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":code}));
    }

    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Sessions {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn restart_after_commit_ack_restores_versions_and_excludes_private_drafts() {
    let dir = state_dir();
    let mut first = Sessions::start(&dir);
    first.ok(json!({"op":"open","source":SOURCE}));
    assert_eq!(
        checkpoint(&dir),
        Workspace::new(SOURCE.into()).unwrap().checkpoint()
    );
    first.edit("pending", "right", "{ 99 }");
    first.edit("publish", "left", "{ 11 }");
    let ack = first.ok(json!({"op":"commit","session":"publish"}));
    first.kill();

    let mut next = Sessions::start(&dir);
    let head = next.ok(json!({"op":"head","name":"left"}));
    assert_eq!(head["source"], SOURCE.replace("10", "11"));
    assert_eq!(head["revision"], 1);
    assert_eq!(head["version"], 1);
    assert_eq!(head["digest"], ack["digest"]);
    assert_eq!(next.ok(json!({"op":"head","name":"right"}))["version"], 0);
    next.error(json!({"op":"read","session":"pending"}), "unknown_session");
    next.edit("pending", "right", "{ 21 }");
    let ack = next.ok(json!({"op":"commit","session":"pending","expected_head":1}));
    assert_eq!(ack["revision"], 2);
    assert_eq!(checkpoint(&dir)["payload"]["revision"], 2);
}

#[test]
fn explicit_restore_is_persisted_before_ack_in_a_separate_directory() {
    let source = state_dir();
    let mut original = Sessions::start(&source);
    original.ok(json!({"op":"open","source":SOURCE}));
    original.edit("change", "left", "{ 11 }");
    original.ok(json!({"op":"commit","session":"change"}));
    let saved = checkpoint(&source);

    let target = state_dir();
    let mut imported = Sessions::start(&target);
    imported.ok(json!({"op":"restore","checkpoint":saved}));
    imported.kill();
    assert_eq!(checkpoint(&target), saved);
    let mut restarted = Sessions::start(&target);
    assert_eq!(
        restarted.ok(json!({"op":"checkpoint"}))["checkpoint"],
        saved
    );
}

#[test]
fn another_writer_is_refused_before_open_and_after_checkpoint_replacement() {
    let dir = state_dir();
    let mut owner = Sessions::start(&dir);
    owner.error(json!({"op":"head"}), "not_open");
    Sessions::start(&dir).assert_refused();
    owner.ok(json!({"op":"open","source":SOURCE}));
    owner.edit("change", "left", "{ 11 }");
    owner.ok(json!({"op":"commit","session":"change"}));
    Sessions::start(&dir).assert_refused();
    assert_eq!(
        owner.ok(json!({"op":"checkpoint"}))["checkpoint"],
        checkpoint(&dir)
    );
}

#[test]
fn failed_checkpoint_replacement_does_not_publish_the_commit() {
    let dir = state_dir();
    let mut server = Sessions::start(&dir);
    server.ok(json!({"op":"open","source":SOURCE}));
    let before = server.ok(json!({"op":"head","name":"left"}));
    server.edit("change", "left", "{ 11 }");

    let path = dir.join("checkpoint.json");
    let saved = dir.join("saved");
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    server.error(json!({"op":"commit","session":"change"}), "storage_error");
    assert_eq!(server.ok(json!({"op":"head","name":"left"})), before);

    fs::remove_dir(&path).unwrap();
    fs::rename(&saved, &path).unwrap();
    server.edit("retry", "right", "{ 21 }");
    server.ok(json!({"op":"commit","session":"retry","expected_head":0}));
    let saved = checkpoint(&dir);
    assert_eq!(saved["payload"]["revision"], 1);
    assert_eq!(
        saved["payload"]["files"]["main.ax"],
        SOURCE.replace("20", "21")
    );
}

#[test]
fn startup_rejects_corrupt_state_without_overwriting_it() {
    let dir = state_dir();
    let path = dir.join("checkpoint.json");
    let mut tampered = Workspace::new(SOURCE.into()).unwrap().checkpoint();
    tampered["payload"]["files"]["main.ax"] = json!(SOURCE.replace("10", "11"));
    for bytes in [b"{".to_vec(), serde_json::to_vec(&tampered).unwrap()] {
        fs::write(&path, &bytes).unwrap();
        Sessions::start(&dir).assert_refused();
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}
