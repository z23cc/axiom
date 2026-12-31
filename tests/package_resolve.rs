//! Exercise the resolver through the same CLI that builds and audits the selected sources.
#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;
use temp::temp_folder;

fn axiom(args: &[&str], success: bool) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.args(args)
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1");
    let (status, out, err) = process::run(cmd, &temp_folder());
    assert!(
        status.code().is_some() && status.success() == success && status.code() != Some(101),
        "{args:?}: {status}\n{out}{err}"
    );
    out
}

fn manifest(name: &str, version: &str, deps: &str) -> String {
    format!("[package]\nname = '{name}'\nversion = '{version}'\n[dependencies]\n{deps}\n")
}

fn app(dir: &Path, name: &str, deps: &str, dependency: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("axiom.toml"), manifest(name, "0.1.0", deps)).unwrap();
    fs::write(
        dir.join("src/main.ax"),
        format!(
            "module {name}\nimport {dependency};\nfn main() -> u64 {{ {dependency}::answer() }}\n"
        ),
    )
    .unwrap();
}

fn resolve(dir: &Path) -> Value {
    let out = axiom(&["pkg", "resolve", dir.to_str().unwrap(), "--json"], true);
    let _: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    serde_json::from_slice(&fs::read(dir.join("axiom.lock")).unwrap()).unwrap()
}

fn package<'a>(lock: &'a Value, name: &str) -> &'a Value {
    let mut matches = lock["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"] == name);
    let entry = matches
        .next()
        .unwrap_or_else(|| panic!("missing {name}: {lock}"));
    assert!(matches.next().is_none(), "duplicate {name}: {lock}");
    assert!(!entry["checksum"].as_str().unwrap().is_empty(), "{entry}");
    entry
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Registry {
    addr: SocketAddr,
    server: Option<thread::JoinHandle<()>>,
}

impl Registry {
    fn new(index: impl FnOnce(&str) -> Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let packages = index(&format!("http://{addr}"));
        let server = thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let Some(line) = lines.next() else { break };
                let line = line.unwrap();
                for header in lines {
                    if header.unwrap().is_empty() {
                        break;
                    }
                }
                let name = line
                    .strip_prefix("GET /")
                    .and_then(|s| s.split_once(".json HTTP/"))
                    .map(|(n, _)| n);
                let (status, body) = match name.and_then(|n| packages.get(n)) {
                    Some(versions) => ("200 OK", json!({"versions": versions}).to_string()),
                    None => ("404 Not Found", "{}".to_owned()),
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        Self {
            addr,
            server: Some(server),
        }
    }

    fn dep(&self, name: &str, version: &str) -> String {
        dep(&format!("http://{}", self.addr), name, version)
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        // An empty connection wakes accept even when resolution failed before the first GET.
        drop(TcpStream::connect(self.addr));
        let _ = self.server.take().unwrap().join();
    }
}

fn dep(url: &str, name: &str, version: &str) -> String {
    format!("{name} = {{ registry = '{url}', version = '{version}' }}")
}

fn release(name: &str, version: &str, deps: &str) -> Value {
    json!({"files": {
        "axiom.toml": manifest(name, version, deps),
        "src/lib.ax": format!("module {name}\npub fn answer() -> u64 {{ 42 }}\n")
    }})
}

fn check_wasm(path: &Path) {
    let wasm = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(wasm.starts_with(b"\0asm"), "{}", path.display());
}

#[test]
fn pinned_git_imports_a_registry_package_for_build_and_audit() {
    let registry = Registry::new(|_| {
        json!({"leaf": {
            "1.9.0": release("leaf", "1.9.0", ""),
            "1.10.0": release("leaf", "1.10.0", ""),
            "2.0.0": release("leaf", "2.0.0", "")
        }})
    });
    let repo = temp_folder();
    git(&repo, &["init", "-q"]);
    fs::create_dir(repo.join("src")).unwrap();
    fs::write(
        repo.join("axiom.toml"),
        manifest("bridge", "1.0.0", &registry.dep("leaf", "^1")),
    )
    .unwrap();
    let lib = repo.join("src/lib.ax");
    fs::write(
        &lib,
        "module bridge\nimport leaf;\npub fn answer() -> u64 { leaf::answer() }\n",
    )
    .unwrap();
    git(&repo, &["add", "axiom.toml", "src/lib.ax"]);
    git(&repo, &["commit", "-qm", "published"]);
    let rev = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(&lib, "module bridge\npub fn changed() -> u64 { 0 }\n").unwrap();
    git(&repo, &["commit", "-qam", "removed answer"]);

    let dir = temp_folder();
    let spec = format!("bridge = {{ git = '{}', rev = '{rev}' }}", repo.display());
    app(&dir, "demo", &spec, "bridge");
    let project = dir.to_str().unwrap();
    axiom(&["pkg", "resolve", project, "--locked"], false);
    assert!(!dir.join("axiom.lock").exists());
    let lock = resolve(&dir);
    assert_eq!(package(&lock, "bridge")["rev"], rev);
    assert_eq!(package(&lock, "leaf")["version"], "1.10.0");

    drop(registry);
    drop(repo);
    let before = fs::read(dir.join("axiom.lock")).unwrap();
    axiom(&["pkg", "resolve", project, "--locked", "--offline"], true);
    let out = axiom(&["pkg", project, "--json"], true);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["deps_checked"], 2, "{report}");
    let main = dir.join("src/main.ax");
    let wasm = dir.join("demo.wasm");
    axiom(
        &[
            "build",
            main.to_str().unwrap(),
            "--target",
            "wasi",
            "-o",
            wasm.to_str().unwrap(),
        ],
        true,
    );
    check_wasm(&wasm);
    assert_eq!(before, fs::read(dir.join("axiom.lock")).unwrap());
}

