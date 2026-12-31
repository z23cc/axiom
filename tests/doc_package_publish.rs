#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::Value;
use std::{fs, path::Path, process::Command};

const PUBLISH: &[&str] = &["publish", "checkout"];
const PACKAGE: &[&str] = &["package", "guide", "1.2.3"];
const RELEASE: &str = "registry/guide/1.2.3";
const SOURCE: &str = "module guide\n/// Keep the value.\npub fn identity(x: u64) -> u64 { x }\n";

fn project() -> temp::TempPath {
    let root = temp::temp_folder();
    let dir = root.join("checkout");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("axiom.toml"),
        "[package]\nname = 'guide'\nversion = '1.2.3'\n",
    )
    .unwrap();
    fs::write(dir.join("main.ax"), SOURCE).unwrap();
    root
}

fn doc(root: &Path, args: &[&str], registry: &str, success: bool) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command
        .arg("doc")
        .args(args)
        .args(["--registry", registry, "--json"]);
    let (status, out, err) = process::run(command, root);
    assert_eq!(
        status.success(),
        success,
        "doc {args:?}: {status}\n{err}\n{out}"
    );
    let value: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}\n{err}"));
    assert_eq!(value["schema"], "axiom.doc.package.v1");
    assert_eq!(value["action"], args[0]);
    if !success {
        assert!(!value["error"].as_str().unwrap().is_empty(), "{value}");
    }
    value
}

fn artifacts(root: &Path) -> [String; 2] {
    ["package.json", "index.html"]
        .map(|name| fs::read_to_string(root.join(RELEASE).join(name)).unwrap())
}

#[test]
fn publish_is_reproducible_across_checkouts_and_round_trips() {
    let first = project();
    let second = project();
    let summary = doc(&first, PUBLISH, "registry", true);
    assert_eq!(doc(&second, PUBLISH, "registry", true), summary);
    let files = artifacts(&first);
    assert_eq!(artifacts(&second), files);
    let [json, html] = files;
    let release: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(release["schema"], summary["schema"]);
    assert_eq!(release["package"]["name"], "guide");
    assert_eq!(release["package"]["version"], "1.2.3");
    assert_eq!(
        release["package"]["index"]["symbols"][0]["name"],
        "identity"
    );
    assert_eq!(release["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(release["sha256"], summary["sha256"]);
    assert!(release["deprecated"].as_array().unwrap().is_empty());
    assert!(html.contains("guide::identity"));
    let mut loaded = doc(&first, PACKAGE, "registry", true);
    loaded.as_object_mut().unwrap().remove("action");
    assert_eq!(loaded, release);
}

#[test]
fn repeat_publish_accepts_identical_docs_and_preserves_the_original_on_conflict() {
    let root = project();
    let summary = doc(&root, PUBLISH, "registry", true);
    let original = artifacts(&root);
    assert_eq!(doc(&root, PUBLISH, "registry", true), summary);
    assert_eq!(artifacts(&root), original);
    fs::write(
        root.join("checkout/main.ax"),
        SOURCE.replace("Keep", "Return"),
    )
    .unwrap();
    doc(&root, PUBLISH, "registry", false);
    assert_eq!(artifacts(&root), original);
}

#[test]
fn publish_rejects_a_registry_uri_and_a_missing_version() {
    let root = project();
    doc(&root, PUBLISH, "file:registry", false);
    assert!(!root.join("file:registry").exists());
    fs::write(
        root.join("checkout/axiom.toml"),
        "[package]\nname = 'guide'\n",
    )
    .unwrap();
    doc(&root, PUBLISH, "registry", false);
    assert!(!root.join("registry").exists());
}

#[test]
fn package_rejects_modified_json_or_html_independently() {
    let root = project();
    doc(&root, PUBLISH, "registry", true);
    for name in ["package.json", "index.html"] {
        let path = root.join(RELEASE).join(name);
        let original = fs::read_to_string(&path).unwrap();
        let modified = original.replace("Keep the value", "Change the value");
        assert_ne!(modified, original);
        fs::write(&path, modified).unwrap();
        doc(&root, PACKAGE, "registry", false);
        fs::write(path, original).unwrap();
    }
}
