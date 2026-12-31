use crate::support;

use axiom::{
    parser::parse_module,
    runtime::{Interpreter, interpreter::Value},
};
use std::io::Write;
use std::process::{Command, Stdio};

// All engines return the first failing case. The patterned inputs' independent
// answers come from zlib.crc32 and hashlib.sha256 on bytes(33+i%94 for i in range(n)).
const CASES: &str = r#"module bytes_hw_accel
fn check(b: Bytes, crc: u64, sha: str) -> bool {
    let digest = b.sha256();
    let expected = Bytes.from_hex(sha);
    digest.eq(expected) && b.crc32() == crc && b.is_valid_utf8()
}

fn pattern(n: u64, crc: u64, sha: str) -> bool {
    let mut b = Bytes.with_capacity(n);
    for i in 0..n { b.push(33 + i % 94); }
    check(b, crc, sha)
}

fn binary_pattern(n: u64) -> Bytes {
    let mut b = Bytes.with_capacity(n);
    for i in 0..n { b.push((251 + i * 37) % 256); }
    b
}

fn check_base64(n: u64, expected: str) -> bool {
    let b = binary_pattern(n);
    let encoded = b.to_base64();
    let decoded = Bytes.from_base64(expected);
    Str.eq(encoded, expected) && decoded.eq(b)
}

// is_valid_utf8 permits NUL. String conversion must reject it, reporting
// the lead byte of the first offending sequence, even across a scan boundary.
fn rejected(prefix: u64, tail: str, valid: bool) -> bool {
    let suffix = Bytes.from_hex(tail);
    let mut b = Bytes.with_capacity(prefix + suffix.len());
    for i in 0..prefix { b.push(65); }
    for j in 0..suffix.len() { b.push(suffix.get(j)); }
    if b.is_valid_utf8() != valid { return false; }
    let decoded = b.into_utf8();
    match decoded {
        Result<str, BytesError>.Ok(_) => false,
        Result<str, BytesError>.Err as e => e.error.offset == prefix,
    }
}

