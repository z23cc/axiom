//! Run `cargo test --test generated_backend_matrix -- --nocapture` for seeds and skips.
//! The default corpus is 16 consecutive u64 seeds starting at 0 (wrapping at u64::MAX).
//! Replay one case on all engines, or append a test name to select one:
//! `AXIOM_MATRIX_SEED=9 AXIOM_MATRIX_CASES=1 cargo test --test generated_backend_matrix`.
//! Only a missing executable or an unsupported JIT host skips its own backend.

#[path = "generated_backend_matrix/compositions.rs"]
mod compositions;
#[path = "support/engines.rs"]
mod engines;
#[path = "generated_backend_matrix/generator.rs"]
mod generator;
#[path = "generated_backend_matrix/guards.rs"]
mod guards;
mod support;
#[path = "generated_backend_matrix/typed.rs"]
mod typed;

use std::env;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

fn setting(name: &str, default: u64) -> u64 {
    match env::var(name) {
        Ok(s) => s
            .parse()
            .unwrap_or_else(|_| panic!("{name} must be a decimal u64")),
        Err(env::VarError::NotPresent) => default,
        Err(e) => panic!("{name}: {e}"),
    }
}

fn typed_seeds() -> impl Iterator<Item = u64> {
    let start = setting("AXIOM_MATRIX_SEED", 0);
    let count = setting("AXIOM_MATRIX_CASES", 32);
    assert!(count > 0);
    (0..count).map(move |n| start.wrapping_add(n))
}

fn matrix(backend: &str, run: impl Fn(&str) -> String) {
    if env::var_os("AXIOM_GUARDS").is_some() {
        assert!(
            env::var_os("AXIOM_TYPED").is_none() && env::var_os("AXIOM_COMPOSITIONS").is_none()
        );
        return guards::check(backend, run);
    }
    if env::var_os("AXIOM_TYPED").is_some() {
        assert!(env::var_os("AXIOM_COMPOSITIONS").is_none());
        for seed in typed_seeds() {
            typed::check(backend, seed, &run);
        }
        return;
    }
    if env::var_os("AXIOM_COMPOSITIONS").is_some() {
        return compositions::check(backend, run);
    }
    let first = setting("AXIOM_MATRIX_SEED", 0);
    let count = setting("AXIOM_MATRIX_CASES", 16);
    assert!(count > 0, "AXIOM_MATRIX_CASES must be positive");
    for offset in 0..count {
        let seed = first.wrapping_add(offset);
        let (source, expected) = generator::program(seed);
        // Print before execution so a build failure, timeout or trap is replayable too.
        eprintln!(
            "{backend} expected {expected} | AXIOM_MATRIX_SEED={seed} AXIOM_MATRIX_CASES=1 cargo test --test generated_backend_matrix {backend}"
        );
        assert_eq!(
            run(&source),
            expected.to_string(),
            "{backend} seed={seed}\n{source}"
        );
    }
}

fn available(backend: &str, tool: &str) -> bool {
    match Command::new(tool).arg("--version").output() {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            assert!(
                env::var_os("AXIOM_COMPOSITIONS").is_none()
                    && env::var_os("AXIOM_TYPED").is_none()
                    && env::var_os("AXIOM_GUARDS").is_none(),
                "{backend} requires {tool}"
            );
            eprintln!("SKIP {backend}: {tool} not found");
            false
        }
        Err(e) => panic!("cannot run {tool}: {e}"),
        Ok(out) => {
            assert!(out.status.success(), "{tool} --version: {out:?}");
            true
        }
    }
}

fn cli_result(source: &str, args: &[&str], marker: &str) -> String {
    let (out, _) = support::cli(source, args, 0);
    let line = out.trim_end().lines().last().unwrap_or_default();
    assert!(line.contains(marker), "missing {marker}: {out}\n{source}");
    line.split_whitespace().last().unwrap().to_owned()
}

#[test]
fn interpreter() {
    matrix("interpreter", |s| {
        cli_result(s, &["run"], "Deterministic World")
    });
}

#[test]
fn jit() {
    if engines::ENGINES.len() == 1 {
        assert!(
            env::var_os("AXIOM_COMPOSITIONS").is_none()
                && env::var_os("AXIOM_TYPED").is_none()
                && env::var_os("AXIOM_GUARDS").is_none(),
            "matrix requires JIT support"
        );
        eprintln!("SKIP jit: requires macOS arm64 or Linux x86_64");
        return;
    }
    matrix("jit", |s| cli_result(s, &["run", "--jit"], "JIT"));
}

#[test]
fn native() {
    // Follow codegen_llvm::link_llvm_file's compiler selection.
    let homebrew = "/opt/homebrew/opt/llvm/bin/clang";
    let clang = if Path::new(homebrew).exists() {
        homebrew
    } else {
        "clang"
    };
    if available("native", clang) {
        let args = ["build", "--target", "native", "-o", "./program", "--run"];
        matrix("native", |s| cli_result(s, &args, "[Axiom Native]"));
    }
}

#[test]
fn wasm() {
    if available("wasm", "node") {
        // V8 exposes the u64 result as a signed i64 BigInt.
        matrix("wasm", |s| {
            engines::wasm(
                s,
                r#"
            const value = require('node:vm').runInNewContext('main()', {main}, {timeout: 5000});
            process.stdout.write(BigInt.asUintN(64, value).toString());
        "#,
            )
        });
    }
}
