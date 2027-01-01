use crate::support;

use axiom::{
    codegen_llvm::emit_llvm_ir, parser::parse_module, stdlib::link_referenced_stdlib,
};

const IEEE: &str = r#"
fn fingerprint(input: Vec<u8>) -> u64 {
    let mut state: u64 = 0xFFFFFFFF;
    let mut offset: u64 = 0;
    while offset < input.len() {
        state ^= input[offset];
        let mut round: u64 = 0;
        while round < 8 {
            if (state & 1) == 1 {
                state = (state >> 1) ^ 0xEDB88320;
            } else {
                state >>= 1;
            }
            round += 1;
        }
        offset += 1;
    }
    state ^ 0xFFFFFFFF
}
"#;

fn castagnoli() -> String {
    IEEE.replace("fingerprint", "tag")
        .replace("0xEDB88320", "0x82F63B78")
}

const ENCODE: &str = r#"
fn armor(data: Vec<u8>) -> str {
    let symbols: str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let size: u64 = data.len();
    let mut text = StrBuf.with_capacity(((size + 2) / 3) * 4);
    let mut pos: u64 = 0;
    while pos + 3 <= size {
        let a: u64 = data[pos];
        let b: u64 = data[pos + 1];
        let c: u64 = data[pos + 2];
        let first: u64 = (a >> 2) & 0x3F;
        let second: u64 = ((a & 0x03) << 4) | ((b >> 4) & 0x0F);
        let third: u64 = ((b & 0x0F) << 2) | ((c >> 6) & 0x03);
        let fourth: u64 = c & 0x3F;
        text.push_byte(symbols.byte_at_or(first, 0));
        text.push_byte(symbols.byte_at_or(second, 0));
        text.push_byte(symbols.byte_at_or(third, 0));
        text.push_byte(symbols.byte_at_or(fourth, 0));
        pos += 3;
    }
    let left: u64 = size - pos;
    if left == 1 {
        let a: u64 = data[pos];
        let first: u64 = (a >> 2) & 0x3F;
        let second: u64 = (a & 0x03) << 4;
        text.push_byte(symbols.byte_at_or(first, 0));
        text.push_byte(symbols.byte_at_or(second, 0));
        text.push_str("==");
    } else {
        if left == 2 {
            let a: u64 = data[pos];
            let b: u64 = data[pos + 1];
            let first: u64 = (a >> 2) & 0x3F;
            let second: u64 = ((a & 0x03) << 4) | ((b >> 4) & 0x0F);
            let third: u64 = (b & 0x0F) << 2;
            text.push_byte(symbols.byte_at_or(first, 0));
            text.push_byte(symbols.byte_at_or(second, 0));
            text.push_byte(symbols.byte_at_or(third, 0));
            text.push_str("=");
        }
    }
    text.as_str().slice(0, text.len())
}
"#;

fn check_calls(source: &str, name: &str, expected: &[&str]) {
    let mut module = parse_module(&format!("module byte_loops\n{source}")).unwrap();
    link_referenced_stdlib(&mut module);
    let (ir, ..) = emit_llvm_ir(&module, &Default::default()).unwrap();
    let symbol = format!("@axiom_fn_{name}(");
    let body = ir
        .split("\ndefine ")
        .find(|s| s.lines().next().unwrap().contains(&symbol))
        .unwrap_or_else(|| panic!("missing definition of {name}"))
        .split_once("\n}")
        .unwrap()
        .0;
    let calls: Vec<_> = [
        "call i64 @axiom_vec_u8_crc32(",
        "call i64 @axiom_vec_u8_crc32c(",
        "call ptr @axiom_vec_u8_to_base64(",
    ]
    .into_iter()
    .filter(|call| body.contains(call))
    .collect();
    assert_eq!(calls, expected, "{source}");
}

#[test]
fn ieee_polynomial_selects_crc32() {
    check_calls(IEEE, "fingerprint", &["call i64 @axiom_vec_u8_crc32("]);
}

#[test]
fn castagnoli_polynomial_selects_crc32c() {
    check_calls(&castagnoli(), "tag", &["call i64 @axiom_vec_u8_crc32c("]);
}

#[test]
fn padded_encoding_calls_the_base64_runtime() {
    check_calls(ENCODE, "armor", &["call ptr @axiom_vec_u8_to_base64("]);
}

#[test]
fn crc_changes_and_observable_effects_keep_the_loop() {
    for source in [
        IEEE.replace("0xEDB88320", "0xEDB88321"),
        IEEE.replace("round < 8", "round < 7"),
        IEEE.replace("state ^ 0xFFFFFFFF", "state ^ 0xFFFFFFFE"),
        IEEE.replace("-> u64 {", "-> u64 uses { Console } {")
            .replace("state ^= input", "Console.print(offset); state ^= input"),
    ] {
        assert_ne!(source, IEEE);
        check_calls(&source, "fingerprint", &[]);
    }
}

#[test]
fn changed_alphabet_groups_and_tails_keep_the_loop() {
    for (from, to) in [
        ("89+/", "89-_"),
        ("c & 0x3F", "c & 0x1F"),
        ("push_str(\"==\")", "push_str(\"=\")"),
        ("(b & 0x0F) << 2;", "(b & 0x0F) << 1;"),
        ("pos += 3;", "text.push_byte(33); pos += 3;"),
        // Behind the alphabet, this gives another digit.
        ("byte_at_or(fourth, 0)", "byte_at_or(fourth, 1)"),
    ] {
        let source = ENCODE.replace(from, to);
        assert_ne!(source, ENCODE);
        check_calls(&source, "armor", &[]);
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn fast_handles_empty_input_complete_groups_and_binary_tails() {
    let main = r#"
fn matches(v: Vec<u8>, ieee: u64, cast: u64, encoded: str) -> bool {
    fingerprint(v) == ieee && tag(v) == cast && armor(v) == encoded
}

fn main() -> u64 {
    let mut v: Vec<u8> = [];
    if !matches(v, 0, 0, "") { return 1; }
    for digit in 49..58 { v.push(digit); }
    if !matches(v, 0xCBF43926, 0xE3069283, "MTIzNDU2Nzg5") { return 2; }
    v.push(251);
    if !matches(v, 0x2AABB5DD, 0xA9DF5901, "MTIzNDU2Nzg5+w==") { return 3; }
    v.push(255);
    if !matches(v, 0x074805DC, 0x0DC25C5A, "MTIzNDU2Nzg5+/8=") { return 4; }
    v.push(0);
    if !matches(v, 0x5D603977, 0x68B763E6, "MTIzNDU2Nzg5+/8A") { return 5; }
    0
}
"#;
    let source = format!("module byte_loops\n{IEEE}{}{ENCODE}{main}", castagnoli());
    let (out, err) = support::cli(&source, &["build", "--fast", "-o", "./app", "--run"], 0);
    assert!(
        out.contains("Built Direct") && out.trim_end().ends_with(" 0"),
        "{out} {err}"
    );
}
