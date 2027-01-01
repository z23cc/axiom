//! Unison-inspired content-hashed multi-version package isolation (diamond dependencies).

use crate::support::process;
use crate::temp::temp_folder;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (rel, content) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn run_axiom(args: &[&str], expect_ok: bool) -> (String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.args(args)
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1");
    let (status, out, err) = process::run(cmd, &temp_folder());
    assert!(
        status.code().is_some() && status.success() == expect_ok && status.code() != Some(101),
        "{args:?}: {status}\nstdout:\n{out}\nstderr:\n{err}"
    );
    (out, err)
}

#[test]
fn diamond_path_dependencies_isolate_modules_submodules_and_capability_sandboxes() {
    let root = temp_folder();
    let app_dir = root.join("app");

    write_files(
        &root,
        &[
            // math v1: pure (`allow = []`), submodule `helper` adds 1
            (
                "math_v1/axiom.toml",
                "[package]\nname = \"math\"\nversion = \"1.0.0\"\n\n[capabilities]\nallow = []\n",
            ),
            (
                "math_v1/src/helper.ax",
                "module helper\npub fn bump(x: u64) -> u64 { x + 1 }\n",
            ),
            (
                "math_v1/src/lib.ax",
                "module math\nimport helper;\npub struct Tag { v: u64 }\npub fn step(x: u64) -> u64 { let t = new Tag { v: helper::bump(x) }; t.v }\n",
            ),
            // math v2: uses Console (`allow = ["Console"]`), submodule `helper` adds 10
            (
                "math_v2/axiom.toml",
                "[package]\nname = \"math\"\nversion = \"2.0.0\"\n\n[capabilities]\nallow = [\"Console\"]\n",
            ),
            (
                "math_v2/src/helper.ax",
                "module helper\npub fn bump(x: u64) -> u64 { x + 10 }\n",
            ),
            (
                "math_v2/src/lib.ax",
                "module math\nimport helper;\npub struct Tag { v: u64 }\npub fn step(x: u64) -> u64 uses { Console } { Console.print(\"v2\"); let t = new Tag { v: helper::bump(x) }; t.v }\n",
            ),
            // left depends on math_v1 (pure)
            (
                "left/axiom.toml",
                "[package]\nname = \"left\"\nversion = \"0.1.0\"\n\n[capabilities]\nallow = []\n\n[dependencies]\nmath = { path = \"../math_v1\" }\n",
            ),
            (
                "left/src/lib.ax",
                "module left\nimport math;\npub fn run(x: u64) -> u64 { math::step(x) }\n",
            ),
            // right depends on math_v2 (Console)
            (
                "right/axiom.toml",
                "[package]\nname = \"right\"\nversion = \"0.1.0\"\n\n[capabilities]\nallow = [\"Console\"]\n\n[dependencies]\nmath = { path = \"../math_v2\" }\n",
            ),
            (
                "right/src/lib.ax",
                "module right\nimport math;\npub fn run(x: u64) -> u64 uses { Console } { math::step(x) }\n",
            ),
            // app brings both branches together with `multi_version = true`!
            (
                "app/axiom.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nmulti_version = true\n\n[capabilities]\nallow = [\"Console\"]\n\n[dependencies]\nleft = { path = \"../left\" }\nright = { path = \"../right\" }\n",
            ),
            (
                "app/src/main.ax",
                "module app\nimport left;\nimport right;\nfn main() -> u64 uses { Console } { left::run(5) + right::run(5) }\ntest \"diamond coexists\" { assert_eq(left::run(5) + right::run(5), 21); }\n",
            ),
        ],
    );

    let app_str = app_dir.to_str().unwrap();

    // 1. Resolve writes BOTH math@1.0.0 and math@2.0.0 into axiom.lock with distinct checksums.
    let (res_out, _) = run_axiom(&["pkg", "resolve", app_str, "--json"], true);
    let _: Value = serde_json::from_str(&res_out).unwrap();
    let lock: Value =
        serde_json::from_slice(&fs::read(app_dir.join("axiom.lock")).unwrap()).unwrap();
    let math_pins: Vec<&Value> = lock["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"] == "math")
        .collect();
    assert_eq!(
        math_pins.len(),
        2,
        "expected 2 isolated math versions in lock: {lock}"
    );
    assert_ne!(math_pins[0]["checksum"], math_pins[1]["checksum"]);

    // 2. Offline locked replay succeeds!
    run_axiom(&["pkg", "resolve", app_str, "--locked", "--offline"], true);

    // 3. `axiom pkg` capability audit passes across all 4 dependencies!
    let (audit_out, _) = run_axiom(&["pkg", app_str, "--json"], true);
    let audit: Value = serde_json::from_str(&audit_out).unwrap();
    assert_eq!(audit["passed"], true, "{audit}");
    assert_eq!(audit["deps_checked"], 4, "{audit}");

    // 4. `axiom check`, `axiom test`, `axiom run`, `axiom run --jit`, and WASI build ALL succeed!
    run_axiom(&["check", app_str], true);
    run_axiom(&["test", app_str], true);
    let (interp_out, _) = run_axiom(&["run", app_str], true);
    assert!(interp_out.contains("=> 21"), "{interp_out}");
    let (jit_out, _) = run_axiom(&["run", app_str, "--jit"], true);
    assert!(jit_out.contains("=> 21"), "{jit_out}");
    let wasm = root.join("diamond.wasm");
    run_axiom(
        &[
            "build",
            app_str,
            "--target",
            "wasi",
            "-o",
            wasm.to_str().unwrap(),
        ],
        true,
    );
    assert!(fs::read(&wasm).unwrap().starts_with(b"\0asm"));

    // 5. Tightening `right`'s capability sandbox to `allow = []` blocks `math_v2`'s Console usage
    //    independently without disturbing `math_v1`!
    fs::write(
        root.join("right/axiom.toml"),
        "[package]\nname = \"right\"\nversion = \"0.1.0\"\n\n[capabilities]\nallow = []\n\n[dependencies]\nmath = { path = \"../math_v2\" }\n",
    )
    .unwrap();
    let (bad_audit, _) = run_axiom(&["pkg", app_str, "--json"], false);
    let bad_json: Value = serde_json::from_str(&bad_audit).unwrap();
    assert_eq!(bad_json["passed"], false, "{bad_json}");
    assert!(
        bad_json["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["code"] == "CAPABILITY_SANDBOX_VIOLATION" && v["package"] == "math"),
        "expected sandbox violation on math_v2: {bad_json}"
    );
}

