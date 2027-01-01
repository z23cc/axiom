//! Execute actual WebAssembly code in V8 and compare against unbounded BigInt.
use axiom::codegen_wasm::emit_wasm_module;
use axiom::parser::parse_module;
use axiom::tier_split::split_fullstack;
use std::io::Write;
use std::process::{Command, Stdio};

fn run_in_v8(bytes: &[u8], checks: &str) {
    let script = r#"
        const assert = require('node:assert/strict');
        let calls = 0;
        const env = {clock_now: () => 0n};
        const rpc = new Proxy({}, {get: () => () => { ++calls; return 1n; }});
        const wasm = new WebAssembly.Module(require('node:fs').readFileSync(0));
        const f = new WebAssembly.Instance(wasm, {env, rpc}).exports;
        const min = -(1n << 63n), max = -min - 1n, umax = (1n << 64n) - 1n;
        const bits = n => BigInt.asIntN(64, n);
    "#;
    let mut child = Command::new("node")
        .args(["-e", &format!("{script}\n{checks}")])
        .stdin(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn scalar_arithmetic_matches_bigint_and_traps_on_checked_overflow() {
    let mut src = String::from("module arithmetic\n");
    for kind in ["u", "i"] {
        for (name, op) in [
            ("add", "+"),
            ("sub", "-"),
            ("mul", "*"),
            ("wrap_add", "+%"),
            ("wrap_sub", "-%"),
            ("wrap_mul", "*%"),
            ("div", "/"),
            ("rem", "%"),
        ] {
            src.push_str(&format!(
                "pub fn {kind}_{name}(a: {kind}64, b: {kind}64) -> {kind}64 {{ a {op} b }}\n"
            ));
        }
    }
    src.push_str("pub fn i_neg(a: i64) -> i64 { -a }\n");
    let wasm = emit_wasm_module(&parse_module(&src).unwrap(), &Default::default()).unwrap();
    assert_eq!(wasm.ssa_compiled_fns, 17);
    run_in_v8(
        &wasm.bytes,
        r#"
        assert.throws(() => f.i_neg(min), WebAssembly.RuntimeError);
        assert.equal(f.i_neg(max), min + 1n);
        assert.equal(f.i_neg(min + 1n), max);
        const ops = {add: (a,b) => a+b, sub: (a,b) => a-b, mul: (a,b) => a*b};
        for (const [kind, lo, hi] of [['i',min,max], ['u',0n,umax]]) {
            const values = [lo, lo+1n, -3n, -2n, -1n, 0n, 1n, 2n, 3n, 3037000499n,
                3037000500n, 4294967295n, 4294967296n, hi-1n, hi].filter(x => x >= lo);
            for (const a of values) for (const b of values) {
                for (const [op, evalOp] of Object.entries(ops)) {
                    const expected = evalOp(a,b);
                    const label = kind + '_' + op;
                    const ctx = [label, a, b].join(' ');
                    if (expected < lo || expected > hi) {
                        assert.throws(() => f[label](a,b), /unreachable/, ctx);
                    } else {
                        assert.equal(f[label](a,b), bits(expected), ctx);
                    }
                    assert.equal(f[kind+'_wrap_'+op](a,b), bits(expected), 'wrap '+ctx);
                }
                if (b == 0n) {
                    assert.throws(() => f[kind+'_div'](a,b), WebAssembly.RuntimeError);
                    assert.throws(() => f[kind+'_rem'](a,b), WebAssembly.RuntimeError);
                } else if (kind == 'i' && a == min && b == -1n) {
                    assert.throws(() => f.i_div(a,b), /unreachable/);
                    assert.throws(() => f.i_rem(a,b), /unreachable/);
                } else {
                    assert.equal(f[kind+'_div'](a,b), bits(a/b));
                    assert.equal(f[kind+'_rem'](a,b), bits(a%b));
                }
            }
        }
    "#,
    );
}

#[test]
fn from_bits_wasm_shifts_and_compares_with_the_destination_signedness() {
    let module = parse_module(
        "module bits
         pub fn logical(x: i64) -> u64 { U64.from_bits(x) >> 1 }
         pub fn arithmetic(x: u64) -> i64 { I64.from_bits(x) >> 1 }
         pub fn above(x: i64) -> u64 { if U64.from_bits(x) > 7 { 1 } else { 0 } }
         pub fn below(x: u64) -> u64 { if I64.from_bits(x) < 0 { 1 } else { 0 } }",
    )
    .unwrap();
    let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
    run_in_v8(
        &wasm.bytes,
        r#"
        for (const x of [0n, 7n, 8n, max, -min, umax - 1n, umax]) {
            assert.equal(f.logical(bits(x)), x >> 1n);
            assert.equal(f.arithmetic(x), bits(x) >> 1n);
            assert.equal(f.above(bits(x)), x > 7n ? 1n : 0n);
            assert.equal(f.below(x), bits(x) < 0n ? 1n : 0n);
        }
        "#,
    );
}

#[test]
fn checked_faults_survive_ssa_control_flow_and_full_ssa() {
    let module = parse_module(
        r#"module arithmetic
        pub fn guard(x: i64) -> i64 {
            if x < 0 { x + 1 } else { x }
        }
        pub fn unused(x: u64) -> u64 { let y = x + 1; 42 }
        pub fn from_vec(a: u64, b: u64) -> u64 {
            let mut v: Vec<u64> = [];
            v.push(a);
            v[0] * b
        }
        pub fn accumulate(x: u64) -> u64 {
            let mut n = x;
            let mut i: u64 = 0;
            while i < 3 { n += 1; i += 1; }
            n
        }
    "#,
    )
    .unwrap();
    let wasm = emit_wasm_module(&module, &Default::default()).unwrap();
    assert_eq!(wasm.ssa_compiled_fns, 4);
    run_in_v8(
        &wasm.bytes,
        r#"
        assert.equal(f.guard(max), max);
        assert.equal(f.guard(min), min + 1n);
        assert.throws(() => f.unused(umax), /unreachable/);
        assert.throws(() => f.from_vec(umax,2n), /unreachable/);
        assert.equal(f.from_vec(7n,8n), 56n);
        assert.throws(() => f.accumulate(umax-2n), /unreachable/);
        assert.equal(f.accumulate(umax-3n), -1n);
    "#,
    );
}

#[test]
fn rpc_ast_arithmetic_evaluates_each_operand_once() {
    let module = parse_module(
        r#"module rpc
        pub @client fn plus(x: u64) -> u64 uses { Net } { x + @server { 1 } }
        pub @client fn minus(x: i64) -> i64 uses { Net } {
            let mut a: i64 = x;
            a -= @server { 1 };
            a
        }
        pub @client fn divide(x: i64) -> i64 uses { Net } { x / -(@server { 1 }) }
        pub @client fn branch(x: i64) -> i64 uses { Net } { (if x < 0 { x } else { I64.from_bits(@server { 1 }) }) / 2 }
    "#,
    )
    .unwrap();
    let split = split_fullstack(&module).unwrap();
    assert_eq!(split.rpc_endpoints.len(), 4);
    run_in_v8(
        &split.client_wasm,
        r#"
        assert.throws(() => f.plus(umax), /unreachable/);
        assert.throws(() => f.minus(min), /unreachable/);
        assert.throws(() => f.divide(min), /unreachable/);
        assert.equal(f.divide(min + 1n), max);
        assert.equal(f.branch(-3n), -1n);
        assert.equal(calls, 4);
    "#,
    );
}

#[test]
fn wasm_select_reduction_uses_simd_only_for_wrapping_arithmetic() {
    let source = r#"module sum
        pub fn total(n: u64) -> u64 {
            let mut v = Vec.with_capacity(n);
            for i in 0..n { v.push(18446744073709551615); }
            v.filter(|x| (x & 1) == 1).map(|x| x +% 1).fold(0, |acc, x| acc +% x)
        }
    "#;
    let wrapping = emit_wasm_module(&parse_module(source).unwrap(), &Default::default()).unwrap();
    assert!(wrapping.simd_loops_vectorized > 0);
    run_in_v8(&wrapping.bytes, "assert.equal(f.total(9n), 0n);");

    let checked = source.replace("x +% 1", "x + 1");
    let checked = emit_wasm_module(&parse_module(&checked).unwrap(), &Default::default()).unwrap();
    assert_eq!(checked.simd_loops_vectorized, 0);
    run_in_v8(
        &checked.bytes,
        "assert.throws(() => f.total(9n), /unreachable/);",
    );
}

#[test]
fn wasm_vectorizes_an_unfiltered_affine_sum_only_when_the_map_is_safe() {
    let source = r#"module sum
        pub fn total(n: u64) -> u64 {
            let mut v = Vec.with_capacity(n);
            for i in 0..n { v.push(i -% 1); }
            v.map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)
        }
    "#;
    let wrapping = emit_wasm_module(&parse_module(source).unwrap(), &Default::default()).unwrap();
    assert!(wrapping.simd_loops_vectorized > 0);
    run_in_v8(
        &wrapping.bytes,
        "for (const n of [8n, 9n]) {
            let sum = 7n;
            for (let i = 0n; i < n; ++i) sum += (i - 1n) * 3n + 1n;
            assert.equal(f.total(n), bits(sum));
        }",
    );

    let checked = source.replace("x *% 3 +% 1", "x * 3 + 1");
    let checked = emit_wasm_module(&parse_module(&checked).unwrap(), &Default::default()).unwrap();
    assert_eq!(checked.simd_loops_vectorized, 0);
    run_in_v8(
        &checked.bytes,
        "assert.throws(() => f.total(9n), /unreachable/);",
    );
}

