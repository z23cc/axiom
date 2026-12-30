#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use axiom::codegen_arm64::JitValue;
use axiom::inc_jit::AxiomDaemonEngine;
use axiom::jit_rt::VirtualHalGuard;
use serde_json::{json, Value};

#[test]
fn exact_repeat_executes_again_and_recovers_after_a_runtime_fault() {
    let hal = VirtualHalGuard::enter(42);
    let mut daemon = AxiomDaemonEngine::new();
    let source = r#"module retry
        fn main() -> u64 uses { Fs } {
            let divisor: u64 = if Fs.write_text("probe", "ok") { 2 } else { 0 };
            84 / divisor
        }"#;

    let cold = daemon.run_source(source).unwrap();
    assert_eq!(cold.value, JitValue::U64(42));
    assert_eq!((cold.cache_hits, cold.recompiled_fns), (0, 1));

    hal.inject_fs_write_fault(true);
    let err = daemon.run_source(source).unwrap_err();
    assert!(err.contains("division by zero"), "{err}");

    hal.inject_fs_write_fault(false);
    let retry = daemon.run_source(source).unwrap();
    assert_eq!(retry.value, cold.value);
    assert_eq!((retry.cache_hits, retry.recompiled_fns), (1, 0));
    assert_eq!(daemon.jit.total_runs, 3);
    assert_eq!(daemon.jit.cumulative_cache_hits, 2);
    assert_eq!(daemon.jit.cumulative_recompiles, 1);
}

#[test]
fn cached_calls_follow_body_edits_and_function_reordering() {
    let mut daemon = AxiomDaemonEngine::new();
    let bump = "fn bump(x: u64) -> u64 { x + 1 }";
    let edited = "fn bump(x: u64) -> u64 { if x > 10 { x + 4 } else { 0 } }";
    let main = "fn main() -> u64 { bump(20) * 2 }";
    for (first, second, expected, hits) in [
        (bump, main, 42, 0),
        (bump, main, 42, 2),
        (edited, main, 48, 1),
        (main, edited, 48, 2),
        (main, bump, 42, 1),
    ] {
        let source = format!("module edits\n{first}\n{second}");
        let run = daemon.run_source(&source).unwrap();
        assert_eq!(run.value, JitValue::U64(expected), "{source}");
        assert_eq!(run.total_fns, 2);
        assert_eq!(
            (run.cache_hits, run.recompiled_fns),
            (hits, 2 - hits),
            "{source}"
        );
    }
}

fn request(daemon: &mut AxiomDaemonEngine, source: &str) -> Value {
    let line = json!({"cmd": "run", "source": source}).to_string();
    let (reply, shutdown) = daemon.handle_request_line(&line);
    assert!(!shutdown);
    serde_json::from_str(&reply).unwrap()
}

#[test]
fn warm_run_rechecks_dependencies_and_rejects_invalid_edits_before_jit() {
    let mut daemon = AxiomDaemonEngine::new();
    let source = "module checks
        fn bump(x: u64) -> u64 { x + 1 }
        fn checked(x: u64) -> u64 requires { x <= 100 } ensures |r| { r == x + 1 } { bump(x) }
        fn main() -> u64 { checked(41) }";

    let cold = request(&mut daemon, source);
    assert_eq!(cold["ok"], true, "{cold}");
    assert_eq!(cold["value"], "42");
    assert_eq!(cold["z3_cache_hits"], 0);
    assert!(cold["z3_invocations"].as_u64().unwrap() > 0);
    assert_eq!(cold["recompiled_fns"], 3);

    let warm = request(&mut daemon, source);
    assert_eq!(warm["value"], cold["value"]);
    assert_eq!(warm["z3_cache_hits"], 3);
    assert_eq!(warm["z3_invocations"], 0);
    assert_eq!(warm["cache_hits"], 3);
    assert_eq!(warm["recompiled_fns"], 0);

    for (invalid, diagnostic) in [
        (
            source.replacen("x + 1", "x + 2", 1),
            "checked: PROOF_FAILED",
        ),
        (
            source.replace("checked(41)", "checked(true)"),
            "Tier 0 errors:",
        ),
    ] {
        let fresh = AxiomDaemonEngine::new().run_source(&invalid).unwrap_err();
        assert!(fresh.starts_with(diagnostic), "{fresh}");
        let rejected = request(&mut daemon, &invalid);
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["error"], fresh);
    }
    assert_eq!(daemon.jit.total_runs, 2);
    let restored = request(&mut daemon, source);
    assert_eq!(restored["value"], cold["value"]);
    assert_eq!(restored["cache_hits"], 3);
    assert_eq!(restored["z3_cache_hits"], 3);
    assert_eq!(daemon.jit.total_runs, 3);
}
