//! The pure caller returns 100 on success or the number of its first failed check.
mod support;

use std::io::Write;
use std::process::{Command, Stdio};

const SOURCE: &str = r#"pure module http_checks

fn request_lines() -> u64 uses {} {
    if !Http.valid_request_line("GET / HTTP/1.1\r\n") { return 1; }
    if !Http.valid_request_line("aZ09!#$%&'*+-.^_`|~ !~ HTTP/1.0\r\n") { return 2; }
    if !Http.valid_request_line("OPTIONS * HTTP/1.1\r\nbad header\n\n\tπ") { return 3; }
    if Http.valid_request_line("") { return 4; }
    if Http.valid_request_line(" / HTTP/1.1\r\n") { return 5; }
    if Http.valid_request_line("G:ET / HTTP/1.1\r\n") { return 6; }
    if Http.valid_request_line("GÉT / HTTP/1.1\r\n") { return 7; }
    if Http.valid_request_line("GET\t/ HTTP/1.1\r\n") { return 8; }
    if Http.valid_request_line("GET  HTTP/1.1\r\n") { return 9; }
    if Http.valid_request_line("GET  / HTTP/1.1\r\n") { return 10; }
    if Http.valid_request_line("GET /  HTTP/1.1\r\n") { return 11; }
    if Http.valid_request_line("GET /a b HTTP/1.1\r\n") { return 12; }
    if Http.valid_request_line("GET /a\tb HTTP/1.1\r\n") { return 13; }
    if Http.valid_request_line("GET /π HTTP/1.1\r\n") { return 14; }
    if Http.valid_request_line("GET / HTTP/2.0\r\n") { return 15; }
    if Http.valid_request_line("GET / HTTP/1.2\r\n") { return 16; }
    if Http.valid_request_line("GET / http/1.1\r\n") { return 17; }
    if Http.valid_request_line("GET / HTTP/1.10\r\n") { return 18; }
    if Http.valid_request_line("GET / HTTP/1.1 \r\n") { return 19; }
    if Http.valid_request_line("GET / HTTP/1.1") { return 20; }
    if Http.valid_request_line("GET / HTTP/1.1\r") { return 21; }
    if Http.valid_request_line("GET / HTTP/1.1\nHost: x\r\n") { return 22; }
    if Http.valid_request_line("GET / HTTP/1.\r\n") { return 23; }
    if Http.valid_request_line("GET / HTTP/1.1\rX\n") { return 24; }
    if Http.valid_request_line("GET /\r\nGET / HTTP/1.1\r\n") { return 25; }
    0
}

fn fields() -> u64 uses {} {
    let req = "POST /users/42?flag&key=abc=1&k=last HTTP/1.1\r\nHost: test\r\nX-Id:  7  \r\n\r\nSecret: body";
    if !Http.valid_request_line(req) { return 30; }
    if !Str.eq(Http.parse_method(req), "POST") { return 31; }
    let target = Http.parse_target(req);
    if !Str.eq(target, "/users/42?flag&key=abc=1&k=last") { return 32; }
    if !Str.eq(Http.parse_path(req), "/users/42") { return 33; }
    if !Str.eq(Http.parse_query(req, "key"), "abc=1") { return 34; }
    if !Str.eq(Http.parse_query(target, "k"), "last") { return 35; }
    if !Str.eq(Http.parse_header(req, "x-ID"), "7") { return 36; }
    if !Str.eq(Http.parse_header(req, "Secret"), "") { return 37; }
    if !Http.match_route("/users/:id", target) { return 38; }
    if !Str.eq(Http.route_param("/users/:id", target, "id"), "42") { return 39; }
    if Http.match_route("/users/:id/edit", target) { return 40; }
    if !Str.eq(Http.route_param("/users/:id/edit", target, "id"), "") { return 41; }
    if !Str.eq(Http.parse_method(""), "") { return 42; }
    if !Str.eq(Http.parse_target(""), "") { return 43; }
    if !Str.eq(Http.parse_path(""), "") { return 44; }
    if !Str.eq(Http.parse_query("", "k"), "") { return 45; }
    if !Str.eq(Http.parse_header("", "Host"), "") { return 46; }
    if !Str.eq(Http.parse_query("/?x=1&k=&", "k"), "") { return 47; }
    if !Str.eq(Http.parse_header("GET / HTTP/1.0\nLast: tail", "last"), "tail") { return 48; }
    0
}

fn bodies() -> u64 uses {} {
    if !Str.eq(Http.parse_body(""), "") { return 50; }
    if !Str.eq(Http.parse_body("\n"), "") { return 51; }
    if !Str.eq(Http.parse_body("\r\n\r"), "") { return 52; }
    if !Str.eq(Http.parse_body("GET / HTTP/1.0\r\n\r\n"), "") { return 53; }
    if !Str.eq(Http.parse_body("GET / HTTP/1.0\n\nx"), "x") { return 54; }
    let lf = "POST / HTTP/1.1\nHost: a\n\nfirst\r\n\r\nlast";
    if !Str.eq(Http.parse_body(lf), "first\r\n\r\nlast") { return 55; }
    let crlf = "POST / HTTP/1.1\r\n\r\nfirst\n\nlast\r";
    if !Str.eq(Http.parse_body(crlf), "first\n\nlast\r") { return 56; }
    let empty = Http.response("200 OK", "text/plain", "");
    if !Str.eq(empty, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n") { return 57; }
    let mut body = "0123456789abcdef";
    for _i in 0..10 { body = Str.concat(body, body); }
    let resp = Http.response("200 OK", "text/plain", body);
    if !Str.eq(Http.parse_header(resp, "Content-Length"), "16384") { return 58; }
    if !Str.eq(Http.parse_body(resp), body) { return 59; }
    let req = Str.concat("POST / HTTP/1.1\r\n\r\n", body);
    if !Http.valid_request_line(req) { return 60; }
    if !Str.eq(Http.parse_body(req), body) { return 61; }
    0
}

fn main() -> u64 uses {} {
    let lines = request_lines();
    if lines != 0 { return lines; }
    let parsed = fields();
    if parsed != 0 { return parsed; }
    let payload = bodies();
    if payload != 0 { return payload; }
    100
}
"#;

#[test]
fn interpreter() {
    let (out, _) = support::cli(SOURCE, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 100"), "{out}");
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn jit() {
    let (out, _) = support::cli(SOURCE, &["run", "--jit"], 0);
    assert!(
        out.contains("JIT") && out.trim_end().ends_with("=> 100"),
        "{out}"
    );
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(SOURCE, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 100"), "{out}");
}

#[test]
fn node_wasm() {
    let module = axiom::parser::parse_module(SOURCE).unwrap();
    let check = axiom::check::check_module(&module);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
    let script = r#"
        const env = {rpc_call: () => 0n, clock_now: () => 0n, console_i64: () => {}};
        const wasm = new WebAssembly.Module(require('node:fs').readFileSync(0));
        const {main} = new WebAssembly.Instance(wasm, {env}).exports;
        const result = require('node:vm').runInNewContext('main()', {main}, {timeout: 5000});
        require('node:assert/strict').equal(result, 100n);
    "#;
    let mut node = Command::new("node")
        .args(["-e", script])
        .stdin(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    assert!(node.wait().unwrap().success());
}
