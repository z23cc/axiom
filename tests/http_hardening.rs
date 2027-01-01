use crate::engines;
use crate::support;

use axiom::codegen_arm64::JitValue;
use axiom::codegen_x86_64::jit_run_native;
use axiom::jit_rt::axiom_net_set_client_idle_ms;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};
use engines::ALL;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
const MODES: [&str; 2] = ["serve", "serve_async"];
/// The command that runs a `Server`, and how it serves.
const SERVERS: [(&str, &str); 4] = [
    ("build", "serve"),
    ("build", "serve_async"),
    ("run", "serve"),
    ("run", "serve_async"),
];

/// Replies to requests that a program under test makes. The program tells its port this way, and it
/// waits for the answer, so the test decides when `main` goes on.
struct Gate(TcpListener);

impl Gate {
    fn new() -> Gate {
        let gate = TcpListener::bind("127.0.0.1:0").unwrap();
        gate.set_nonblocking(true).unwrap();
        Gate(gate)
    }

    fn port(&self) -> u16 {
        self.0.local_addr().unwrap().port()
    }

    fn accept(&self) -> TcpStream {
        let start = Instant::now();
        loop {
            match self.0.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
                    return socket;
                }
                Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
            }
            assert!(start.elapsed() < TIMEOUT * 3, "the program did not connect");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The number that the program sent, and the connection on which it waits for an answer.
    fn told(&self) -> (u16, TcpStream) {
        let mut socket = self.accept();
        let request = read_request(&mut socket);
        let path = request.split(' ').nth(1).unwrap();
        (path[1..].parse().unwrap(), socket)
    }
}

/// A request without a body.
fn read_request(socket: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte).unwrap();
        request.push(byte[0]);
    }
    String::from_utf8(request).unwrap()
}

fn go_on(gate: TcpStream) {
    answer(gate, "ok");
}

/// `main` of `program` divides by zero after an empty answer.
fn end_main(gate: TcpStream, fault: bool) {
    answer(gate, if fault { "" } else { "ok" });
}

fn answer(mut gate: TcpStream, body: &str) {
    if let Err(e) = gate.write_all(format!("HTTP/1.1 200 OK\r\n\r\n{body}").as_bytes()) {
        // A fault in another thread of the program ends its wait early.
        use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
        assert!(matches!(e.kind(), BrokenPipe | ConnectionReset), "{e}");
    }
}

struct Server {
    child: Child,
    /// The native program, or the source that the interpreter runs.
    file: PathBuf,
    port: u16,
}

impl Server {
    /// Runs a program that serves `start` until the value is dropped, as a native program for
    /// "build" and in the interpreter for "run".
    fn new(command: &str, functions: &str, start: &str) -> Server {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("axiom-http-{}-{id}", std::process::id()));
        let gate = Gate::new();
        let source = program(functions, start, gate.port());
        let mut run = if command == "build" {
            support::cli(&source, &["build", "-o", file.to_str().unwrap()], 0);
            Command::new(&file)
        } else {
            std::fs::write(&file, source).unwrap();
            let mut run = Command::new(env!("CARGO_BIN_EXE_axiom"));
            run.arg(command).arg(&file);
            run
        };
        let mut child = run
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let told = std::panic::catch_unwind(|| gate.told());
        let Ok((port, mut gate)) = told else {
            let _ = child.kill();
            panic!("the server did not start");
        };
        // Keeps `main` waiting until the program ends: its request fails after 30 s without a byte.
        std::thread::spawn(move || {
            let mut sent = gate.write_all(b"HTTP/1.1 200 OK\r\nX: ");
            while sent.is_ok() {
                std::thread::sleep(Duration::from_secs(5));
                sent = gate.write_all(b".");
            }
        });
        Server { child, file, port }
    }

    fn assert_runs(&mut self) {
        assert_eq!(self.child.try_wait().unwrap(), None, "the server ended");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.file);
    }
}

fn program(functions: &str, start: &str, gate: u16) -> String {
    format!(
        r#"module m
        {functions}
        fn main() -> u64 uses {{ Net, Task }} {{
            {start}
            let go = sanitize(Net.http_get("127.0.0.1", {gate}, f"/{{port}}"));
            port / (Str.len(go) / 2)
        }}"#
    )
}

fn connect(port: u16) -> TcpStream {
    let socket = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    socket
}

fn read_reply(socket: &mut TcpStream) -> (u16, String) {
    let mut reply = Vec::new();
    socket.read_to_end(&mut reply).unwrap();
    let reply = String::from_utf8(reply).unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").expect(&reply);
    let length = format!("Content-Length: {}", body.len());
    assert!(head.lines().any(|l| l == length), "{head}: {}", body.len());
    (head[9..12].parse().unwrap(), body.to_string())
}

