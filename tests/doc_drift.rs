#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

const GUIDE: &str = r#"module guide
/// Returns the input.
/// ```axiom
/// assert_eq(identity(42), 42);
/// ```
pub fn identity(x: u64) -> u64
    requires { x > 0 }
{ x }
priv fn hidden() -> u64 { 0 }
"#;

fn baseline(source: &str) -> temp::TempPath {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "--public-only", "--json"]);
    let (status, out, err) = process::run(command, &root);
    assert!(status.success(), "{status}\n{err}\n{out}");
    fs::write(root.join("old.json"), out).unwrap();
    root
}

fn drift_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args([
        "doc",
        "drift",
        "main.ax",
        "--baseline",
        "old.json",
        "--json",
    ]);
    command
}

fn assert_drift(root: &Path, expected: &[(&str, &str)]) -> Value {
    let (status, out, err) = process::run(drift_command(), root);
    let exit = if expected.is_empty() { 0 } else { 1 };
    assert_eq!(status.code(), Some(exit), "{err}\n{out}");
    let report: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{err}\n{out}"));
    assert_eq!(report["schema"], "axiom.doc.quality.v1");
    assert_eq!(report["action"], "drift");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), expected.len(), "{report}");
    for &(code, path) in expected {
        let finding = findings
            .iter()
            .find(|f| f["code"] == code && f["path"] == path)
            .unwrap_or_else(|| panic!("missing {code} for {path}: {report}"));
        let source = &finding["source"];
        assert_eq!(source["file"], "main.ax");
        for key in ["line", "column"] {
            assert!(source[key].as_u64().unwrap() > 0, "{finding}");
        }
        for key in ["message", "fix"] {
            assert!(
                !finding[key].as_str().unwrap().trim().is_empty(),
                "{finding}"
            );
        }
    }
    report
}

#[test]
fn unchanged_public_index_is_clean_even_after_source_moves_and_private_edits() {
    let root = baseline(GUIDE);
    let report = assert_drift(&root, &[]);
    assert_eq!(
        report["coverage"],
        json!({
            "total": 1, "documented": 1, "callable": 1, "with_examples": 1
        })
    );

    let moved = GUIDE
        .replace("module guide\n", "module guide\n\n\n")
        .replace("hidden()", "renamed()");
    fs::write(root.join("main.ax"), moved).unwrap();
    assert_drift(&root, &[]);

    let file = root.join("old.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    index["compiler_version"] = json!("0.0.1");
    fs::write(file, index.to_string()).unwrap();
    assert_drift(&root, &[]);
}

#[test]
fn signature_changes_are_distinct_from_added_and_removed_symbols() {
    let before = r#"module guide
pub fn identity(x: u64) -> u64 { x }
pub fn old_api() -> u64 { 1 }
"#;
    let root = baseline(before);
    let after = before
        .replace("x: u64) -> u64", "x: bool) -> bool")
        .replace("old_api", "new_api");
    fs::write(root.join("main.ax"), after).unwrap();
    assert_drift(
        &root,
        &[
            ("DOC_CHANGED", "guide::identity"),
            ("DOC_ADDED", "guide::new_api"),
            ("DOC_REMOVED", "guide::old_api"),
        ],
    );
}

#[test]
fn contract_and_documentation_edits_each_count_as_drift() {
    let root = baseline(GUIDE);
    for edited in [
        GUIDE.replace("x > 0", "x > 1"),
        GUIDE.replace("Returns the input.", "Returns a positive integer."),
    ] {
        fs::write(root.join("main.ax"), edited).unwrap();
        assert_drift(&root, &[("DOC_CHANGED", "guide::identity")]);
    }
}

#[test]
fn malformed_baselines_are_input_errors() {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), GUIDE).unwrap();
    for invalid in ["{", r#"{"schema":"axiom.doc.v1","symbols":"broken"}"#] {
        fs::write(root.join("old.json"), invalid).unwrap();
        let (status, out, err) = process::run(drift_command(), &root);
        assert!(!status.success(), "{invalid}\n{out}");
        assert!(!err.contains("panicked"), "{err}");
        assert!(!out.contains("DOC_ADDED"), "{out}");
    }
}
