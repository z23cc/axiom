//! Multiple local clients of one `axiom sessions --socket` process.
#![cfg(unix)]

use axiom::ai::semantic::Workspace;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(15);
const SOURCE: &str = "module demo
fn left() -> u64 { 10 }
fn right() -> u64 { 20 }
";

struct SocketPath(PathBuf);

impl SocketPath {
    fn new() -> Self {
        // A deeply nested TMPDIR can exceed macOS's sockaddr_un.sun_path.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = PathBuf::from(format!("/tmp/axsock-{}-{id}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir.join("s")),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{}: {e}", dir.display()),
            }
        }
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.parent().unwrap());
    }
}

struct Server {
    child: Child,
    path: SocketPath,
}

impl Server {
    fn start(path: SocketPath) -> Self {
        Self::with_options(path, &[])
    }

    fn with_options(path: SocketPath, options: &[&str]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .arg("sessions")
            .args(options)
            .arg("--socket")
            .arg(&path.0)
            .current_dir(path.0.parent().unwrap())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        Self { child, path }
    }

    fn connect(&mut self) -> Client {
        let start = Instant::now();
        loop {
            match UnixStream::connect(&self.path.0) {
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
                    assert!(start.elapsed() < TIMEOUT, "server did not start: {e}");
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("connect failed: {e}"),
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Client(BufReader<UnixStream>);

impl Client {
    fn line(&mut self, request: &str) -> Value {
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
        let reply = self.line(&request.to_string());
        assert_eq!(reply["ok"], true, "{request} returned {reply}");
        reply
    }

    fn edit(&mut self, name: &str, body: &str) {
        self.ok(json!({"op":"begin","session":"same"}));
        self.ok(
            json!({"op":"patch","session":"same","kind":"replace_body","fn_name":name,"code":body}),
        );
    }

    fn assert_head(&mut self, revision: u64, source: &str) {
        let head = self.ok(json!({"op":"head"}));
        assert_eq!(head["revision"], revision);
        assert_eq!(head["source"], source);
    }
}

fn assert_error(reply: &Value, code: &str) {
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], code, "{reply}");
}

fn race(a: &mut Client, first: Value, b: &mut Client, second: Value) -> (Value, Value) {
    let start = Barrier::new(2);
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            start.wait();
            a.line(&first.to_string())
        });
        start.wait();
        let reply = b.line(&second.to_string());
        (worker.join().unwrap(), reply)
    })
}

