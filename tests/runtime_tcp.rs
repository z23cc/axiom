//! Exercise the native event loop on ephemeral loopback ports.
#[path = "support/process.rs"]
mod process;

use axiom as _; // Link the runtime built by build.rs.
use std::ffi::{c_char, c_void, CString};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::process::Command;
use std::sync::{mpsc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

type Ptr = *mut c_void;
unsafe extern "C" {
    fn axiom_cancel_new() -> Ptr;
    fn axiom_cancel_child(parent: Ptr) -> Ptr;
    fn axiom_cancel_after(parent: Ptr, timeout_ms: u64) -> Ptr;
    fn axiom_cancelled(scope: Ptr) -> u64;
    fn axiom_cancel_trigger(scope: Ptr);
    fn axiom_cancel_drop(scope: Ptr);
    fn axiom_tcp_listen(port: u64) -> Ptr;
    fn axiom_tcp_port(server: Ptr) -> u64;
    fn axiom_tcp_limits(server: Ptr, clients: u64, input: u64, output: u64) -> u64;
    fn axiom_tcp_wait_for(server: Ptr, scope: Ptr, timeout_ms: u64) -> u64;
    fn axiom_tcp_status(server: Ptr) -> u64;
    fn axiom_tcp_input(server: Ptr) -> *const c_char;
    fn axiom_tcp_reply(server: Ptr, used: u64, reply: *const c_char);
    fn axiom_tcp_hangup(server: Ptr, reply: *const c_char);
    fn axiom_tcp_shutdown(server: Ptr, timeout_ms: u64) -> u64;
    fn axiom_tcp_close(server: Ptr);
}

const OK: u64 = 0;
const TIMEOUT: u64 = 1;
const CANCELLED: u64 = 2;
const STOPPED: u64 = 3;
const LIMIT: u64 = 4;
const WAIT_MS: u64 = 5000;
const WAIT: Duration = Duration::from_millis(WAIT_MS);

struct Server {
    raw: Ptr,
    scope: Ptr,
    _lock: MutexGuard<'static, ()>,
}

impl Server {
    fn new() -> Self {
        // Native listeners install process-wide signal handlers.
        static LOCK: Mutex<()> = Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let server = Self {
            raw: unsafe { axiom_tcp_listen(0) },
            scope: unsafe { axiom_cancel_new() },
            _lock: lock,
        };
        assert!(!server.raw.is_null() && !server.scope.is_null());
        server
    }

    fn connect(&self) -> TcpStream {
        let port = u16::try_from(unsafe { axiom_tcp_port(self.raw) }).unwrap();
        let socket = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), WAIT).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        socket.set_write_timeout(Some(WAIT)).unwrap();
        socket
    }

    fn wait(&self, ms: u64, status: u64) -> u64 {
        let n = unsafe { axiom_tcp_wait_for(self.raw, self.scope, ms) };
        assert_eq!(unsafe { axiom_tcp_status(self.raw) }, status);
        n
    }

    fn request(&self, byte: u8) -> TcpStream {
        let mut client = self.connect();
        client.write_all(&[byte]).unwrap();
        assert_eq!(self.wait(WAIT_MS, OK), 1);
        assert_eq!(unsafe { *axiom_tcp_input(self.raw).cast::<u8>() }, byte);
        client
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        unsafe {
            axiom_tcp_close(self.raw);
            axiom_cancel_drop(self.scope);
        }
    }
}

#[test]
fn poll_and_deadline_leave_the_listener_and_unconsumed_input_available() {
    let s = Server::new();
    assert_eq!(s.wait(0, TIMEOUT), 0);
    let mut client = s.connect();
    let start = Instant::now();
    assert_eq!(s.wait(40, TIMEOUT), 0);
    assert!((Duration::from_millis(25)..WAIT).contains(&start.elapsed()));

    client.write_all(b"a").unwrap();
    assert_eq!(s.wait(WAIT_MS, OK), 1);
    unsafe { axiom_tcp_reply(s.raw, 0, c"".as_ptr()) };
    client.write_all(b"b").unwrap();
    assert_eq!(s.wait(WAIT_MS, OK), 2);
    // The reply borrows both bytes before consumption moves the second byte.
    unsafe { axiom_tcp_reply(s.raw, 1, axiom_tcp_input(s.raw)) };
    assert_eq!(s.wait(0, OK), 1);
    unsafe {
        assert_eq!(*axiom_tcp_input(s.raw).cast::<u8>(), b'b');
        axiom_tcp_hangup(s.raw, c"B".as_ptr());
    }
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert_eq!(response, "abB");
}