fn ask(port: u16, request: &[u8]) -> (u16, String) {
    let mut socket = connect(port);
    socket.write_all(request).unwrap();
    read_reply(&mut socket)
}

fn post(path: &str, body: &str) -> Vec<u8> {
    let length = body.len();
    format!("POST {path} HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}").into_bytes()
}

/// Closing then resets the connection, and does not end it in order.
fn reset(socket: TcpStream) {
    unsafe extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const [i32; 2], size: u32) -> i32;
    }
    let (level, name) = if cfg!(target_os = "macos") {
        (0xffff, 0x80)
    } else {
        (1, 13)
    };
    assert_eq!(
        unsafe { setsockopt(socket.as_raw_fd(), level, name, &[1, 0], 8) },
        0
    );
}

#[test]
fn the_client_sends_exactly_its_request() {
    let long = "a".repeat(3000);
    for (call, head, body) in [
        (
            "Net.http_get(\"127.0.0.1\", PORT, p)",
            format!("GET /{long} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"),
            String::new(),
        ),
        (
            "Net.http_post(\"127.0.0.1\", PORT, \"/x\", p)",
            "POST /x HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 3001\r\nConnection: close\r\n\r\n"
                .to_string(),
            format!("/{long}"),
        ),
    ] {
        let gate = Gate::new();
        let source = format!(
            r#"module m
            fn main() -> u64 uses {{ Net }} {{
                let mut p = "/";
                for i in 0..300 {{ p = f"{{p}}aaaaaaaaaa"; }}
                sanitize({}).len()
            }}"#,
            call.replace("PORT", &gate.port().to_string())
        );
        let run = std::thread::spawn(move || jit(&source));
        let mut socket = gate.accept();
        let expected = head + &body;
        let mut request = vec![0; expected.len()];
        socket.read_exact(&mut request).unwrap();
        assert_eq!(String::from_utf8_lossy(&request), expected);
        // Nothing else follows, not even a moment later.
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(socket.read(&mut [0]).is_err());
        go_on(socket);
        assert_eq!(run.join().unwrap(), Ok(2));
    }
}

fn jit(source: &str) -> Result<u64, String> {
    match jit_run_native(&parse_module(source).unwrap())?.value {
        JitValue::U64(value) => Ok(value),
        other => panic!("{other:?}"),
    }
}

/// Runs `main` like `axiom run`.
fn interpret(source: &str) -> Result<u64, String> {
    let module = parse_module(source).unwrap();
    let mut interp = Interpreter::new(&module, 1);
    interp.world.use_real_outside();
    match interp.call_fn("main", &mut []) {
        Ok(Value::U64(value)) => Ok(value),
        Ok(other) => panic!("{other:?}"),
        Err(fault) => Err(fault.display()),
    }
}

type Run = fn(&str) -> Result<u64, String>;
const RUNS: [(&str, Run); 2] = [("jit", jit), ("interpreter", interpret)];

