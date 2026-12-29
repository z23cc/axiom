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

#[test]
fn wasm_ssa_if_expr_and_linear_memory_structs_and_strings_run_in_v8() {
    let src = r#"module wasm_linear_mem
struct Box5 { a: u64, b: u64, c: u64, d: u64, e: u64 }

fn abs_if_expr(x: i64) -> i64 {
    let v = if x < 0 { -x } else { x };
    v + (if x > 10 { 1 } else { 0 })
}

fn str_checksum() -> u64 {
    let s: str = "axiom";
    let n: u64 = Str.len(s);
    let mut sum: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        sum = sum + Str.byte_at(s, i);
        i = i + 1;
    }
    sum * 10 + n
}

fn struct_linear_mem(x: u64) -> u64 {
    let mut b = Box5 { a: x, b: x + 1, c: x + 2, d: x + 3, e: x + 4 };
    let mut copy_b = b;
    copy_b.a = 999;
    b.e = b.e + 10;
    b.a + b.b + b.c + b.d + b.e + copy_b.a
}
"#;
    let m = parse_module(src).unwrap();
    let check = crate::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    // Verify `abs_if_expr` compiles through promoted SSA-Direct (not just Full-SSA)!
    let lowering = SsaLowering::new(&m);
    let abs_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "abs_if_expr" => Some(f),
            _ => None,
        })
        .unwrap();
    assert!(
        lowering.promoted_optimized(abs_fn).is_some(),
        "nested `IfExpr` should lower cleanly into promoted SSA"
    );

    let res = emit_wasm_module(&m, &BTreeMap::new()).unwrap();
    assert_eq!(
        res.exported_fns,
        ["abs_if_expr", "str_checksum", "struct_linear_mem"]
    );
    assert_eq!(
        res.ssa_compiled_fns, 3,
        "all 3 functions (IfExpr, str linear mem, 5-field mut struct) should compile via WASM SSA"
    );

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let dir = std::env::temp_dir().join(format!("axiom-wasm-mem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("mem.wasm");
        std::fs::write(&wasm_path, &res.bytes).unwrap();
        let js = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n, console_i64: () => {{}} }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  const e = instance.exports;
  console.log(
    e.abs_if_expr(-12n).toString(),
    e.abs_if_expr(20n).toString(),
    e.str_checksum().toString(),
    e.struct_linear_mem(10n).toString()
  );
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
            "V8 WebAssembly linear memory exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // abs_if_expr(-12) = 12; abs_if_expr(20) = 21
        // "axiom" bytes: 97+120+105+111+109 = 542; 542*10 + 5 = 5425
        // Box5(10): 10+11+12+13+(14+10) + 999 = 70 + 999 = 1069 (verifies MVS non-aliasing copy!)
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "12 21 5425 1069",
            "unexpected live WASM linear memory results"
        );
    }
}

#[test]
fn wasm_linear_memory_str_ops_vec_and_payload_enum_match_run_in_v8() {
    let src = r#"module wasm_rich_mem

struct Pair { x: u64, y: u64 }

impl Pair {
    fn sum(self) -> u64 { self.x + self.y }
    fn bump(mut self, d: u64) { self.x = self.x + d; }
}

enum ExprVal {
    Zero,
    Lit { val: u64 },
    PairVal { p: Pair },
}

fn eval_val(v: ExprVal) -> u64 {
    match v {
        ExprVal.Zero => 0,
        ExprVal.Lit(l) => l.val * 2,
        ExprVal.PairVal(pv) => pv.p.sum(),
    }
}

fn test_str_and_json() -> u64 {
    let doc: str = "{\"host\":\"edge\",\"port\":8080,\"ok\":true}";
    let port: u64 = sanitize(Json.get_u64(doc, "port"));
    let host: str = sanitize(Json.get_str(doc, "host"));
    let full: str = Str.concat(host, "-wasm");
    let eq_ok: u64 = if Str.eq(full, "edge-wasm") { 100 } else { 0 };
    let sl: str = Str.slice(full, 5, 9);
    let sl_ok: u64 = if Str.eq(sl, "wasm") && Str.starts_with(full, "edge") && Str.ends_with(full, "wasm") {
        10
    } else {
        0
    };
    port + eq_ok + sl_ok
}

fn test_vec_growth_and_ops(n: u64) -> u64 {
    let mut v: Vec = Vec.new();
    let mut i: u64 = 1;
    while i <= n {
        v.push(i * 10);
        i = i + 1;
    }
    v.set(0, 100);
    let popped: u64 = v.pop();
    v.sum() + v.len() + v.get(1) + popped
}

fn test_enum_match_and_mut_method(x: u64) -> u64 {
    let mut p = Pair { x: x, y: 7 };
    p.bump(3);
    let e0 = ExprVal.Zero;
    let r0 = eval_val(e0);
    let e1 = ExprVal.Lit { val: 15 };
    let r1 = eval_val(e1);
    let e2 = ExprVal.PairVal { p: p };
    let r2 = eval_val(e2);
    r0 + r1 + r2
}
"#;
    let m = parse_module(src).unwrap();
    let check = crate::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    let res = emit_wasm_module(&m, &BTreeMap::new()).unwrap();
    assert!(
        res.ssa_compiled_fns >= 7,
        "expected exported fns + internal helpers (Json/Pair/eval_val) to compile via SSA, got ssa={} exported={:?}",
        res.ssa_compiled_fns,
        res.exported_fns
    );
    assert!(
        res.exported_fns.contains(&"test_str_and_json".to_string())
            && res
                .exported_fns
                .contains(&"test_vec_growth_and_ops".to_string())
            && res
                .exported_fns
                .contains(&"test_enum_match_and_mut_method".to_string()),
        "expected all 3 scalar entrypoints exported, got {:?}",
        res.exported_fns
    );

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let dir = std::env::temp_dir().join(format!("axiom-wasm-rich-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("rich.wasm");
        std::fs::write(&wasm_path, &res.bytes).unwrap();
        let js = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n, console_i64: () => {{}} }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  const e = instance.exports;
  console.log(
    e.test_str_and_json().toString(),
    e.test_vec_growth_and_ops(12n).toString(),
    e.test_enum_match_and_mut_method(10n).toString()
  );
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
            "V8 WebAssembly rich linear memory exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // test_str_and_json: 8080 + 100 + 10 = 8190
        // test_vec_growth_and_ops(12): [100,20,30,40,50,60,70,80,90,100,110], popped=120
        //   sum = 100 + (20+30+...+110 = 650) = 750; len=11; get(1)=20; popped=120 => 901
        // test_enum_match_and_mut_method(10): 0 + 30 + (10+3+7) = 50
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "8190 901 50",
            "unexpected live WASM results for Str/Json, Vec, and Enum/Match"
        );
    }
}