#[test]
fn cancellation_wakes_an_infinite_wait_through_a_dropped_intermediate_scope() {
    let s = Server::new();
    let mut watchdog = s.connect();
    // SAFETY: the scoped thread only triggers the root. All handles it uses
    // outlive the join, and the leaf retains the intermediate scope.
    unsafe {
        let branch = axiom_cancel_child(s.scope);
        let leaf = axiom_cancel_child(branch);
        let sibling = axiom_cancel_child(s.scope);
        assert!(!branch.is_null() && !leaf.is_null() && !sibling.is_null());
        axiom_cancel_drop(branch);
        axiom_cancel_trigger(sibling);
        assert_eq!(axiom_cancelled(sibling), 1);
        assert_eq!(axiom_cancelled(s.scope), 0);
        assert_eq!(axiom_cancelled(leaf), 0);
        axiom_cancel_drop(sibling);

        let root = s.scope.expose_provenance();
        let (done, receiver) = mpsc::channel();
        thread::scope(|threads| {
            threads.spawn(move || {
                thread::sleep(Duration::from_millis(40));
                axiom_cancel_trigger(std::ptr::with_exposed_provenance_mut(root));
                // Wake a broken implementation with real I/O instead of hanging CI.
                if receiver.recv_timeout(WAIT) == Err(mpsc::RecvTimeoutError::Timeout) {
                    watchdog.write_all(b"!").unwrap();
                    panic!("cancellation failed to wake the waiter");
                }
            });
            let n = axiom_tcp_wait_for(s.raw, leaf, u64::MAX);
            done.send(()).unwrap();
            assert_eq!(n, 0);
            assert_eq!(axiom_tcp_status(s.raw), CANCELLED);
        });
        assert_eq!(axiom_cancelled(leaf), 1);
        axiom_cancel_drop(leaf);
        let late = axiom_cancel_child(s.scope);
        assert!(!late.is_null());
        assert_eq!(axiom_cancelled(late), 1);
        axiom_cancel_drop(late);
    }
}

