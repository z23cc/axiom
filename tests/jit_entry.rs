#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use crate::engines;
use crate::support;

use std::collections::BTreeSet;
use std::{fs, path::Path};
use support::cli;

/// The names of runtime functions in the passes and backends that can emit a call for the JIT,
/// and in the `extern` functions of the standard library.
fn runtime_names() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = vec![
        root.join("crates/axiom-core/src/opt"),
        root.join("crates/axiom-ssa/src/opt"),
        root.join("crates/axiom-ssa/src/backend"),
        root.join("crates/axiom-direct/src/backend"),
        root.join("crates/axiom-ai/src/backend"),
        root.join("src/stdlib"),
    ];
    let mut names = BTreeSet::new();
    while let Some(path) = paths.pop() {
        // These emit no code for the JIT, and `jit_rt.rs` has the list that is checked.
        let stem = path.file_stem().unwrap().to_str().unwrap();
        if [
            "codegen_llvm",
            "codegen_wasm",
            "codegen_metal",
            "native_obj",
            "jit_rt",
        ]
        .contains(&stem)
        {
            continue;
        }
        if path.is_dir() {
            paths.extend(fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let found: Vec<&str> = if path.extension().is_some_and(|e| e == "ax") {
            let externs = text.split("extern fn ").skip(1);
            externs.filter_map(|s| s.split('(').next()).collect()
        } else {
            // A name is a whole string literal. Object files have it with a `_` before it.
            let parts = text.split('"');
            parts.map(|s| s.strip_prefix('_').unwrap_or(s)).collect()
        };
        for name in found {
            let is_name = name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            // A name that ends with `_` is a prefix.
            if is_name && name.starts_with("axiom_") && !name.ends_with('_') {
                names.insert(name.to_string());
            }
        }
    }
    names
}

#[test]
fn the_jit_knows_every_runtime_function_that_is_lowered() {
    // No call for the JIT has these names.
    let not_for_the_jit = [
        "axiom_fault",          // Object files only. The JIT has fault stubs of its own.
        "axiom_io_set_args",    // The start of an executable.
        "axiom_print_ret_bool", // The end of an executable, which prints what `main` returns.
        "axiom_print_ret_f64",
        "axiom_print_ret_i64",
        "axiom_print_ret_u64",
        "axiom_program_end",       // There, too: it waits for the tasks.
        "axiom_strbuf_push_bytes", // `strbuf_borrow.rs` matches it. Only LLVM calls it.
    ];
    let names = runtime_names();
    for name in [
        "axiom_out_str",
        "axiom_str_eq_slice",
        "axiom_console_end",
        "axiom_table_insert",
        "axiom_json_parse",
    ] {
        assert!(names.contains(name), "the search missed {name}");
    }
    let unknown: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| axiom::jit_rt::lookup_jit_runtime_symbol(name).is_none())
        .collect();
    assert_eq!(unknown, not_for_the_jit);
}

#[test]
fn out_and_slices_of_texts_run_on_the_jit() {
    let source = r#"module out
        fn main() -> u64 uses { Out, Io } {
            Out.reset();
            Out.str("ab");
            Out.u64(42);
            Out.byte(10);
            Out.slice("xyzzy", 1, 3);
            let s = Out.snapshot();
            if Out.len() != 8 || s != "ab42\nyzz" { return 1; }
            if !s.slice_eq(5, 8, "yzz") || s.slice_eq(0, 2, "ax") { return 2; }
            if !s.slices_eq(6, 7, 7, 8) || s.slices_eq(0, 1, 1, 2) { return 3; }
            if !Out.write_file("out.txt") || Io.read_file("out.txt").unwrap_or("") != s { return 4; }
            if !Out.write_exec_file("out.bin") || Io.read_file("out.bin").unwrap_or("") != s { return 5; }
            if Io.read_sibling("main.ax", "main", 0, 4).len() == 0 { return 6; }
            42
        }"#;
    engines::runs(source, engines::ENGINES, "42");
}

fn assert_entry(source: &str, name: &str, expected: &str) {
    for args in [&["run", "--fn", name][..], &["run", "--jit", "--fn", name]] {
        let (out, _) = cli(source, args, 0);
        let (_, value) = out.trim_end().rsplit_once("=> ").unwrap();
        assert_eq!(value, expected, "{args:?}: {out}");
    }
}

#[test]
fn named_jit_entry_uses_its_own_contract_and_result() {
    let source = "module entry
        fn other() -> u64 ensures |r| { r == 7 } { 7 }
        fn main() -> u64 ensures |r| { r == 42 } { 42 }";
    assert_entry(source, "other", "7");
    let (out, _) = cli(source, &["run", "--jit", "--fn=other"], 0);
    assert!(out.trim_end().ends_with("=> 7"), "{out}");
    let (out, _) = cli(source, &["run", "--jit"], 0);
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}

