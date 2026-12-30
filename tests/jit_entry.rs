#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

mod support;

use support::cli;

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
        fn wide() -> Big { Big { a: 1, b: 2, c: 3, d: 4, e: 5 } }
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