#[test]
fn locked_git_keeps_the_resolved_commit_when_head_moves() {
    let repo = temp_folder();
    git(&repo, &["init", "-q"]);
    fs::create_dir(repo.join("src")).unwrap();
    fs::write(repo.join("axiom.toml"), manifest("leaf", "1.0.0", "")).unwrap();
    let publish = |n| {
        let src = format!("module leaf\npub fn answer() -> u64 {{ {n} }}\n");
        fs::write(repo.join("src/lib.ax"), src).unwrap();
        git(&repo, &["add", "axiom.toml", "src/lib.ax"]);
        git(&repo, &["commit", "-qm", "publish"]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let first = publish(42);
    let dir = temp_folder();
    let spec = format!("leaf = {{ git = '{}' }}", repo.display());
    app(&dir, "demo", &spec, "leaf");
    assert_eq!(package(&resolve(&dir), "leaf")["rev"], first);
    let before = fs::read(dir.join("axiom.lock")).unwrap();
    let next = publish(43);
    let args = ["pkg", "resolve", dir.to_str().unwrap(), "--locked"];
    axiom(&args, true);
    let pinned = format!("leaf = {{ git = '{}', rev = '{next}' }}", repo.display());
    app(&dir, "demo", &pinned, "leaf");
    axiom(&args, false);
    assert_eq!(before, fs::read(dir.join("axiom.lock")).unwrap());
}

#[test]
fn incompatible_transitive_requirements_force_backtracking_or_fail() {
    let registry = Registry::new(|url| {
        let one = dep(url, "shared", "^1");
        let two = dep(url, "shared", "^2");
        json!({
            "alpha": {
                "1.0.0": release("alpha", "1.0.0", &one),
                "1.1.0": release("alpha", "1.1.0", &two)
            },
            "zeta": {"1.0.0": release("zeta", "1.0.0", &one)},
            "shared": {
                "1.0.0": release("shared", "1.0.0", ""),
                "2.0.0": release("shared", "2.0.0", "")
            }
        })
    });
    let deps = |req| {
        format!(
            "{}\n{}",
            registry.dep("alpha", req),
            registry.dep("zeta", "^1")
        )
    };
    let dir = temp_folder();
    app(&dir, "demo", &deps("^1"), "alpha");
    let lock = resolve(&dir);
    assert_eq!(package(&lock, "alpha")["version"], "1.0.0");
    assert_eq!(package(&lock, "zeta")["version"], "1.0.0");
    assert_eq!(package(&lock, "shared")["version"], "1.0.0");

    let conflict = temp_folder();
    app(&conflict, "demo", &deps("^1.1"), "alpha");
    axiom(&["pkg", "resolve", conflict.to_str().unwrap()], false);
    assert!(!conflict.join("axiom.lock").exists());
}

fn cached_library(dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            if let Some(lib) = cached_library(&entry.path()) {
                return Some(lib);
            }
        } else if entry.file_name() == "lib.ax" {
            return Some(entry.path());
        }
    }
    None
}

#[test]
fn locked_offline_resolution_checks_the_cached_source_bytes() {
    let registry = Registry::new(|_| json!({"leaf": {"1.2.0": release("leaf", "1.2.0", "")}}));
    let dir = temp_folder();
    app(&dir, "demo", &registry.dep("leaf", "^1"), "leaf");
    resolve(&dir);
    drop(registry);
    let args = [
        "pkg",
        "resolve",
        dir.to_str().unwrap(),
        "--locked",
        "--offline",
    ];
    axiom(&args, true);
    let before = fs::read(dir.join("axiom.lock")).unwrap();
    let lib = cached_library(&dir.join(".axiom")).expect("cached src/lib.ax");
    fs::write(lib, "module leaf\npub fn answer() -> u64 { 43 }\n").unwrap();
    axiom(&args, false);
    assert_eq!(before, fs::read(dir.join("axiom.lock")).unwrap());
}