#[test]
fn a_request_gives_a_whole_reply_or_one_line_that_says_why() {
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel";
    let go_on = "HTTP/1.1 100 Continue\r\n\r\n";
    // What the server sends, in two parts, then the body and the reason.
    let replies = [
        (
            ["HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n", "hello"],
            "",
            "the reply is not complete: got 5 of 20 bytes",
        ),
        (
            ["HTTP/1.1 200 OK\r\n", "Con"],
            "",
            "the reply is not complete: got 20 bytes and not the end of its head",
        ),
        (
            ["HTTP/1.1 200 OK\nContent-Length: 20\r\n\r\n", "hello"],
            "",
            "the reply is not complete: its head is broken",
        ),
        (
            [chunked, "lo\r\n"],
            "",
            "the reply is not complete: got 5 bytes and not the last chunk",
        ),
        (
            [
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: identity\r\n\r\n",
                "0\r\n\r\nBODY",
            ],
            "",
            "the reply has a transfer encoding that is not chunked",
        ),
        (
            ["HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\n", ""],
            "",
            "the reply is too large: more than 16 MiB",
        ),
        (
            [go_on, &go_on.repeat(9_999)],
            "",
            "the reply is too large: more than 64 KiB besides its body",
        ),
        (
            [
                chunked,
                &format!("lo\r\n0\r\n{}", "T: 1234567\r\n".repeat(20_000)),
            ],
            "",
            "the reply is too large: more than 64 KiB besides its body",
        ),
        (
            [chunked, "lo\r\n6\r\n world\r\n0\r\n\r\n"],
            "hello world",
            "",
        ),
    ];
    let mut seen = Vec::new();
    let mut expected = Vec::new();
    for args in ALL {
        let gate = Gate::new();
        let port = gate.port();
        // Nobody listens on port 1.
        let mut calls = get("url", 1, "http://user:SECRET@127.0.0.1/x?q=1");
        calls += &get("refused", 1, "/refused?token=secret");
        let mut lines = vec!["got []".to_string(); 2];
        let mut reasons =
            "Net.http_get 127.0.0.1:1/refused: cannot connect: connection refused\n".to_string();
        for (i, (_, body, reason)) in replies.iter().enumerate() {
            calls += &get(&format!("r{i}"), port, &format!("/{i}?token=secret"));
            lines.push(format!("got [{body}]"));
            if !reason.is_empty() {
                reasons += &format!("Net.http_get 127.0.0.1:{port}/{i}: {reason}\n");
            }
        }
        let source = format!("module m\nfn main() -> u64 uses {{ Net, Console }} {{\n{calls}0\n}}");
        let (out, err) = std::thread::scope(|scope| {
            scope.spawn(|| {
                for ([first, second], ..) in &replies {
                    let mut socket = gate.accept();
                    socket.set_nodelay(true).unwrap();
                    read_request(&mut socket);
                    socket.write_all(first.as_bytes()).unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                    // The client does not wait for the rest of a reply that is too large.
                    let _ = socket.write_all(second.as_bytes());
                }
            });
            support::cli(&source, args, 0)
        });
        assert!(!out.contains("Net.http"), "{args:?}: {out}");
        let (url, err) = err.split_once('\n').unwrap_or_default();
        assert!(
            url.ends_with("/x: cannot connect: connection refused")
                && !url.contains("SECRET")
                && !url.contains("q=1"),
            "{args:?}: {url}"
        );
        let got = out.lines().filter(|l| l.starts_with("got "));
        let got: Vec<_> = got.map(str::to_string).collect();
        seen.push((args, got, err.to_string()));
        expected.push((args, lines, reasons));
    }
    assert_eq!(seen, expected);
}

/// Statements that print what a request gives.
fn get(name: &str, port: u16, path: &str) -> String {
    format!(
        r#"let {name} = sanitize(Net.http_get("127.0.0.1", {port}, "{path}"));
        Console.print(f"got [{{{name}}}]");
        "#
    )
}

#[test]
fn a_server_that_goes_silent_ends_a_request() {
    let limit = Duration::from_millis(300);
    for reply in ["", "HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nhello"] {
        for run in [jit, interpret] {
            let gate = Gate::new();
            let source = format!(
                r#"module m
                fn main() -> u64 uses {{ Net }} {{
                    sanitize(Net.http_get("127.0.0.1", {}, "/")).len()
                }}"#,
                gate.port()
            );
            let (tell, told) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                unsafe { axiom_net_set_client_idle_ms(limit.as_millis() as u64) };
                let start = Instant::now();
                let value = run(&source);
                let _ = tell.send((value, start.elapsed()));
            });
            let mut socket = gate.accept();
            read_request(&mut socket);
            socket.write_all(reply.as_bytes()).unwrap();
            let (value, time) = told.recv_timeout(TIMEOUT).expect("the request goes on");
            assert_eq!(value, Ok(0), "{reply}");
            assert!(time >= limit, "{reply}: {time:?}");
        }
    }
}

const HANDLERS: &str = r#"
    struct Packet { a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64 }
    fn hello(param: str, _body: str) -> str { f"hi {param}" }
    fn less(param: str, _body: str) -> str { let n: u64 = param.parse_u64().unwrap_or(0); f"{n - 1}" }
    fn dump(_param: str, _body: str) -> str {
        let mut s = "0123456789abcdef";
        for i in 0..19 { s = f"{s}{s}"; }
        s
    }
    fn nested(mode: str, _body: str) -> str uses { Net } {
        let r = HttpRouter.new();
        r.route_fn("GET", "/hi/:n", hello);
        let port = if mode == "serve" { r.serve(0) } else { r.serve_async(0) };
        f"{port}"
    }
    fn later(param: str, _body: str) -> str uses { Task } {
        let ch = Channel.new();
        spawn { ch.send(param.len()); }
        f"{ch.recv()}"
    }"#;

fn router(serve: &str) -> String {
    format!(
        r#"let r = HttpRouter.new();
        r.route_fn("GET", "/hi/:n", hello);
        r.route_fn("GET", "/less/:n", less);
        r.route_fn("GET", "/later/:n", later);
        r.route_fn("GET", "/nested/:mode", nested);
        r.route_fn("GET", "/dump", dump);
        {serve}"#
    )
}

