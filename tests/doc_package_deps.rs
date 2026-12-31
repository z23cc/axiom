#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn package(dir: &Path, name: &str, version: &str, deps: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("axiom.toml"),
        format!("[package]\nname = '{name}'\nversion = '{version}'\n[dependencies]\n{deps}\n"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.ax"), format!("module {name}\n{source}\n")).unwrap();
}

fn deps(root: &Path, success: bool) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "deps", "app", "--json"]);
    let (status, out, err) = process::run(command, root);
    assert_eq!(status.success(), success, "{status}\n{err}\n{out}");
    let result: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}\n{err}"));
    assert_eq!(result["schema"], "axiom.doc.package.v1");
    assert_eq!(result["action"], "deps");
    assert!(!root.join("app/axiom.lock").exists());
    result
}

#[test]
fn transitive_dependencies_have_separate_public_indexes() {
    let root = temp::temp_folder();
    package(
        &root.join("app"),
        "app",
        "0.1.0",
        "mid = '../mid'",
        "pub fn local() -> u64 { 0 }",
    );
    let mid = root.join("mid");
    package(
        &mid,
        "mid",
        "1.0.0",
        "leaf = './leaf'",
        "pub fn wrapper() -> u64 { 1 }\npriv fn hidden() -> u64 { 2 }",
    );
    package(
        &mid.join("leaf"),
        "leaf",
        "2.0.0",
        "",
        "/// @deprecated Use wrapper\npub fn legacy() -> u64 { 3 }\npriv fn secret() -> u64 { 4 }",
    );

    let result = deps(&root, true);
    let packages = result["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 2);
    for (pkg, name, version, symbol) in [
        (&packages[0], "leaf", "2.0.0", "legacy"),
        (&packages[1], "mid", "1.0.0", "wrapper"),
    ] {
        assert_eq!(pkg["name"], name);
        assert_eq!(pkg["version"], version);
        assert_eq!(pkg["index"]["schema"], "axiom.doc.v1");
        let symbols = pkg["index"]["symbols"].as_array().unwrap();
        assert_eq!(symbols.len(), 1, "{pkg}");
        assert_eq!(symbols[0]["name"], symbol);
        assert_eq!(symbols[0]["visibility"], "public");
    }
    assert_eq!(packages[0]["deprecated"][0]["reason"], "Use wrapper");
    assert_eq!(packages[1]["deprecated"], json!([]));
    assert!(!mid.join("axiom.lock").exists());
    assert!(!mid.join("leaf/axiom.lock").exists());
}

#[test]
fn workspace_root_includes_its_only_members_dependency() {
    let root = temp::temp_folder();
    let workspace = root.join("app");
    package(
        &workspace.join("child"),
        "child",
        "0.1.0",
        "leaf = '../leaf'",
        "import leaf;\npub fn wrapper() -> u64 { leaf::answer() }",
    );
    package(
        &workspace.join("leaf"),
        "leaf",
        "1.2.3",
        "",
        "pub fn answer() -> u64 { 42 }",
    );
    fs::write(
        workspace.join("axiom.toml"),
        "[workspace]\nmembers = ['child']\n",
    )
    .unwrap();

    let result = deps(&root, true);
    let packages = result["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 1, "{result}");
    assert_eq!(packages[0]["name"], "leaf");
    assert_eq!(packages[0]["index"]["symbols"][0]["name"], "answer");
}

#[test]
fn directories_named_after_package_commands_still_export_json_and_html() {
    for dir in ["deps", "history", "package", "publish", "diff"] {
        let root = temp::temp_folder();
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(
            root.join(dir).join("main.ax"),
            "module guide\npub fn identity(x: u64) -> u64 { x }\n",
        )
        .unwrap();
        let export = |args: &[&str]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
            command.args(["doc", dir]).args(args);
            let (status, out, err) = process::run(command, &root);
            assert!(
                status.success(),
                "doc {dir} {args:?}: {status}\n{err}\n{out}"
            );
            out
        };
        let index: Value = serde_json::from_str(&export(&["--json"])).unwrap();
        assert_eq!(index["schema"], "axiom.doc.v1", "{dir}");
        assert_eq!(index["symbols"][0]["name"], "identity", "{dir}");

        export(&["-o", "site"]);
        let html = fs::read_to_string(root.join("site/index.html")).unwrap();
        assert!(html.contains("fn identity("), "{dir}");
    }
}

#[test]
fn missing_path_dependency_reports_its_name() {
    let root = temp::temp_folder();
    package(
        &root.join("app"),
        "app",
        "0.1.0",
        "absent = '../absent'",
        "",
    );
    let result = deps(&root, false);
    assert!(
        result["error"].as_str().unwrap().contains("absent"),
        "{result}"
    );
}

#[test]
fn registry_dependency_requires_a_lock_offline() {
    let root = temp::temp_folder();
    package(
        &root.join("app"),
        "app",
        "0.1.0",
        "remote = { registry = 'http://127.0.0.1:1', version = '1.0.0' }",
        "",
    );
    let result = deps(&root, false);
    assert!(
        result["error"].as_str().unwrap().contains("offline"),
        "{result}"
    );
}