#[test]
fn workspace_members_share_one_resolution_and_build_separate_outputs() {
    let registry = Registry::new(|_| {
        json!({"leaf": {
            "1.2.0": release("leaf", "1.2.0", ""),
            "1.3.0": release("leaf", "1.3.0", "")
        }})
    });
    let root = temp_folder();
    fs::write(
        root.join("axiom.toml"),
        "[workspace]\nmembers = ['a', 'b']\n",
    )
    .unwrap();
    app(&root.join("a"), "a", &registry.dep("leaf", "^1"), "leaf");
    app(
        &root.join("b"),
        "b",
        &registry.dep("leaf", "=1.2.0"),
        "leaf",
    );
    let lock = resolve(&root);
    assert_eq!(package(&lock, "leaf")["version"], "1.2.0");
    drop(registry);
    axiom(&["build", root.to_str().unwrap(), "--target", "wasi"], true);
    for member in ["a", "b"] {
        check_wasm(&root.join(member).join("app.wasm"));
    }
}

#[test]
fn resolving_a_member_locks_relative_git_for_offline_workspace_audit_and_check() {
    let sandbox = temp_folder();
    let root = sandbox.join("workspace");
    let repo = root.join("dep");
    fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("axiom.toml"), manifest("dep", "1.0.0", "")).unwrap();
    fs::write(
        repo.join("src/lib.ax"),
        "module dep\npub fn answer() -> u64 { 42 }\n",
    )
    .unwrap();
    git(&repo, &["add", "axiom.toml", "src/lib.ax"]);
    git(&repo, &["commit", "-qm", "publish dep"]);

    fs::write(
        root.join("axiom.toml"),
        "[workspace]\nmembers = ['a', 'b']\n",
    )
    .unwrap();
    for member in ["a", "b"] {
        app(
            &root.join(member),
            member,
            "dep = { git = '../dep' }",
            "dep",
        );
    }
    let a = root.join("a");
    axiom(&["pkg", "resolve", a.to_str().unwrap()], true);
    assert!(root.join("axiom.lock").is_file());
    assert!(!a.join("axiom.lock").exists());

    fs::rename(repo, sandbox.join("moved")).unwrap();
    let out = axiom(
        &[
            "pkg",
            root.to_str().unwrap(),
            "--locked",
            "--offline",
            "--json",
        ],
        true,
    );
    let reports: Vec<Value> = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(reports.len(), 2, "{out}");
    for report in reports {
        assert_eq!(report["passed"], true, "{report}");
    }
    axiom(&["check", a.to_str().unwrap()], true);
}

#[test]
fn changing_a_path_dependency_git_tag_invalidates_the_transitive_lock() {
    let repo = temp_folder();
    git(&repo, &["init", "-q"]);
    fs::create_dir(repo.join("src")).unwrap();
    let publish = |tag: &str, version: &str, value: u64| {
        fs::write(repo.join("axiom.toml"), manifest("leaf", version, "")).unwrap();
        let src = format!("module leaf\npub fn value() -> u64 {{ {value} }}\n");
        fs::write(repo.join("src/lib.ax"), src).unwrap();
        git(&repo, &["add", "axiom.toml", "src/lib.ax"]);
        git(&repo, &["commit", "-qm", tag]);
        git(&repo, &["tag", tag]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let first = publish("v1", "1.0.0", 41);
    let second = publish("v2", "2.0.0", 42);

    let root = temp_folder();
    let dir = root.join("app");
    let lib = root.join("lib");
    app(&dir, "app", "lib = { path = '../lib' }", "lib");
    fs::create_dir_all(lib.join("src")).unwrap();
    fs::write(
        lib.join("src/lib.ax"),
        "module lib\nimport leaf;\npub fn answer() -> u64 { leaf::value() }\n",
    )
    .unwrap();
    let select = |tag: &str| {
        let dep = format!("leaf = {{ git = '{}', rev = '{tag}' }}", repo.display());
        fs::write(lib.join("axiom.toml"), manifest("lib", "0.1.0", &dep)).unwrap();
    };
    let project = dir.to_str().unwrap();
    let resolve_and_run = |rev: &str, version: &str, expected: &str| {
        let lock = resolve(&dir);
        let leaf = package(&lock, "leaf");
        assert_eq!(leaf["rev"], rev, "{lock}");
        assert_eq!(leaf["version"], version, "{lock}");
        let out = axiom(&["run", project], true);
        assert!(out.trim_end().ends_with(expected), "{out}");
    };

    select("v1");
    resolve_and_run(&first, "1.0.0", "=> 41");
    let lock = dir.join("axiom.lock");
    let original = fs::read(&lock).unwrap();
    select("v2");
    for flag in ["--locked", "--offline"] {
        axiom(&["pkg", "resolve", project, flag], false);
        assert_eq!(
            fs::read(&lock).unwrap(),
            original,
            "{flag} rewrote the lock"
        );
    }
    resolve_and_run(&second, "2.0.0", "=> 42");
}