#[test]
fn native_echo_exits_at_its_scope_deadline_without_connections() {
    let dir = std::env::temp_dir().join(format!("axiom-echo-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    // Exercise the raw TCP module without activating the optional TLS adapter.
    std::fs::write(
        dir.join("echo.ax"),
        include_str!("../examples/reactor/echo.ax"),
    )
    .unwrap();
    std::fs::write(
        dir.join("reactor.ax"),
        include_str!("../packages/reactor/src/reactor.ax"),
    )
    .unwrap();
    let mut build = Command::new(env!("CARGO_BIN_EXE_axiom"));
    build.args(["build", "echo.ax", "--target", "native", "-o", "./echo"]);
    let (status, out, err) = process::run(build, &dir);
    if !status.success() {
        std::fs::remove_dir_all(&dir).unwrap();
        panic!("echo build failed: {status}\n{out}\n{err}");
    }

    let mut echo = Command::new(dir.join("echo"));
    echo.arg("40");
    let start = Instant::now();
    let (status, out, err) = process::run(echo, &dir);
    let elapsed = start.elapsed();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(status.success(), "{status}\n{out}\n{err}");
    assert!(
        (Duration::from_millis(25)..WAIT).contains(&elapsed),
        "{elapsed:?}"
    );
    let port = out
        .lines()
        .find_map(|line| line.strip_prefix("listening on 127.0.0.1 port "))
        .and_then(|port| port.parse::<u16>().ok());
    assert!(port.is_some_and(|port| port > 0), "{out}");
    assert!(out.trim_end().ends_with("[Axiom Native] 0"), "{out}");
}

#[test]
fn zero_and_unlimited_deadlines_are_local_to_the_child() {
    let s = Server::new();
    unsafe {
        let immediate = axiom_cancel_after(s.scope, 0);
        let unlimited = axiom_cancel_after(s.scope, u64::MAX);
        assert!(!immediate.is_null() && !unlimited.is_null());
        assert_eq!(axiom_cancelled(immediate), 1);
        assert_eq!(axiom_tcp_wait_for(s.raw, immediate, WAIT_MS), 0);
        assert_eq!(axiom_tcp_status(s.raw), CANCELLED);
        assert_eq!(axiom_tcp_wait_for(s.raw, unlimited, 10), 0);
        assert_eq!(axiom_tcp_status(s.raw), TIMEOUT);
        assert_eq!(axiom_cancelled(unlimited), 0);
        assert_eq!(axiom_cancelled(s.scope), 0);
        axiom_cancel_drop(unlimited);
        axiom_cancel_drop(immediate);
    }
}

#[test]
fn inherited_deadline_wakes_a_wait_after_the_parent_handle_is_dropped() {
    let s = Server::new();
    unsafe {
        let start = Instant::now();
        let parent = axiom_cancel_after(s.scope, 40);
        assert!(!parent.is_null());
        let child = axiom_cancel_after(parent, u64::MAX);
        assert!(!child.is_null());
        axiom_cancel_drop(parent);
        assert_eq!(axiom_tcp_wait_for(s.raw, child, WAIT_MS), 0);
        assert_eq!(axiom_tcp_status(s.raw), CANCELLED);
        assert!((Duration::from_millis(25)..WAIT).contains(&start.elapsed()));
        assert_eq!(axiom_cancelled(child), 1);
        assert_eq!(axiom_cancelled(s.scope), 0);
        axiom_cancel_drop(child);
    }
}

#[test]
fn capacity_resumes_after_a_peer_hits_its_byte_limit() {
    let s = Server::new();
    unsafe {
        assert_eq!(axiom_tcp_limits(s.raw, 0, 1, 2), 0);
        assert_eq!(axiom_tcp_limits(s.raw, 1, 0, 2), 0);
        assert_eq!(axiom_tcp_limits(s.raw, 1, 1, 0), 0);
        assert_eq!(axiom_tcp_limits(s.raw, 1, 1, 2), 1);
    }
    let mut first = s.request(b'a');
    unsafe {
        assert_eq!(axiom_tcp_limits(s.raw, 2, 2, 4), 0);
        axiom_tcp_reply(s.raw, 1, c"ok".as_ptr());
    }
    let mut response = [0; 2];
    first.read_exact(&mut response).unwrap();
    assert_eq!(&response, b"ok");

    let mut second = s.connect();
    second.write_all(b"b").unwrap();
    assert_eq!(s.wait(40, TIMEOUT), 0);
    first.write_all(b"x").unwrap();
    assert_eq!(s.wait(WAIT_MS, OK), 1);
    unsafe {
        assert_eq!(*axiom_tcp_input(s.raw).cast::<u8>(), b'x');
        axiom_tcp_reply(s.raw, 0, c"".as_ptr());
        assert_eq!(axiom_tcp_status(s.raw), LIMIT);
    }
    assert_eq!(first.read(&mut response).unwrap(), 0);
    assert_eq!(s.wait(WAIT_MS, OK), 1);
    unsafe {
        assert_eq!(*axiom_tcp_input(s.raw).cast::<u8>(), b'b');
        axiom_tcp_reply(s.raw, 1, c"abc".as_ptr());
        assert_eq!(axiom_tcp_status(s.raw), LIMIT);
    }
    assert_eq!(second.read(&mut response).unwrap(), 0);
}

// Exceed the loopback socket buffers so shutdown has queued writes to handle.
const LARGE: usize = 16 * 1024 * 1024;

fn queued_reply(s: &Server) -> TcpStream {
    assert_eq!(unsafe { axiom_tcp_limits(s.raw, 65, 32, LARGE as u64) }, 1);
    let client = s.request(b'?');
    let reply = CString::new(vec![b'r'; LARGE]).unwrap();
    unsafe {
        axiom_tcp_reply(s.raw, 1, reply.as_ptr());
        assert_eq!(axiom_tcp_status(s.raw), OK);
    }
    client
}

#[test]
fn shutdown_drains_the_entire_reply_and_stops_waits() {
    let s = Server::new();
    let mut client = queued_reply(&s);
    let reader = thread::spawn(move || io::copy(&mut client, &mut io::sink()).unwrap());
    assert_eq!(unsafe { axiom_tcp_shutdown(s.raw, WAIT_MS) }, 1);
    assert_eq!(unsafe { axiom_tcp_status(s.raw) }, STOPPED);
    assert_eq!(reader.join().unwrap(), LARGE as u64);
    assert_eq!(s.wait(0, STOPPED), 0);
}

#[test]
fn stalled_reader_allows_many_other_clients_and_bounded_shutdown() {
    let s = Server::new();
    let mut stalled = queued_reply(&s);
    stalled.write_all(b"!").unwrap();
    assert_eq!(s.wait(40, TIMEOUT), 0);
    let clients = (1..=64u8)
        .map(|id| {
            let mut client = s.connect();
            client.write_all(&[id]).unwrap();
            (id, client)
        })
        .collect::<Vec<_>>();
    for _ in &clients {
        assert_eq!(s.wait(WAIT_MS, OK), 1);
        unsafe {
            let byte = *axiom_tcp_input(s.raw).cast::<u8>();
            axiom_tcp_hangup(s.raw, [byte, 0].as_ptr().cast());
        }
    }
    for (id, mut client) in clients {
        let mut reply = [0];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], id);
    }
    let start = Instant::now();
    assert_eq!(unsafe { axiom_tcp_shutdown(s.raw, 40) }, 0);
    assert_eq!(unsafe { axiom_tcp_status(s.raw) }, TIMEOUT);
    assert!((Duration::from_millis(25)..Duration::from_secs(2)).contains(&start.elapsed()));
    assert_eq!(s.wait(0, STOPPED), 0);
}
