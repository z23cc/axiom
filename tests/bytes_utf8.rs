use crate::support;

use std::process::Command;

// Each backend returns the number of the first failing case.
const SOURCE: &str = r#"module bytes_utf8
import std_bytes;
import std_codec;

fn decode(s: str) -> Result<str, BytesError> {
    let b = Bytes.from_str(s);
    b.into_utf8()
}

fn text_is(r: Result<str, BytesError>, expected: str) -> bool {
    match r {
        Result<str, BytesError>.Ok as v => Str.eq(v.value, expected) && Str.len(v.value) == Str.len(expected),
        Result<str, BytesError>.Err(_) => false,
    }
}

fn max_scalar() -> bool {
    let b = Bytes.from_hex("f48fbfbf");
    let r = b.into_utf8();
    match r {
        Result<str, BytesError>.Ok as v => Bytes.from_str(v.value).eq(Bytes.from_hex("f48fbfbf")),
        Result<str, BytesError>.Err(_) => false,
    }
}

fn url_text() -> bool {
    let decoded = Codec.url_decode(Bytes.from_str("%E4%BD%A0%E5%A5%BD"));
    let b: Bytes = match decoded {
        Result<Bytes, BytesError>.Ok as v => v.value,
        Result<Bytes, BytesError>.Err(_) => Bytes.new(),
    };
    let r = b.to_utf8();
    text_is(r, "你好")
}

fn borrowed_snapshot() -> bool {
    let mut b = Bytes.from_str("cat");
    let saved = b.to_utf8();
    b.set(0, 98);
    b.push(115);
    let current = b.into_utf8();
    text_is(saved, "cat") && text_is(current, "bats")
}

fn has_offset(r: Result<str, BytesError>, offset: u64) -> bool {
    match r {
        Result<str, BytesError>.Ok(_) => false,
        Result<str, BytesError>.Err as e => e.error.offset == offset,
    }
}

fn error_at(hex: str, offset: u64) -> bool {
    let b = Bytes.from_hex(hex);
    let copy = b.to_utf8();
    if !has_offset(copy, offset) { return false; }
    if !b.eq(Bytes.from_hex(hex)) { return false; }
    let owned = b.into_utf8();
    has_offset(owned, offset)
}

fn main() -> u64 {
    if !text_is(decode(""), "") { return 1; }
    let saved = decode("first!");
    if !text_is(decode("second"), "second") { return 2; }
    if !text_is(decode("Aé中🙂"), "Aé中🙂") { return 3; }
    if !max_scalar() { return 4; }
    if !url_text() { return 5; }
    if !text_is(saved, "first!") { return 6; }
    if !borrowed_snapshot() { return 7; }

    // Report the first invalid sequence's lead byte, even after multibyte text.
    if !error_at("c080", 0) { return 10; }
    if !error_at("41e08080", 1) { return 11; }
    if !error_at("c3a9eda080", 2) { return 12; }
    if !error_at("e4b8adf09f98", 3) { return 13; }
    if !error_at("41e28241ff", 1) { return 14; }
    if !error_at("41f4908080", 1) { return 15; }
    // The C string ABI cannot represent an embedded NUL.
    if !error_at("c3a90042", 2) { return 16; }
    0
}
"#;

const GROWTH: &str = r#"pure module grown_bytes
fn grown(n: u64, byte: u64) -> str {
    let mut b = Bytes.new();
    let mut i: u64 = 0;
    while i < n {
        b.push(byte);
        i = i + 1;
    }
    let r = b.into_utf8();
    match r {
        Result<str, BytesError>.Ok as v => v.value,
        Result<str, BytesError>.Err(_) => "failed",
    }
}
fn filled(s: str, n: u64, byte: u64) -> bool {
    if Str.len(s) != n { return false; }
    for i in 0..n {
        if Str.byte_at(s, i) != byte { return false; }
    }
    true
}
fn main() -> u64 {
    let empty = grown(0, 65);
    let a = grown(16, 65);
    let b = grown(32, 66);
    let c = grown(64, 67);
    let d = grown(128, 68);
    if !filled(grown(256, 69), 256, 69) { return 1; }
    if !Str.eq(empty, "") { return 2; }
    if !filled(a, 16, 65) { return 3; }
    if !filled(b, 32, 66) { return 4; }
    if !filled(c, 64, 67) { return 5; }
    if !filled(d, 128, 68) { return 6; }
    0
}
"#;

