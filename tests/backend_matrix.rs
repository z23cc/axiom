//! Each row runs one Axiom program with an independent integer oracle.
//! Keep one test per backend so a failure doesn't hide the other results.

mod support;

use std::io::Write;
use std::process::{Command, Stdio};

fn wasm_result(bytes: &[u8]) -> i64 {
    const RUN: &str = r#"
        const bytes = require('node:fs').readFileSync(0);
        const env = {
            rpc_call() { throw new Error("unexpected RPC"); },
            clock_now: () => 0n, console_i64: () => {}
        };
        const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
        const result = require('node:vm').runInNewContext(
            'instance.exports.main()', { instance }, { timeout: 5000 }
        );
        process.stdout.write(result.toString());
    "#;
    let mut node = Command::new("node")
        .args(["-e", RUN])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(bytes).unwrap();
    let output = node.wait_with_output().unwrap();
    assert!(output.status.success(), "Node/V8: {output:?}");
    std::str::from_utf8(&output.stdout)
        .unwrap()
        .parse()
        .unwrap()
}

macro_rules! case {
    ($name:ident, $expected:expr, $source:literal) => {
        mod $name {
            const SOURCE: &str = $source;

            #[test]
            fn interpreter() {
                let (out, _) = super::support::cli(SOURCE, &["run"], 0);
                assert!(
                    out.trim_end().ends_with(&format!("=> {}", $expected)),
                    "{out}"
                );
            }

            #[test]
            #[cfg(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "linux", target_arch = "x86_64")
            ))]
            fn jit() {
                let (out, _) = super::support::cli(SOURCE, &["run", "--jit"], 0);
                assert!(
                    out.contains("JIT") && out.trim_end().ends_with(&format!("=> {}", $expected)),
                    "{out}"
                );
            }

            #[test]
            fn llvm() {
                let args = ["build", "--target", "native", "-o", "./program", "--run"];
                let (out, _) = super::support::cli(SOURCE, &args, 0);
                assert!(
                    out.trim_end()
                        .ends_with(&format!("[Axiom Native] {}", $expected)),
                    "{out}"
                );
            }

            #[test]
            fn wasm() {
                let module = axiom::parser::parse_module(SOURCE).unwrap();
                let wasm =
                    axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
                // V8 exposes both u64 and i64 as signed 64-bit BigInts.
                assert_eq!(super::wasm_result(&wasm.bytes), $expected as i64);
            }
        }
    };
}

#[test]
fn wasm_short_circuit_skips_rpc_calls_in_ast_lowering() {
    use axiom::codegen_wasm::{emit_wasm_module, RpcSiteBinding};
    let module = axiom::parser::parse_module(
        "module rpc
         @client fn main() -> u64 {
             let a = false && (@server { 1 } == 1);
             let b = true || (@server { 2 } == 2);
             if !a && b { 42 } else { 0 }
         }",
    )
    .unwrap();
    let bindings = (0..2)
        .map(|index| {
            (
                ("main".to_string(), index),
                RpcSiteBinding {
                    rpc_id: index as i32,
                    captured_vars: Vec::new(),
                },
            )
        })
        .collect();
    let wasm = emit_wasm_module(&module, &bindings).unwrap();
    assert_eq!(wasm.rpc_imports_used, 2);
    assert_eq!(wasm_result(&wasm.bytes), 42);
}

case!(
    signed_div_rem_shift,
    -436_i64,
    r#"module signed
fn encode(n: i64) -> i64 {
    (n / 5) * 100 + (n % 5) * 10 + (n >> 2)
}
fn main() -> i64 { encode(-23) }
"#
);

case!(
    wrap_high_bit,
    u64::MAX - 2,
    r#"module wrapping
fn wrap(n: u64) -> u64 { ((n +% 4) *% 7) -% 24 }
fn main() -> u64 { wrap(u64.MAX) }
"#
);

case!(
    short_circuit,
    11_u64,
    r#"module guards
fn accepts(n: u64) -> bool { n == 0 || 120 / n >= 10 }
fn rejects(n: u64) -> bool { n != 0 && 120 / n < 10 }
fn divides(n: u64) -> bool { n != 0 && 120 % n == 0 }
fn main() -> u64 {
    let a = if accepts(0) && !rejects(0) && !divides(0) { 10 } else { 0 };
    let b = if accepts(12) && rejects(13) && divides(12) { 1 } else { 0 };
    a + b
}
"#
);

case!(
    branch_loop,
    50_u64,
    r#"module branches
fn score(n: u64) -> u64 {
    let mut acc: u64 = 3;
    for i in 0..n {
        if i % 2 == 0 { acc += i * 2; } else { acc += 1; }
    }
    acc
}
fn main() -> u64 { score(0) + score(9) }
"#
);

case!(
    capturing_vec_chain,
    21_u64,
    r#"module captures
fn main() -> u64 {
    let mut v = Vec.new();
    for i in 1..4 { v.push(i); }
    let scale: u64 = 3;
    let bias: u64 = 2;
    let transform = |x| x * scale + bias;
    let mapped = v.map(transform);
    let selected = mapped.filter(|x| x >= 8);
    selected.fold(bias, |acc, x| acc + x)
}
"#
);

case!(
    signed_and_empty_ranges,
    5_u64,
    r#"module ranges
fn count(lo: i64, hi: u64) -> u64 {
    let mut result: u64 = 0;
    for i in lo..hi { result += 1; }
    result
}
fn main() -> u64 { count(-3, 2) + count(4, 2) }
"#
);

case!(
    tuple_and_string_match,
    73_u64,
    r#"module patterns
fn score(cmd: str, n: u64) -> u64 {
    let op = match cmd {
        "read" => 0,
        "write" => 1,
        _ => 2,
    };
    let pair = (op, n);
    match pair {
        (0, y) => y,
        (x, 0) => x * 10,
        (x, y) => x * y,
    }
}
fn main() -> u64 {
    score("read", 3) + score("write", 0) + score("unknown", 30)
}
"#
);

case!(
    counted_vector_fills,
    406,
    r#"module fill
fn main() -> u64 {
    let mut a = Vec.new();
    for j in 0..65 { a.push(j * 2); }
    let mut b = Vec.new();
    let mut i: u64 = 0;
    while i < 70 {
        b.push(i + 2);
        i += 1;
    }
    a.push(72);
    a.get(64) + a.get(65) + a.len() + b.get(68) + b.len()
}
"#
);
