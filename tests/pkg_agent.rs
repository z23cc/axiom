#![cfg(unix)]

#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use temp::temp_folder;

fn pkg(root: &Path, args: &[&str], exit: i32) -> Value {
    // Make attempts to fetch or compile observable even if the CLI swallows tool errors.
    let bin = temp_folder();
    for tool in ["cc", "git", "curl", "cargo"] {
        let path = bin.join(tool);
        fs::write(&path, "#!/bin/sh\necho \"$0\" > \"$TOOL_LOG\"\nexit 91\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let log = bin.join("invoked");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.arg("pkg")
        .args(args)
        .arg("--json")
        .env("PATH", &*bin)
        .env("CC", bin.join("cc"))
        .env("TOOL_LOG", &log);
    let (status, out, err) = process::run(cmd, root);
    assert!(
        !log.exists(),
        "unexpected tool: {:?}",
        fs::read_to_string(log)
    );
    assert_eq!(status.code(), Some(exit), "{args:?}: {out}{err}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}\n{out}{err}"))
}

fn failure(root: &Path, args: &[&str], exit: i32) -> Value {
    let report = pkg(root, args, exit);
    assert_eq!(report["schema_version"], 1, "{report}");
    assert_eq!(report["ok"], false, "{report}");
    let error = &report["error"];
    for field in ["code", "message", "hint"] {
        assert!(
            error[field].as_str().is_some_and(|s| !s.trim().is_empty()),
            "{report}"
        );
    }
    error["code"].clone()
}

fn package(dir: &Path, name: &str, deps: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("axiom.toml"),
        format!("[package]\nname = '{name}'\nversion = '1.0.0'\n[dependencies]\n{deps}\n"),
    )
    .unwrap();
}