/// Nobody listens on `port` any more. A process that another test starts has a copy of each socket of
/// this one until its program is loaded, so the first try can still find a listener that is closed.
fn assert_closed(port: u16) {
    let start = Instant::now();
    let refused = || {
        let socket = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), TIMEOUT);
        socket.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
    };
    while !refused() {
        assert!(start.elapsed() < TIMEOUT, "a server is left");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn jit_server<T>(start: &str, during: impl FnOnce(u16) -> T) -> Result<u64, String> {
    server_here(jit, false, start, during)
}

/// Runs a program in this process, calls `during` while it serves, and checks that nothing is left.
fn server_here<T>(
    run: Run,
    fault: bool,
    start: &str,
    during: impl FnOnce(u16) -> T,
) -> Result<u64, String> {
    let gate = Gate::new();
    let source = program(HANDLERS, start, gate.port());
    let run = std::thread::spawn(move || run(&source));
    let (port, waiting) = gate.told();
    // The clients stay connected until the run has ended.
    let clients = during(port);
    let start = Instant::now();
    end_main(waiting, fault);
    let result = run.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(5), "{result:?}");
    drop(clients);
    assert_closed(port);
    if let Ok(value) = result {
        assert_eq!(value, u64::from(port));
    }
    result
}

#[test]
fn a_server_ends_with_its_program() {
    for ((engine, run), fault) in RUNS.into_iter().flat_map(|r| [(r, false), (r, true)]) {
        let ends = |result: Result<u64, String>| {
            let expected = match (fault, engine) {
                (false, _) => "",
                (true, "jit") => "division by zero",
                (true, _) => "div_by_zero",
            };
            let text = result.err().unwrap_or_default();
            assert!(text.starts_with(expected), "{engine}: {text}");
            assert_eq!(text.is_empty(), !fault, "{engine}: {text}");
        };
        for mode in MODES {
            let start = router(&format!("let port = r.{mode}(0);"));
            for (request, body) in [("/hi/x", "hi x"), ("/later/abc", "3")] {
                ends(server_here(run, fault, &start, |port| {
                    let reply = ask(port, format!("GET {request} HTTP/1.1\r\n\r\n").as_bytes());
                    assert_eq!(reply, (200, body.into()), "{engine} {mode}");
                }));
            }
            // Clients that send nothing, half a request, or do not read their reply.
            ends(server_here(run, fault, &start, |port| {
                let mut partial = connect(port);
                partial.write_all(b"GET /hi/x HT").unwrap();
                let mut stalled = connect(port);
                stalled.write_all(b"GET /dump HTTP/1.1\r\n\r\n").unwrap();
                let mut head = [0; 12];
                stalled.read_exact(&mut head).unwrap();
                assert_eq!(&head, b"HTTP/1.1 200", "{engine} {mode}");
                [connect(port), partial, stalled]
            }));
        }
        let fixed = "let port: u64 = Net.http_serve(0, \"fixed\");";
        ends(server_here(run, fault, fixed, |port| {
            assert_eq!(
                ask(port, b"GET /any HTTP/1.1\r\n\r\n"),
                (200, "fixed".into())
            );
            connect(port)
        }));
        let in_a_task = r#"let ch = Channel.new();
            spawn {
                let r = HttpRouter.new();
                r.route_fn("GET", "/hi/:n", hello);
                ch.send(r.serve(0));
            }
            let port: u64 = ch.recv();"#;
        ends(server_here(run, fault, in_a_task, |port| {
            assert_eq!(
                ask(port, b"GET /hi/x HTTP/1.1\r\n\r\n"),
                (200, "hi x".into())
            );
            connect(port)
        }));
    }
}

#[test]
fn a_server_that_a_handler_starts_ends_with_the_program_and_not_with_the_handler() {
    for ((engine, run), fault) in RUNS.into_iter().flat_map(|r| [(r, false), (r, true)]) {
        for mode in MODES {
            let mut second = 0;
            let start = router(&format!("let port = r.{mode}(0);"));
            let result = server_here(run, fault, &start, |port| {
                let request = format!("GET /nested/{mode} HTTP/1.1\r\n\r\n");
                let (status, body) = ask(port, request.as_bytes());
                assert_eq!(status, 200, "{engine} {mode}");
                second = body.parse().unwrap();
                for _ in 0..3 {
                    std::thread::sleep(Duration::from_millis(100));
                    let reply = ask(second, b"GET /hi/x HTTP/1.1\r\n\r\n");
                    assert_eq!(reply, (200, "hi x".into()), "{engine} {mode}");
                }
            });
            assert_eq!(result.is_err(), fault, "{engine} {mode}: {result:?}");
            assert_closed(second);
        }
    }
}

