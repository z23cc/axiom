//! Exercise the sandbox through the CLI and the sessions test worker.
#![cfg(unix)]

use crate::support;

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

const SANDBOX: &[&str] = &["test", "--sandbox"];
const REMOTE: &str = r#"{ let _body = Net.http_get("192.0.2.1", 80, "/"); true }"#;

fn files(path: &std::path::Path) -> String {
    format!(
        r#"module demo
        fn probe() -> bool uses {{ Net }} {{ false }}
        test "write" {{
            assert(Fs.read_text("{path}").is_none());
            assert(Fs.write_text("{path}", "virtual"));
            assert(Fs.read_text("{path}").unwrap_or("") == "virtual");
        }}
        test "fresh" {{ assert(Fs.read_text("{path}").is_none()); }}
        "#,
        path = path.display()
    )
}

#[test]
fn absolute_paths_are_virtual_and_private_to_each_test() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sentinel");
    fs::write(&path, "host").unwrap();
    let (out, _) = support::cli(&files(&path), SANDBOX, 0);
    assert_eq!(fs::read_to_string(path).unwrap(), "host");
    assert!(out.contains("2 passed"), "{out}");
}

#[test]
fn clock_replays_the_same_ticks_and_failure_includes_a_trace() {
    let source = r#"module demo
        fn sample() -> u64 uses { Clock } {
            let first = Clock.monotonic_ns();
            let second = Clock.monotonic_ns();
            assert_eq(second - first, 1000);
            first
        }
        test "ticks" { assert_eq(sample(), 0); }"#;
    let run = || {
        let (out, err) = support::cli(source, SANDBOX, 1);
        let report = format!("{out}{err}");
        assert!(
            report.contains("ticks") && report.contains("FAILED"),
            "{report}"
        );
        assert!(
            report.to_lowercase().contains("trace") && report.contains("sample"),
            "{report}"
        );
        let (_, values) = report
            .split_once("left = ")
            .unwrap_or_else(|| panic!("{report}"));
        let (first, _) = values
            .split_once(", right = 0")
            .unwrap_or_else(|| panic!("{report}"));
        first.parse::<u64>().unwrap()
    };
    let first = run();
    assert_ne!(first, 0);
    assert_eq!(run(), first);
}

#[test]
fn unsupported_router_and_non_loopback_http_fail_closed() {
    let source = format!(
        r#"module demo
        fn probe() -> bool uses {{ Net }} {REMOTE}
        test "remote" {{ assert(probe()); }}
        test "router" {{
            let mut r = HttpRouter.new();
            r.route("/", "hi");
            let _port = r.serve(0);
            assert(true);
        }}"#
    );
    let (out, _) = support::cli(&source, SANDBOX, 1);
    for name in ["remote", "router"] {
        assert!(out.contains(&format!("✗ test \"{name}\"")), "{out}");
    }
}

#[test]
fn an_endless_loop_fails_without_stopping_the_suite() {
    let source = r#"module demo
        test "spin" { while true {} assert(true); }
        test "next" { assert(true); }"#;
    let (out, _) = support::cli(source, SANDBOX, 1);
    assert!(
        out.contains("✗ test \"spin\"") && out.contains("step"),
        "{out}"
    );
    assert!(out.contains("✓ test \"next\""), "{out}");
}

fn sandbox_sessions<const N: usize>(requests: [Value; N]) -> [Value; N] {
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["sessions", "--allow-tests", "--sandbox"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    for request in &requests {
        writeln!(child.stdin.as_mut().unwrap(), "{request}").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let replies: Vec<Value> = stdout
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    for reply in &replies {
        assert_eq!(reply["ok"], true, "{reply}");
    }
    replies.try_into().unwrap_or_else(|_| panic!("{stdout}"))
}

#[test]
fn session_workers_isolate_drafts_and_enforce_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sentinel");
    fs::write(&path, "host").unwrap();
    let source = files(&path) + r#"test "network" { assert(probe()); }"#;
    let patch = |session: &str, code: &str| {
        json!({
            "op":"patch", "session":session, "kind":"replace_body",
            "fn_name":"probe", "code":code
        })
    };
    let requests = [
        json!({"op":"open","source":source}),
        json!({"op":"begin","session":"a"}),
        patch("a", "{ true }"),
        json!({"op":"begin","session":"b"}),
        patch("b", REMOTE),
        json!({"op":"test","session":"a"}),
        json!({"op":"test","session":"b"}),
        json!({"op":"test","session":"a"}),
        json!({"op":"head"}),
    ];
    let [_, _, _, _, _, first, failed, retry, head] = sandbox_sessions(requests);
    for report in [&first, &retry] {
        assert_eq!(report["success"], true, "{report}");
        assert_eq!(report["passed"], json!(["write", "fresh", "network"]));
    }
    assert_eq!(failed["success"], false, "{failed}");
    assert_eq!(failed["passed"], json!(["write", "fresh"]));
    assert!(
        failed["failures"][0].as_str().unwrap().contains("network"),
        "{failed}"
    );
    assert_eq!(head["source"], source);
    assert_eq!(fs::read_to_string(path).unwrap(), "host");
}

#[test]
fn a_user_method_named_map_gpu_is_allowed() {
    let source = r#"module demo
        struct Cpu { n: u64 }
        impl Cpu { fn map_gpu(self) -> u64 { self.n } }
        test "cpu" {
            let cpu = new Cpu { n: 42 };
            assert_eq(cpu.map_gpu(), 42);
        }"#;
    let (out, _) = support::cli(source, SANDBOX, 0);
    assert!(out.contains("✓ test \"cpu\""), "{out}");
}

#[test]
fn the_builtin_table_map_gpu_is_still_denied() {
    let source = r#"module demo
        table T { v: u64 }
        test "gpu" {
            let _id = T.insert(5);
            T.map_gpu(v, 2, 1);
            assert_eq(T.sum(v), 11);
        }"#;
    let (out, _) = support::cli(source, SANDBOX, 1);
    assert!(
        out.contains("✗ test \"gpu\"") && out.contains("sandbox denied GPU"),
        "{out}"
    );
}

const STRINGS: &str = r#"module demo
        fn message() -> str { "hello" }
        test "strings" {
            let q = Channel<str>.new();
            q.send(message());
            assert_eq(q.recv(), "hello");
        }"#;

#[test]
fn string_channels_work_in_the_cli_sandbox() {
    let (out, _) = support::cli(STRINGS, SANDBOX, 0);
    assert!(out.contains("✓ test \"strings\""), "{out}");
}

#[test]
fn string_channels_work_in_the_session_sandbox() {
    let [_, _, _, report] = sandbox_sessions([
        json!({"op":"open","source":STRINGS.replacen("hello", "before", 1)}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"message",
               "code":r#"{ "hello" }"#}),
        json!({"op":"test","session":"a"}),
    ]);
    assert_eq!(report["success"], true, "{report}");
    assert_eq!(report["passed"], json!(["strings"]));
}
