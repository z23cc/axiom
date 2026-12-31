//! The parser takes 500 levels, and every pass has a stack for them. Deeper programs are refused.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{runs, ENGINES};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};
use support::cli;

const ITEMS: &str = "module m
fn f(x: u64) -> u64 { x }
struct P { a: u64 }
impl P { fn m(self) -> P { new P { a: self.a } } }
fn main() -> u64 {
";

/// A program with `n` levels: `before`, `n` times `open`, `middle`, `n` times `close`, `after`.
fn nested(n: usize, [before, open, middle, close, after]: [&str; 5]) -> String {
    let (open, close) = (open.repeat(n), close.repeat(n));
    format!("{ITEMS}{before}{open}{middle}{close}{after}\n}}")
}

#[test]
fn a_program_that_is_nested_too_deep_is_refused() {
    // A chain of comparisons is rejected before reaching the depth limit.
    let chain = nested(20_000, ["let A = 1; ", "A<", "1", "", "; 7"]);
    for command in ["check", "run"] {
        let (_, err) = cli(&chain, &[command], 1);
        assert!(err.contains("at 6:15: chained comparisons"), "{err}");
    }
    // With the column where the parser stops.
    for (shape, col) in [
        (["", "(", "7", ")", ""], 500),
        (["", "(1 + ", "7", ")", ""], 2492),
        (["let b = ", "!", "true", "", "; 7"], 508),
        (["let b: i64 = ", "- ", "1", "", "; 7"], 1012),
        (["", "f(", "7", ")", ""], 999),
        (["let v = ", "[", "1", "]", "; 7"], 508),
        (["", "if true { ", "7", " } else { 8 }", ""], 4994),
        (
            ["let x = 5; ", "if x == 1 { 1 } else ", "{ 7 }", "", ""],
            10482,
        ),
        (
            ["let x = 5; ", "match x { 1 => 1, _ => ", "7", " }", ""],
            11472,
        ),
        (["", "for i in 0..1 { ", "", "} ", "7"], 7994),
        (["let p = new P { a: 7 }; p", ".m()", ".a", "", ""], 2026),
        (["let x = 1; x", " + x", "", "", ""], 2018),
        (["let x = true; x", " && x", "", "", "; 7"], 2522),
        (["let x: ", "Vec<", "u64", ">", " = 1; 7"], 2004),
        (["match 1 { ", "(_, ", "_", ")", " => 1 }"], 2004),
        (["let f = ", "|x| ", "1", "", "; 7"], 2005),
        // Interpolation errors point at the offending parenthesis in the original source.
        (["Str.len(f\"{", "(", "7", ")", "}\")"], 509),
    ] {
        let source = nested(20_000, shape);
        for command in ["check", "run"] {
            // The status is an exit code, not a signal.
            let (_, err) = cli(&source, &[command], 1);
            let message = format!("at 6:{col}: nested more than 500 levels deep");
            assert!(err.contains(&message), "{command} {shape:?}\n{err}");
        }
    }
}

#[test]
fn a_program_of_400_levels_has_its_value() {
    for (shape, value) in [
        (["", "(", "7", ")", ""], "7"),
        (["", "f(", "7", ")", ""], "7"),
        (
            [
                "let b: i64 = ",
                "- ",
                "1",
                "",
                "; if b == 1 { 7 } else { 8 }",
            ],
            "7",
        ),
        (["let x = 1; x", " + x", "", "", ""], "401"),
        (["let p = new P { a: 7 }; p", ".m()", ".a", "", ""], "7"),
        (["let mut s = 0; ", "if true { ", "s = 7; ", "} ", "s"], "7"),
        (
            ["let x = 5; ", "if x == 1 { 1 } else ", "{ 7 }", "", ""],
            "7",
        ),
        (["let v = [0, 2, 1]; ", "v[", "1", "]", ""], "1"),
        (["Str.len(f\"{", "(", "789", ")", "}\")"], "3"),
    ] {
        runs(&nested(400, shape), ENGINES, value);
    }
}

/// Only what is inside of something else counts.
#[test]
fn a_long_program_is_not_a_deep_one() {
    for (shape, value) in [
        (["let mut s = 0; ", "s = f(s) + 1; ", "s", "", ""], "600"),
        (
            ["let mut v = [1]; ", "v[0] = v[0] + 1; ", "v[0]", "", ""],
            "601",
        ),
        (
            [
                "let mut p = new P { a: 1 }; ",
                "p.a += 1; ",
                "p.m().a",
                "",
                "",
            ],
            "601",
        ),
        (
            ["let mut s = 0; ", "if s < 5 { s = s + 1; } ", "s", "", ""],
            "5",
        ),
        (["let v = [", "f(1), ", "1", "", "]; v.len()"], "601"),
        (["Str.len(f\"", "{f(1)}", "", "", "\")"], "600"),
    ] {
        runs(&nested(600, shape), &ENGINES[..1], value);
    }
}

/// From 16 functions on, the code generators share the work between threads.
#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn a_thread_that_generates_code_has_a_stack_for_a_deep_function() {
    let deep = |i| {
        format!(
            "fn f{i}(x: u64) -> u64 {{ x{} + {i} }}\n",
            " + x".repeat(497)
        )
    };
    let functions: String = (0..16).map(deep).collect();
    let calls: Vec<String> = (0..16).map(|i| format!("f{i}(1)")).collect();
    let calls = calls.join(" + ");
    let source = format!(
        "module m\n{functions}fn main() -> u64 {{ {calls} }}\ntest \"sum\" {{ assert({calls} == 8088); }}"
    );
    let fast: &[&str] = &["build", "--fast", "-o", "./prog", "--run"];
    runs(&source, &[&["run", "--jit"], fast], "8088");
    let x86 = ["build", "--target", "x86_64-fast", "-o", "./prog"];
    cli(&source, &x86, 0);
    // The tests of a program run on the incremental JIT.
    let (out, _) = cli(&source, &["test", "--jit"], 0);
    assert!(out.contains("1 passed; 0 failed"), "{out}");
}

#[test]
fn a_tournament_has_a_stack_for_a_deep_candidate() {
    let body = format!("{{ {}x{} }}", "(".repeat(480), ")".repeat(480));
    let source = format!("module m\nfn f(x: u64) -> u64 {body}\nfn main() -> u64 {{ f(7) }}");
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "axiom_tournament",
        "arguments": {"source": source, "fn_name": "f", "candidates": [body]},
    }});
    let mut mcp = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["mcp", "--profile", "full"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(mcp.stdin.take().unwrap(), "{request}").unwrap();
    let out = mcp.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    let report = reply["result"]["content"][0]["text"].as_str().unwrap();
    let report: Value = serde_json::from_str(report).unwrap();
    assert_eq!(report["winner_index"], 0, "{report}");
}
