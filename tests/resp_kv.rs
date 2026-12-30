#[allow(dead_code)]
#[path = "support/engines.rs"]
mod engines;
mod support;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CORE: &str = include_str!("../examples/resp_kv/core.ax");
const FILES: &[(&str, &str)] = &[("core.ax", CORE)];
const NATIVE: &[&str] = &["build", "--target", "native", "-o", "./program", "--run"];

#[test]
fn core_contracts_are_proven() {
    let (out, _) = support::cli(CORE, &["check", "--strength"], 0);
    assert!(
        out.lines()
            .any(|l| l.contains("Tier 0 Safety") && l.ends_with("PASSED")),
        "{out}"
    );
    for name in [
        "increment",
        "decrement",
        "payload_fits",
        "append_digit",
        "append_negative_digit",
        "block_size",
    ] {
        assert!(
            out.lines()
                .any(|l| l.contains("Proven (SMT_T1)") && l.contains(&format!(" {name}#"))),
            "{name}\n{out}"
        );
    }
}

fn target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("axiom-resp-kv-{}-{name}", std::process::id()))
}

// Keep each main under the interpreter's step limit. Its result identifies the first failed check.
fn check(name: &str, body: &str) {
    let source = format!("pure module demo\nimport core;\nfn main() -> u64 {{\nlet mut kv = Kv.new();\n{body}\n0\n}}");
    for args in engines::ENGINES.iter().copied().chain([NATIVE]) {
        let (out, err) = support::workspace(&source, FILES, args, 0);
        if args.contains(&"--jit") {
            assert!(out.contains("JIT"), "{out}");
        }
        assert!(
            out.trim_end().ends_with(" 0"),
            "{name} {args:?}\n{source}\n{out}\n{err}"
        );
    }
    let wasm = target(&format!("{name}.wasm"));
    support::workspace(
        &source,
        FILES,
        &["build", "--target", "wasm", "-o", wasm.to_str().unwrap()],
        0,
    );
    let script = r#"
        const bytes = require('node:fs').readFileSync(process.argv[1]);
        const unexpected = () => { throw new Error("unexpected host call"); };
        const env = { rpc_call: unexpected, clock_now: unexpected, console_i64: unexpected };
        const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
        const result = require('node:vm').runInNewContext(
            'instance.exports.main()', { instance }, { timeout: 5000 }
        );
        require('node:assert/strict').equal(result, 0n);
    "#;
    let run = Command::new("node")
        .args(["-e", script])
        .arg(&wasm)
        .output();
    fs::remove_file(wasm).unwrap();
    let output = run.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{name}\n{source}\n{output:?}");
}

fn pipeline(name: &str, cases: &[(&str, &str)], keys: usize) {
    let input: String = cases.iter().map(|c| c.0).collect();
    let expected: String = cases.iter().map(|c| c.1).collect();
    check(
        name,
        &format!(
            "let f = kv.feed({input:?}, 100);
         if f.close || f.used != {} || f.commands != {} {{ return 1; }}
         if !Str.eq(kv.reply(), {expected:?}) {{ return 2; }}
         if kv.len() != {keys} {{ return 3; }}",
            input.len(),
            cases.len()
        ),
    );
}

#[test]
fn commands_and_storage() {
    pipeline(
        "commands",
        &[
            ("pInG\r\n", "+PONG\r\n"),
            ("PING hi\n", "$2\r\nhi\r\n"),
            ("*2\r\n$4\r\neCho\r\n$4\r\na\r\nb\r\n", "$4\r\na\r\nb\r\n"),
            ("GET x\r\n", "$-1\r\n"),
            ("*3\r\n$3\r\nsEt\r\n$1\r\nx\r\n$0\r\n\r\n", "+OK\r\n"),
            ("get x\n", "$0\r\n\r\n"),
            ("SET y 你好\r\n", "+OK\r\n"),
            ("  GeT\ty\n", "$6\r\n你好\r\n"),
            ("exists x y x z\n", ":3\r\n"),
            ("dbSize\n", ":2\r\n"),
            ("Del z y y x\n", ":2\r\n"),
            ("DBSIZE\n", ":0\r\n"),
        ],
        0,
    );
    pipeline(
        "blocks",
        &[
            ("SET a 1234567890123456\n", "+OK\r\n"),
            ("GET a\n", "$16\r\n1234567890123456\r\n"),
            ("SET a 12345678901234567\n", "+OK\r\n"),
            ("SET b small\n", "+OK\r\n"),
            ("GET a\n", "$17\r\n12345678901234567\r\n"),
            ("DEL a\n", ":1\r\n"),
            ("SET c abcdefghijklmnopq\n", "+OK\r\n"),
            ("GET a\n", "$-1\r\n"),
            ("GET c\n", "$17\r\nabcdefghijklmnopq\r\n"),
            ("GET b\n", "$5\r\nsmall\r\n"),
        ],
        2,
    );
    pipeline(
        "errors",
        &[
            ("GET\n", "-ERR wrong number of arguments\r\n"),
            ("PING x y\n", "-ERR wrong number of arguments\r\n"),
            ("SET x v NX\n", "-ERR syntax error\r\n"),
            ("HELLO\n", "-ERR unknown command\r\n"),
            ("GET x\n", "$-1\r\n"),
        ],
        0,
    );
}

