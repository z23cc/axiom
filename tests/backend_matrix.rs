//! Each row runs one Axiom program with an independent integer oracle.
//! Keep one test per backend so a failure doesn't hide the other results.

#[path = "support/engines.rs"]
mod engines;
mod support;

use std::io::Write;
use std::process::{Command, Stdio};

fn wasm_result(bytes: &[u8]) -> i64 {
    const RUN: &str = r#"
        const bytes = require('node:fs').readFileSync(0);
        const env = { clock_now: () => 0n };
        const unexpected = () => { throw new Error("unexpected RPC"); };
        const rpc = new Proxy({}, { get: () => unexpected });
        const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env, rpc });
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

fn wasi_stdout(bytes: &[u8]) -> String {
    const RUN: &str = r#"
        const { WASI } = require('node:wasi');
        const wasi = new WASI({ version: 'preview1' });
        const module = new WebAssembly.Module(require('node:fs').readFileSync(0));
        const instance = new WebAssembly.Instance(module, wasi.getImportObject());
        wasi.start(instance);
    "#;
    let mut node = Command::new("node")
        .args(["-e", RUN])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute WASI");
    node.stdin.take().unwrap().write_all(bytes).unwrap();
    let output = node.wait_with_output().unwrap();
    assert!(output.status.success(), "Node/WASI: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn wasm_console(bytes: &[u8]) -> (Option<String>, Vec<String>) {
    const RUN: &str = r#"
        let memory;
        const dec = new TextDecoder();
        const lines = [];
        const env = {
            rpc_call() { throw new Error("unexpected RPC"); },
            clock_now: () => 0n,
            console_str(ptr, len) {
                lines.push(dec.decode(new Uint8Array(memory.buffer, ptr >>> 0, len >>> 0)));
            }
        };
        const module = new WebAssembly.Module(require('node:fs').readFileSync(0));
        const instance = new WebAssembly.Instance(module, { env });
        memory = instance.exports.memory;
        const result = instance.exports.main();
        process.stdout.write(JSON.stringify({
            result: result === undefined ? null : result.toString(),
            lines
        }));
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
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = v["result"].as_str().map(str::to_string);
    let lines = v["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect();
    (result, lines)
}

fn interpreter_console(source: &str) -> (Vec<String>, String) {
    let (out, _) = support::cli(source, &["run"], 0);
    let mut lines: Vec<&str> = out.lines().collect();
    let summary = lines.pop().expect("interpreter summary line");
    let (_, value) = summary.rsplit_once("=> ").expect("interpreter result");
    (
        lines.into_iter().map(str::to_string).collect(),
        value.to_string(),
    )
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
    let module = axiom::parser::parse_module(
        "module rpc
         @client fn main() -> u64 uses { Net } {
             let a = false && (@server { 1 } == 1);
             let b = true || (@server { 2 } == 2);
             if !a && b { 42 } else { 0 }
         }",
    )
    .unwrap();
    let split = axiom::tier_split::split_fullstack(&module).unwrap();
    assert_eq!(split.rpc_endpoints.len(), 2);
    assert_eq!(wasm_result(&split.client_wasm), 42);
}

/// Runs `checks` on the exports `e` of the client of `source`. Each `@server` block returns 5.
fn check_client(source: &str, checks: &str) {
    let module = axiom::parser::parse_module(source).unwrap();
    let split = axiom::tier_split::split_fullstack(&module).unwrap();
    let script = format!(
        r#"
        const assert = require('node:assert/strict');
        const env = {{ clock_now: () => 0n }};
        const rpc = new Proxy({{}}, {{ get: () => () => 5n }});
        const wasm = new WebAssembly.Module(require('node:fs').readFileSync(0));
        const e = new WebAssembly.Instance(wasm, {{ env, rpc }}).exports;
        {checks}
        "#
    );
    let mut node = Command::new("node")
        .args(["-e", &script])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    let mut stdin = node.stdin.take().unwrap();
    stdin.write_all(&split.client_wasm).unwrap();
    drop(stdin);
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn wasm_parfor_and_rpc_if_produce_valid_modules() {
    use axiom::codegen_wasm::emit_wasm_module;

    let parfor = r#"module parfor
fn sum(n: u64) -> u64 {
    let mut s: u64 = 0;
    par_for i in 0..n reduce(+: s) { s += i; }
    let big = if s > 10 { true } else { false };
    if big { s } else { 0 }
}
fn main() -> u64 { sum(100) }
"#;
    let module = axiom::parser::parse_module(parfor).unwrap();
    let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
    assert_eq!(wasm_result(&wasm.bytes), 4950);

    let rpc_if = r#"module repro
@client fn enough(want: u64) -> u64 uses { Net } {
    let stock = @server { 5 };
    let ok = if want > 0 { stock >= want } else { false };
    if ok { 1 } else { 0 }
}
fn main() -> u64 { 0 }
"#;
    check_client(
        rpc_if,
        r#"
        assert.equal(e.enough(3n), 1n);
        assert.equal(e.enough(5n), 1n);
        assert.equal(e.enough(6n), 0n);
        assert.equal(e.enough(0n), 0n);
        "#,
    );

    let rpc_tail = r#"module tail
fn log(x: u64) -> u64 { x + 1 }
@client fn show(z: u64) -> u64 uses { Net } {
    let n = @server { 5 };
    if n > z { log(n) }
    n
}
fn main() -> u64 { 0 }
"#;
    check_client(
        rpc_tail,
        r#"
        assert.equal(e.show(3n), 5n);
        assert.equal(e.show(6n), 5n);
        "#,
    );
}

#[test]
fn wasi_parallel_and_parfor_print_same_as_interpreter() {
    use axiom::codegen_wasm::emit_wasi_module;

    for source in [
        "module r1\nfn main() -> u64 uses {Console, Task} { parallel { Console.print(1); Console.print(2); } 0 }",
        "module r2\nfn main() -> u64 uses {Console, Task} { let mut s: u64 = 0; par_for i in 0..100 reduce(+: s) { s += i; } Console.print(s); s }",
    ] {
        let (mut expected_lines, value) = interpreter_console(source);
        expected_lines.push(value);
        let expected = format!("{}\n", expected_lines.join("\n"));

        let module = axiom::parser::parse_module(source).unwrap();
        let wasi = emit_wasi_module(&module).unwrap();
        assert_eq!(wasi_stdout(&wasi.bytes), expected, "{source}");
    }

    // A `return` ends the turn, not the function.
    engines::agree(
        "module m
         fn turns(n: u64) -> u64 uses { Task } {
             par_for i in 0..n { if i == 3 { return; } }
             8
         }
         fn main() -> u64 uses { Task } { turns(10) }",
        8,
    );
}

#[test]
fn wasi_destructor_prints_owned_struct_field() {
    use axiom::codegen_wasm::{emit_wasi_module, emit_wasm_module};

    let one_field = r#"module dg
struct G { v: u64 }
impl Drop for G { fn drop(self) uses {Console} { Console.print(self.v); } }
fn early(n: u64) -> u64 uses {Console} { let g = new G { v: n }; g.v }
fn main() -> u64 uses {Console} { early(41) }
"#;
    let two_fields = r#"module dh
struct G { v: u64, w: u64 }
impl Drop for G { fn drop(self) uses {Console} { Console.print(self.v); } }
fn early(n: u64) -> u64 uses {Console} { let g = new G { v: n, w: 1 }; g.v }
fn main() -> u64 uses {Console} { early(41) }
"#;
    let distinct_return = r#"module di
struct G { v: u64 }
impl Drop for G { fn drop(self) uses {Console} { Console.print(self.v); } }
fn early(n: u64) -> u64 uses {Console} { let g = new G { v: n }; g.v + 1 }
fn main() -> u64 uses {Console} { early(41) }
"#;

    for (source, expected_wasi, expected_ret) in [
        (one_field, "41\n41\n", "41"),
        (two_fields, "41\n41\n", "41"),
        (distinct_return, "41\n42\n", "42"),
    ] {
        let module = axiom::parser::parse_module(source).unwrap();
        let wasi = emit_wasi_module(&module).unwrap();
        assert_eq!(wasi_stdout(&wasi.bytes), expected_wasi, "{source}");

        let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
        let (result, lines) = wasm_console(&wasm.bytes);
        assert_eq!(result.as_deref(), Some(expected_ret), "{source}");
        assert_eq!(lines, vec!["41"], "{source}");
    }
}

mod vector_resource_drops {
    const SOURCE: &str = "module probe
struct Res { id: u64 }
impl Drop for Res { fn drop(self) uses { Console } { Console.print(self.id); } }
fn main() -> u64 uses { Console } {
    let mut v = Vec<Res>.new();
    v.push(new Res { id: 1 });
    v.push(new Res { id: 2 });
    Console.print(8);
    v.set(0, new Res { id: 3 });
    Console.print(9);
    v.len()
}";

    // Only the replaced element drops between the markers. The rest drop in index order.
    const ORDER: [&str; 5] = ["8", "1", "9", "3", "2"];

    #[test]
    fn native() {
        let args = ["build", "--target", "native", "-o", "./program", "--run"];
        let (out, _) = super::support::cli(SOURCE, &args, 0);
        let lines: Vec<_> = out.lines().filter(|s| s.parse::<u64>().is_ok()).collect();
        assert_eq!(lines, ORDER, "{out}");
        assert!(out.trim_end().ends_with("[Axiom Native] 2"), "{out}");
    }

    #[test]
    fn wasm() {
        let module = axiom::parser::parse_module(SOURCE).unwrap();
        let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
        let (result, lines) = super::wasm_console(&wasm.bytes);
        assert_eq!(lines, ORDER);
        assert_eq!(result.as_deref(), Some("2"));
    }
}

#[test]
fn wasm_console_print_matches_wasi_and_interpreter() {
    use axiom::codegen_wasm::{emit_wasi_module, emit_wasm_module};

    let source = r#"module console_lines
fn min_i64() -> i64 { -9223372036854775807 - 1 }
fn min_subnormal() -> f64 {
    let mut x = 1.0;
    for i in 0..1074 { x = x * 0.5; }
    x
}
fn main() uses {Console} {
    Console.print("total:", 2.5, 42);
    Console.print(true, false);
    Console.print(18446744073709551615);
    Console.print(min_i64());
    Console.print(1.5);
    Console.print(-0.001);
    Console.print(1000000000000000000000.0);
    Console.print(0.1);
    Console.print(min_subnormal());
    Console.print(562949953421312.25, 562949953421312.75, -1125899906842624.25);
    Console.print(2.0);
    Console.print();
    Console.print("café 日本語");
}
"#;
    let module = axiom::parser::parse_module(source).unwrap();
    let wasi = emit_wasi_module(&module).unwrap();
    let wasi_out = wasi_stdout(&wasi.bytes);
    let wasi_lines: Vec<String> = wasi_out
        .strip_suffix('\n')
        .expect("trailing newline")
        .split('\n')
        .map(str::to_string)
        .collect();

    let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
    let (_, env_lines) = wasm_console(&wasm.bytes);
    assert_eq!(wasi_lines, env_lines);

    let (interp_lines, interp_val) = interpreter_console(source);
    assert_eq!(interp_val, "()");

    let expected = [
        Some("total: 2.5 42"),
        Some("true false"),
        Some("18446744073709551615"),
        Some("-9223372036854775808"),
        Some("1.5"),
        Some("-0.001"),
        Some("1000000000000000000000"),
        Some("0.1"),
        None,
        // Each is halfway between two texts, and the even digit wins.
        Some("562949953421312.2 562949953421312.8 -1125899906842624.2"),
        Some("2"),
        Some(""),
        Some("café 日本語"),
    ];
    assert_eq!(wasi_lines.len(), expected.len());
    assert_eq!(interp_lines.len(), expected.len());
    for (i, want) in expected.iter().enumerate() {
        if let Some(text) = want {
            assert_eq!(wasi_lines[i], *text, "line {i}");
            assert_eq!(interp_lines[i], *text, "interpreter line {i}");
        } else {
            let parsed: f64 = wasi_lines[i]
                .parse()
                .unwrap_or_else(|e| panic!("line {i} `{}`: {e}", wasi_lines[i]));
            assert_eq!(parsed.to_bits(), 5e-324_f64.to_bits(), "line {i}");
        }
    }

    let f64_main = axiom::parser::parse_module("module p3\nfn main() -> f64 { 2.75 }").unwrap();
    let wasi_f64 = emit_wasi_module(&f64_main).unwrap();
    assert_eq!(wasi_stdout(&wasi_f64.bytes), "2.75\n");

    let print_struct = axiom::parser::parse_module(
        "module s\nstruct S { x: u64 }\nfn main() uses {Console} { Console.print(new S { x: 1 }); }",
    )
    .unwrap();
    assert!(emit_wasm_module(&print_struct, &Default::default()).is_err());
    assert!(emit_wasi_module(&print_struct).is_err());
}

#[test]
fn enum_variants_with_multiple_payload_fields() {
    use axiom::codegen_wasm::{emit_wasi_module, emit_wasm_module};

    let multi = r#"module multi
struct Q { a: u64, b: f64 }
enum Pay { Pending { id: u64, amt: f64, ok: bool }, Settled { q: Q, tag: u64, name: str }, Open }
fn mk(n: u64) -> Pay { if n == 0 { return new Pay.Pending { id: 7, amt: 2.5, ok: true }; } if n == 1 { return new Pay.Settled { q: new Q { a: 30, b: 0.5 }, tag: 400, name: "hello" }; } Pay.Open }
fn pend(id: u64, amt: f64, ok: bool) -> u64 { let mut r = id * 10; if amt == 2.5 { r = r + 1; } if ok { r = r + 2; } r }
fn sett(q: Q, tag: u64, name: str) -> u64 { let mut r = q.a + tag + Str.len(name); if q.b == 0.5 { r = r + 1000; } r }
fn val(p: Pay) -> u64 { match p { Pay.Pending as x => pend(x.id, x.amt, x.ok), Pay.Settled as s => sett(s.q, s.tag, s.name), Pay.Open as o => 5 } }
fn main() -> u64 { val(mk(0)) * 1000000 + val(mk(1)) * 10 + val(mk(2)) }
"#;
    engines::runs(multi, engines::ALL, "73014355");
    let module = axiom::parser::parse_module(multi).unwrap();
    let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
    assert_eq!(wasm_result(&wasm.bytes), 73014355);

    let unused_enum = r#"module unused_enum
enum P { A { x: u64, y: u64 }, B }
fn len_of(s: str) -> u64 { Str.len(s) }
fn main() -> u64 { len_of("abcdefg") }
"#;
    let (out, _) = support::cli(unused_enum, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 7"), "{out}");
    let module = axiom::parser::parse_module(unused_enum).unwrap();
    let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
    assert_eq!(wasm_result(&wasm.bytes), 7);
    let wasi = emit_wasi_module(&module).unwrap();
    assert_eq!(wasi_stdout(&wasi.bytes), "7\n");
}

#[test]
fn parallel_keeps_its_scope() {
    use axiom::codegen_wasm::emit_wasi_module;

    engines::agree(
        "module m\nfn main() -> u64 uses { Task } { let x = 10; parallel { let x = 99; } x }",
        10,
    );

    let dropscope = r#"module m
struct G { v: u64 }
impl Drop for G { fn drop(self) uses {Console} { Console.print(self.v); } }
fn main() -> u64 uses {Console} { parallel { let g = new G { v: 1 }; } Console.print(2); 0 }
"#;
    let module = axiom::parser::parse_module(dropscope).unwrap();
    let wasi = emit_wasi_module(&module).unwrap();
    assert_eq!(wasi_stdout(&wasi.bytes), "1\n2\n0\n");
}

#[test]
fn wasi_main_unit_alias_and_secret_print_no_result() {
    use axiom::codegen_wasm::emit_wasi_module;

    for (source, expected) in [
        (
            "module m\ntype Nothing = ();\nfn main() -> Nothing uses {Console} { Console.print(\"hi\"); }",
            "hi\n",
        ),
        (
            "module m\nfn main() -> Secret<owner, ()> uses {Console} { Console.print(\"hi\"); secret(()) }",
            "hi\n",
        ),
        (
            "module m\ntype Num = u64;\nfn main() -> Num uses {Console} { Console.print(\"hi\"); 42 }",
            "hi\n42\n",
        ),
    ] {
        let module = axiom::parser::parse_module(source).unwrap();
        let wasi = emit_wasi_module(&module).unwrap();
        assert_eq!(wasi_stdout(&wasi.bytes), expected, "{source}");
        let main_exported = wasi.exported_fns.iter().any(|name| name == "main");
        assert_eq!(main_exported, !source.contains("Secret"), "{source}");
    }
}

#[test]
fn wasi_trim_and_to_u64_skip_vt_and_ff() {
    use axiom::codegen_wasm::emit_wasi_module;

    let source = "module m\nfn main() -> u64 uses {Console} { Console.print(Str.to_u64(\"\x0b\x0c 42\x0b\")); Console.print(Str.len(Str.trim(\"\x0c\x0bab\x0b\"))); 0 }\n";
    let module = axiom::parser::parse_module(source).unwrap();
    let wasi = emit_wasi_module(&module).unwrap();
    assert_eq!(wasi_stdout(&wasi.bytes), "42\n2\n0\n");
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
fn main() -> u64 { wrap(U64.MAX) }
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
        (0, let y) => y,
        (let x, 0) => x * 10,
        (let x, let y) => x * y,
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

#[test]
fn bytes_with_capacity_uses_packed_storage() {
    use axiom::runtime::interpreter::Value;

    let module = axiom::parser::parse_module(
        r#"module packed_bytes
fn make(n: u64) -> Bytes {
    let mut b = Bytes.with_capacity(n);
    b.push(0);
    b.push(511);
    b.push(128);
    b
}
"#,
    )
    .unwrap();
    let mut interp = axiom::runtime::Interpreter::new(&module, 0);
    let result = interp.call_fn("make", &mut [Value::U64(64)]).unwrap();
    let Value::Struct(_, fields) = result else {
        panic!("expected Bytes, got {result:?}");
    };
    let Some(Value::VecHandle(index)) = fields.get("data") else {
        panic!("expected packed Bytes.data, got {fields:?}");
    };
    let data = &interp.world.vecs[*index];
    assert_eq!(data.elem(), axiom::runtime::interpreter::Elem::U8);
    let bytes: Vec<_> = data.iter().collect();
    assert_eq!(bytes, [0, 255, 128].map(Value::U64));
}

case!(
    bytes_round_trip,
    0_u64,
    r#"module bytes_round_trip
fn decoded(result: Result<Bytes, BytesError>, expected: Bytes) -> bool {
    match result {
        Result<Bytes, BytesError>.Ok as ok => ok.value.eq(expected),
        Result<Bytes, BytesError>.Err(_) => false,
    }
}
fn round_trip(b: Bytes, hex: str, b64: str) -> bool {
    let h = b.to_hex();
    let s = b.to_base64();
    Str.eq(h, hex) && Str.eq(s, b64)
        && decoded(Bytes.try_from_hex(h), b)
        && decoded(Bytes.try_from_base64(s), b)
}
fn main() -> u64 {
    let mut b = Bytes.with_capacity(2);
    if b.len() != 0 || !round_trip(b, "", "") { return 1; }
    b.push(0x1fb);
    if !round_trip(b, "fb", "+w==") { return 2; }
    b.push(0);
    b.set(1, 0x1ff);
    if !round_trip(b, "fbff", "+/8=") { return 3; }
    b.push(0x80);
    if !round_trip(b, "fbff80", "+/+A") { return 4; }
    b.push(0);
    if !round_trip(b, "fbff8000", "+/+AAA==") { return 5; }
    if !decoded(Bytes.try_from_hex("fBFF8000"), b) { return 6; }
    let mut z = Bytes.with_capacity(0);
    z.push(0xff);
    if !z.eq(b.slice(1, 2)) { return 7; }
    0
}
"#
);

case!(
    bytes_strict_and_lenient,
    0_u64,
    r#"module bytes_strict_and_lenient
fn bad_hex(s: str) -> bool {
    let r: Result<Bytes, BytesError> = Bytes.try_from_hex(s);
    r.is_err()
}
fn bad_base64(s: str) -> bool {
    let r: Result<Bytes, BytesError> = Bytes.try_from_base64(s);
    r.is_err()
}
fn main() -> u64 {
    if !bad_hex("410") || !bad_hex("g1") || !bad_hex("414z") || !bad_hex("41  42") { return 1; }
    if !bad_base64("Q") || !bad_base64("QQ") || !bad_base64("QUI") { return 2; }
    if !bad_base64("Q!I=") || !bad_base64("Q I=") || !bad_base64("-_8=") { return 3; }
    if !bad_base64("=AAA") || !bad_base64("Q===") || !bad_base64("QQ=A") { return 4; }
    if !bad_base64("QQ==QUJD") || !bad_base64("QUI=QUJD") { return 5; }
    // QR== and QUJ= have the same data as QQ== and QUI= but nonzero unused bits.
    if !bad_base64("QR==") || !bad_base64("QUJ=") { return 6; }
    let ab = Bytes.from_str("AB");
    if !Bytes.from_hex("41!42f").eq(ab) { return 7; }
    if !Bytes.from_base64("Q !UI").eq(ab) { return 8; }
    if !Bytes.from_base64("QUJ=QUJD").eq(ab) { return 9; }
    0
}
"#
);

#[test]
fn wasm_never_exports_functions_with_secret_types() {
    use axiom::codegen_wasm::{emit_wasm_module, emit_wasm_module_with_str_abi};

    let src = r#"module secret_exports
type Vault = Secret<owner, u64>;
type Wrapped = Tainted<Vault>;
type SecretStr = Secret<owner, str>;
fn direct_param(x: Secret<owner, u64>) -> u64 { audit declassify(x) }
fn direct_ret(x: u64) -> Secret<owner, u64> { secret(x) }
fn alias_param(x: Vault) -> u64 { audit declassify(x) }
fn alias_ret(x: u64) -> Vault { secret(x) }
fn tainted_param(x: Tainted<Secret<owner, u64>>) -> u64 { audit declassify(sanitize(x)) }
fn tainted_ret(x: u64) -> Tainted<Secret<owner, u64>> { taint(secret(x)) }
fn wrapped_ret(x: u64) -> Wrapped { taint(secret(x)) }
fn str_secret(x: SecretStr) -> u64 { 0 }
fn public_fn(x: u64) -> u64 { x +% 1 }
"#;
    let m = axiom::parser::parse_module(src).unwrap();
    let hidden = [
        "direct_param",
        "direct_ret",
        "alias_param",
        "alias_ret",
        "tainted_param",
        "tainted_ret",
        "wrapped_ret",
        "str_secret",
    ];
    for (mode, wasm) in [
        ("scalar", emit_wasm_module(&m, &Default::default()).unwrap()),
        (
            "str_abi",
            emit_wasm_module_with_str_abi(&m, &Default::default()).unwrap(),
        ),
    ] {
        assert_eq!(wasm.exported_fns, vec!["public_fn"], "{mode}");
        for name in hidden {
            assert!(
                !wasm.exported_fns.iter().any(|e| e == name),
                "{mode} exported {name}: {:?}",
                wasm.exported_fns
            );
        }
    }
}
