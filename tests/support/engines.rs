//! Programs that have the same value on every engine, or that no engine runs.
use crate::support::{cli, workspace, write_files};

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
    wasm_gives(source, value);
}

#[allow(dead_code)]
pub fn wasm_gives(source: &str, value: u64) {
    assert_eq!(wasm_main(source), value.to_string(), "Wasm: {source}");
}

/// `main` traps on Wasm, which gives no reason.
#[allow(dead_code)]
pub fn traps(source: &str) {
    let throws = "require('node:assert/strict').throws(main, WebAssembly.RuntimeError);";
    wasm(source, throws);
}

/// The result of `main` on Wasm.
#[allow(dead_code)]
pub fn wasm_main(source: &str) -> String {
    wasm(source, "process.stdout.write(main().toString());")
}

/// What the JavaScript `code` prints, which can call `main` and each function in `exports`.
#[allow(dead_code)]
pub fn wasm(source: &str, code: &str) -> String {
    let module = axiom::parser::parse_module(source).unwrap();
    wasm_module(&module, source, code)
}

/// `agree` for a program that also has `files`.
#[allow(dead_code)]
pub fn agree_in(source: &str, files: &[(&str, &str)], value: u64) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    runs_in(source, files, ALL, &value.to_string());
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("axiom-wasm-{}-{id}", std::process::id()));
    write_files(&root, files);
    write_files(&root, &[("main.ax", source)]);
    let program = axiom::workspace::load_workspace(&root.join("main.ax"));
    std::fs::remove_dir_all(root).unwrap();
    let print = "process.stdout.write(main().toString());";
    let found = wasm_module(&program.unwrap().merged, source, print);
    assert_eq!(found, value.to_string(), "Wasm: {source}");
}

#[allow(dead_code)]
fn wasm_module(module: &axiom::ast::Module, source: &str, code: &str) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let wasm = axiom::codegen_wasm::emit_wasm_module(module, &Default::default())
        .unwrap_or_else(|e| panic!("{e}: {source}"));
    let script = format!(
        "const env = {{ rpc_call: () => 0n, clock_now: () => 0n, console_str: () => {{}} }};
         const wasm = new WebAssembly.Module(require('node:fs').readFileSync(0));
         const {{ exports }} = new WebAssembly.Instance(wasm, {{ env }});
         const {{ main }} = exports;
         {code}"
    );
    let mut child = Command::new("node")
        .args(["-e", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    child.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "Wasm: {source}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

pub fn runs(source: &str, engines: &[&[&str]], value: &str) {
    runs_in(source, &[], engines, value);
}

/// `runs` for a program that also has `files`.
pub fn runs_in(source: &str, files: &[(&str, &str)], engines: &[&[&str]], value: &str) {
    for args in engines {
        let (out, _) = workspace(source, files, args, 0);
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
