//! Exercise the public CLI and inspect the files it leaves in the caller's directory.
#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, process::Command};

fn run(source: &str, args: &[&str], exit: i32) -> (temp::TempPath, String, String) {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args([args[0], "main.ax"]).args(&args[1..]);
    let (status, out, err) = process::run(command, &root);
    assert_eq!(status.code(), Some(exit), "{args:?}\n{out}\n{err}");
    (root, out, err)
}

const DOC: &str = r#"module guide
/// Returns <x> & nothing else.
/// ```axiom
/// let answer = identity(42);
/// assert_eq(answer, 42);
/// ```
/// ```text
/// assert(false);
/// ```
fn identity(x: u64) -> u64 { x }
"#;

#[test]
fn doc_renders_escaped_api_and_runs_only_axiom_examples_on_request() {
    let (root, out, _) = run(DOC, &["doc", "-o", "site", "--test"], 0);
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(html.contains("fn identity(x: u64)"), "{html}");
    assert!(
        html.contains("Returns &lt;x&gt; &amp; nothing else."),
        "{html}"
    );
    assert!(html.contains("let answer = identity(42);"), "{html}");
    assert!(out.contains("1 passed"), "{out}");

    let wrong = DOC.replace("answer, 42", "answer, 0");
    let (root, _, _) = run(&wrong, &["doc", "-o", "api"], 0);
    assert!(root.join("api/index.html").is_file());
    let (_, _, err) = run(&wrong, &["doc", "-o", "api", "--test"], 1);
    assert!(
        err.contains("main.ax:4") && err.contains("assert_eq failed"),
        "{err}"
    );
}

#[test]
fn doctests_require_proof_even_when_the_example_would_pass() {
    let source = format!("{DOC}fn wrong() -> u64 ensures |r| {{ r == 8 }} {{ 7 }}");
    let (_, _, err) = run(&source, &["doc", "-o", "site", "--test"], 1);
    assert!(err.contains("Tier 1") && err.contains("wrong"), "{err}");
}

const SUITE: &str = r#"module suite
fn identity(x: u64) -> u64 {
    x
}
test "case [fast] <a&b>" { Console.print("<a&b>"); assert_eq(identity(1), 0); }
test "[fast] another case" { Console.print("second"); assert_eq(identity(2), 2); }
test "[fast] router case" { let port = identity(0); let mut r = HttpRouter.new(); r.route("/", "hi"); r.serve(port); }
test "case [faster]" { assert(false); }
test "[fast] unrelated" { assert(false); }
"#;

