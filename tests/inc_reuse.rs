#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use axiom::codegen_arm64::JitValue;
use axiom::daemon::AxiomDaemonEngine;
use axiom::jit_rt::VirtualHalGuard;
use axiom::parser::parse_module;
use axiom::smt::VerifyStatus;
use axiom::stdlib::link_referenced_stdlib;
use serde_json::{Value, json};
use std::fs;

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

#[test]
fn a_cached_call_is_checked_against_the_edited_limit() {
    for callee in [
        "fn small(x: u64) -> u64 requires { x < LIMIT } { x * 2 }",
        "type Small = u64 where self < LIMIT;
         fn small(x: Small) -> u64 { x * 2 }",
    ] {
        let mut daemon = AxiomDaemonEngine::new();
        for (limit, value) in [("30", Some(40)), ("10", None), ("30", Some(40))] {
            let source = format!(
                "module edits
                 {}
                 fn apply(f: fn(u64) -> u64, x: u64) -> u64 {{ f(x) }}
                 fn main() -> u64 {{ apply(small, 20) }}",
                callee.replace("LIMIT", limit)
            );
            match (daemon.run_source(&source), value) {
                (Ok(run), Some(value)) => assert_eq!(run.value, JitValue::U64(value), "{source}"),
                (Err(fault), None) => assert!(fault.contains("assertion failed"), "{fault}"),
                (run, _) => panic!("{source}\n{:?}", run.map(|run| run.value)),
            }
        }
    }
}

fn request(daemon: &mut AxiomDaemonEngine, source: &str) -> Value {
    dispatch(daemon, &json!({"cmd": "run", "source": source}))
}

fn dispatch(daemon: &mut AxiomDaemonEngine, request: &Value) -> Value {
    let (reply, shutdown) = daemon.handle_request_line(&request.to_string());
    assert!(!shutdown);
    serde_json::from_str(&reply).unwrap()
}

