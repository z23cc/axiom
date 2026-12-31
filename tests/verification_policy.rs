use crate::support;

use serde_json::Value;
use support::cli;

fn check_policy(source: &str, status: &str, proven: usize, failed: usize) -> Value {
    let ok = status == "OK";
    let exit = if ok { 0 } else { 2 };
    let (out, _) = cli(source, &["check", "--json"], exit);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], status, "{report}");

    let (out, _) = cli(source, &["check", "--incremental", "--json"], exit);
    let summary: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(summary["ok"], ok, "{summary}");
    assert_eq!(summary["proven"], proven, "{summary}");
    assert_eq!(summary["failed"], failed, "{summary}");

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    cli(source, &["run", "--jit"], exit);
    cli(source, &["build", "-o", "./program"], exit);
    report["tier1_verifications"].clone()
}

#[test]
fn successful_check_can_have_no_proven_functions() {
    let source = "module policy\nfn main() -> u64 { 7 }";
    let proofs = check_policy(source, "OK", 0, 0);
    assert_eq!(proofs[0]["status"], "UNCHECKED");
    cli(source, &["run"], 0);
}

#[test]
fn passing_check_distinguishes_zero_obligations_from_a_proof() {
    let source = "module policy
        fn plain() -> u64 { 42 }
        fn main() -> u64 ensures |r| { r == 7 } { 7 }";
    let proofs = check_policy(source, "OK", 1, 0);
    let entries = proofs.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for (name, status, count) in [("plain", "UNCHECKED", 0), ("main", "PROVEN", 1)] {
        let prefix = format!("policy.{name}#");
        let entry = entries
            .iter()
            .find(|p| p["symbol"].as_str().unwrap().starts_with(&prefix))
            .unwrap();
        assert_eq!(entry["status"], status, "{entry}");
        assert_eq!(entry["obligations_checked"], count, "{entry}");
        assert_eq!(entry["obligations_proven"], count, "{entry}");
    }
    cli(source, &["run"], 0);
}

#[test]
fn fallback_requires_interpretation_and_still_checks_the_postcondition() {
    // Str.contains is executable but unsupported by the SMT encoder.
    let source = r#"module policy
        fn main() -> u64 ensures |r| { Str.contains("a", "a") } { 7 }"#;
    let proofs = check_policy(source, "FALLBACK_SIM", 0, 1);
    assert_eq!(proofs[0]["status"], "FALLBACK_SIM");
    let (out, _) = cli(source, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 7"), "{out}");

    let invalid = r#"module policy
        fn main() -> u64 ensures |r| { Str.contains("a", "b") } { 7 }"#;
    let (_, err) = cli(invalid, &["run"], 1);
    assert!(err.contains("ensures violated"), "{err}");
}

#[test]
fn failed_proof_blocks_execution_even_outside_the_entry_point() {
    let source = "module policy
        fn wrong() -> u64 ensures |r| { r == 8 } { 7 }
        fn main() -> u64 { 42 }";
    let proofs = check_policy(source, "PROOF_FAILED", 0, 1);
    assert!(proofs.as_array().unwrap().iter().any(|p| {
        p["status"] == "PROOF_FAILED" && p["counterexample"]["fault"] == "postcondition_violated"
    }));
    cli(source, &["run"], 2);
}

#[test]
fn unchecked_caller_still_enforces_the_callees_preconditions() {
    // The proof of identity assumes both preconditions. A compiler must not use
    // those assumptions to optimize away the checks on an unverified call.
    let bad = "module policy
        fn identity(x: u64) -> u64
            requires { x > 0, x < 5 }
            ensures |r| { r == x }
        { x }
        fn main() -> u64 { identity(7) }";
    let good = bad.replace("identity(7)", "identity(4)");
    let (out, _) = cli(bad, &["check", "--incremental", "--json"], 0);
    let summary: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(summary["proven"], 1, "{summary}");
    let (_, error) = cli(bad, &["run"], 1);
    assert!(error.contains("requires violated"), "{error}");

    for (args, exit) in [
        (
            &["build", "--target", "native", "-o", "./program", "--run"][..],
            102,
        ),
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        (&["run", "--jit"], 1),
    ] {
        cli(bad, args, exit);
        let (out, _) = cli(&good, args, 0);
        assert!(out.trim_end().ends_with(" 4"), "{args:?}: {out}");
    }
}

#[test]
fn wasm_traps_on_an_unchecked_call_even_with_no_postcondition() {
    let source = "module policy
        fn identity(x: u64) -> u64 requires { x < 5 } { x }
        fn main() -> u64 { identity(7) }";
    let target = std::env::temp_dir().join(format!("ax-guard-{}.wasm", std::process::id()));
    cli(
        source,
        &["build", "--target", "wasm", "-o", target.to_str().unwrap()],
        0,
    );
    let result = std::process::Command::new("node")
        .args(["-e", r#"
            const assert = require('node:assert/strict');
            const bytes = require('node:fs').readFileSync(process.argv[1]);
            const env = { rpc_call() {}, clock_now() {} };
            const { exports: ax } = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
            assert.equal(ax.identity(4n), 4n);
            assert.throws(() => ax.main(), WebAssembly.RuntimeError);
        "#])
        .arg(&target)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn deferred_symbol_graph_preserves_rejection_diagnostics() {
    let src = "module rejection
        fn wrong(n: u64) -> u64 ensures |r| { r != n } { n }
        fn main() -> u64 { wrong(5) }";
    let (check, _) = cli(src, &["check", "--no-cache"], 2);
    assert!(check.contains("2 content-addressed symbols"));
    for args in [
        &["run"][..],
        &["run", "--jit"],
        &["build", "--no-cache"],
        &["build"],
    ] {
        let (diagnostic, _) = cli(src, args, 2);
        assert_eq!(diagnostic, check, "{args:?}");
    }
}

#[test]
fn loop_updating_two_variables_without_invariant_falls_back() {
    let source = "module policy
        fn last(n: u64) -> u64 requires { n < 100 } ensures |r| { r == 0 } {
            let mut c: u64 = n; let mut a: u64 = 0;
            while c > 0 { c -= 1; a = c; }
            a + c
        }";
    let m = axiom::parser::parse_module(source).unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);
    let v = axiom::smt::verify_single_fn(&m, "last").unwrap();
    assert_eq!(v.status, axiom::smt::VerifyStatus::FallbackSim, "{v:?}");
    assert!(v.counterexample.is_none(), "{v:?}");
}