/// The handler works when `main` ends. The program waits for it, and its client gets the reply.
#[test]
fn a_server_that_a_handler_starts_while_main_ends_is_stopped_too() {
    // A fault ends the handlers of the JIT.
    let runs = [(jit as Run, false), (interpret, false), (interpret, true)];
    for ((run, fault), mode) in runs.into_iter().flat_map(|r| MODES.map(|m| (r, m))) {
        let gate = Gate::new();
        let inner = Gate::new();
        let source = program(
            &format!(
                r#"fn hello(param: str, _body: str) -> str {{ f"hi {{param}}" }}
                fn nested(_param: str, _body: str) -> str uses {{ Net }} {{
                    let go = sanitize(Net.http_get("127.0.0.1", {}, "/0"));
                    let r = HttpRouter.new();
                    r.route_fn("GET", "/hi/:n", hello);
                    f"{{r.{mode}(0)}}"
                }}"#,
                inner.port()
            ),
            &format!(
                r#"let r = HttpRouter.new();
                r.route_fn("GET", "/nested", nested);
                let port = r.{mode}(0);"#
            ),
            gate.port(),
        );
        let run = std::thread::spawn(move || run(&source));
        let (port, waiting) = gate.told();
        let mut client = connect(port);
        client.write_all(b"GET /nested HTTP/1.1\r\n\r\n").unwrap();
        let (_, handler) = inner.told();
        end_main(waiting, fault);
        // `main` ends now, and the run waits for the handler, which only then starts its server.
        std::thread::sleep(Duration::from_millis(200));
        assert!(!run.is_finished());
        go_on(handler);
        assert_eq!(run.join().unwrap().ok(), (!fault).then_some(port.into()));
        let (status, second) = read_reply(&mut client);
        assert_eq!(status, 200);
        let second: u16 = second.parse().unwrap();
        assert_ne!(second, 0);
        assert_closed(second);
    }
}

#[test]
fn a_program_ends_although_a_handler_waits_for_a_silent_peer() {
    const JIT: &[&str] = &["run", "--jit"];
    const FAST: &[&str] = &["build", "--fast", "-o", "./prog", "--run"];
    let runs = [(JIT, 0), (FAST, 0), (&["run"], 0), (&["run"], 1)];
    for handler in [
        "quiet(1);",
        "spawn { quiet(1); } Task.join_all();",
        "parallel { quiet(1); quiet(2); quiet(3); }",
        "let c = Channel<u64>.new(); spawn { quiet(1); c.send(1); } let _v = c.recv();",
    ] {
        for (mode, (args, exit)) in MODES.into_iter().flat_map(|m| runs.map(|r| (m, r))) {
            let gate = Gate::new();
            let silent = Gate::new();
            let source = program(
                &format!(
                    r#"fn quiet(_n: u64) -> unit uses {{ Net }} {{
                        let _r = sanitize(Net.http_get("127.0.0.1", {}, "/"));
                    }}
                    fn slow(_param: str, _body: str) -> str uses {{ Net, Task }} {{
                        {handler} "x"
                    }}"#,
                    silent.port()
                ),
                &format!(
                    r#"let r = HttpRouter.new();
                    r.route_fn("GET", "/slow", slow);
                    let port = r.{mode}(0);"#
                ),
                gate.port(),
            );
            let run = std::thread::spawn(move || support::cli(&source, args, exit));
            let (port, waiting) = gate.told();
            let mut client = connect(port);
            client.write_all(b"GET /slow HTTP/1.1\r\n\r\n").unwrap();
            let _peer = silent.accept();
            let start = Instant::now();
            end_main(waiting, exit != 0);
            let (out, err) = run.join().unwrap();
            let case = format!("{mode} {args:?} {handler}: {out}{err}");
            assert!(start.elapsed() < TIMEOUT, "{case}");
            if exit == 0 {
                assert!(out.trim_end().ends_with(&format!(" {port}")), "{case}");
            } else {
                assert!(err.contains("div_by_zero"), "{case}");
            }
            // A native program does not wait for its handlers, and the JIT can also end their waits.
            if args == ["run"] {
                assert_eq!(read_reply(&mut client), (200, "x".into()), "{case}");
            }
        }
    }
}

#[test]
fn a_fault_in_a_jit_handler_fails_the_program_and_not_the_process() {
    for mode in MODES {
        let start = router(&format!("let port = r.{mode}(0);"));
        let run = jit_server(&start, |port| {
            let (status, _) = ask(port, b"GET /less/0 HTTP/1.1\r\n\r\n");
            assert_eq!(status, 500);
        });
        assert_eq!(run, Err("arithmetic underflow".into()));
    }
}

