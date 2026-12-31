use crate::support;

use std::process::Command;

// A nonzero result identifies the failing assertion on every backend.
const SOURCE: &str = r#"module codec_tests
import std_codec;

fn url_value(s: str, expected: Bytes) -> bool {
    let result = Codec.url_decode(Bytes.from_str(s));
    match result {
        Result<Bytes, BytesError>.Ok as v => v.value.eq(expected),
        Result<Bytes, BytesError>.Err(_) => false,
    }
}
fn url_error(s: str, offset: u64) -> bool {
    let result = Codec.url_decode(Bytes.from_str(s));
    match result {
        Result<Bytes, BytesError>.Ok(_) => false,
        Result<Bytes, BytesError>.Err as e => e.error.offset == offset,
    }
}
fn encoded_field(s: str, expected: str) -> bool {
    Codec.csv_encode_field(Bytes.from_str(s)).eq(Bytes.from_str(expected))
}
fn field_is(csv: Csv, row: u64, col: u64, expected: str) -> bool {
    let field = csv.field(row, col);
    match field {
        Option<Bytes>.Some as v => v.value.eq(Bytes.from_str(expected)),
        Option<Bytes>.None => false,
    }
}
fn check_rows(csv: Csv) -> u64 {
    if csv.rows() != 3 { return 21; }
    if csv.cols(0) != 2 || csv.cols(1) != 3 || csv.cols(2) != 2 { return 22; }
    if !field_is(csv, 0, 0, "a") || !field_is(csv, 0, 1, "b") { return 23; }
    if !field_is(csv, 1, 0, "x,y") || !field_is(csv, 1, 1, "a\nb") { return 24; }
    if !field_is(csv, 1, 2, "say \"hi\"") { return 25; }
    if !field_is(csv, 2, 0, "") || !field_is(csv, 2, 1, "") { return 26; }
    if !csv.field(0, 2).is_none() || !csv.field(3, 0).is_none() { return 27; }
    0
}
fn check_csv() -> u64 {
    let result = Codec.csv_decode(Bytes.from_str("a,b\r\n\"x,y\",\"a\nb\",\"say \"\"hi\"\"\"\n,"));
    match result {
        Result<Csv, BytesError>.Ok as v => check_rows(v.value),
        Result<Csv, BytesError>.Err(_) => 20,
    }
}
fn csv_rows(s: str, expected: u64) -> bool {
    let result = Codec.csv_decode(Bytes.from_str(s));
    match result {
        Result<Csv, BytesError>.Ok as v => v.value.rows() == expected,
        Result<Csv, BytesError>.Err(_) => false,
    }
}
fn bad_csv(s: str) -> bool {
    let result: Result<Csv, BytesError> = Codec.csv_decode(Bytes.from_str(s));
    result.is_err()
}
fn varint(n: u64, hex: str) -> bool {
    let bytes = Bytes.from_hex(hex);
    if !Codec.varint_encode(n).eq(bytes) { return false; }
    let result = Codec.varint_decode(bytes);
    match result {
        Result<u64, BytesError>.Ok as v => v.value == n,
        Result<u64, BytesError>.Err(_) => false,
    }
}
fn bad_varint(hex: str) -> bool {
    let result: Result<u64, BytesError> = Codec.varint_decode(Bytes.from_hex(hex));
    result.is_err()
}
fn zigzag(n: i64, bits: u64) -> bool {
    Codec.zigzag_encode(n) == bits && Codec.zigzag_decode(bits) == n
}
fn main() -> u64 {
    let text = Bytes.from_str("AZaz09-._~ /+%?#");
    if !Codec.url_encode(text).eq(Bytes.from_str("AZaz09-._~%20%2F%2B%25%3F%23")) { return 1; }
    let binary = Bytes.from_hex("00afff");
    if !Codec.url_encode(binary).eq(Bytes.from_str("%00%AF%FF")) { return 2; }
    if !url_value("%00%af%Ff", binary) || !url_value("a+b%20c", Bytes.from_str("a+b c")) { return 3; }
    if !url_error("a%G1", 2) || !url_error("%41%0Z", 5) { return 4; }
    if !url_error("ab%", 3) || !url_error("a%F", 3) { return 5; }

    if !encoded_field("", "") || !encoded_field("a b", "a b") { return 10; }
    if !encoded_field("a,b", "\"a,b\"") || !encoded_field("a\"b", "\"a\"\"b\"") { return 11; }
    if !encoded_field("a\nb", "\"a\nb\"") || !encoded_field("\r", "\"\r\"") { return 12; }
    if !csv_rows("", 0) || !csv_rows("a\nb\r\n", 2) { return 13; }
    if !bad_csv("a\rb") || !bad_csv("a\r") { return 14; }
    if !bad_csv("a\"b") || !bad_csv("\"a\"b") || !bad_csv("\"open") { return 15; }
    let failure = check_csv();
    if failure != 0 { return failure; }

    if !varint(0, "00") || !varint(127, "7f") || !varint(128, "8001") { return 30; }
    if !varint(300, "ac02") || !varint(624485, "e58e26") { return 31; }
    if !varint(9223372036854775808, "80808080808080808001") { return 32; }
    if !varint(18446744073709551615, "ffffffffffffffffff01") { return 33; }
    if !bad_varint("") || !bad_varint("80") || !bad_varint("ac") { return 34; }
    if !bad_varint("8000") || !bad_varint("8100") || !bad_varint("808000") { return 35; }
    if !bad_varint("0001") || !bad_varint("ac0200") { return 36; }
    if !bad_varint("ffffffffffffffffff02") || !bad_varint("8080808080808080808001") { return 37; }

    if !zigzag(0, 0) || !zigzag(-1, 1) || !zigzag(1, 2) || !zigzag(-2, 3) { return 40; }
    if !zigzag(9223372036854775807, 18446744073709551614) { return 41; }
    if !zigzag(-9223372036854775808, 18446744073709551615) { return 42; }
    0
}
"#;

#[test]
fn interpreter() {
    let (out, _) = support::cli(SOURCE, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 0"), "{out}");
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit() {
    let (out, _) = support::cli(SOURCE, &["run", "--jit"], 0);
    assert!(
        out.contains("JIT") && out.trim_end().ends_with("=> 0"),
        "{out}"
    );
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(SOURCE, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 0"), "{out}");
}

#[test]
fn wasm() {
    let target = std::env::temp_dir().join(format!("axiom-codec-{}.wasm", std::process::id()));
    support::cli(
        SOURCE,
        &["build", "--target", "wasm", "-o", target.to_str().unwrap()],
        0,
    );
    let script = r#"
        const bytes = require('node:fs').readFileSync(process.argv[1]);
        const env = { rpc_call() { throw new Error("unexpected RPC"); },
                      clock_now: () => 0n };
        const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
        const result = require('node:vm').runInNewContext(
            'instance.exports.main()', { instance }, { timeout: 5000 }
        );
        require('node:assert/strict').equal(result, 0n);
    "#;
    let result = Command::new("node")
        .args(["-e", script])
        .arg(&target)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{output:?}");
}