#[test]
fn each_key_keeps_its_value_as_the_store_grows() {
    // The core builds every key in one buffer, and an engine can keep the string it gives a map.
    let mut cases = Vec::new();
    for i in 0..24 {
        cases.push((format!("SET key{i} {}\n", i * 7), "+OK\r\n".to_string()));
    }
    for i in 0..24 {
        let value = (i * 7).to_string();
        cases.push((
            format!("GET key{i}\n"),
            format!("${}\r\n{value}\r\n", value.len()),
        ));
    }
    let cases: Vec<_> = cases
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    pipeline("keys", &cases, 24);
}

#[test]
fn signed_integers() {
    const OVERFLOW: &str = "-ERR increment or decrement would overflow\r\n";
    const INVALID: &str = "-ERR value is not an integer or out of range\r\n";
    pipeline(
        "steps",
        &[
            ("Decr n\n", ":-1\r\n"),
            ("incr n\n", ":0\r\n"),
            ("INCR n\n", ":1\r\n"),
            ("DECR n\n", ":0\r\n"),
            ("DECR n\n", ":-1\r\n"),
            ("GET n\n", "$2\r\n-1\r\n"),
        ],
        1,
    );
    pipeline(
        "bounds",
        &[
            ("SET n 9223372036854775806\n", "+OK\r\n"),
            ("INCR n\n", ":9223372036854775807\r\n"),
            ("INCR n\n", OVERFLOW),
            ("GET n\n", "$19\r\n9223372036854775807\r\n"),
            ("SET n -9223372036854775807\n", "+OK\r\n"),
            ("DECR n\n", ":-9223372036854775808\r\n"),
            ("DECR n\n", OVERFLOW),
            ("GET n\n", "$20\r\n-9223372036854775808\r\n"),
        ],
        1,
    );
    pipeline(
        "invalid",
        &[
            ("SET n 01\n", "+OK\r\n"),
            ("INCR n\n", INVALID),
            ("SET n -0\n", "+OK\r\n"),
            ("DECR n\n", INVALID),
            ("SET n +1\n", "+OK\r\n"),
            ("INCR n\n", INVALID),
            ("*3\r\n$3\r\nSET\r\n$1\r\nn\r\n$0\r\n\r\n", "+OK\r\n"),
            ("INCR n\n", INVALID),
            ("SET n 9223372036854775808\n", "+OK\r\n"),
            ("DECR n\n", INVALID),
            ("SET n -9223372036854775809\n", "+OK\r\n"),
            ("INCR n\n", INVALID),
        ],
        1,
    );
}

#[test]
fn fragmented_and_limited_feeds() {
    check(
        "fragments",
        r#"
    let request = "*2\r\n$4\r\nINCR\r\n$1\r\nn\r\n";
    let n = Str.len(request);
    let mut whole = Kv.new();
    let once = whole.feed(request, 1);
    if once.close || once.used != n || once.commands != 1 || !Str.eq(whole.reply(), ":1\r\n") { return 1; }
    for i in 1..n {
        let prefix = Str.slice(request, 0, i);
        let part = kv.feed(prefix, 1);
        if part.close || part.used != 0 || part.commands != 0 { return 2; }
        if kv.len() != 0 || !Str.eq(kv.reply(), "") { return 3; }
    }
    let last = kv.feed(request, 1);
    if last.close || last.used != n || last.commands != 1 || !Str.eq(kv.reply(), whole.reply()) { return 4; }

    let batch = "INCR n\nGET n\nDEL n\n";
    let first = kv.feed(batch, 2);
    if first.close || first.used != 13 || first.commands != 2 || !Str.eq(kv.reply(), ":2\r\n$1\r\n2\r\n") { return 5; }
    let rest = Str.slice(batch, first.used, Str.len(batch));
    let second = kv.feed(rest, 2);
    if second.close || second.used != 6 || second.commands != 1 || !Str.eq(kv.reply(), ":1\r\n") { return 6; }
    "#,
    );
}