/// The largest amount of memory that this process has used, in bytes.
fn peak_memory() -> i64 {
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut [i64; 18]) -> i32;
    }
    // Two `timeval`s of two words each come before `ru_maxrss`, which Linux counts in KB.
    let mut usage = [0; 18];
    assert_eq!(unsafe { getrusage(0, &mut usage) }, 0);
    usage[4] * if cfg!(target_os = "macos") { 1 } else { 1024 }
}

#[test]
fn a_faulted_jit_server_leaves_no_port_and_no_message() {
    if crate::isolated::in_parent(a_faulted_jit_server_leaves_no_port_and_no_message) {
        return;
    }
    let start = router(
        "let ch = Channel<Packet>.new();
         for i in 0..400000 { ch.send(new Packet { a: i, b: i, c: i, d: i, e: i, f: i, g: i, h: i }); }
         let port = r.serve_async(0);",
    );
    // `jit_server` checks that the run ends soon and that its port is free.
    let run = || {
        let run = jit_server(&start, |port| {
            assert_eq!(ask(port, b"GET /less/0 HTTP/1.1\r\n\r\n").0, 500);
        });
        assert_eq!(run, Err("arithmetic underflow".into()));
    };
    run();
    let before = peak_memory();
    for _ in 0..12 {
        run();
    }
    // The messages of these runs take more than 290 MB together.
    let grown = (peak_memory() - before) >> 20;
    assert!(grown < 150, "{grown} MB");
    let start = router("let port = r.serve_async(0);");
    let run = jit_server(&start, |port| {
        assert_eq!(ask(port, b"GET /hi/x HTTP/1.1\r\n\r\n").1, "hi x");
    });
    assert!(run.is_ok(), "{run:?}");
}

const PAGES: &str = r#"
    fn pay(param: str, body: str) -> str { f"{param}:{body.len()}:{body}" }
    fn root(_param: str, _body: str) -> str { "ROOT" }
    fn dump(_param: str, _body: str) -> str {
        let mut s = "0123456789abcdef";
        for i in 0..17 { s = f"{s}{s}"; }
        s
    }"#;

fn pages(mode: &str) -> String {
    format!(
        r#"let mut page = "0123456789abcdef";
        for i in 0..8 {{ page = f"{{page}}{{page}}"; }}
        let r = HttpRouter.new();
        r.route_fn("POST", "/pay/:id", pay);
        r.route_fn("GET", "/", root);
        r.route_fn("GET", "/dump", dump);
        r.route("/page", page);
        r.route("/t/:id", "id=:id idx=:idx");
        r.route("/twice", "first");
        r.route_fn("GET", "/twice", root);
        let port = r.{mode}(0);"#
    )
}

#[test]
fn the_interpreter_sends_the_bytes_that_the_jit_sends() {
    let functions = r#"
        fn text(byte: u64) -> str {
            let mut t = StrBuf.new(); t.push_str("a"); t.push_byte(byte); t.push_str("b");
            t.as_str()
        }
        fn high(_param: str, _body: str) -> str { text(255) }
        fn zero(_param: str, _body: str) -> str { text(0) }
        fn echo(_param: str, body: str) -> str { body }"#;
    let start = r#"let r = HttpRouter.new();
        r.route_fn("POST", "/echo", echo);
        r.route_fn("GET", "/high", high);
        r.route_fn("GET", "/zero", zero);
        r.route("/page", text(0));
        r.route("/raw", text(255));
        let port = r.serve(0);"#;
    for args in [&["run"][..], &["run", "--jit"]] {
        let gate = Gate::new();
        let source = program(functions, start, gate.port());
        let run = std::thread::spawn(move || support::cli(&source, args, 0));
        let (port, waiting) = gate.told();
        for (request, body) in [
            (&b"GET /high HTTP/1.1\r\n\r\n"[..], &b"a\xffb"[..]),
            (b"GET /zero HTTP/1.1\r\n\r\n", b"a"),
            (b"GET /page HTTP/1.1\r\n\r\n", b"a"),
            (b"GET /raw HTTP/1.1\r\n\r\n", b"a\xffb"),
            (
                b"POST /echo HTTP/1.1\r\nContent-Length: 3\r\n\r\n\xff\xc3b",
                b"\xff\xc3b",
            ),
        ] {
            let mut socket = connect(port);
            socket.write_all(request).unwrap();
            let mut reply = Vec::new();
            socket.read_to_end(&mut reply).unwrap();
            let length = body.len();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            assert_eq!(
                reply.escape_ascii().to_string(),
                [head.as_bytes(), body].concat().escape_ascii().to_string(),
                "{args:?} {}",
                request.escape_ascii()
            );
        }
        go_on(waiting);
        run.join().unwrap();
    }
}