fn cases() -> u64 {
    // NIST SHA-256 examples and the CRC-32/IEEE check string.
    if !check(Bytes.from_str("abc"), 0x352441c2, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad") { return 1; }
    if !check(Bytes.from_str("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), 0x171a3f5f, "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1") { return 2; }
    if !check(Bytes.from_str("123456789"), 0xcbf43926, "15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225") { return 3; }

    // CRC-32C (Castagnoli) check string and 32-byte iSCSI vectors.
    if Bytes.new().crc32c() != 0 { return 4; }
    if Bytes.from_str("123456789").crc32c() != 0xe3069283 { return 5; }
    if Bytes.from_hex("0000000000000000000000000000000000000000000000000000000000000000").crc32c() != 0x8a9136aa { return 6; }
    if Bytes.from_hex("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff").crc32c() != 0x62a8ab43 { return 7; }
    if Bytes.from_hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f").crc32c() != 0x46dd794e { return 8; }
    if Bytes.from_hex("1f1e1d1c1b1a191817161514131211100f0e0d0c0b0a09080706050403020100").crc32c() != 0x113fdb5c { return 9; }

    if !pattern(0, 0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855") { return 10; }
    if !pattern(1, 0x9e6bffd3, "bb7208bc9b5d7c04f1236a82a0093a5e33f40423d5ba8d4266f7092c3ba43b62") { return 11; }
    if !pattern(15, 0x964bee99, "0313587f81061d4843804f9bd0b011756b1eebdcb729c33522f3e568993253f7") { return 12; }
    if !pattern(16, 0x7d9ebf2f, "cdcb8fc0aeb65d7318d90a63c59849fbdc2291ec9f496c2132f1a2a68fea92e8") { return 13; }
    if !pattern(31, 0xbc17222c, "89086f89274bd5ece11e90758597f892bcf71209df9992347bbee916bef0d55f") { return 14; }
    if !pattern(55, 0x56a75d82, "c51a9ae2cfb2c450550c6690ec6fcf1c1e043cb8c9498d78cefe3e149a8a9c83") { return 15; }
    if !pattern(56, 0xb452731a, "bc971d8627d350d4206bffc3688ca6652d869730a0029d23e45822924a4b17d1") { return 16; }
    if !pattern(63, 0x6d7f6e9e, "77050fadb5c3d4dd7f87213e81b0f0f83a056ee61a036310df38f0c43c227c0c") { return 17; }
    if !pattern(64, 0x886a4ff8, "a5fa26cbbe3fd95337ae19f425f9bab0793ff76c02f1c6e729e52fd59ebae155") { return 18; }
    if !pattern(65, 0x5b59ae22, "7acbbe6352caa6aa2434ed891d43b8f04bec5a5d36552c8c853534afd84f2dec") { return 19; }
    if !pattern(4096, 0x7960342c, "3241df455c43fbd241f64b5b7a70391a2821a274a16146c6549283310d975390") { return 20; }
    if !pattern(65536, 0xb52ac0a0, "9d9a8e0c9c8435b48003c802cb8a3e800f2be055299d392b031314f669ecbd41") { return 21; }

    let text = "123456789abcdefé中🙂";
    let b = Bytes.from_str(text);
    if !b.is_valid_utf8() { return 30; }
    let decoded = b.to_utf8();
    let same = match decoded {
        Result<str, BytesError>.Ok as v => Str.eq(v.value, text),
        Result<str, BytesError>.Err(_) => false,
    };
    if !same { return 31; }
    if !rejected(15, "c080", false) { return 32; }
    if !rejected(16, "e09fbf", false) { return 33; }
    if !rejected(31, "f08fbfbf", false) { return 34; }
    if !rejected(15, "eda080", false) { return 35; }
    if !rejected(16, "edbfbf", false) { return 36; }
    if !rejected(31, "f4908080", false) { return 37; }
    if !rejected(15, "c2", false) { return 38; }
    if !rejected(30, "e282", false) { return 39; }
    if !rejected(61, "f09f98", false) { return 40; }
    if !rejected(15, "0042", true) { return 41; }
    if !rejected(31, "00", true) { return 42; }

    // Python base64.b64encode vectors around the 48-byte block and its tails.
    if !check_base64(0, "") { return 50; }
    if !check_base64(1, "+w==") { return 51; }
    if !check_base64(2, "+yA=") { return 52; }
    if !check_base64(3, "+yBF") { return 53; }
    if !check_base64(47, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKE=") { return 54; }
    if !check_base64(48, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG") { return 55; }
    if !check_base64(49, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG6w==") { return 56; }
    if !check_base64(50, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG6xA=") { return 57; }
    if !check_base64(51, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG6xA1") { return 58; }
    if !check_base64(96, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG6xA1Wn+kye4TOF2Cp8zxFjtgharP9Bk+Y4it0vccQWaLsNX6H0RpjrPY/SJHbJG2") { return 59; }
    if !check_base64(97, "+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG6xA1Wn+kye4TOF2Cp8zxFjtgharP9Bk+Y4it0vccQWaLsNX6H0RpjrPY/SJHbJG22w==") { return 60; }

    // Skip noise even within a block, accept missing padding and stop at the first '='.
    let noisy = Bytes.from_base64("+yBFao+02f4jSG2St9wBJktwlbrfBCl !Oc5i94gcsUXabwOUKL1R5nsPoDTJXfKHG6xA");
    if !noisy.eq(binary_pattern(50)) { return 61; }
    let padded = Bytes.from_base64("+yBFao+02f4jSG2St9wBJktwlbrfBClOc5i94gcsUXabwOUKL1R5nsPoDTJXfKHGQUJ=QUJD");
    let mut prefix = binary_pattern(48);
    prefix.push(65);
    prefix.push(66);
    if !padded.eq(prefix) { return 62; }
    0
}
"#;

const MAIN: &str = "fn main() -> u64 { cases() }";
const NATIVE_MAIN: &str = r#"
fn main() -> u64 uses { Mem } {
    let before = Mem.live_allocs();
    let result = cases();
    if result != 0 { return result; }
    if Mem.live_allocs() != before { return 99; }
    0
}
"#;

#[test]
fn interpreter_reference() {
    let module = parse_module(&[CASES, MAIN].concat()).unwrap();
    let mut interp = Interpreter::new(&module, 0);
    // The pure stdlib processes over 1,000 SHA blocks and eight CRC steps per byte.
    interp.world.max_steps = 100_000_000;
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(0));
}

fn native(args: &[&str], engine: &str) {
    let (out, err) = support::cli(&[CASES, NATIVE_MAIN].concat(), args, 0);
    // Direct builds using the built-in linker also print "[Axiom Native]".
    assert!(
        out.contains(engine) && out.trim_end().ends_with(" 0"),
        "{args:?}: {out} {err}"
    );
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn jit_and_fast() {
    native(&["run", "--jit"], "JIT");
    native(&["build", "--fast", "-o", "./app", "--run"], "Built Direct");
}

#[test]
fn llvm_native() {
    native(
        &["build", "--target", "native", "-o", "./app", "--run"],
        "[Axiom Native]",
    );
}

#[test]
fn llvm_calls_byte_runtime() {
    let module = parse_module(&[CASES, NATIVE_MAIN].concat()).unwrap();
    let (ir, ..) = axiom::codegen_llvm::emit_llvm_ir(&module, &Default::default()).unwrap();
    for (ty, name) in [
        ("i64", "crc32"),
        ("i64", "crc32c"),
        ("ptr", "to_base64"),
        ("ptr", "from_base64"),
        ("ptr", "sha256"),
        ("i64", "utf8_prefix"),
    ] {
        let call = format!("call {ty} @axiom_vec_u8_{name}(");
        assert!(ir.contains(&call), "missing LLVM instruction: {call}");
    }
}

#[test]
fn node_wasm() {
    let module = parse_module(&[CASES, MAIN].concat()).unwrap();
    let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
    let mut node = Command::new("node")
        .args([
            "-e",
            r#"
            const bytes = require('node:fs').readFileSync(0);
            const env = {
                rpc_call() { throw new Error("unexpected RPC"); },
                clock_now: () => 0n
            };
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
            const result = require('node:vm').runInNewContext(
                'instance.exports.main()', { instance }, { timeout: 5000 }
            );
            process.stdout.write(result.toString());
        "#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let output = node.wait_with_output().unwrap();
    assert!(output.status.success(), "Node/V8: {output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "0");
}