#[test]
fn wasm_allocations_past_4gib_trap_instead_of_wrapping() {
    let heap_wrap = r#"module heap_wrap
fn scratch(cap: u64, i: u64) -> u64 { let mut v = Vec.with_capacity(cap); v.push(i); v[0] }
pub fn run(cap: u64) -> u64 {
    let mut keep: Vec<u64> = [];
    for i in 0..32 { keep.push(1000 + i); }
    let mut s: u64 = 0;
    for i in 0..34 { s += scratch(cap, i); }
    let mut t: u64 = 0;
    for x in keep { t += x; }
    t * 1000 + s
}
pub fn hold(n: u64, cap: u64) -> u64 {
    let mut v = Vec.with_capacity(cap);
    v.push(n);
    if n == 0 { return 0; }
    hold(n - 1, cap) + v[0]
}
fn main() -> u64 { run(16777212) }
"#;
    let wasm = emit_wasm_module(&parse_module(heap_wrap).unwrap(), &Default::default()).unwrap();
    run_in_v8(
        &wasm.bytes,
        r#"
        const fresh = () => new WebAssembly.Instance(wasm, { env }).exports;
        assert.equal(fresh().run(16n), 32496561n);
        assert.equal(fresh().main(), 32496561n);
        assert.equal(fresh().hold(33n, 16n), 561n);
        const full = fresh();
        assert.throws(() => full.hold(33n, 16777212n), /unreachable/);
        assert.equal(full.main(), 32496561n);
        "#,
    );

    let vec_cap = r#"module vec_cap
pub fn run(n: u64) -> u64 {
    let mut a = Vec.with_capacity(n);
    let mut b = Vec.with_capacity(4);
    a.push(100); a.push(200);
    b.push(1);
    b[0] * 1000 + a[0] + a.len()
}
fn main() -> u64 {
    let mut a = Vec.with_capacity(536870912);
    let mut b = Vec.with_capacity(4);
    a.push(100); a.push(200);
    b.push(1);
    b[0] * 1000 + a[0] + a.len()
}
"#;
    let wasm = emit_wasm_module(&parse_module(vec_cap).unwrap(), &Default::default()).unwrap();
    run_in_v8(
        &wasm.bytes,
        r#"
        const fresh = () => new WebAssembly.Instance(wasm, { env }).exports;
        assert.equal(fresh().run(4n), 1102n);
        assert.throws(() => fresh().main(), /unreachable/);
        assert.throws(() => fresh().run(536870912n), /unreachable/);
        assert.throws(() => fresh().run(4294967297n), /unreachable/);
        assert.throws(() => fresh().run(2305843009213693953n), /unreachable/);
        "#,
    );

    let strbuf_cap = r#"module strbuf_cap
pub fn cap(n: u64) -> u64 {
    let mut b = StrBuf.with_capacity(n);
    let mut c = StrBuf.with_capacity(8);
    c.push_str("AAAAAAAA");
    for i in 0..40 { b.push_byte(66); }
    let s = c.as_str();
    s.count_byte(65) * 100 + b.len()
}
fn main() -> u64 { cap(4294967290) }
"#;
    let wasm = emit_wasm_module(&parse_module(strbuf_cap).unwrap(), &Default::default()).unwrap();
    run_in_v8(
        &wasm.bytes,
        r#"
        const fresh = () => new WebAssembly.Instance(wasm, { env }).exports;
        assert.equal(fresh().cap(16n), 840n);
        assert.throws(() => fresh().main(), /unreachable/);
        "#,
    );
}