#[test]
fn whole_requests_get_whole_replies() {
    for (command, mode) in SERVERS {
        let mut server = Server::new(command, PAGES, &pages(mode));
        let port = server.port;
        let mode = format!("{command} {mode}");

        let body = "y".repeat(100_000);
        let long = "v".repeat(1000);
        for (request, expected) in [
            (post("/pay/7", "x=100"), "7:5:x=100".to_string()),
            (
                post("/pay/7", &body[..5000]),
                format!("7:5000:{}", &body[..5000]),
            ),
            (post("/pay/7", &body), format!("7:100000:{body}")),
            (post(&format!("/pay/{long}"), ""), format!("{long}:0:")),
            (
                b"GET /page HTTP/1.1\r\n\r\n".to_vec(),
                "0123456789abcdef".repeat(256),
            ),
            (
                b"GET /t/42 HTTP/1.1\r\n\r\n".to_vec(),
                "id=42 idx=:idx".to_string(),
            ),
            // The route that came first has the path.
            (b"GET /twice HTTP/1.1\r\n\r\n".to_vec(), "first".to_string()),
        ] {
            assert_eq!(ask(port, &request), (200, expected), "{mode}");
        }

        // In pieces of one byte, with a pause in the head, and then with the body on its own.
        let mut socket = connect(port);
        socket.set_nodelay(true).unwrap();
        let request = post("/pay/7", "x=100");
        for (i, byte) in request[..request.len() - 5].iter().enumerate() {
            if i == 20 {
                std::thread::sleep(Duration::from_millis(600));
            }
            socket.write_all(&[*byte]).unwrap();
        }
        std::thread::sleep(Duration::from_millis(600));
        socket.write_all(b"x=100").unwrap();
        assert_eq!(read_reply(&mut socket), (200, "7:5:x=100".into()), "{mode}");

        // The reply is larger than the buffers of both sockets.
        let mut socket = connect(port);
        socket.write_all(b"GET /dump HTTP/1.1\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let (status, dump) = read_reply(&mut socket);
        assert_eq!((status, dump.len()), (200, 2 << 20), "{mode}");

        let mut socket = connect(port);
        socket
            .write_all(b"POST /pay/7 HTTP/1.1\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n")
            .unwrap();
        let mut interim = [0; 25];
        socket.read_exact(&mut interim).unwrap();
        assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
        socket.write_all(b"ok").unwrap();
        assert_eq!(read_reply(&mut socket), (200, "7:2:ok".into()), "{mode}");
        server.assert_runs();
    }
}

#[test]
fn a_request_that_cannot_be_read_never_reaches_a_handler() {
    let head = |lines: &str| format!("POST /pay/7 HTTP/1.1\r\n{lines}\r\n\r\n");
    let cases = [
        (404, format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(300))),
        (414, format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(9000))),
        (400, "\x16\x03\x01garbage".into()),
        (400, "GET /\r\n\r\n".into()),
        (400, "GET / HTTP/1.1\n\n".into()),
        (400, "GET / HTTP/1.1\r\nno colon\r\n\r\n".into()),
        (
            501,
            head("Transfer-Encoding: chunked") + "5\r\nx=100\r\n0\r\n\r\n",
        ),
        // These do not send the body.
        (413, head("Content-Length: 16777217")),
        (413, head("Content-Length: 99999999999999999999999999")),
        (400, head("Content-Length: 5\r\nContent-Length: 6")),
        (400, head("Content-Length: -5")),
        (400, head("Content-Length: ")),
        (400, head("Content-Length: 5") + "a\0b=1"),
    ];
    for (command, mode) in SERVERS {
        let mut server = Server::new(command, PAGES, &pages(mode));
        let mode = format!("{command} {mode}");
        for (status, request) in &cases {
            let (got, body) = ask(server.port, request.as_bytes());
            let shown: String = request.chars().take(80).collect();
            assert_eq!(got, *status, "{mode} {shown:?}");
            assert!(!body.contains("ROOT") && !body.contains("7:"), "{body}");
        }
        // The client ends in the middle of the body.
        let mut socket = connect(server.port);
        socket
            .write_all(head("Content-Length: 5").as_bytes())
            .unwrap();
        socket.write_all(b"x=1").unwrap();
        socket.shutdown(Shutdown::Write).unwrap();
        assert_eq!(read_reply(&mut socket).0, 400, "{mode}");
        server.assert_runs();
    }
}

