#[path = "support/engines.rs"]
mod engines;
mod support;

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn math_requires_an_explicit_import() {
    let source = "module demo\nfn main() -> Option<i64> { gcd(12, 8) }";
    engines::refused(source, "UNKNOWN_FUNCTION");
}

// Each nonzero return identifies the failing case on every engine.
const PROGRAM: &str = r#"module math_cases
import std_math;

fn has_value(result: Option<i64>, expected: i64) -> bool {
    match result {
        Option<i64>.Some(s) => s.value == expected,
        Option<i64>.None => false,
    }
}

fn main() -> u64 {
    let lo: i64 = -9223372036854775808;
    let hi: i64 = 9223372036854775807;
    if min(hi, lo) != lo || min(-7, 4) != -7 { return 1; }
    if max(hi, lo) != hi || max(-7, 4) != 4 { return 2; }
    if !has_value(clamp(lo, -5, 7), -5) { return 3; }
    if !has_value(clamp(hi, -5, 7), 7) { return 4; }
    if !has_value(clamp(-3, lo, hi), -3) { return 5; }
    if !has_value(clamp(0, -1, -1), -1) { return 6; }
    if !clamp(0, 1, -1).is_none() { return 7; }
    if !has_value(abs(-17), 17) || !has_value(abs(hi), hi) { return 8; }
    if !abs(lo).is_none() { return 9; }

    if !has_value(gcd(0, 0), 0) { return 10; }
    if !has_value(gcd(-54, 24), 6) || !has_value(gcd(0, -7), 7) { return 11; }
    if !has_value(gcd(lo, -6), 2) || !has_value(gcd(hi, lo), 1) { return 12; }
    if !gcd(lo, 0).is_none() || !gcd(0, lo).is_none() || !gcd(lo, lo).is_none() { return 13; }
    if !isqrt(-1).is_none() || !isqrt(lo).is_none() { return 14; }
    if !has_value(isqrt(0), 0) || !has_value(isqrt(1), 1) { return 15; }
    if !has_value(isqrt(15), 3) || !has_value(isqrt(16), 4) { return 16; }
    if !has_value(isqrt(9223372030926249000), 3037000498) { return 17; }
    if !has_value(isqrt(9223372030926249001), 3037000499) { return 18; }
    if !has_value(isqrt(hi), 3037000499) { return 19; }

    if !has_value(pow_mod(2, 10, 1000), 24) { return 20; }
    if !has_value(pow_mod(-2, 3, 5), 2) { return 21; }
    if !has_value(pow_mod(0, 0, 7), 1) || !has_value(pow_mod(5, 0, 1), 0) { return 22; }
    if !has_value(pow_mod(hi - 2, 2, hi), 4) { return 23; }
    if !has_value(pow_mod(lo, hi, hi), hi - 1) { return 24; }
    if !pow_mod(2, -1, 5).is_none() { return 25; }
    if !pow_mod(2, 0, 0).is_none() || !pow_mod(2, 3, -1).is_none() { return 26; }

    if !has_value(checked_add(lo, hi), -1) { return 30; }
    if !checked_add(hi, 1).is_none() || !checked_add(lo, -1).is_none() { return 31; }
    if !has_value(checked_sub(-1, lo), hi) { return 32; }
    if !checked_sub(lo, 1).is_none() || !checked_sub(hi, -1).is_none() { return 33; }
    if !has_value(checked_mul(lo, 1), lo) || !has_value(checked_mul(0, lo), 0) { return 34; }
    if !checked_mul(lo, -1).is_none() || !checked_mul(-1, lo).is_none() { return 35; }
    if !checked_mul(hi, 2).is_none() || !checked_mul(lo, 2).is_none() { return 36; }
    if !has_value(checked_mul(-3037000499, -3037000499), 9223372030926249001) { return 37; }
    if !checked_mul(-3037000500, -3037000500).is_none() { return 38; }

    if saturating_add(hi, 1) != hi || saturating_add(lo, -1) != lo { return 40; }
    if saturating_sub(lo, 1) != lo || saturating_sub(hi, -1) != hi { return 41; }
    if saturating_mul(lo, -1) != hi || saturating_mul(hi, -2) != lo { return 42; }
    if saturating_mul(hi, 2) != hi || saturating_mul(lo, 2) != lo { return 43; }
    if saturating_add(lo, hi) != -1 || saturating_sub(-7, -2) != -5 { return 44; }
    if saturating_mul(-6, 7) != -42 || saturating_mul(lo, 0) != 0 { return 45; }
    0
}
"#;

#[test]
fn interpreter_and_supported_jit() {
    support::cli(PROGRAM, &["check"], 0);
    engines::runs(PROGRAM, engines::ENGINES, "0");
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(PROGRAM, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 0"), "{out}");
}

#[test]
fn wasm_in_node() {
    let dir = std::env::temp_dir().join(format!("axiom-std-math-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("main.ax");
    fs::write(&path, PROGRAM).unwrap();
    let workspace = axiom::workspace::load_workspace(&path);
    fs::remove_dir_all(dir).unwrap();
    let wasm =
        axiom::codegen_wasm::emit_wasm_module(&workspace.unwrap().merged, &Default::default())
            .unwrap();
    let script = r#"
        const bytes = require('node:fs').readFileSync(0);
        const env = { rpc_call() { throw Error("unexpected RPC"); }, clock_now: () => 0n, console_i64() {} };
        const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
        const result = require('node:vm').runInNewContext('instance.exports.main()', { instance }, { timeout: 5000 });
        require('node:assert/strict').equal(result, 0n);
    "#;
    let mut node = Command::new("node")
        .args(["-e", script])
        .stdin(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    assert!(node.wait().unwrap().success());
}
