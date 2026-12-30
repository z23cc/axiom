//! Programs that have the same value on every engine, or that no engine runs.
use crate::support::cli;

#[allow(dead_code)]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
pub const ENGINES: &[&[&str]] = &[&["run"], &["run", "--jit"]];
#[allow(dead_code)]
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
pub const ENGINES: &[&[&str]] = &[&["run"]];

/// Every engine that a command can start on this host. `agree` adds Wasm.
#[allow(dead_code)]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
pub const ALL: &[&[&str]] = &[
    &["run"],
    &["run", "--jit"],
    &["build", "--fast", "-o", "./prog", "--run"],
    &["build", "--target", "native", "-o", "./prog", "--run"],
];
#[allow(dead_code)]
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
pub const ALL: &[&[&str]] = &[
    &["run"],
    &["build", "--target", "native", "-o", "./prog", "--run"],
];

/// `main` returns `value` on every engine of `ALL` and on Wasm.
#[allow(dead_code)]
pub fn agree(source: &str, value: u64) {
    runs(source, ALL, &value.to_string());
    wasm(source, &format!("equal(main(), {value}n)"));
}

/// `main` traps on Wasm, which gives no reason.
#[allow(dead_code)]
pub fn traps(source: &str) {
    wasm(source, "throws(main, WebAssembly.RuntimeError)");
}

fn wasm(source: &str, assertion: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let module = axiom::parser::parse_module(source).unwrap();
    let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default())
        .unwrap_or_else(|e| panic!("{e}: {source}"));
    let script = format!(
        "const env = {{rpc_call: () => 0n, clock_now: () => 0n, console_i64: () => {{}}}};
         const wasm = new WebAssembly.Module(require('node:fs').readFileSync(0));
         const {{main}} = new WebAssembly.Instance(wasm, {{env}}).exports;
         require('node:assert/strict').{assertion};"
    );
    let mut child = Command::new("node")
        .args(["-e", &script])
        .stdin(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    child.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    assert!(child.wait().unwrap().success(), "Wasm: {source}");
}

pub fn runs(source: &str, engines: &[&[&str]], value: &str) {
    for args in engines {
        let (out, _) = cli(source, args, 0);
        assert!(
            out.trim_end().ends_with(&format!(" {value}")),
            "{args:?}: {source}\n{out}"
        );
    }
}

/// The report of `axiom check`, which has an error `code`.
#[allow(dead_code)] // Not every test file has a program that is refused.
pub fn refused(source: &str, code: &str) -> String {
    let (out, _) = cli(source, &["check"], 2);
    assert!(out.contains(&format!("[{code}]")), "{source}\n{out}");
    out
}