/// `serve_async` calls one handler at a time.
#[test]
fn handlers_of_serve_can_wait_for_each_other() {
    for command in ["build", "run"] {
        let inner = Gate::new();
        let meet = format!(
            r#"fn meet(param: str, _body: str) -> str uses {{ Net }} {{
                let go = sanitize(Net.http_get("127.0.0.1", {}, f"/{{param}}"));
                f"{{param}} {{go}}"
            }}"#,
            inner.port()
        );
        let start = r#"let r = HttpRouter.new();
            r.route_fn("GET", "/meet/:n", meet);
            let port = r.serve(0);"#;
        let mut server = Server::new(command, &meet, start);
        let clients = [1, 2].map(|n| {
            let mut client = connect(server.port);
            let request = format!("GET /meet/{n} HTTP/1.1\r\n\r\n");
            client.write_all(request.as_bytes()).unwrap();
            client
        });
        // Both handlers run before one of them can end.
        let waiting = [inner.told(), inner.told()];
        for (_, handler) in waiting {
            go_on(handler);
        }
        for (mut client, n) in clients.into_iter().zip([1, 2]) {
            let reply = (200, format!("{n} ok"));
            assert_eq!(read_reply(&mut client), reply, "{command}");
        }
        server.assert_runs();
    }
}

#[test]
fn a_fault_in_a_handler_of_the_interpreter_fails_its_request_only() {
    let item = "fn item(param: str, _body: str) -> str {
        let v = [10, 20]; let i = param.parse_u64().unwrap_or(0); f\"{v[i]}\"
    }";
    for mode in MODES {
        let start = format!(
            r#"let r = HttpRouter.new();
            r.route_fn("GET", "/item/:n", item);
            let port = r.{mode}(0);"#
        );
        let mut server = Server::new("run", item, &start);
        for (n, reply) in [(2, (500, "")), (1, (200, "20"))] {
            let request = format!("GET /item/{n} HTTP/1.1\r\n\r\n");
            let (status, body) = ask(server.port, request.as_bytes());
            assert_eq!((status, body.as_str()), reply, "{mode}");
        }
        server.assert_runs();
    }
}

#[test]
fn a_fault_in_a_handler_needs_no_reader_of_stderr() {
    for mode in MODES {
        let source = format!(
            r#"module m
            fn part(param: str, _body: str) -> str {{ f"{{10 / param.parse_u64().unwrap_or(0)}}" }}
            fn main() -> u64 uses {{ Net }} {{
                let r = HttpRouter.new();
                r.route_fn("GET", "/part/:n", part);
                let port = r.{mode}(0);
                let failed = sanitize(Net.http_get("127.0.0.1", port, "/part/0"));
                failed.len() * 10 + sanitize(Net.http_get("127.0.0.1", port, "/part/2")).parse_u64().unwrap_or(0)
            }}"#
        );
        let file = std::env::temp_dir().join(format!("axiom-stderr-{}", std::process::id()));
        std::fs::write(&file, source).unwrap();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut run = Command::new(env!("CARGO_BIN_EXE_axiom"));
        let run = run.arg("run").arg(&file).stderr(writer).output().unwrap();
        std::fs::remove_file(file).unwrap();
        let out = String::from_utf8(run.stdout).unwrap();
        assert_eq!(run.status.code(), Some(0), "{mode}: {}\n{out}", run.status);
        assert!(out.trim_end().ends_with("=> 5"), "{mode}: {out}");
    }
}

#[test]
fn a_server_goes_on_whatever_its_clients_do() {
    let fixed = "let port: u64 = Net.http_serve(0, \"ROOT\");";
    let [serve, serve_async] = MODES.map(pages);
    for (command, start) in [
        ("build", serve.as_str()),
        ("build", &serve_async),
        ("build", fixed),
        ("run", &serve),
    ] {
        let mut server = Server::new(command, PAGES, start);
        let port = server.port;
        let get = || ask(port, b"GET / HTTP/1.1\r\n\r\n");
        for _ in 0..200 {
            let mut socket = connect(port);
            // An earlier reset is no error of this client.
            let _ = socket.write_all(b"GET / HTTP/1.1\r\n\r\n");
            reset(socket);
        }
        for i in 0..600 {
            assert_eq!(get(), (200, "ROOT".into()), "request {i}: {start}");
        }
        let silent: Vec<_> = (0..100).map(|_| connect(port)).collect();
        assert_eq!(get(), (200, "ROOT".into()), "{start}");
        // Closed without a byte, more often than there may ever be handler threads.
        drop(silent);
        for _ in 0..300 {
            drop(connect(port));
        }
        std::thread::sleep(Duration::from_secs(6));
        assert_eq!(get(), (200, "ROOT".into()), "after a pause: {start}");
        server.assert_runs();
    }
}