#[test]
fn input_is_consumed() {
    let source = r#"module moved_bytes
import std_bytes;
fn main() -> u64 {
    let b = Bytes.from_str("abc");
    let r = b.into_utf8();
    b.len()
}
"#;
    let (out, _) = support::cli(source, &["check"], 2);
    assert!(out.contains("[AFFINE_USE_AFTER_MOVE]"), "{out}");
}

#[test]
fn user_modules_cannot_access_raw_utf8_methods() {
    for module in ["demo", "std_bytes"] {
        for (init, receiver) in [
            ("Vec<u8>.new()", "v"),
            ("new Local { data: Vec<u8>.new() }", "v.data"),
        ] {
            for method in ["__freeze_utf8", "__copy_utf8"] {
                let source = format!(
                    "pure module {module}
                     struct Local {{ data: Vec<u8> }}
                     fn main() -> u64 {{
                         let v = {init};
                         let s = {receiver}.{method}();
                         0
                     }}"
                );
                let (out, _) = support::cli(&source, &["check"], 2);
                assert!(out.contains(method), "{source}\n{out}");
            }
        }
    }
}

fn check_programs(args: &[&str], suffix: &str) {
    for source in [SOURCE, GROWTH] {
        let (out, _) = support::cli(source, args, 0);
        if args.contains(&"--jit") {
            assert!(out.contains("JIT"), "{source}\n{out}");
        }
        assert!(out.trim_end().ends_with(suffix), "{source}\n{out}");
    }
}

#[test]
fn interpreter() {
    check_programs(&["run"], "=> 0");
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit() {
    check_programs(&["run", "--jit"], "=> 0");
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    check_programs(&args, "[Axiom Native] 0");
}

#[test]
fn node_wasm() {
    for source in [SOURCE, GROWTH] {
        check_wasm("main", source, "assert.equal(instance().main(), 0n);");
    }
}

#[test]
fn a_text_at_the_end_of_the_wasm_memory_can_be_copied() {
    let source = r#"module edge
import std_bytes;
fn frozen(n: u64) -> str {
    let mut b = Bytes.with_capacity(n);
    for i in 0..n { b.push(97 + i % 26); }
    match b.into_utf8() {
        Result<str, BytesError>.Ok as v => v.value,
        Result<str, BytesError>.Err(_) => "failed",
    }
}
fn keyed(n: u64, pad: u64) -> u64 {
    let mut m: Map<str, u64> = StrMap.new();
    m.set("a", 1);
    let p: Vec<u64> = Vec.with_capacity(pad);
    let t = frozen(n);
    m.remove("a");
    m.set(t, 7);
    m.get(t) + p.len()
}
fn main() -> u64 { keyed(7, 14096) }
"#;
    let (out, _) = support::cli(source, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 7"), "{out}");
    // Over all these sizes the end of the text passes every place in a page of 64 KiB.
    check_wasm(
        "edge",
        source,
        "for (let pad = 8192n; pad <= 16384n; pad += 2n)
             assert.equal(instance().keyed(7n, pad), 7n, `pad ${pad}`);",
    );
}

fn check_wasm(name: &str, source: &str, checks: &str) {
    let file = format!("axiom-bytes-utf8-{name}-{}.wasm", std::process::id());
    let target = std::env::temp_dir().join(file);
    support::cli(
        source,
        &["build", "--target", "wasm", "-o", target.to_str().unwrap()],
        0,
    );
    let script = r#"
        const assert = require('node:assert/strict');
        const env = { rpc_call() { throw new Error("unexpected RPC"); },
                      clock_now: () => 0n };
        const wasm = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
        const instance = () => new WebAssembly.Instance(wasm, { env }).exports;
        require('node:vm').runInNewContext(
            process.argv[2], { assert, instance }, { timeout: 5000 }
        );
    "#;
    let result = Command::new("node")
        .args(["-e", script])
        .arg(&target)
        .arg(checks)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{source}\n{output:?}");
}