#[test]
fn multi_version_registry_diamond_resolves_locks_and_executes_both_versions() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");

    let manifest = |name: &str, ver: &str, deps: &str| {
        format!("[package]\nname = '{name}'\nversion = '{ver}'\n[dependencies]\n{deps}\n")
    };
    let rel = |name: &str, ver: &str, deps: &str, code: &str| {
        json!({"files": {
            "axiom.toml": manifest(name, ver, deps),
            "src/lib.ax": code
        }})
    };
    let dep = |n: &str, v: &str| format!("{n} = {{ registry = '{url}', version = '{v}' }}");

    let packages = json!({
        "alpha": {
            "1.1.0": rel(
                "alpha",
                "1.1.0",
                &dep("shared", "^2"),
                "module alpha\nimport shared;\npub fn answer() -> u64 { shared::val() }\n"
            )
        },
        "zeta": {
            "1.0.0": rel(
                "zeta",
                "1.0.0",
                &dep("shared", "^1"),
                "module zeta\nimport shared;\npub fn answer() -> u64 { shared::val() }\n"
            )
        },
        "shared": {
            "1.0.0": rel("shared", "1.0.0", "", "module shared\npub fn val() -> u64 { 100 }\n"),
            "2.0.0": rel("shared", "2.0.0", "", "module shared\npub fn val() -> u64 { 200 }\n")
        }
    });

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
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });

    let dir = temp_folder();
    write_files(
        &dir,
        &[
            (
                "axiom.toml",
                &format!(
                    "[package]\nname = 'demo'\nversion = '0.1.0'\nmulti_version = true\n[dependencies]\n{}\n{}\n",
                    dep("alpha", "^1.1"),
                    dep("zeta", "^1")
                ),
            ),
            (
                "src/main.ax",
                "module demo\nimport alpha;\nimport zeta;\nfn main() -> u64 { alpha::answer() + zeta::answer() }\n",
            ),
        ],
    );

    let dir_str = dir.to_str().unwrap();
    run_axiom(&["pkg", "resolve", dir_str], true);
    let lock: Value = serde_json::from_slice(&fs::read(dir.join("axiom.lock")).unwrap()).unwrap();
    let shared_vers: Vec<&str> = lock["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"] == "shared")
        .map(|p| p["version"].as_str().unwrap())
        .collect();
    assert_eq!(shared_vers, vec!["1.0.0", "2.0.0"], "{lock}");

    // Stop registry server to prove offline locked execution & audit work 100% offline!
    drop(TcpStream::connect(addr));
    let _ = server.join();

    run_axiom(&["pkg", "resolve", dir_str, "--locked", "--offline"], true);
    let (run_out, _) = run_axiom(&["run", dir_str], true);
    assert!(run_out.contains("=> 300"), "{run_out}");
    let (jit_out, _) = run_axiom(&["run", dir_str, "--jit"], true);
    assert!(jit_out.contains("=> 300"), "{jit_out}");
}