#[test]
fn inspect_reports_transitive_workspace_edges_without_creating_a_lock() {
    let dir = temp_folder();
    let root = dir.canonicalize().unwrap();
    fs::write(
        root.join("axiom.toml"),
        "[workspace]\nmembers = ['client']\n",
    )
    .unwrap();
    let client = root.join("client");
    let bridge = root.join("bridge");
    let leaf = root.join("leaf");
    package(&client, "client", "bridge = { path = '../bridge' }");
    package(&bridge, "bridge", "leaf = { path = '../leaf' }");
    package(&leaf, "leaf", "");

    let report = pkg(&root, &["inspect"], 0);
    let lock = root.join("axiom.lock");
    assert!(!lock.exists());
    assert!(!root.join(".axiom").exists());
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["ok"], true);
    assert_eq!(report["workspace_root"], json!(root));
    assert_eq!(report["lock"]["path"], json!(lock));
    assert_eq!(report["lock"]["status"], "missing");
    assert_eq!(report["members"], json!([client]));
    assert_eq!(report["native"], json!([]));
    let packages = report["packages"].as_array().unwrap();
    let edges = report["edges"].as_array().unwrap();
    assert_eq!(packages.len(), 2);
    assert_eq!(edges.len(), 2);
    for (from, name, to) in [(&client, "bridge", &bridge), (&bridge, "leaf", &leaf)] {
        let dep = packages.iter().find(|p| p["name"] == name).unwrap();
        assert_eq!(dep["root"], json!(to));
        assert_eq!(dep["source"], "path");
        assert_eq!(dep["version"], "1.0.0");
        assert_eq!(dep.get("rev"), Some(&Value::Null));
        assert!(dep["checksum"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(
            edges.contains(&json!({"from": from, "name": name, "to": to})),
            "{edges:?}"
        );
    }

    pkg(&root, &["resolve"], 0);
    let bytes = fs::read(&lock).unwrap();
    let current = pkg(&root, &["inspect", ".", "--locked"], 0);
    assert_eq!(current["lock"]["status"], "current");
    assert_eq!(current["packages"], report["packages"]);
    assert_eq!(fs::read(&lock).unwrap(), bytes);

    fs::write(leaf.join("lib.ax"), "module leaf\n").unwrap();
    failure(&root, &["inspect", "--locked"], 1);
    assert_eq!(fs::read(lock).unwrap(), bytes);
}

#[test]
fn inspect_lists_native_trust_without_building_or_granting_it() {
    let dir = temp_folder();
    let root = dir.canonicalize().unwrap();
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/proc");
    package(&root.join("localdep"), "localdep", "");
    fs::write(
        root.join("localdep/native.json"),
        include_str!("../packages/proc/native.json"),
    )
    .unwrap();
    fs::write(
        root.join("localdep/proc.c"),
        "int answer(void) { return 42; }",
    )
    .unwrap();
    package(
        &root.join("client"),
        "client",
        &format!(
            "localdep = {{ path = '../localdep' }}\nproc = {{ path = '{}' }}",
            bundled.display()
        ),
    );

    let report = pkg(&root, &["inspect", "client"], 0);
    let native = report["native"].as_array().unwrap();
    assert_eq!(native.len(), 2);
    for (name, trust, dir) in [
        ("localdep", "required", root.join("localdep")),
        ("proc", "bundled", bundled),
    ] {
        assert!(
            native.contains(
                &json!({"name": name, "trust": trust, "recipe": dir.join("native.json")})
            ),
            "{native:?}"
        );
    }
    assert!(!root.join("client/axiom.lock").exists());
    assert_eq!(
        failure(&root, &["native", "client"], 1),
        "NATIVE_TRUST_REQUIRED"
    );
}

#[test]
fn inspect_defaults_to_offline_for_uncached_git() {
    let root = temp_folder();
    package(&root, "client", "leaf = { git = '../uncached' }");
    failure(&root, &["inspect"], 1);
    assert!(!root.join("axiom.lock").exists());
    assert!(!root.join(".axiom").exists());
}

#[test]
fn locked_commands_return_one_json_error_for_a_missing_lock() {
    let root = temp_folder();
    package(&root, "client", "");
    for subcommand in ["resolve", "check", "inspect", "native"] {
        assert_eq!(
            failure(&root, &[subcommand, "--locked"], 1),
            "LOCK_MISSING",
            "{subcommand}"
        );
        assert!(!root.join("axiom.lock").exists());
    }
}

#[test]
fn pkg_help_lists_commands_as_json() {
    let root = temp_folder();
    let help = pkg(&root, &["--help"], 0);
    assert!(
        help["commands"].as_array().is_some_and(|a| !a.is_empty()),
        "{help}"
    );
}

#[test]
fn invalid_options_return_a_json_usage_error() {
    let root = temp_folder();
    for subcommand in ["resolve", "check", "inspect", "native"] {
        assert_eq!(
            failure(&root, &[subcommand, "--unknown"], 2),
            "INVALID_ARGUMENT",
            "{subcommand}"
        );
    }
}

#[test]
fn member_view_is_scoped_but_validates_the_shared_lock() {
    let dir = temp_folder();
    let root = dir.canonicalize().unwrap();
    fs::write(
        root.join("axiom.toml"),
        "[workspace]\nmembers=['app','other']\n",
    )
    .unwrap();
    package(&root.join("app"), "app", "shared = '../shared'");
    package(
        &root.join("other"),
        "other",
        "shared = '../shared'\nextra = '../extra'",
    );
    package(&root.join("shared"), "shared", "");
    package(&root.join("extra"), "extra", "");
    fs::write(root.join("extra/native.json"), "{}").unwrap();
    let graph = pkg(&root, &["resolve"], 0);
    assert_eq!(graph["edges"].as_array().unwrap().len(), 3);
    assert_eq!(graph["native"].as_array().unwrap().len(), 1);
    let member = pkg(&root, &["inspect", "app"], 0);
    assert_eq!(member["members"], json!([root.join("app")]));
    assert_eq!(
        member["edges"],
        json!([{"from":root.join("app"),"to":root.join("shared"),"name":"shared"}])
    );
    assert_eq!(member["native"], json!([]));
    assert_eq!(member["lock"], graph["lock"]);
    let lock = root.join("axiom.lock");
    let original = fs::read(&lock).unwrap();
    package(&root.join("other"), "other", "");
    assert_eq!(failure(&root, &["inspect", "app"], 1), "LOCK_STALE");
    assert_eq!(fs::read(&lock).unwrap(), original);
    fs::write(&lock, "{").unwrap();
    assert_eq!(failure(&root, &["inspect"], 1), "LOCK_INVALID");
    assert_eq!(fs::read(&lock).unwrap(), b"{");
}

#[test]
fn inspection_distinguishes_missing_cache_from_missing_lock() {
    let dir = temp_folder();
    let root = dir.canonicalize().unwrap();
    package(&root, "app", "dep = {git = 'https://example.invalid/dep'}");
    assert_eq!(failure(&root, &["inspect"], 1), "LOCK_MISSING");
    // Start from local fingerprints and substitute a pinned remote with no snapshot.
    package(&root, "app", "");
    pkg(&root, &["resolve"], 0);
    let lock = root.join("axiom.lock");
    let mut data: Value = serde_json::from_slice(&fs::read(&lock).unwrap()).unwrap();
    package(&root, "app", "dep = {git = 'https://example.invalid/dep'}");
    use sha2::{Digest, Sha256};
    data["manifests"]["axiom.toml"] = json!(format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("axiom.toml")).unwrap())
    ));
    data["packages"] = json!([{"name":"dep","version":"1.0.0","source":"git+https://example.invalid/dep","rev":"a".repeat(40),"checksum":"b".repeat(64)}]);
    let bytes = serde_json::to_vec(&data).unwrap();
    fs::write(&lock, &bytes).unwrap();
    assert_eq!(failure(&root, &["inspect"], 1), "OFFLINE_MISS");
    assert_eq!(fs::read(lock).unwrap(), bytes);
    assert!(!root.join(".axiom").exists());
}