#[test]
fn parallel_reports_keep_selected_tests_ordered_and_isolated_even_after_failure() {
    let (root, _, _) = run(
        SUITE,
        &[
            "test",
            "--filter",
            "case",
            "--tag",
            "fast",
            "--jobs",
            "2",
            "--json",
            "report.json",
            "--junit",
            "report.xml",
            "--lcov",
            "coverage.info",
        ],
        1,
    );
    let report: Value =
        serde_json::from_slice(&fs::read(root.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["passed"], 1, "{report}");
    assert_eq!(report["failed"], 1, "{report}");
    assert_eq!(report["inconclusive"], 1, "{report}");
    let tests = report["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 3, "{report}");
    assert_eq!(tests[0]["name"], "case [fast] <a&b>");
    assert_eq!(tests[0]["status"], "failed");
    assert!(tests[0]["reason"].as_str().unwrap().contains("assert_eq"));
    assert_eq!(tests[0]["console"], json!(["<a&b>"]));
    assert_eq!(tests[1]["name"], "[fast] another case");
    assert_eq!(tests[1]["status"], "passed");
    assert!(tests[1].get("reason").is_none());
    assert_eq!(tests[1]["console"], json!(["second"]));
    assert_eq!(tests[2]["status"], "inconclusive");
    assert_eq!(tests[2]["console"], json!([]));

    let xml = fs::read_to_string(root.join("report.xml")).unwrap();
    for expected in [
        r#"tests="3""#,
        r#"failures="1""#,
        r#"skipped="1""#,
        r#"name="case [fast] &lt;a&amp;b&gt;""#,
        "<failure ",
        "<skipped ",
        "<system-out>&lt;a&amp;b&gt;</system-out>",
    ] {
        assert!(xml.contains(expected), "missing {expected} in {xml}");
    }
    assert_eq!(xml.matches("<testcase ").count(), 3, "{xml}");

    let lcov = fs::read_to_string(root.join("coverage.info")).unwrap();
    assert!(
        lcov.lines()
            .any(|l| l.starts_with("SF:") && l.ends_with("main.ax")),
        "{lcov}"
    );
    for line in [
        "DA:3,3",
        "DA:5,1",
        "DA:6,1",
        "DA:7,1",
        "DA:8,0",
        "DA:9,0",
        "end_of_record",
    ] {
        assert!(lcov.lines().any(|l| l == line), "missing {line} in {lcov}");
    }
}

#[test]
fn excluded_failures_do_not_change_the_exit_code() {
    let (_, out, _) = run(SUITE, &["test", "--filter", "another", "--jobs", "2"], 0);
    assert!(out.contains("1 passed; 0 failed"), "{out}");
}

#[test]
fn invalid_job_counts_and_native_coverage_are_usage_errors() {
    for args in [
        &["test", "--jobs", "0"][..],
        &["test", "--jit", "--lcov", "hits.info"],
    ] {
        let (root, _, err) = run(SUITE, args, 2);
        assert!(err.contains(args[1]), "{err}");
        assert!(!root.join("hits.info").exists());
    }
}

#[test]
fn microbench_measures_only_tagged_tests_and_reports_runtime_failures() {
    let source = r#"module speed
test "ordinary" { assert(false); }
test "sum [bench]" { assert_eq(1 + 2, 3); }"#;
    let args = [
        "bench",
        "--micro",
        "--warmup",
        "1",
        "--samples",
        "3",
        "--iterations",
        "2",
        "--json",
    ];
    let (_, out, _) = run(source, &args, 0);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "PASS");
    assert_eq!(report["warmup"], 1);
    assert_eq!(report["samples"], 3);
    assert_eq!(report["iterations"], 2);
    assert_eq!(report["benchmarks"].as_array().unwrap().len(), 1);
    let bench = &report["benchmarks"][0];
    assert_eq!(bench["name"], "sum [bench]");
    assert_eq!(bench["status"], "PASS");
    let min = bench["min_ns_per_op"].as_f64().unwrap();
    let max = bench["max_ns_per_op"].as_f64().unwrap();
    assert!(min >= 0.0 && min <= max, "{bench}");
    for key in ["median_ns_per_op", "mean_ns_per_op"] {
        assert!(
            (min..=max).contains(&bench[key].as_f64().unwrap()),
            "{bench}"
        );
    }

    let (_, out, _) = run(&source.replace("2, 3", "2, 4"), &args, 1);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "FAIL");
    let failed = &report["benchmarks"][0];
    assert_eq!(failed["status"], "FAIL");
    assert!(failed["error"].as_str().unwrap().contains("assert_eq"));
}

#[test]
fn doctests_execute_examples_attached_to_impl_methods() {
    let source = r#"module shapes
struct Rect { w: u64 }
impl Rect {
    /// ```axiom
    /// assert(false);
    /// ```
    fn area(self) -> u64 { self.w }
}"#;
    let (_, _, err) = run(source, &["doc", "-o", "site", "--test"], 1);
    assert!(
        err.contains("main.ax:5") && err.contains("assertion failed"),
        "{err}"
    );
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn parallel_jit_reports_capture_each_passing_tests_console() {
    let source = r#"module messages
test "first" { Console.print("alpha"); }
test "second" { Console.print("beta"); }"#;
    let (root, _, _) = run(
        source,
        &["test", "--jit", "--jobs", "2", "--json", "report.json"],
        0,
    );
    let report: Value =
        serde_json::from_slice(&fs::read(root.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["passed"], 2, "{report}");
    let tests = report["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2, "{report}");
    assert_eq!(tests[0]["name"], "first");
    assert_eq!(tests[0]["console"], json!(["alpha"]));
    assert_eq!(tests[1]["name"], "second");
    assert_eq!(tests[1]["console"], json!(["beta"]));
}
