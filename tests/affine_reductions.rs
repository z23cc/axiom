//! Moving an affine map out of a sum must preserve the seed, the kept elements and any faults.
#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::codegen_wasm::emit_wasm_module;
use axiom::parser::parse_module;
use engines::{runs, ENGINES};
use std::io::Write;
use std::process::{Command, Stdio};

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

fn run_in_v8(source: &str, check: &str) {
    let wasm = emit_wasm_module(&parse_module(source).unwrap(), &Default::default()).unwrap();
    let script = r#"
        const assert = require('node:assert/strict');
        const env = {rpc_call: () => 0n, clock_now: () => 0n, console_i64: () => {}};
        const wasm = new WebAssembly.Module(require('node:fs').readFileSync(0));
        const {main} = new WebAssembly.Instance(wasm, {env}).exports;
    "#;
    let mut child = Command::new("node")
        .args(["-e", &format!("{script}\n{check}")])
        .stdin(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    child.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    assert!(child.wait().unwrap().success(), "{source}");
}

const SUMS: &str = r#"
    fn filtered(n: u64, step: u64, start: u64) -> u64 {
        let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(i *% step +% start); }
        v.filter(|x| x % 2 == 0)
         .map(|x| (x +% 5) *% 18446744073709551613)
         .fold(18446744073709551612, |a, y| a +% y)
    }
    fn signed(n: u64) -> i64 {
        let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(i -% 7); }
        v.filter(|x| x < -1).map(|x| x *% -3 +% 1).fold(-7, |a, y| a +% y)
    }
    fn consecutive(n: u64) -> u64 {
        let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(i); }
        let mut acc = v.map(|x| x *% 5 +% 1).fold(13, |a, y| a +% y);
        for j in 0..v.len() {
            let x = v.get(j);
            if x < 8 {} else { acc = acc +% (x *% 3 +% 2); }
        }
        if acc < 100 { return acc; }
        acc ^ 42
    }
    fn nested(n: u64) -> u64 {
        let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(i); }
        let mut total = 0;
        for pass in 0..3 {
            let s = v.filter(|x| (x & 7) == 3).map(|x| x *% 3 +% 5)
                     .fold(pass, |a, y| a +% y);
            total = total +% s;
        }
        total
    }
"#;

#[test]
fn affine_sums_match_element_by_element_arithmetic() {
    let mut cases = Vec::new();
    for n in [0u64, 1, 2, 15, 16, 17, 33, 257] {
        // All even, all odd, and alternating across the sign bit.
        for (step, start) in [(2, 0), (2, 1), ((1 << 63) + 1, u64::MAX - 1)] {
            let sum = (0..n)
                .map(|i| i.wrapping_mul(step).wrapping_add(start))
                .filter(|x| x % 2 == 0)
                .fold(u64::MAX - 3, |a, x| {
                    a.wrapping_add(x.wrapping_add(5).wrapping_mul(u64::MAX - 2))
                });
            cases.push(format!("filtered({n}, {step}, {start}) == {sum}"));
        }
        let signed = (0..n as i64)
            .map(|i| i - 7)
            .filter(|&x| x < -1)
            .fold(-7i64, |a, x| {
                a.wrapping_add(x.wrapping_mul(-3).wrapping_add(1))
            });
        cases.push(format!("signed({n}) == {signed}"));

        let first = (0..n).fold(13u64, |a, x| a.wrapping_add(x * 5 + 1));
        let second = (8..n).fold(first, |a, x| a.wrapping_add(x * 3 + 2));
        let result = if second < 100 { second } else { second ^ 42 };
        cases.push(format!("consecutive({n}) == {result}"));

        let nested = (0..3u64).fold(0u64, |total, pass| {
            let sum = (0..n)
                .filter(|x| x & 7 == 3)
                .fold(pass, |a, x| a.wrapping_add(x * 3 + 5));
            total.wrapping_add(sum)
        });
        cases.push(format!("nested({n}) == {nested}"));
    }
    let checks: String = cases
        .iter()
        .enumerate()
        .map(|(i, condition)| format!("if {condition} {{}} else {{ return {}; }}\n", i + 1))
        .collect();
    let source = format!("module m\n{SUMS}\nfn main() -> u64 {{ {checks} 0 }}");
    runs(&source, ENGINES, "0");
    runs(&source, &[LLVM], "0");
    run_in_v8(&source, "assert.equal(main(), 0n);");
}

#[test]
fn checked_maps_and_sums_fault_only_on_kept_elements() {
    for (skip, map, add, traps) in [
        (0, "x + 1", "+%", true),
        (u64::MAX, "x + 1", "+%", false),
        (0, "x *% 3 +% 1", "+", true),
    ] {
        let source = format!(
            "module m
             fn sum(skip: u64) -> u64 {{
                 let mut v = Vec.with_capacity(17);
                 for i in 0..17 {{ v.push(if i == 5 {{ 18446744073709551615 }} else {{ i }}); }}
                 v.filter(|x| x != skip).map(|x| {map}).fold(7, |a, y| a {add} y)
             }}
             fn main() -> u64 {{ sum({skip}) }}"
        );
        if !traps {
            let sum = (0..17u64)
                .filter(|&i| i != 5)
                .fold(7u64, |a, x| a.wrapping_add(x + 1));
            runs(&source, ENGINES, &sum.to_string());
            runs(&source, &[LLVM], &sum.to_string());
            run_in_v8(&source, &format!("assert.equal(main(), {sum}n);"));
            continue;
        }
        let engines = ENGINES
            .iter()
            .map(|args| (*args, if args.len() == 1 { 2 } else { 1 }));
        for (args, exit) in engines.chain([(LLVM, 101)]) {
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains("overflow"),
                "{args:?}: {source}\n{out}{err}"
            );
        }
        run_in_v8(&source, "assert.throws(() => main(), /unreachable/);");
    }
}

#[test]
fn wasm_prefix_respects_signed_limits_and_only_reads_available_operands() {
    for (body, call, expected) in [
        (
            "fn sum(v: Vec<u64>, start: u64, stop: i64) -> u64 {
                let mut i = start;
                let mut a: u64 = 7;
                while i < stop { a = a +% (v.get(i) *% 3); i = i +% 1; }
                a
            }",
            "sum(v, 9223372036854775807, -9223372036854775807)",
            7,
        ),
        (
            "fn sum(v: Vec<u64>, n: u64) -> u64 {
                let mut i = 0;
                let mut a: u64 = 0;
                while i < n {
                    let x = v.get(i);
                    let j = i +% 1;
                    if j < 2 { a = a +% (x *% 3 +% 1); }
                    i = j;
                }
                a
            }",
            "sum(v, 2)",
            4,
        ),
        (
            "fn sum(v: Vec<u64>) -> u64 {
                let mut i = 0;
                let mut a: u64 = 0;
                while i < 4 {
                    let x = v.get(i);
                    if x < 4 { a = a +% (x *% 3 +% 1); }
                    i = i +% 1;
                }
                a
            }",
            "sum(v)",
            16,
        ),
    ] {
        let source =
            format!("module bounds\n{body}\nfn main() -> u64 {{ let v = [1,1,1,1]; {call} }}");
        run_in_v8(&source, &format!("assert.equal(main(), {expected}n);"));
    }
}