#[test]
fn changing_the_entry_keeps_internal_calls_and_return_types_intact() {
    use axiom::codegen_arm64::JitValue;
    use axiom::codegen_x86_64::jit_run_native_entry;

    let source = "module entry
        type Temp = i64;
        fn base() -> u64 { 7 }
        fn main() -> u64 { base() + 35 }
        fn via_main() -> bool { main() == 42 }
        fn temp() -> Temp { -17 }
        fn rate() -> f64 { 2.125 }
        type Void = unit;
        fn done() -> Void {}";
    let module = axiom::parser::parse_module(source).unwrap();
    // Reuse the same function cache as the selected symbol and return type change.
    for (entry, expected) in [
        ("main", JitValue::U64(42)),
        ("base", JitValue::U64(7)),
        ("via_main", JitValue::Bool(true)),
        ("temp", JitValue::I64(-17)),
        ("rate", JitValue::F64(2.125)),
        ("main", JitValue::U64(42)),
    ] {
        let result = jit_run_native_entry(&module, entry).unwrap();
        assert_eq!(result.value, expected, "{entry}");
    }
    assert_entry(source, "via_main", "true");
    assert_entry(source, "done", "()");
}

#[test]
fn named_entry_does_not_require_a_main() {
    assert_entry("module entry\nfn only() -> i64 { -7 }", "only", "-7");
}

#[test]
fn invalid_jit_entry_never_runs_main() {
    let source = "module entry
        fn needs_arg(x: u64) -> u64 { x }
        fn main() -> u64 { 42 }";
    for (name, expected) in [
        ("missing", "unknown function 'missing'"),
        ("needs_arg", "function 'needs_arg' expects 1 args, got 0"),
    ] {
        let (out, err) = cli(source, &["run", "--jit", "--fn", name], 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains(expected), "{err}");
    }
    for (args, expected) in [
        (&["run", "--jit", "--fn"][..], "--fn needs a value"),
        (&["run", "--fn", "--jit"], "--fn needs a value"),
        (&["run", "--jit", "--fn="], "--fn needs a value"),
        (
            &["run", "--jit", "--fn", "main", "--fn=missing"],
            "--fn may only be given once",
        ),
    ] {
        let (out, err) = cli(source, args, 2);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains(expected), "{err}");
    }
}

#[test]
fn jit_rejects_aggregate_result_instead_of_calling_without_a_return_buffer() {
    let source = "module entry
        struct Big { a: u64, b: u64, c: u64, d: u64, e: u64 }
        fn wide() -> Big { new Big { a: 1, b: 2, c: 3, d: 4, e: 5 } }
        fn main() -> u64 { 42 }";
    let (out, err) = cli(source, &["run", "--jit", "--fn", "wide"], 1);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("unsupported return type 'Big'"), "{err}");
    let main = source.replace("fn main() -> u64 { 42 }", "fn main() -> Big { wide() }");
    let (_, err) = cli(&main, &["run", "--jit"], 1);
    assert!(err.contains("unsupported return type 'Big'"), "{err}");
}

#[test]
fn jit_proves_entry_preconditions_before_execution() {
    // The modular contract allows 0 and 1. The CLI cannot establish that
    // the selected entry's call always gets 1, and the interpreter gets 0.
    let source = "module entry
        fn provider() -> u64 ensures |r| { r <= 1 } { 0 }
        fn blocked() -> u64 requires { provider() == 1 } { 7 }
        fn allowed() -> u64 requires { 1 < 2 } { 8 }";
    assert_entry(source, "allowed", "8");
    let (out, err) = cli(source, &["run", "--fn", "blocked"], 1);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("requires violated") && err.contains("provider() == 1"),
        "{err}"
    );
    let (out, err) = cli(source, &["run", "--jit", "--fn", "blocked"], 2);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("cannot establish requires for JIT entry 'blocked'"),
        "{err}"
    );
}

#[test]
fn contradictory_preconditions_block_the_entire_module_before_execution() {
    let source = "module entry
        fn blocked() -> u64 requires { true, false } ensures |r| { r == 7 } { 7 }
        fn allowed() -> u64 requires { 1 < 2 } { 8 }
        fn main() -> u64 requires { false } { 42 }";
    for name in ["blocked", "main", "allowed"] {
        for args in [&["run", "--fn", name][..], &["run", "--jit", "--fn", name]] {
            let (out, err) = cli(source, args, 2);
            assert_eq!(
                out.matches("UNSATISFIABLE_PRECONDITION").count(),
                2,
                "{out}"
            );
            assert!(!out.contains("=>"), "{out}");
            assert!(err.is_empty(), "{err}");
        }
    }
}
