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
            "module arithmetic pub fn third(x: {ty}) -> {ty} {{ x / 3 }}"
        ))
        .unwrap();
        let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
        // local.get 0, i64.const 3, i64.div_s or i64.div_u, end
        assert!(
            wasm.bytes.ends_with(&[0x20, 0, 0x42, 3, opcode, 0x0b]),
            "{ty}"
        );
    }
    // Power-of-two unsigned division is strength-reduced by SSA VRP to `i64.shr_u` (0x88),
    // while signed division keeps `i64.div_s` (0x7f) to preserve truncation toward zero.
    let u_half = emit_wasm_module(
        &parse_module("module a pub fn half(x: u64) -> u64 { x / 2 }").unwrap(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(u_half.bytes.ends_with(&[0x20, 0, 0x42, 1, 0x88, 0x0b]));
    let i_half = emit_wasm_module(
        &parse_module("module a pub fn half(x: i64) -> i64 { x / 2 }").unwrap(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(i_half.bytes.ends_with(&[0x20, 0, 0x42, 2, 0x7f, 0x0b]));
}

#[test]
fn string_signatures_and_private_functions_are_excluded_from_exports() {
    let module = parse_module(
        "module exports
        pub(crate) fn echo(x: str) -> str { x }
        fn hidden(x: u64) -> u64 { x + 1 }
        pub(crate) fn id(x: u64) -> u64 { hidden(x) - 1 }",
    )
    .unwrap();
    let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
    assert_eq!(wasm.exported_fns, ["id"]);
    let private = parse_module("module m fn hidden(x: u64) -> u64 { x }").unwrap();
    let error = emit_wasm_module(&private, &BTreeMap::new()).unwrap_err();
    assert!(error.contains("with `pub`"), "{error}");
}

#[test]
fn wasm_ssa_backend_compiles_loops_phis_f64_and_runs_in_v8() {
    let src = r#"module wasm_ssa
pub(crate) fn fib(n: u64) -> u64 {
    let mut a: u64 = 0;
    let mut b: u64 = 1;
    let mut i: u64 = 0;
    while i < n {
        let next: u64 = a + b;
        a = b;
        b = next;
        i += 1;
    }
    a
}
pub(crate) fn hypot_sq(x: f64, y: f64) -> f64 {
    x * x + y * y
}
pub(crate) fn abs_i64(x: i64) -> i64 {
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
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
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

pub(crate) fn abs_if_expr(x: i64) -> i64 {
    let v = if x < 0 { -x } else { x };
    v + (if x > 10 { 1 } else { 0 })
}

pub(crate) fn str_checksum() -> u64 {
    let s: str = "axiom";
    let n: u64 = s.len();
    let mut sum: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        sum += s.byte_at_or(i, 0);
        i += 1;
    }
    sum * 10 + n
}

pub(crate) fn struct_linear_mem(x: u64) -> u64 {
    let mut b = new Box5 { a: x, b: x + 1, c: x + 2, d: x + 3, e: x + 4 };
    let mut copy_b = b;
    copy_b.a = 999;
    b.e += 10;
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
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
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
    fn bump(mut self, d: u64) { self.x += d; }
}

enum ExprVal {
    Zero,
    Lit { val: u64 },
    PairVal { p: Pair },
}

fn eval_val(v: ExprVal) -> u64 {
    match v {
        ExprVal.Zero => 0,
        ExprVal.Lit as l => l.val * 2,
        ExprVal.PairVal as pv => pv.p.sum(),
    }
}

pub(crate) fn test_str_and_json() -> u64 {
    let doc: str = "{\"host\":\"edge\",\"port\":8080,\"ok\":true}";
    let port: u64 = sanitize(Json.get_u64(doc, "port"));
    let host: str = sanitize(Json.get_str(doc, "host"));
    let full: str = f"{host}-wasm";
    let eq_ok: u64 = if full == "edge-wasm" { 100 } else { 0 };
    let sl: str = full.slice(5, 9);
    let sl_ok: u64 = if sl == "wasm" && full.starts_with("edge") && full.ends_with("wasm") {
        10
    } else {
        0
    };
    port + eq_ok + sl_ok
}

pub(crate) fn test_vec_growth_and_ops(n: u64) -> u64 {
    let mut v: Vec<u64> = [];
    let mut i: u64 = 1;
    while i <= n {
        v.push(i * 10);
        i += 1;
    }
    v[0] = 100;
    let popped: u64 = v.pop().unwrap_or(0);
    v.wrapping_sum() + v.len() + v[1] + popped
}

pub(crate) fn test_enum_match_and_mut_method(x: u64) -> u64 {
    let mut p = new Pair { x, y: 7 };
    p.bump(3);
    let e0 = ExprVal.Zero;
    let r0 = eval_val(e0);
    let e1 = new ExprVal.Lit { val: 15 };
    let r1 = eval_val(e1);
    let e2 = new ExprVal.PairVal { p };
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
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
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

#[test]
fn wasm_linear_memory_map_smap_and_rich_str_ops_run_in_v8() {
    let src = r#"module wasm_collections

pub(crate) fn test_u64_map(n: u64) -> u64 {
    let mut m: Map<u64, u64> = Map<u64, u64>.new();
    let mut i: u64 = 0;
    while i < n {
        m[i] = i * i + 1;
        i += 1;
    }
    // Overwrite existing key + remove + re-insert across tombstones
    m[0] = 1000;
    let had_5: u64 = if m.has(5) { 1 } else { 0 };
    let rm_5: u64 = if m.remove(5) { 10 } else { 0 };
    let gone_5: u64 = if !m.has(5) && !m.remove(5) { 100 } else { 0 };
    let miss: u64 = m.get_or(9999, 0);
    m[5] = 77;
    m.get_or(0, 0) + m.get_or(5, 0) + m.get_or(n - 1, 0) + m.len() + had_5 + rm_5 + gone_5 + miss
}

pub(crate) fn test_str_map_and_rich_str() -> u64 {
    let mut headers: Map<str, str> = Map<str, str>.new();
    let mut i: u64 = 0;
    while i < 12 {
        let k: str = f"k{\"0123456789ab\".slice(i, i + 1)}";
        headers[k] = "ok";
        i += 1;
    }
    headers["content-type"] = "  application/json \r\n";
    headers["x-port"] = "  8443\t";
    let removed_old: bool = headers.remove("k0");
    let raw_ct: str = headers.get_or("content-type", "");
    let trimmed: str = raw_ct.trim_ascii();
    let replaced: str = trimmed.replace("json", "axiom");
    let has_ax: u64 = if replaced.contains("axiom") && replaced == "application/axiom" {
        1000
    } else {
        0
    };
    let port: u64 = headers.get_or("x-port", "").parse_u64().unwrap_or(0);
    let slice_ok: u64 = if replaced.slice_eq(12, 17, "axiom")
        && "ab_ab".slices_eq(0, 2, 3, 5)
        && !"ab_cd".slices_eq(0, 2, 3, 5)
    {
        100
    } else {
        0
    };
    let rm_ok: u64 = if removed_old && !headers.has("k0") && headers.has("x-port") {
        10
    } else {
        0
    };
    port + has_ax + slice_ok + rm_ok + headers.len()
}
"#;
    let m = parse_module(src).unwrap();
    let check = crate::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    let res = emit_wasm_module(&m, &BTreeMap::new()).unwrap();
    assert_eq!(
        res.exported_fns,
        ["test_u64_map", "test_str_map_and_rich_str"]
    );
    // With the two library functions of `parse_u64` and `unwrap_or`.
    assert_eq!(res.ssa_compiled_fns, 4);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let dir = std::env::temp_dir().join(format!("axiom-wasm-col-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("col.wasm");
        std::fs::write(&wasm_path, &res.bytes).unwrap();
        let js = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  const e = instance.exports;
  console.log(
    e.test_u64_map(20n).toString(),
    e.test_str_map_and_rich_str().toString()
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
            "V8 WebAssembly collections exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // test_u64_map(20):
        //   m.get(0)=1000, m.get(5)=77, m.get(19)=362, m.len()=20, had_5=1, rm_5=10, gone_5=100, miss=0
        //   sum = 1000 + 77 + 362 + 20 + 1 + 10 + 100 = 1570
        // test_str_map_and_rich_str():
        //   port=8443, has_ax=1000, slice_ok=100, rm_ok=10, len=(12 + 2 - 1)=13
        //   sum = 8443 + 1000 + 100 + 10 + 13 = 9566
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "1570 9566",
            "unexpected live WASM results for Map, SMap, and rich Str ops"
        );
    }
}

#[test]
fn wasm_str_abi_bridge_and_tco_100k_recursion_run_in_v8() {
    let src = r#"module wasm_str_abi

struct Accum { sum: u64, bonus: u64 }

// Direct JS <-> WASM UTF-8 string entrypoint powered by pure-Axiom Http stdlib!
pub(crate) fn route_echo(raw_req: str) -> str {
    let path: str = Http.parse_path(raw_req);
    let uid: str = Http.route_param("/users/:id/profile", path, "id");
    let role: str = Http.parse_header(raw_req, "x-role");
    let body: str = f"{uid}:{role}";
    Http.response("200 OK", "text/plain", body)
}

// 100,000-deep tail recursion: requires Middle-End TCO to run in O(1) WASM stack!
pub(crate) fn deep_tail_sum(n: u64, acc: u64) -> u64 {
    if n == 0 {
        return acc;
    }
    deep_tail_sum(n - 1, acc + n)
}

// SROA + branchless if-conversion reduces this to a single reachable block (no $pc loop!).
pub(crate) fn sroa_branchless(x: u64) -> u64 {
    let mut a = new Accum { sum: x, bonus: 10 };
    let add: u64 = if (x & 1) == 0 { a.bonus +% 5 } else { a.bonus +% 2 };
    a.sum +%= add;
    a.sum
}
"#;
    let m = parse_module(src).unwrap();
    let check = crate::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    let res = emit_wasm_module_with_str_abi(&m, &BTreeMap::new()).unwrap();
    assert_eq!(
        res.exported_fns,
        ["route_echo", "deep_tail_sum", "sroa_branchless"]
    );
    assert!(res.ssa_compiled_fns >= 3);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let dir = std::env::temp_dir().join(format!("axiom-wasm-strabi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("strabi.wasm");
        std::fs::write(&wasm_path, &res.bytes).unwrap();
        let bridge = wasm_js_string_bridge_snippet();
        let js = format!(
            r#"const fs = require('fs');
{bridge}
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  const e = instance.exports;
  const req = "GET /users/42/profile?v=1 HTTP/1.1\r\nX-Role: admin \r\n\r\n";
  const reqPtr = writeAxiomStr(e, req);
  const respPtr = e.route_echo(reqPtr);
  const resp = readAxiomStr(e, respPtr);
  const tco = e.deep_tail_sum(100000n, 0n).toString();
  const sroa = e.sroa_branchless(6n).toString() + "," + e.sroa_branchless(7n).toString();
  console.log(JSON.stringify({{ hasBody: resp.endsWith("\r\n\r\n42:admin"), hasLen: resp.includes("Content-Length: 8\r\n"), tco, sroa }}));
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
            "V8 WebAssembly str-abi / TCO exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // deep_tail_sum(100_000, 0) = 100000 * 100001 / 2 = 5000050000
        // sroa_branchless(6) = 6 + 15 = 21; sroa_branchless(7) = 7 + 12 = 19
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            r#"{"hasBody":true,"hasLen":true,"tco":"5000050000","sroa":"21,19"}"#,
            "unexpected live V8 str-ABI / TCO / SROA results"
        );
    }
}

#[test]
fn wasm_user_functions_named_like_backend_exports_remain_valid() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mem_mod = parse_module(
        "module m
         pub(crate) fn memory(x: u64) -> u64 { x + 1 }
         fn main() -> u64 { memory(1) }",
    )
    .unwrap();
    let wasm = emit_wasm_module(&mem_mod, &BTreeMap::new()).unwrap();
    let mut node = Command::new("node")
        .args([
            "-e",
            r#"
            const assert = require('node:assert/strict');
            const env = { rpc_call: () => 0n, clock_now: () => 0n };
            const e = new WebAssembly.Instance(
                new WebAssembly.Module(require('node:fs').readFileSync(0)),
                { env }
            ).exports;
            assert.ok(e.memory instanceof WebAssembly.Memory);
            assert.equal(e.main(), 2n);
            "#,
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");

    let strabi_mod = parse_module(
        "module m
         pub(crate) fn axiom_alloc(x: u64) -> u64 { x + 1 }
         pub(crate) fn axiom_str_ptr(x: u64) -> u64 { x + 1 }
         pub(crate) fn greet(s: str) -> str { s }
         fn main() -> u64 { axiom_alloc(1) + axiom_str_ptr(1) }",
    )
    .unwrap();
    let strabi = emit_wasm_module_with_str_abi(&strabi_mod, &BTreeMap::new()).unwrap();
    let bridge = wasm_js_string_bridge_snippet();
    let script = format!(
        r#"
        const assert = require('node:assert/strict');
        {bridge}
        const env = {{ rpc_call: () => 0n, clock_now: () => 0n }};
        const e = new WebAssembly.Instance(
            new WebAssembly.Module(require('node:fs').readFileSync(0)),
            {{ env }}
        ).exports;
        assert.ok(e.memory instanceof WebAssembly.Memory);
        assert.equal(e.main(), 4n);
        assert.equal(readAxiomStr(e, e.greet(writeAxiomStr(e, "ok"))), "ok");
        "#
    );
    let mut node = Command::new("node")
        .args(["-e", &script])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&strabi.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");

    let wasi_mod = parse_module(
        "module m
         pub(crate) fn _start(x: u64) -> u64 { x + 1 }
         fn main() -> u64 { _start(1) }",
    )
    .unwrap();
    let wasi = emit_wasi_module(&wasi_mod).unwrap();
    let mut node = Command::new("node")
        .args([
            "-e",
            r#"
            const { WASI } = require('node:wasi');
            const wasi = new WASI({ version: 'preview1' });
            const inst = new WebAssembly.Instance(
                new WebAssembly.Module(require('node:fs').readFileSync(0)),
                wasi.getImportObject()
            );
            wasi.start(inst);
            "#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute WASI");
    node.stdin.take().unwrap().write_all(&wasi.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "2\n");
}

#[test]
fn wasm_large_static_data_grows_initial_memory_and_runs() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut src = String::from("module m\n");
    for i in 0..20_u8 {
        let ch = (b'a' + i) as char;
        src.push_str(&format!("fn s{i}() -> str {{ \""));
        for _ in 0..4000 {
            src.push(ch);
        }
        src.push_str("\" }\n");
    }
    let sum = (0..20)
        .map(|i| format!("s{i}().len()"))
        .collect::<Vec<_>>()
        .join(" + ");
    src.push_str(&format!("fn main() -> u64 {{ {sum} }}\n"));

    let module = parse_module(&src).unwrap();
    let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
    let mut node = Command::new("node")
        .args([
            "-e",
            r#"
            const assert = require('node:assert/strict');
            const env = { rpc_call: () => 0n, clock_now: () => 0n };
            const e = new WebAssembly.Instance(
                new WebAssembly.Module(require('node:fs').readFileSync(0)),
                { env }
            ).exports;
            assert.equal(e.main(), 80000n);
            "#,
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn validate_module_refuses_data_segment_without_memory() {
    let header = b"\0asm\x01\0\0\0";
    let memory_1_page = [5, 3, 1, 0, 1];
    let empty_data_at_0 = [11, 6, 1, 0, 0x41, 0x00, 0x0b, 0];

    let mut without_memory = Vec::new();
    without_memory.extend_from_slice(header);
    without_memory.extend_from_slice(&empty_data_at_0);
    let err = validate::validate_module(&without_memory).unwrap_err();
    assert!(
        err.contains("there is no memory"),
        "unexpected error: {err}"
    );

    let mut with_memory = Vec::new();
    with_memory.extend_from_slice(header);
    with_memory.extend_from_slice(&memory_1_page);
    with_memory.extend_from_slice(&empty_data_at_0);
    validate::validate_module(&with_memory).unwrap();
}
