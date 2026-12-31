#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn doc(root: &Path, args: &[&str], success: bool) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command
        .arg("doc")
        .args(args)
        .args(["--registry", "registry", "--json"]);
    let (status, out, err) = process::run(command, root);
    assert_eq!(
        status.success(),
        success,
        "doc {args:?}: {status}\n{err}\n{out}"
    );
    let value: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}\n{out}\n{err}"));
    assert_eq!(value["schema"], "axiom.doc.package.v1");
    assert_eq!(value["action"], args[0]);
    if !success {
        assert!(
            value["error"].as_str().is_some_and(|s| !s.is_empty()),
            "{value}"
        );
    }
    value
}

fn publish(root: &Path, version: &str, source: &str) -> Value {
    let dir = root.join("guide");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("axiom.toml"),
        format!("[package]\nname = 'guide'\nversion = '{version}'\n"),
    )
    .unwrap();
    fs::write(
        dir.join("src/guide.ax"),
        format!("module guide\n{source}\n"),
    )
    .unwrap();
    let release = doc(root, &["publish", "guide"], true);
    assert_eq!(release["name"], "guide");
    assert_eq!(release["version"], version);
    let hash = release["sha256"].as_str().unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    release
}

fn check_diff(root: &Path, old: &str, new: &str, compatible: bool, kind: &str, name: &str) {
    let diff = doc(root, &["diff", "guide", old, new], true);
    assert_eq!(diff["compatible"], compatible, "{diff}");
    let changes = diff["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{diff}");
    assert_eq!(changes[0]["kind"], kind);
    assert_eq!(changes[0]["path"], format!("guide::{name}"));
    assert_eq!(changes[0]["id"], format!("fn-guide-{name}"));
}

#[test]
fn history_orders_releases_by_semver_and_only_marks_standalone_deprecations() {
    let root = temp::temp_folder();
    let newer = publish(
        &root,
        "1.10.0",
        r#"/// Legacy entry point.
/// @deprecated Use replacement instead.
pub fn legacy() -> u64 { 1 }
/// ```text
/// @deprecated Just an example.
/// ```
pub fn replacement() -> u64 { 1 }"#,
    );
    let older = publish(
        &root,
        "1.9.0",
        "pub fn legacy() -> u64 { 1 }\npub fn replacement() -> u64 { 1 }",
    );
    let history = doc(&root, &["history", "guide"], true);
    assert_eq!(
        history["versions"],
        json!([
            {"name":"guide", "version":"1.9.0", "sha256":older["sha256"], "symbols":2, "deprecated":[]},
            {"name":"guide", "version":"1.10.0", "sha256":newer["sha256"], "symbols":2,
             "deprecated":[{"id":"fn-guide-legacy", "path":"guide::legacy", "reason":"Use replacement instead."}]}
        ])
    );
    check_diff(&root, "1.9.0", "1.10.0", true, "deprecated", "legacy");
    check_diff(&root, "1.10.0", "1.9.0", true, "undeprecated", "legacy");
}

#[test]
fn additions_are_compatible_but_removals_and_signature_changes_break_the_api() {
    let root = temp::temp_folder();
    let base = "pub fn identity(x: u64) -> u64 { x }";
    publish(&root, "1.0.0", base);
    publish(
        &root,
        "1.1.0",
        &format!("{base}\npub fn extra() -> u64 {{ 2 }}"),
    );
    publish(&root, "2.0.0", "pub fn identity(x: bool) -> bool { x }");
    check_diff(&root, "1.0.0", "1.1.0", true, "added", "extra");
    check_diff(&root, "1.1.0", "1.0.0", false, "removed", "extra");
    check_diff(&root, "1.0.0", "2.0.0", false, "changed", "identity");
}

#[test]
fn missing_projects_packages_and_versions_return_json_errors() {
    let root = temp::temp_folder();
    publish(&root, "1.0.0", "pub fn answer() -> u64 { 42 }");
    doc(&root, &["publish", "missing"], false);
    doc(&root, &["history", "missing"], false);
    doc(&root, &["diff", "guide", "1.0.0", "1.1.0"], false);
}
