#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, ExitStatus},
};

const COMPLETE: &str = r#"module guide
/// Returns the input unchanged.
/// @param x The input value.
/// ```axiom
/// assert_eq(identity(7), 7);
/// ```
pub fn identity(x: u64) -> u64 { x }
priv fn hidden() -> u64 { 42 }
"#;

const INCOMPLETE: &str = r#"module guide
  pub struct Rect { w: u64 }
/// Returns the answer.
/// ```text
/// answer()
/// ```
/// ```axiom
///
/// ```
pub fn answer() -> u64 { 42 }
priv fn hidden() -> u64 { 0 }
"#;

fn project(source: &str) -> temp::TempPath {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), source).unwrap();
    root
}

fn doc(root: &Path, args: &[&str]) -> (ExitStatus, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.arg("doc").args(args);
    process::run(command, root)
}

fn report(root: &Path, action: &str, target: &str, exit: i32) -> Value {
    let (status, out, err) = doc(root, &[action, target, "--json"]);
    assert_eq!(
        status.code(),
        Some(exit),
        "doc {action} {target}\n{out}\n{err}"
    );
    let value: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}\n{err}"));
    assert_eq!(value["schema"], "axiom.doc.quality.v1");
    assert_eq!(value["action"], action);
    value
}

#[test]
fn coverage_and_check_report_the_same_public_gaps_with_different_exit_codes() {
    let root = project(INCOMPLETE);
    for (action, exit) in [("coverage", 0), ("check", 1)] {
        let value = report(&root, action, "main.ax", exit);
        assert_eq!(
            value["coverage"],
            json!({
                "total": 2, "documented": 1, "callable": 1, "with_examples": 0
            })
        );
        let findings = value["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 3, "{findings:?}");
        for (code, path, line, column) in [
            ("DOC_MISSING", "guide::Rect", 2, 3),
            ("DOC_EMPTY_EXAMPLE", "guide::answer", 10, 1),
            ("DOC_NO_EXAMPLE", "guide::answer", 10, 1),
        ] {
            let finding = findings
                .iter()
                .find(|f| f["code"] == code)
                .unwrap_or_else(|| panic!("missing {code} in {findings:?}"));
            assert_eq!(finding["path"], path);
            assert_eq!(
                finding["source"],
                json!({"file": "main.ax", "line": line, "column": column})
            );
            for field in ["message", "fix"] {
                assert!(
                    !finding[field].as_str().unwrap().trim().is_empty(),
                    "{finding}"
                );
            }
        }
    }
}

#[test]
fn check_accepts_a_workspace_with_a_fenced_axiom_example_and_matching_param() {
    let root = project(COMPLETE);
    let value = report(&root, "check", ".", 0);
    assert_eq!(
        value["coverage"],
        json!({
            "total": 1, "documented": 1, "callable": 1, "with_examples": 1
        })
    );
    assert_eq!(value["findings"], json!([]));
}

#[test]
fn check_rejects_a_stale_param_even_with_a_valid_example() {
    let root = project(&COMPLETE.replace("@param x", "@param previous"));
    let value = report(&root, "check", "main.ax", 1);
    let findings = value["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0]["code"], "DOC_UNKNOWN_PARAM");
    assert_eq!(findings[0]["path"], "guide::identity");
}

#[test]
fn coverage_accepts_the_embedded_standard_library() {
    let root = temp::temp_folder();
    let value = report(&root, "coverage", "--stdlib", 0);
    assert!(value["coverage"]["callable"].as_u64().unwrap() > 0);
    assert!(value["findings"].is_array());
}

#[test]
fn text_reports_preserve_exit_codes_and_identify_the_affected_api() {
    let root = project(INCOMPLETE);
    for (action, exit) in [("coverage", 0), ("check", 1)] {
        let (status, out, err) = doc(&root, &[action, "main.ax"]);
        assert_eq!(status.code(), Some(exit), "{action}\n{out}\n{err}");
        assert!(
            format!("{out}{err}").contains("guide::answer"),
            "{action}\n{out}\n{err}"
        );
    }
}

#[test]
fn input_errors_fail_even_in_coverage_mode() {
    let root = project("module guide\npub fn broken(\n");
    for action in ["coverage", "check"] {
        for target in ["missing.ax", "main.ax"] {
            let (status, out, err) = doc(&root, &[action, target, "--json"]);
            assert!(
                matches!(status.code(), Some(code) if code != 0 && code != 101),
                "doc {action} {target}: {status}\n{out}\n{err}"
            );
        }
    }
}

#[test]
fn check_counts_the_public_struct_and_method_but_not_the_impl_block() {
    let root = project(
        r#"module guide
/// A rectangle with a width.
pub struct Rect { w: u64 }
impl Rect {
    /// Returns the width.
    /// ```axiom
    /// let rect = Rect { w: 7 };
    /// assert_eq(rect.width(), 7);
    /// ```
    pub fn width(self) -> u64 { self.w }
}
"#,
    );
    let value = report(&root, "check", "main.ax", 0);
    assert_eq!(
        value["coverage"],
        json!({
            "total": 2, "documented": 2, "callable": 1, "with_examples": 1
        })
    );
    assert_eq!(value["findings"], json!([]));
}