#[test]
fn protocol_errors_close_only_the_offending_client() {
    let mut body = String::from(
        r#"
    let seed = kv.feed("SET n 7\n", 1);
    if seed.commands != 1 { return 1; }
    let mut block = "a";
    for _i in 0..20 { block = Str.concat(block, block); }
    let bulk = Str.concat("$1048576\r\n", Str.concat(block, "\r\n"));
    let oversized = Str.concat("*2\r\n", Str.concat(bulk, bulk));
    "#,
    );
    for (i, (input, reason)) in [
        (r#""*1\r\n+PING\r\n""#, "expected '$'"),
        (r#""*1\r\n$4\r\nPINGxx""#, "expected CRLF after bulk"),
        (r#""*x\r\n""#, "invalid length"),
        (r#""*1025\r\n""#, "invalid length"),
        (r#""*1\r\n$1048577\r\n""#, "invalid length"),
        ("oversized", "too big request"),
    ]
    .iter()
    .enumerate()
    {
        body.push_str(&format!(
            r#"
        let bad{i} = kv.feed({input}, 1);
        if !bad{i}.close || bad{i}.commands != 0 || bad{i}.used != 0
            || !Str.eq(kv.reply(), "-ERR Protocol error: {reason}\r\n") {{ return {}; }}
        let good{i} = kv.feed("GET n\n", 1);
        if good{i}.close || good{i}.commands != 1 || good{i}.used != 6
            || !Str.eq(kv.reply(), "$1\r\n7\r\n") {{ return {}; }}
        "#,
            2 * i + 2,
            2 * i + 3
        ));
    }
    check("protocol", &body);
}

#[test]
fn a_zero_byte_is_refused_on_every_engine() {
    // Each case is the text before and after the byte, and the replies up to the error.
    let mut body = String::from("let seed = kv.feed(\"SET n 7\\n\", 1);\n");
    for (i, (before, after, replies, used)) in [
        ("*3\r\n$3\r\nSET\r\n$3\r\na", "b\r\n$1\r\n1\r\n", "", 0),
        ("*2\r\n$4\r\nECHO\r\n$3\r\nx", "y\r\n", "", 0),
        ("*2\r\n$4\r\n", "GET\r\n$1\r\nn\r\n", "", 0),
        ("", "GET n\n", "", 0),
        ("GET n", "\n", "", 0),
        ("PING\nGET n\n", "PING\n", "+PONG\r\n$1\r\n7\r\n", 11),
    ]
    .iter()
    .enumerate()
    {
        body.push_str(&format!(
            r#"
        let mut b{i} = StrBuf.new();
        b{i}.push_str({before:?});
        b{i}.push_byte(0);
        b{i}.push_str({after:?});
        let bad{i} = kv.feed(b{i}.as_str(), 9);
        if !bad{i}.close || bad{i}.used != {used} || kv.len() != 1 {{ return {}; }}
        if !Str.eq(kv.reply(), {:?}) {{ return {}; }}
        let good{i} = kv.feed("GET n\n", 9);
        if good{i}.close || !Str.eq(kv.reply(), "$1\r\n7\r\n") {{ return {}; }}
        "#,
            3 * i + 1,
            format!("{replies}-ERR Protocol error: zero byte\r\n"),
            3 * i + 2,
            3 * i + 3
        ));
    }
    check("zero", &body);
}

const TIMEOUT: Duration = Duration::from_secs(5);

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs the server until it exits, and returns how many commands it says it ran.
fn serve(binary: &Path, limit: usize, run: impl FnOnce(u16, u32)) -> usize {
    let mut server = Server(
        Command::new(binary)
            .arg("0")
            .arg(limit.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = server.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let banner = rx
        .recv_timeout(TIMEOUT)
        .expect("waiting for the listening port");
    let port = banner
        .strip_prefix("listening on 127.0.0.1 port ")
        .unwrap()
        .parse()
        .unwrap();
    run(port, server.0.id());
    let result = rx
        .recv_timeout(TIMEOUT)
        .expect("waiting for the command count");
    let deadline = Instant::now() + TIMEOUT;
    while server.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "server did not exit");
        std::thread::yield_now();
    }
    assert_eq!(server.0.wait().unwrap().code(), Some(0));
    let count = result.strip_prefix("[Axiom Native] ").unwrap();
    count.parse().unwrap()
}

fn signal(name: &str, pid: u32) {
    let status = Command::new("kill")
        .arg(name)
        .arg(pid.to_string())
        .status()
        .unwrap();
    assert!(status.success());
}

fn connect(port: u16) -> TcpStream {
    let socket = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    socket
}

fn exchange(socket: &mut TcpStream, request: &str, expected: &str) {
    socket.write_all(request.as_bytes()).unwrap();
    let mut reply = vec![0; expected.len()];
    socket.read_exact(&mut reply).unwrap();
    assert_eq!(String::from_utf8(reply).unwrap(), expected, "{request:?}");
}

fn closed(socket: &mut TcpStream) {
    assert_eq!(socket.read(&mut [0]).unwrap(), 0);
}

fn a_client_that_does_not_read_costs_the_others_nothing_at_shutdown(binary: &Path) {
    let value = "v".repeat(1 << 20);
    let reply = format!("${}\r\n{value}\r\n", value.len());
    let replies = 16;
    serve(binary, 0, |port, pid| {
        let mut reader = connect(port);
        // The server can have its clients in any order, so one is older and one is newer.
        let mut stalled = connect(port);
        exchange(&mut stalled, &format!("SET big {value}\n"), "+OK\r\n");
        exchange(&mut reader, "PING\n", "+PONG\r\n");
        let mut newest = connect(port);
        // The first byte shows that the server took the requests. It then answers until a client
        // has too many unread replies, before it looks at the signal.
        for socket in [&mut stalled, &mut reader, &mut newest] {
            exchange(socket, &"GET big\n".repeat(replies), "$");
        }
        signal("-TERM", pid);
        let mut got = vec![b'$'];
        reader.read_to_end(&mut got).unwrap();
        assert!(got.len() >= reply.len());
        assert_eq!(got.len() % reply.len(), 0, "a reply was cut off");
        assert!(got.chunks(reply.len()).all(|r| r == reply.as_bytes()));
    });
}

#[test]
fn native_tcp_server() {
    let binary = target("server");
    support::workspace(
        include_str!("../examples/resp_kv/server.ax"),
        FILES,
        &[
            "build",
            "--target",
            "native",
            "-o",
            binary.to_str().unwrap(),
        ],
        0,
    );
    let served = serve(&binary, 8, |port, _| {
        let mut a = connect(port);
        let mut b = connect(port);
        exchange(
            &mut a,
            "PING\r\n*3\r\n$3\r\nSET\r\n$1\r\nn\r\n$2\r\n4",
            "+PONG\r\n",
        );
        exchange(&mut b, "GET n\r\n", "$-1\r\n");
        exchange(&mut a, "1\r\n", "+OK\r\n");
        exchange(&mut b, "GET n\r\nINCR n\r\n", "$2\r\n41\r\n:42\r\n");
        exchange(&mut a, "*x\r\n", "-ERR Protocol error: invalid length\r\n");
        closed(&mut a);
        exchange(&mut b, "GET n\r\n", "$2\r\n42\r\n");
        let mut c = connect(port);
        exchange(
            &mut c,
            "*3\r\n$3\r\nSET\r\n$1\r\nn\r\n$3\r\na\0b\r\n",
            "-ERR Protocol error: zero byte\r\n",
        );
        closed(&mut c);
        // Only two commands remain. The third must not produce a reply.
        exchange(&mut b, "DEL n\r\nPING\r\nPING\r\n", ":1\r\n+PONG\r\n");
        closed(&mut b);
    });
    assert_eq!(served, 8);
    for name in ["-TERM", "-INT"] {
        let served = serve(&binary, 0, |port, pid| {
            let mut socket = connect(port);
            exchange(&mut socket, "PING\r\n", "+PONG\r\n");
            signal(name, pid);
            closed(&mut socket);
        });
        assert_eq!(served, 1);
    }
    a_client_that_does_not_read_costs_the_others_nothing_at_shutdown(&binary);
    fs::remove_file(binary).unwrap();
}