#[test]
fn daemon_decodes_multiline_source_and_accepts_only_unique_top_level_keys() {
    let mut daemon = AxiomDaemonEngine::new();
    let mut send = |line: &str| {
        let (reply, shutdown) = daemon.handle_request_line(line);
        assert!(!shutdown, "{line}");
        serde_json::from_str::<Value>(&reply).unwrap()
    };
    let reply = send(
        r#"{"meta":{"cmd":"shutdown","source":"bad","path":"missing.ax"},"cmd":"run","source":"module wire\n// 中文\nfn main() -> u64 { Str.to_u64(\"42\") }"}"#,
    );
    assert_eq!(reply["value"], "42", "{reply}");

    for duplicate in [
        r#"{"cmd":"stats","\u0063md":"shutdown"}"#,
        r#"{"cmd":"run","source":"module a\nfn main() -> u64 { 1 }","source":"module b\nfn main() -> u64 { 2 }"}"#,
    ] {
        let rejected = send(duplicate);
        assert_eq!(rejected["ok"], false, "{rejected}");
    }
    assert_eq!(daemon.jit.total_runs, 1);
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

#[test]
fn direct_jit_replacement_invalidates_the_daemons_linked_code() {
    let mut daemon = AxiomDaemonEngine::new();
    let source = r#"module strings
        fn number() -> u64 { "41".parse_u64().unwrap_or(0) }
        fn main() -> u64 { number() + 1 }"#;
    let mut other = parse_module(&source.replace("41", "73")).unwrap();
    link_referenced_stdlib(&mut other);

    let first = daemon.run_source(source).unwrap();
    assert_eq!(first.value, JitValue::U64(42));
    // Only `number` changes, and the library functions that it calls stay.
    let one_new = (first.recompiled_fns - 1, 1);
    let replaced = daemon.jit.run_incremental(&other).unwrap();
    assert_eq!(replaced.value, JitValue::U64(74));
    assert_eq!((replaced.cache_hits, replaced.recompiled_fns), one_new);

    let restored = daemon.run_source(source).unwrap();
    assert_eq!(restored.value, first.value);
    assert_eq!((restored.cache_hits, restored.recompiled_fns), one_new);
}

#[test]
fn repeated_check_returns_an_independent_report_and_resets_early_cutoffs() {
    let mut daemon = AxiomDaemonEngine::new();
    let original = "module reports
        fn identity(x: u64) -> u64 ensures |r| { r == x } { x }
        fn main() -> u64 ensures |r| { r == 42 } { identity(42) }";
    let edited = original.replace("{ x }", "{ let y = x; y }");
    let cold = daemon.check_source_incremental(original).unwrap();
    assert_eq!((cold.cache_hits, cold.z3_invocations), (0, 2));

    let mut changed = daemon.check_source_incremental(&edited).unwrap();
    assert_eq!((changed.cache_hits, changed.z3_invocations), (1, 1));
    assert_eq!(changed.early_cutoffs, 1);
    assert_ne!(
        changed.full_hashes["identity"],
        cold.full_hashes["identity"]
    );
    let hashes = std::mem::take(&mut changed.full_hashes);
    changed.tier0.stopped = true;
    changed.verifications[0].status = VerifyStatus::ProofFailed;

    let repeat = daemon.check_source_incremental(&edited).unwrap();
    assert_eq!((repeat.cache_hits, repeat.z3_invocations), (2, 0));
    assert_eq!(repeat.early_cutoffs, 0);
    assert_eq!(repeat.full_hashes, hashes);
    assert_eq!(repeat.spec_hashes, cold.spec_hashes);
    assert!(!repeat.tier0.stopped && !repeat.tier0.has_errors());
    assert_eq!(repeat.verifications.len(), 2);
    for v in repeat.verifications {
        assert_eq!(v.status, VerifyStatus::Proven);
        assert!(!v.note.unwrap_or_default().contains("EARLY CUTOFF"));
    }
    assert_eq!(daemon.run_source(&edited).unwrap().value, JitValue::U64(42));
}

#[test]
fn repeated_inline_check_retries_only_the_fallback_proof() {
    let mut daemon = AxiomDaemonEngine::new();
    let source = "module fallback
        fn f(x: f64) -> f64 ensures |r| { r == x } { x % 2.0 }
        fn main() -> u64 { 42 }";
    for hits in [0, 1] {
        let report = daemon.check_source_incremental(source).unwrap();
        assert_eq!(report.verifications[0].status, VerifyStatus::FallbackSim);
        assert_eq!((report.cache_hits, report.z3_invocations), (hits, 1));
    }
    assert_eq!(daemon.run_source(source).unwrap_err(), "f: FALLBACK_SIM");
    assert_eq!(daemon.jit.total_runs, 0);
}

#[test]
fn repeated_path_request_reloads_an_edited_import() {
    let mut daemon = AxiomDaemonEngine::new();
    let root = std::env::temp_dir().join(format!("axiom-run-import-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let entry = root.join("main.ax");
    fs::write(
        &entry,
        "module main\nimport helper;\nfn main() -> u64 { helper::answer() }",
    )
    .unwrap();
    let run = json!({"cmd": "run", "path": entry});
    for value in [42, 73] {
        fs::write(
            root.join("helper.ax"),
            format!("module helper\npub fn answer() -> u64 {{ {value} }}"),
        )
        .unwrap();
        let reply = dispatch(&mut daemon, &run);
        assert_eq!(reply["value"], value.to_string(), "{reply}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_repeated_test_request_still_runs_every_test() {
    let mut daemon = AxiomDaemonEngine::new();
    let src = r#"module rerun
        fn main() -> u64 { 42 }
        test "passes" { assert(main() == 42); }
        test "fails" { assert(main() == 41); }"#;
    assert_eq!(
        dispatch(&mut daemon, &json!({"cmd":"check","source":src}))["ok"],
        true
    );
    for _ in 0..2 {
        let reply = dispatch(&mut daemon, &json!({"cmd":"test","source":src}));
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["passed"], 1, "{reply}");
        assert_eq!(reply["failed"], 1, "{reply}");
        assert_eq!(reply["z3_cache_hits"], 1, "{reply}");
    }
}

#[test]
fn a_test_without_a_check_is_named_and_not_counted() {
    let src = r#"module m
        fn f() -> u64 { 1 }
        test "right" { assert(f() == 1); }
        test "nothing" { }"#;
    let mut daemon = AxiomDaemonEngine::new();
    let reply = dispatch(&mut daemon, &json!({"cmd":"test","source":src}));
    assert_eq!(
        (&reply["ok"], &reply["passed"], &reply["failed"]),
        (&json!(true), &json!(1), &json!(0)),
        "{reply}"
    );
    assert_eq!(reply["without_a_check"], json!(["nothing"]));
}
