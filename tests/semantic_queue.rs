//! Concurrent commits against a real test-enforcing sessions server.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(60);

fn source(values: [u64; 4]) -> String {
    let mut text = String::from("module demo\n");
    for (i, value) in values.iter().enumerate() {
        text.push_str(&format!("fn f{i}() -> u64 {{ {value} }}\n"));
    }
    text.push_str("test \"budget\" { assert(f0() + f1() + f2() + f3() <= 10); }\n");
    text
}

struct Server {
    child: Child,
    dir: PathBuf,
}

impl Server {
    fn start() -> Self {
        // Keep the socket path short even with a deeply nested macOS TMPDIR.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!("/tmp/axqueue-{}-{id}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{}: {e}", path.display()),
            }
        };
        let child = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(["sessions", "--require-tests", "--socket"])
            .arg(dir.join("s"))
            .current_dir(&dir)
            .stdin(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| {
                let _ = fs::remove_dir(&dir);
                panic!("start sessions: {e}")
            });
        Self { child, dir }
    }

    fn connect(&mut self) -> Client {
        let start = Instant::now();
        loop {
            match UnixStream::connect(self.dir.join("s")) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
                    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
                    return Client(BufReader::new(stream));
                }
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
                {
                    if let Some(status) = self.child.try_wait().unwrap() {
                        panic!("server exited before connect: {status}");
                    }
                    assert!(start.elapsed() < TIMEOUT, "startup timed out: {e}");
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("connect: {e}"),
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Client(BufReader<UnixStream>);

impl Client {
    fn request(&mut self, request: Value) -> Value {
        writeln!(self.0.get_mut(), "{request}").unwrap();
        let mut reply = String::new();
        self.0.read_line(&mut reply).unwrap();
        assert!(
            reply.ends_with('\n'),
            "incomplete reply for {request}: {reply}"
        );
        serde_json::from_str(&reply).unwrap()
    }

    fn ok(&mut self, request: Value) -> Value {
        let reply = self.request(request);
        assert_eq!(reply["ok"], true, "{reply}");
        reply
    }
}

fn race(clients: &mut [Client], requests: Vec<Value>) -> Vec<Value> {
    assert_eq!(clients.len(), requests.len());
    let start = Barrier::new(clients.len());
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for (client, request) in clients.iter_mut().zip(requests) {
            let start = &start;
            workers.push(scope.spawn(move || {
                start.wait();
                client.request(request)
            }));
        }
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect()
    })
}

fn check_commits(edits: &[u64], guarded: bool, expected_error: Option<&str>) {
    let mut server = Server::start();
    let mut clients: Vec<_> = edits.iter().map(|_| server.connect()).collect();
    clients[0].ok(json!({"op":"open","source":source([0; 4])}));
    let mut requests = Vec::new();
    for (i, client) in clients.iter_mut().enumerate() {
        let begin = client.ok(json!({"op":"begin","session":"work"}));
        assert_eq!(begin["base_revision"], 0);
        client.ok(json!({
            "op":"patch","session":"work","kind":"replace_body",
            "fn_name":format!("f{i}"),"code":format!("{{ {} }}", edits[i])
        }));
        let mut commit = json!({"op":"commit","session":"work"});
        if guarded || expected_error == Some("tests_failed") {
            let report = client.ok(json!({"op":"test","session":"work"}));
            assert_eq!(report["success"], true, "{report}");
            assert_eq!(report["head_revision"], 0);
            if guarded {
                commit["expected_head"] = report["head_revision"].clone();
                commit["expected_digest"] = report["digest"].clone();
            }
        }
        requests.push(commit);
    }

    let replies = race(&mut clients, requests);
    let mut values = [0; 4];
    let mut revisions = Vec::new();
    for (i, reply) in replies.iter().enumerate() {
        let version = if reply["ok"] == true {
            values[i] = edits[i];
            let revision = reply["revision"].as_u64().unwrap();
            revisions.push(revision);
            revision
        } else {
            assert_eq!(reply["ok"], false, "{reply}");
            let code = expected_error.unwrap_or_else(|| panic!("unexpected failure: {reply}"));
            assert_eq!(reply["error"]["code"], code, "{reply}");
            if guarded {
                assert_eq!(reply["error"]["expected"], 0);
                assert_eq!(reply["error"]["actual"], 1);
            }
            0
        };
        let head = clients[i].ok(json!({"op":"head","name":format!("f{i}")}));
        assert_eq!(head["version"], version, "{replies:?}");
    }
    revisions.sort_unstable();
    let count = edits.len() as u64 - u64::from(expected_error.is_some());
    assert_eq!(revisions, (1..=count).collect::<Vec<_>>(), "{replies:?}");
    let head = clients[0].ok(json!({"op":"head"}));
    assert_eq!(head["revision"], count);
    assert_eq!(head["source"], source(values));
}

#[test]
fn all_disjoint_unguarded_writers_publish_once() {
    check_commits(&[1, 2, 3, 4], false, None);
}

#[test]
fn individually_passing_edits_must_also_pass_together() {
    check_commits(&[6, 7], false, Some("tests_failed"));
}

#[test]
fn guarded_writes_reject_a_new_parent_even_if_the_combination_would_pass() {
    check_commits(&[1, 2], true, Some("stale_head"));
}