#[test]
fn concurrent_open_and_restore_choose_one_workspace_on_a_private_socket() {
    let mut server = Server::start(SocketPath::new());
    let mut a = server.connect();
    let mut b = server.connect();
    for client in [&mut a, &mut b] {
        assert_error(&client.line(r#"{"op":"head"}"#), "not_open");
    }
    let metadata = fs::symlink_metadata(&server.path.0).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.permissions().mode() & 0o077, 0);

    let other = SOURCE.replace("10", "99");
    let checkpoint = Workspace::new(other.clone()).unwrap().checkpoint();
    let (open, restore) = race(
        &mut a,
        json!({"op":"open","source":SOURCE}),
        &mut b,
        json!({"op":"restore","checkpoint":checkpoint}),
    );
    let expected = if open["ok"] == true {
        assert_error(&restore, "already_open");
        SOURCE
    } else {
        assert_error(&open, "already_open");
        assert_eq!(restore["ok"], true, "{restore}");
        &other
    };
    a.assert_head(0, expected);
    b.assert_head(0, expected);
}

#[test]
fn same_named_drafts_are_private_and_concurrent_commits_rebase_or_conflict() {
    let mut server = Server::start(SocketPath::new());
    let mut a = server.connect();
    let mut b = server.connect();
    a.ok(json!({"op":"open","source":SOURCE}));
    a.edit("left", "{ 11 }");
    assert_error(
        &b.line(r#"{"op":"read","session":"same"}"#),
        "unknown_session",
    );
    b.edit("right", "{ 21 }");
    let read = json!({"op":"read","session":"same"});
    assert_eq!(a.ok(read.clone())["source"], SOURCE.replace("10", "11"));
    assert_eq!(b.ok(read)["source"], SOURCE.replace("20", "21"));
    b.assert_head(0, SOURCE);

    let commit = json!({"op":"commit","session":"same"});
    let (left, right) = race(&mut a, commit.clone(), &mut b, commit.clone());
    assert_eq!(left["ok"], true, "{left}");
    assert_eq!(right["ok"], true, "{right}");
    let mut revisions = [
        left["revision"].as_u64().unwrap(),
        right["revision"].as_u64().unwrap(),
    ];
    revisions.sort_unstable();
    assert_eq!(revisions, [1, 2]);
    let merged = SOURCE.replace("10", "11").replace("20", "21");
    a.assert_head(2, &merged);
    b.assert_head(2, &merged);

    a.edit("left", "{ 12 }");
    b.edit("left", "{ 13 }");
    let (left, right) = race(&mut a, commit.clone(), &mut b, commit);
    let (winner, loser, body) = if left["ok"] == true {
        (left, right, "12")
    } else {
        (right, left, "13")
    };
    assert_eq!(winner["ok"], true, "{winner}");
    assert_eq!(winner["revision"], 3);
    assert_error(&loser, "conflict");
    assert_eq!(loser["error"]["symbol"], "left");
    let expected = merged.replace("11", body);
    a.assert_head(3, &expected);
    b.assert_head(3, &expected);
}

#[test]
fn idle_and_malformed_clients_do_not_block_a_peer_and_disconnect_discards_drafts() {
    let mut server = Server::start(SocketPath::new());
    let mut idle = server.connect();
    idle.ok(json!({"op":"open","source":SOURCE}));
    let mut malformed = server.connect();
    assert_error(&malformed.line("{bad"), "invalid_request");
    malformed.0.get_mut().write_all(br#"{"op":"#).unwrap();

    let mut peer = server.connect();
    peer.edit("left", "{ 11 }");
    peer.ok(json!({"op":"commit","session":"same"}));
    let published = SOURCE.replace("10", "11");
    idle.assert_head(1, &published);
    assert_eq!(malformed.line(r#""head"}"#)["source"], published);
    drop(idle);
    drop(malformed);

    peer.edit("right", "{ 99 }");
    drop(peer);
    let mut next = server.connect();
    assert_error(
        &next.line(r#"{"op":"read","session":"same"}"#),
        "unknown_session",
    );
    next.assert_head(1, &published);
    assert_eq!(
        next.ok(json!({"op":"begin","session":"same"}))["base_revision"],
        1
    );
}

#[test]
fn refuses_to_replace_an_existing_regular_file() {
    let path = SocketPath::new();
    fs::write(&path.0, b"keep this file").unwrap();
    let mut server = Server::start(path);
    let start = Instant::now();
    loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            assert!(matches!(status.code(), Some(code) if code != 0), "{status}");
            break;
        }
        assert!(
            start.elapsed() < TIMEOUT,
            "server did not reject existing file"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(&server.path.0).unwrap(), b"keep this file");
}

#[test]
fn persistent_socket_recovers_the_winning_initializer_and_both_concurrent_writes() {
    let state = SocketPath::new();
    let dir = state.0.parent().unwrap();
    let start = || Server::with_options(SocketPath::new(), &["--state-dir", dir.to_str().unwrap()]);
    let mut server = start();
    let mut a = server.connect();
    let mut b = server.connect();
    let other = SOURCE.replace("10", "99");
    let (x, y) = race(
        &mut a,
        json!({"op":"open","source":SOURCE}),
        &mut b,
        json!({"op":"open","source":other}),
    );
    let initial = if x["ok"] == true {
        assert_error(&y, "already_open");
        SOURCE
    } else {
        assert_error(&x, "already_open");
        assert_eq!(y["ok"], true);
        &other
    };
    drop(server);
    let mut server = start();
    let mut a = server.connect();
    let mut b = server.connect();
    a.assert_head(0, initial);
    a.edit("left", "{ 11 }");
    b.edit("right", "{ 21 }");
    let commit = json!({"op":"commit","session":"same"});
    let (x, y) = race(&mut a, commit.clone(), &mut b, commit);
    drop(server);
    assert_eq!(x["ok"], true);
    assert_eq!(y["ok"], true);
    let mut server = start();
    let mut c = server.connect();
    c.assert_head(2, &SOURCE.replace("10", "11").replace("20", "21"));
    for (name, reply) in [("left", x), ("right", y)] {
        assert_eq!(
            c.ok(json!({"op":"head","name":name}))["version"],
            reply["revision"]
        );
    }
}
