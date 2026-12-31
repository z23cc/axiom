#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

const LIB: &str = "module guide\npub fn ok() -> u64 { 1 }\n";

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn doc(root: &Path, action: &str, args: &[&str]) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", action, "--json"]);
    if action != "deps" {
        command.args(["--registry", "registry"]);
    }
    command.args(args);
    let (status, out, err) = process::run(command, root);
    assert!(
        status.success(),
        "doc {action} {args:?}: {status}\n{err}\n{out}"
    );
    let result: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}\n{err}"));
    assert_eq!(result["action"], action);
    result
}

fn publish(root: &Path, name: &str, version: &str) {
    write(
        root,
        "guide/axiom.toml",
        &format!("[package]\nname='{name}'\nversion='{version}'\n"),
    );
    let release = doc(root, "publish", &["guide"]);
    assert_eq!(release["name"], name);
    assert_eq!(release["version"], version);
}

fn assert_symbol(index: &Value, path: &str) {
    let symbols = index["symbols"].as_array().unwrap();
    assert!(
        symbols.iter().any(|s| s["path"] == path),
        "missing {path} in {symbols:?}"
    );
}

fn check_dependency(root: &Path, dep: &str, import: &str, path: &str) {
    write(
        root,
        "app/axiom.toml",
        &format!("[package]\nname='app'\n[dependencies]\nguide='{dep}'\n"),
    );
    write(
        root,
        "app/main.ax",
        &format!("module app\nimport {import};\n"),
    );
    let deps = doc(root, "deps", &["app"]);
    let packages = deps["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0]["name"], "guide");
    assert_symbol(&packages[0]["index"], path);
    assert!(!root.join("app/axiom.lock").exists());
}

fn check_library(root: &Path) {
    publish(root, "guide", "1.0.0");
    let release = doc(root, "package", &["guide", "1.0.0"]);
    assert_symbol(&release["package"]["index"], "guide::ok");
    check_dependency(root, "../guide", "guide", "guide::ok");
}

#[test]
fn removing_an_independently_importable_module_breaks_the_release() {
    let root = temp::temp_folder();
    write(&root, "guide/src/lib.ax", LIB);
    write(
        &root,
        "guide/src/extra.ax",
        "module extra\npub fn more() -> u64 { 2 }\n",
    );
    publish(&root, "guide", "1.0.0");
    check_dependency(&root, "../guide", "guide::extra", "extra::more");

    fs::remove_file(root.join("guide/src/extra.ax")).unwrap();
    publish(&root, "guide", "2.0.0");
    let diff = doc(&root, "diff", &["guide", "1.0.0", "2.0.0"]);
    assert_eq!(diff["compatible"], false, "{diff}");
    let changes = diff["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{diff}");
    assert_eq!(changes[0]["kind"], "removed");
    assert_eq!(changes[0]["path"], "extra::more");
}

#[test]
fn main_does_not_hide_the_library_entry() {
    let root = temp::temp_folder();
    write(&root, "guide/src/lib.ax", LIB);
    write(
        &root,
        "guide/src/main.ax",
        "module cli\npub fn start() -> u64 { 0 }\n",
    );
    check_library(&root);
    check_dependency(&root, "../guide", "guide::main", "cli::start");
    let release = doc(&root, "package", &["guide", "1.0.0"]);
    assert_symbol(&release["package"]["index"], "cli::start");
}

#[test]
fn named_module_directory_is_a_library_entry() {
    let root = temp::temp_folder();
    write(&root, "guide/src/guide/mod.ax", LIB);
    check_library(&root);
}

#[test]
fn directory_dependency_without_a_manifest_is_indexed() {
    let root = temp::temp_folder();
    write(&root, "guide/src/lib.ax", LIB);
    check_dependency(&root, "../guide", "guide", "guide::ok");
}

#[test]
fn single_file_dependency_is_indexed() {
    let root = temp::temp_folder();
    write(&root, "guide.ax", LIB);
    check_dependency(&root, "../guide.ax", "guide", "guide::ok");
}

#[test]
fn adding_and_reordering_methods_preserves_the_impl() {
    let root = temp::temp_folder();
    let width = "pub fn width(self) -> u64 { self.w }";
    let height = "pub fn height(self) -> u64 { self.w }";
    for (version, first, second) in [
        ("1.0.0", width, ""),
        ("1.1.0", width, height),
        ("1.2.0", height, width),
    ] {
        write(
            &root,
            "guide/src/lib.ax",
            &format!(
                "module guide\npub struct Rect {{ w: u64 }}\nimpl Rect {{\n{first}\n{second}\n}}\n"
            ),
        );
        publish(&root, "guide", version);
    }
    let added = doc(&root, "diff", &["guide", "1.0.0", "1.1.0"]);
    assert_eq!(added["compatible"], true, "{added}");
    let changes = added["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{added}");
    assert_eq!(changes[0]["kind"], "added");
    assert_eq!(changes[0]["path"], "guide::Rect.height");

    let removed = doc(&root, "diff", &["guide", "1.1.0", "1.0.0"]);
    assert_eq!(removed["compatible"], false);
    assert_eq!(removed["changes"][0]["kind"], "removed");
    assert_eq!(removed["changes"][0]["path"], "guide::Rect.height");

    let reordered = doc(&root, "diff", &["guide", "1.1.0", "1.2.0"]);
    assert_eq!(reordered["compatible"], true, "{reordered}");
    assert_eq!(reordered["changes"], json!([]));
}

#[test]
fn leading_hyphen_package_is_queryable_after_the_option_separator() {
    let root = temp::temp_folder();
    write(&root, "guide/src/lib.ax", LIB);
    publish(&root, "-lib", "1.0.0");
    publish(&root, "-lib", "1.0.1");

    let release = doc(&root, "package", &["--", "-lib", "1.0.0"]);
    assert_eq!(release["package"]["name"], "-lib");
    assert_symbol(&release["package"]["index"], "guide::ok");
    let history = doc(&root, "history", &["--", "-lib"]);
    assert_eq!(history["versions"][0]["version"], "1.0.0");
    assert_eq!(history["versions"][1]["version"], "1.0.1");
    let diff = doc(&root, "diff", &["--", "-lib", "1.0.0", "1.0.1"]);
    assert_eq!(diff["name"], "-lib");
    assert_eq!(diff["compatible"], true);
    assert_eq!(diff["changes"], json!([]));
}

#[test]
fn trait_order_is_cosmetic_but_new_requirements_break_implementors() {
    let root = temp::temp_folder();
    for (version, methods) in [
        ("1.0.0", "fn width(self) -> u64; fn height(self) -> u64;"),
        ("1.0.1", "fn height(self) -> u64; fn width(self) -> u64;"),
        (
            "2.0.0",
            "fn height(self) -> u64; fn width(self) -> u64; fn depth(self) -> u64;",
        ),
    ] {
        write(
            &root,
            "guide/src/lib.ax",
            &format!("module guide\npub trait Rect {{ {methods} }}\n"),
        );
        publish(&root, "guide", version);
    }
    let reordered = doc(&root, "diff", &["guide", "1.0.0", "1.0.1"]);
    assert_eq!(reordered["compatible"], true);
    assert_eq!(reordered["changes"], json!([]));
    let added = doc(&root, "diff", &["guide", "1.0.1", "2.0.0"]);
    assert_eq!(added["compatible"], false);
    assert_eq!(added["changes"].as_array().unwrap().len(), 1);
    assert_eq!(added["changes"][0]["path"], "guide::Rect.depth");
}
