use super::*;
use crate::parser::parse_module;

#[test]
fn signed_leb_preserves_values_at_the_sign_bit_boundary() {
    for (value, expected) in [
        (-65, &[0xbf, 0x7f][..]),
        (-64, &[0x40]),
        (63, &[0x3f]),
        (64, &[0xc0, 0x00]),
    ] {
        let mut bytes = Vec::new();
        write_i64_sleb(&mut bytes, value);
        assert_eq!(bytes, expected, "value {value}");
    }
}

#[test]
fn division_opcode_follows_parameter_signedness() {
    for (ty, opcode) in [("i64", 0x7f), ("u64", 0x80)] {
        let module = parse_module(&format!(
            "module arithmetic fn half(x: {ty}) -> {ty} {{ x / 2 }}"
        ))
        .unwrap();
        let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
        // local.get 0, i64.const 2, i64.div_s or i64.div_u, end
        assert!(
            wasm.bytes.ends_with(&[0x20, 0, 0x42, 2, opcode, 0x0b]),
            "{ty}"
        );
    }
}

#[test]
fn unsupported_string_signatures_are_excluded_from_exports() {
    let module = parse_module(
        "module exports
        fn echo(x: str) -> str { x }
        fn id(x: u64) -> u64 { x }",
    )
    .unwrap();
    let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
    assert_eq!(wasm.exported_fns, ["id"]);
}

#[test]
fn wasm_ssa_backend_compiles_loops_phis_f64_and_runs_in_v8() {
    let src = r#"module wasm_ssa
fn fib(n: u64) -> u64 {
    let mut a: u64 = 0;
    let mut b: u64 = 1;
    let mut i: u64 = 0;
    while i < n {
        let next: u64 = a + b;
        a = b;
        b = next;
        i = i + 1;
    }
    a
}
fn hypot_sq(x: f64, y: f64) -> f64 {
    x * x + y * y
}
fn abs_i64(x: i64) -> i64 {
    if x < 0 {
        return -x;
    }
    x
}
"#;
    let m = parse_module(src).unwrap();
    let res = emit_wasm_module(&m, &BTreeMap::new()).unwrap();
    assert_eq!(res.exported_fns, ["fib", "hypot_sq", "abs_i64"]);
    assert_eq!(
        res.ssa_compiled_fns, 3,
        "all 3 functions should compile through unified SSA IR"
    );

    // If Node.js is available, validate & execute the live .wasm module in V8!
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let dir = std::env::temp_dir().join(format!("axiom-wasm-ssa-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("test.wasm");
        std::fs::write(&wasm_path, &res.bytes).unwrap();
        let js = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n, console_i64: () => {{}} }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  const e = instance.exports;
  console.log(e.fib(10n).toString(), e.hypot_sq(3.0, 4.0), e.abs_i64(-42n).toString());
}});"#,
            wasm_path.to_str().unwrap()
        );
        let out = std::process::Command::new("node")
            .args(["-e", &js])
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "V8 WebAssembly validation/exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "55 25 42",
            "unexpected live WASM results"
        );
    }
}
