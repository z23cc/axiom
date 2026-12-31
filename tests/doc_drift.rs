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

#[test]
fn reordering_or_prepending_methods_does_not_replace_the_impl() {
    let width = "pub fn width(self) -> u64 { self.w }";
    let height = "pub fn height(self) -> u64 { self.h }";
    let area = "pub fn area(self) -> u64 { self.w * self.h }";
    let source = |methods: &[&str]| {
        format!(
            "module guide\npub struct Rect {{ w: u64, h: u64 }}\nimpl Rect {{\n{}\n}}\n",
            methods.join("\n")
        )
    };
    let root = baseline(&source(&[width, height]));
    let file = root.join("main.ax");
    fs::write(&file, source(&[height, width])).unwrap();
    assert_drift(&root, &[]);

    fs::write(&file, source(&[area, width, height])).unwrap();
    assert_drift(&root, &[("DOC_ADDED", "guide::Rect.area")]);
}

fn assert_baseline_error(root: &Path, case: &str) -> String {
    let (status, out, err) = process::run(drift_command(), root);
    assert!(!status.success(), "{case}\n{err}\n{out}");
    let report: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{case}: {e}\n{err}\n{out}"));
    assert!(report.get("findings").is_none(), "{case}: {report}");
    let error = report["error"].as_str().unwrap_or_default();
    assert!(!error.trim().is_empty(), "{case}: {report}");
    error.to_owned()
}

#[test]
fn nullable_baseline_fields_must_be_present_even_when_null() {
    let root = baseline("module guide\npub struct Rect { w: u64 }\n");
    let file = root.join("old.json");
    let index: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for (object, field) in [("/symbols/0", "parent"), ("/symbols/0/metadata", "returns")] {
        let mut invalid = index.clone();
        let fields = invalid
            .pointer_mut(object)
            .unwrap()
            .as_object_mut()
            .unwrap();
        assert_eq!(fields.remove(field), Some(Value::Null));
        fs::write(&file, invalid.to_string()).unwrap();
        assert_baseline_error(&root, field);
    }
}

#[test]
fn unknown_kind_example_language_and_parameter_mode_are_baseline_errors() {
    let root = baseline(GUIDE);
    let file = root.join("old.json");
    let index: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for field in [
        "/symbols/0/kind",
        "/symbols/0/examples/0/language",
        "/symbols/0/metadata/parameters/0/mode",
    ] {
        let mut invalid = index.clone();
        *invalid.pointer_mut(field).unwrap() = json!("invalid");
        fs::write(&file, invalid.to_string()).unwrap();
        assert_baseline_error(&root, field);
    }
}

#[test]
fn full_export_with_a_private_field_requires_a_public_only_baseline() {
    let root = baseline("module guide\npub struct Rect { priv w: u64 }\n");
    assert_drift(&root, &[]);

    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "--json"]);
    let (status, out, err) = process::run(command, &root);
    assert!(status.success(), "{status}\n{err}\n{out}");
    fs::write(root.join("old.json"), out).unwrap();
    let error = assert_baseline_error(&root, "full export with private field");
    assert!(error.contains("--public-only"), "{error}");
}
