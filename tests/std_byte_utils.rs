#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::runtime::{
    interpreter::{Elem, Value},
    Interpreter,
};
use std::io::Write;
use std::process::{Command, Stdio};

// Each nonzero result identifies the first failing vector on that backend.
// CRC-32/IEEE and SHA-256 values were calculated with Python zlib and hashlib.
const SOURCE: &str = r#"module byte_utils
fn valid(hex: str) -> bool {
    let b = Bytes.from_hex(hex);
    b.is_valid_utf8()
}
fn check_bytes(b: Bytes, crc: u64, expected: str) -> bool {
    let actual: u64 = b.crc32();
    let digest: Bytes = b.sha256();
    actual == crc && digest.len() == 32 && Str.eq(digest.to_hex(), expected)
}
fn main() -> u64 {
    // ASCII including NUL, then the endpoints of each UTF-8 scalar range.
    if !valid("") || !valid("007f") { return 1; }
    if !valid("c280") || !valid("dfbf") { return 2; }
    if !valid("e0a080") || !valid("ed9fbf") { return 3; }
    if !valid("ee8080") || !valid("efbfbf") { return 4; }
    if !valid("f0908080") || !valid("f48fbfbf") { return 5; }
    if !valid("41c2a2e282acf09f98800042") { return 6; }

    // Stray continuations, overlong encodings, surrogates and out-of-range scalars.
    if valid("80") || valid("41bf") || valid("00ff") { return 7; }
    if valid("c080") || valid("c1bf") || valid("e09fbf") || valid("f08fbfbf") { return 8; }
    if valid("eda080") || valid("edbfbf") { return 9; }
    if valid("f4908080") || valid("f5808080") { return 10; }
    if valid("c2") || valid("e282") || valid("f09f98") { return 11; }
    if valid("c241") || valid("e28241") || valid("f09f4198") { return 12; }

    if !check_bytes(Bytes.new(), 0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855") { return 13; }
    if !check_bytes(Bytes.from_str("abc"), 0x352441c2, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad") { return 14; }
    if !check_bytes(Bytes.from_str("123456789"), 0xcbf43926, "15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225") { return 15; }
    if !check_bytes(Bytes.from_hex("00ff8000"), 0xa45f73ba, "f11b18659845b5c27e6040a28586bbe79db7c24d4eda7930381151bd4602490d") { return 16; }

    // Reuse one packed buffer across the padding cutoff and the 64-byte block boundary.
    let mut b = Bytes.with_capacity(96);
    for i in 0..55 { b.push(97); }
    if !check_bytes(b, 0xaadfe34e, "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318") { return 17; }
    b.push(97);
    if !check_bytes(b, 0x79790d37, "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a") { return 18; }
    for j in 0..7 { b.push(97); }
    if !check_bytes(b, 0x6824c5de, "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34") { return 19; }
    b.push(97);
    if !check_bytes(b, 0x89b46555, "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb") { return 20; }
    b.push(97);
    if !check_bytes(b, 0xf33faf5d, "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0") { return 21; }
    0
}
"#;

#[test]
fn digest_uses_packed_storage() {
    let module = axiom::parser::parse_module(
        r#"module packed_digest
fn make() -> Bytes {
    let b = Bytes.from_str("abc");
    b.sha256()
}
"#,
    )
    .unwrap();
    let mut interp = Interpreter::new(&module, 0);
    let result = interp.call_fn("make", &mut []).unwrap();
    let Value::Struct(_, fields) = result else {
        panic!("expected Bytes, got {result:?}");
    };
    let Some(Value::VecHandle(index)) = fields.get("data") else {
        panic!("expected packed Bytes.data, got {fields:?}");
    };
    let data = &interp.world.vecs[*index];
    assert_eq!(data.elem(), Elem::U8);
    assert_eq!(
        data.iter().collect::<Vec<_>>(),
        [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ]
        .map(Value::U64)
    );
}

#[test]
fn interpreter() {
    let module = axiom::parser::parse_module(SOURCE).unwrap();
    let mut interp = Interpreter::new(&module, 0);
    // Nine digests in one invocation exceed the CLI's default 50,000 steps.
    interp.world.max_steps = 1_000_000;
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(0));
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
fn node_wasm() {
    let module = axiom::parser::parse_module(SOURCE).unwrap();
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

/// The bytes are 1, 2, .. 9, so that a wrong offset or byte order gives another value.
#[test]
fn a_read_past_the_end_gives_0_at_every_offset() {
    let mut bodies = String::new();
    let mut checks = String::new();
    for (nth, (reader, last, value)) in [
        ("read_u16_le", 7, 0x0908_u64),
        ("read_u16_be", 7, 0x0809),
        ("read_u32_le", 5, 0x0908_0706),
        ("read_u32_be", 5, 0x0607_0809),
        ("read_u64_le", 1, 0x0908_0706_0504_0302),
        ("read_u64_be", 1, 0x0203_0405_0607_0809),
    ]
    .into_iter()
    .enumerate()
    {
        bodies += &format!(
            "fn case_{nth}(b: Bytes) -> u64 {{
                 if b.{reader}({last}) != {value} {{ return 1; }}
                 for off in {last} + 1..12 {{ if b.{reader}(off) != 0 {{ return 2; }} }}
                 for back in 0..9 {{ if b.{reader}(U64.MAX - back) != 0 {{ return 3; }} }}
                 let none = Bytes.new();
                 if none.{reader}(0) != 0 || none.{reader}(U64.MAX) != 0 {{ return 4; }}
                 0
             }}\n"
        );
        checks += &format!(
            "let got_{nth} = case_{nth}(b); if got_{nth} != 0 {{ return {nth}0 + got_{nth}; }}\n"
        );
    }
    engines::agree(
        &format!(
            "module offsets\n{bodies}
             fn main() -> u64 {{ let b = Bytes.from_hex(\"010203040506070809\"); {checks} 42 }}"
        ),
        42,
    );
}

#[test]
fn a_payload_of_the_library_has_the_methods_of_its_type() {
    let source = "module m
        import std_codec;
        fn len(hex: str) -> u64 {
            match Bytes.try_from_hex(hex) {
                Result<Bytes, BytesError>.Ok as v => v.value.len(),
                Result<Bytes, BytesError>.Err as e => 90 + e.error.offset
            }
        }
        fn first(o: Option<Bytes>) -> u64 { match o { Option<Bytes>.Some as b => b.value.get(0), Option<Bytes>.None => 0 } }
        fn main() -> u64 {
            let rows = match Codec.csv_decode(Bytes.from_str(\"a,b\")) {
                Result<Csv, BytesError>.Ok as v => v.value.rows(),
                Result<Csv, BytesError>.Err as e => 90
            };
            len(\"abcd\") * 10000 + rows * 1000 + first(new Option<Bytes>.Some { value: Bytes.from_str(\"AB\") })
        }";
    engines::agree_in(source, &[], 21065);
}
