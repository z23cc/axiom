use crate::support;

use std::io::Write;
use std::process::{Command, Stdio};

// One byte per input pair, with one bit per comparison, from == to >=.
const SOURCE: &str = r#"module float_comparisons
fn compare(a: f64, b: f64) -> u64 {
    let mut bits: u64 = 0;
    if a == b { bits = bits | 1; }
    if a != b { bits = bits | 2; }
    if a < b  { bits = bits | 4; }
    if a <= b { bits = bits | 8; }
    if a > b  { bits = bits | 16; }
    if a >= b { bits = bits | 32; }
    bits
}

fn cases(z: f64, tiny: f64) -> u64 {
    let inf = 1.0 / z;
    let nan = z / z;
    compare(z, tiny)
        | (compare(tiny, z) << 8)
        | (compare(z, -z) << 16)
        | (compare(inf, inf) << 24)
        | (compare(-inf, -inf) << 32)
        | (compare(nan, z) << 40)
        | (compare(z, nan) << 48)
        | (compare(nan, nan) << 56)
}

fn main() -> u64 { cases(0.0, 0.0000000000005) }
"#;

fn check(value: &str) {
    let less = 2 | 4 | 8;
    let greater = 2 | 16 | 32;
    let equal = 1 | 8 | 32;
    let unordered = 2;
    assert_eq!(
        value.trim().parse::<u64>().unwrap().to_le_bytes(),
        [
            less, greater, equal, equal, equal, unordered, unordered, unordered
        ]
    );
}

#[test]
fn interpreter() {
    let (out, _) = support::cli(SOURCE, &["run"], 0);
    check(out.rsplit_once("=> ").unwrap().1);
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit() {
    let (out, _) = support::cli(SOURCE, &["run", "--jit"], 0);
    assert!(out.contains("JIT"), "{out}");
    check(out.rsplit_once("=> ").unwrap().1);
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(SOURCE, &args, 0);
    check(out.rsplit_once("[Axiom Native] ").unwrap().1);
}

#[test]
fn wasm() {
    let module = axiom::parser::parse_module(SOURCE).unwrap();
    let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
    let script = r#"
        const env = {rpc_call() { throw Error("unexpected RPC"); }, clock_now: () => 0n};
        const module = new WebAssembly.Module(require("node:fs").readFileSync(0));
        console.log(new WebAssembly.Instance(module, {env}).exports.main().toString());
    "#;
    let mut node = Command::new("node")
        .args(["-e", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success());
    check(std::str::from_utf8(&out.stdout).unwrap());
}

#[test]
fn wasm_u64_to_f64_converts_unsigned_and_i64_signed() {
    let source = r#"module u64_to_f64
fn from_u64(n: u64) -> f64 { n * 1.0 }
fn from_i64(n: i64) -> f64 { n * 1.0 }
fn big_u64() -> f64 { from_u64(9223372036854775809) }
fn neg_i64() -> f64 { from_i64(-3) }
fn add_high(n: u64) -> u64 { if n + 0.0 > 1.0 { 1 } else { 2 } }
fn mean(v: Vec<u64>) -> f64 {
    let mut s = 0.0;
    for i in 0..v.len() { s += v[i] * 0.5; }
    s
}
fn mean_positive() -> u64 {
    let mut v = Vec.new();
    v.push(18000000000000000000);
    v.push(18000000000000000000);
    if mean(v) > 0.0 { 1 } else { 2 }
}
"#;
    let module = axiom::parser::parse_module(source).unwrap();
    let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
    let script = r#"
        const assert = require('node:assert/strict');
        const env = { rpc_call() { throw Error("unexpected RPC"); }, clock_now: () => 0n };
        const e = new WebAssembly.Instance(
            new WebAssembly.Module(require('node:fs').readFileSync(0)),
            { env }
        ).exports;
        const big = e.big_u64();
        assert.ok(big > 0, `expected positive, got ${big}`);
        assert.equal(big, 9223372036854775808);
        assert.equal(e.neg_i64(), -3);
        assert.equal(e.add_high(18446744073709551615n), 1n);
        assert.equal(e.mean_positive(), 1n);
    "#;
    let mut node = Command::new("node")
        .args(["-e", script])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
}
