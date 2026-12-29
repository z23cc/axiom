#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

mod support;

use axiom::codegen_arm64::compile_to_arm64_jit_words;
use axiom::codegen_x86_64::{compile_to_x86_64_jit_bytes, compile_to_x86_64_obj_bytes};
use axiom::parser::parse_module;
use std::collections::BTreeSet;

const SOURCE: &str = r#"module map_batch
fn update(mut dst: Vec, a: Vec, b: Vec, n: u64) -> u64 {
    for i in 1..n { dst.set(i, a.get(i) + b.get(i)); }
    dst.sum()
}
fn main() -> u64 {
    let mut a = Vec.new();
    let mut b = Vec.new();
    let mut dst = Vec.new();
    for i in 0..20 {
        a.push(if i == 10 { 11 } else { 8 });
        b.push(2);
        dst.push(5);
    }
    update(mut dst, a, b, 20)
}
"#;

#[test]
fn native_modes_keep_their_own_simd_eligibility() {
    let m = parse_module(SOURCE).unwrap();
    assert_eq!(
        compile_to_arm64_jit_words(&m)
            .unwrap()
            .simd_loops_vectorized,
        1
    );
    assert_eq!(
        compile_to_x86_64_jit_bytes(&m)
            .unwrap()
            .simd_loops_vectorized,
        1
    );
    // The x86 object emitter uses scalar Vec code, even though selection
    // recognized a VecMap2 candidate with runtime support.
    let (_, calls, _, _, simd) = compile_to_x86_64_obj_bytes(&m, &BTreeSet::new()).unwrap();
    assert_eq!(simd, 0);
    assert!(!calls
        .iter()
        .any(|(_, name)| name.starts_with("axiom_checked_map")));
}

#[test]
fn checked_and_wrapping_maps_match_across_engines() {
    let overflow = SOURCE.replace("{ 11 }", "{ 18446744073709551615 }");
    let sub = SOURCE.replace(" + b.get", " - b.get");
    let underflow = sub.replace("== 10 { 11 }", "== 19 { 0 }");
    for (program, expected) in [
        (SOURCE.to_owned(), Ok(198)),
        (sub, Ok(122)),
        (overflow.clone(), Err("overflow")),
        // Arithmetic in a valid prefix precedes later out-of-bounds reads.
        (overflow.replace("a, b, 20)", "a, b, 21)"), Err("overflow")),
        // On a single iteration the add precedes the destination check.
        (
            overflow.replace("dst.push(5);", "if i < 10 { dst.push(5); }"),
            Err("overflow"),
        ),
        (overflow.replace(" + b.get", " +% b.get"), Ok(186)),
        (underflow.clone(), Err("underflow")),
        (underflow.replace(" - b.get", " -% b.get"), Ok(111)),
    ] {
        for (args, fault_code) in [
            (&["run"][..], 2),
            (&["run", "--jit"], 1),
            #[cfg(target_os = "macos")]
            (&["build", "--fast", "-o", "./app", "--run"], 101),
            #[cfg(target_os = "linux")]
            (
                &["build", "--target", "x86_64-fast", "-o", "./app", "--run"],
                101,
            ),
            (&["build", "-o", "./app", "--run"], 101),
        ] {
            let (out, err) = support::cli(
                &program,
                args,
                if expected.is_ok() { 0 } else { fault_code },
            );
            let msg = format!("{args:?}: {out} {err}");
            match expected {
                Ok(n) => assert!(out.trim_end().ends_with(&format!(" {n}")), "{msg}"),
                Err(fault) => assert!(msg.contains(fault), "{msg}"),
            }
        }
    }
}

#[test]
fn jit_map_checks_the_first_invalid_read_or_write() {
    // Only run bounds failures in child processes. Native bounds checks exit.
    let overflow = SOURCE.replace("{ 11 }", "{ 18446744073709551615 }");
    for (program, expected) in [
        (
            overflow.replace("b.push(2);", "if i < 10 { b.push(2); }"),
            "Vec index 10 out of bounds (len=10)",
        ),
        (
            SOURCE.replace("dst.push(5);", "if i < 10 { dst.push(5); }"),
            "Vec set index 10 out of bounds (len=10)",
        ),
        (
            SOURCE.replace("a, b, 20)", "a, b, 30)"),
            "Vec index 20 out of bounds (len=20)",
        ),
    ] {
        let (out, err) = support::cli(&program, &["run", "--jit"], 102);
        assert!(err.contains(expected), "{program} {out} {err}");
    }
}
