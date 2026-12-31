#![cfg(unix)]

#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use temp::{temp_folder, TempPath};

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn consumer(root: &Path, name: &str, spec: &str, body: &str) {
    write(
        root,
        "app/axiom.toml",
        &format!(
            r#"[package]
name = "consumer"
version = "0.1.0"
entry = "src/main.ax"
[dependencies]
{name} = {{ {spec} }}
[capabilities]
allow = ["Ffi"]
"#
        ),
    );
    write(
        root,
        "app/src/main.ax",
        &format!("module consumer\nimport {name} as dep;\n{body}\n"),
    );
}

const CALL: &str = "fn main() -> i64 uses { Ffi } { sanitize(dep::adapter_answer()) }";

fn external(name: &str) -> TempPath {
    let root = temp_folder();
    let path = format!("packages/{name}");
    let package = root.join(&path);
    write(
        &package,
        "axiom.toml",
        &format!(
            "[package]\nname = '{name}'\nversion = '1.0.0'\nentry = 'src/{name}.ax'\n[capabilities]\nallow = ['Ffi']\n"
        ),
    );
    write(
        &package,
        &format!("src/{name}.ax"),
        &format!("module {name}\npub extern fn adapter_answer() -> i64;\n"),
    );
    write(
        &package,
        "native.json",
        include_str!("../packages/proc/native.json"),
    );
    write(
        &package,
        "proc.c",
        "long long adapter_answer(void) { return 42; }\n",
    );
    consumer(&root, name, &format!("path = '../{path}'"), CALL);
    root
}

fn axiom(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.args(args);
    cmd
}

fn success(root: &Path, cmd: Command) -> String {
    let (status, out, err) = process::run(cmd, root);
    assert!(status.success(), "{status}: {out}{err}");
    out
}

fn build_and_run(root: &Path, flags: &[&str], expected: &str) {
    let mut cmd = axiom(&["build", "app", "-o", "./program", "--run"]);
    cmd.args(flags).env("AX_ADAPTER_TEST", "yes");
    let out = success(root, cmd);
    assert!(
        out.trim_end()
            .ends_with(&format!("[Axiom Native] {expected}")),
        "{out}"
    );
}

// Intercept both explicit tool overrides and executables looked up via PATH.
fn guarded(root: &Path, args: &[&str]) -> Command {
    let bin = root.join("bin");
    for tool in ["cc", "clang", "cargo"] {
        write(
            &bin,
            tool,
            "#!/bin/sh\necho \"$0 $*\" >> \"$TOOL_LOG\"\nexit 91\n",
        );
        fs::set_permissions(bin.join(tool), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::var_os("PATH").unwrap();
    let paths = std::iter::once(bin.clone()).chain(std::env::split_paths(&path));
    let mut cmd = axiom(args);
    cmd.env("PATH", std::env::join_paths(paths).unwrap())
        .env("CC", bin.join("cc"))
        .env("CARGO", bin.join("cargo"))
        .env("TOOL_LOG", root.join("tools.log"));
    cmd
}

fn assert_no_tools(root: &Path) {
    let log = root.join("tools.log");
    assert!(
        !log.exists(),
        "unexpected tool: {}",
        fs::read_to_string(log).unwrap()
    );
}

fn denied(root: &Path, name: &str) {
    for args in [
        &["build", "app", "-o", "./program"][..],
        &["pkg", "native", "app"],
    ] {
        let (status, out, err) = process::run(guarded(root, args), root);
        assert_no_tools(root);
        let message = format!("{out}{err}");
        assert!(
            !status.success() && message.contains("--trust-native") && message.contains(name),
            "{args:?}: {status}: {message}"
        );
    }
}

#[test]
fn bundled_proc_links_without_flags_from_an_unrelated_directory() {
    let root = temp_folder();
    consumer(
        &root,
        "proc",
        concat!("path = '", env!("CARGO_MANIFEST_DIR"), "/packages/proc'"),
        r#"fn main() -> i64 uses { Ffi } { sanitize(dep::proc_env_has("AX_ADAPTER_TEST")) }"#,
    );
    build_and_run(&root, &[], "1");
}

#[test]
fn a_lookalike_packages_proc_is_not_bundled() {
    denied(&external("proc"), "proc");
}

#[test]
fn external_path_requires_explicit_trust() {
    let root = external("localdep");
    denied(&root, "localdep");
    build_and_run(&root, &["--trust-native", "localdep"], "42");
}

#[test]
fn pkg_native_precompiles_dependencies_only() {
    let root = external("localdep");
    write(
        &root,
        "app/native.json",
        include_str!("../packages/proc/native.json"),
    );
    write(
        &root,
        "app/proc.c",
        "#error project adapter must not be compiled\n",
    );
    write(
        &root,
        "record-cc",
        "#!/bin/sh\necho \"$*\" >> \"$TOOL_LOG\"\nexec cc \"$@\"\n",
    );
    let cc = root.join("record-cc");
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    let log = root.join("tools.log");
    let mut cmd = axiom(&["pkg", "native", "app", "--trust-native", "localdep"]);
    cmd.env("CC", cc).env("TOOL_LOG", &log);
    let out = success(&root, cmd);
    assert!(out.contains("localdep"), "{out}");
    let calls = fs::read_to_string(log).unwrap();
    assert!(calls.contains("proc.c"), "{calls}");
}

fn cargo_adapter() -> TempPath {
    let root = external("crypto");
    let package = root.join("packages/crypto");
    write(
        &package,
        "native.json",
        include_str!("../packages/crypto/native.json"),
    );
    write(
        &package,
        "Cargo.toml",
        "[package]\nname = 'axiom-crypto'\nversion = '1.0.0'\n[lib]\ncrate-type = ['staticlib']\n",
    );
    write(
        &package,
        "Cargo.lock",
        "version = 3\n[[package]]\nname = 'axiom-crypto'\nversion = '1.0.0'\n",
    );
    write(
        &package,
        "src/lib.rs",
        "#[no_mangle]\npub extern \"C\" fn adapter_answer() -> i64 { 42 }\n",
    );
    root
}

#[test]
fn cargo_adapter_is_rejected_before_invoking_cargo() {
    denied(&cargo_adapter(), "crypto");
}

fn executable(root: &Path, path: &str, script: &str) {
    write(root, path, script);
    fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755)).unwrap();
}

fn compile_count(root: &Path, name: &str, compiler: &str) -> usize {
    let path = std::env::var_os("PATH").unwrap();
    let paths = std::iter::once(root.join("bin")).chain(std::env::split_paths(&path));
    let mut cmd = axiom(&["pkg", "native", "app", "--trust-native", name, "--offline"]);
    cmd.env("HOME", root)
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env(compiler, root.join("record-compiler"));
    // Keep rustup's installed toolchains accessible under the isolated HOME.
    if std::env::var_os("RUSTUP_HOME").is_none() {
        cmd.env("RUSTUP_HOME", std::env::home_dir().unwrap().join(".rustup"));
    }
    success(root, cmd);
    fs::read_to_string(root.join("compiles.log"))
        .unwrap()
        .lines()
        .count()
}

#[test]
fn c_adapter_cache_tracks_headers_and_pkg_config_flags() {
    let root = external("localdep");
    let package = root.join("packages/localdep");
    write(
        &package,
        "native.json",
        r#"{"sources":["proc.c"],"pkg_config":["fixture"],"libraries":[],"cflags":[]}"#,
    );
    write(
        &package,
        "proc.c",
        "#include \"../../answer.h\"\nlong long adapter_answer(void) { return ANSWER + OFFSET; }\n",
    );
    write(&root, "answer.h", "#define ANSWER 42\n");
    write(&root, "flags", "-DOFFSET=0\n");
    executable(
        &root,
        "bin/pkg-config",
        "#!/bin/sh\nif [ \"$1\" = --cflags ]; then cat \"$HOME/flags\"; fi\n",
    );
    executable(
        &root,
        "record-compiler",
        r#"#!/bin/sh
case " $* " in *" -c "*) echo cc >> "$HOME/compiles.log" ;; esac
exec cc "$@"
"#,
    );
    let builds = || compile_count(&root, "localdep", "CC");
    assert_eq!(builds(), 1);
    assert_eq!(builds(), 1);
    write(&root, "answer.h", "#define ANSWER 43\n");
    assert_eq!(builds(), 2);
    write(&root, "flags", "-DOFFSET=1\n");
    assert_eq!(builds(), 3);
    assert_eq!(builds(), 3);
}

#[test]
fn rust_adapter_cache_tracks_lockfile_and_source() {
    let root = cargo_adapter();
    let package = root.join("packages/crypto");
    executable(
        &root,
        "record-compiler",
        r#"#!/bin/sh
case " $* " in *" --crate-name axiom_crypto "*) echo rustc >> "$HOME/compiles.log" ;; esac
exec "$@"
"#,
    );
    let builds = || compile_count(&root, "crypto", "RUSTC_WRAPPER");
    assert_eq!(builds(), 1);
    assert_eq!(builds(), 1);
    write(
        &package,
        "Cargo.lock",
        "version = 4\n[[package]]\nname = 'axiom-crypto'\nversion = '1.0.0'\n",
    );
    assert_eq!(builds(), 2);
    write(
        &package,
        "src/lib.rs",
        "#[no_mangle]\npub extern \"C\" fn adapter_answer() -> i64 { 43 }\n",
    );
    assert_eq!(builds(), 3);
    assert_eq!(builds(), 3);

    let helper = root.join("packages/helper");
    write(
        &helper,
        "Cargo.toml",
        "[package]\nname = 'helper'\nversion = '1.0.0'\n",
    );
    write(&helper, "src/lib.rs", "pub fn answer() -> i64 { 44 }\n");
    let manifest = fs::read_to_string(package.join("Cargo.toml")).unwrap();
    write(
        &package,
        "Cargo.toml",
        &format!("{manifest}\n[dependencies]\nhelper = {{ path = '../helper' }}\n"),
    );
    let lock = fs::read_to_string(package.join("Cargo.lock")).unwrap();
    write(
        &package,
        "Cargo.lock",
        &format!(
            "{lock}dependencies = ['helper']\n\n[[package]]\nname = 'helper'\nversion = '1.0.0'\n"
        ),
    );
    write(
        &package,
        "src/lib.rs",
        "extern crate helper;\n#[no_mangle]\npub extern \"C\" fn adapter_answer() -> i64 { helper::answer() }\n",
    );
    assert_eq!(builds(), 4);
    write(&helper, "src/lib.rs", "pub fn answer() -> i64 { 45 }\n");
    assert_eq!(builds(), 5);
}

#[test]
fn resolved_git_adapter_is_not_implicitly_trusted() {
    let root = external("remote");
    let repo = root.join("packages/remote");
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &["commit", "-qm", "fixture"],
    ] {
        let mut git = Command::new("git");
        git.args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args);
        let output = git.current_dir(&repo).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    consumer(
        &root,
        "remote",
        &format!("git = '{}'", repo.display()),
        CALL,
    );
    success(&root, guarded(&root, &["pkg", "resolve", "app"]));
    assert_no_tools(&root);
    denied(&root, "remote");
}

#[test]
fn wasm_skips_native_recipes() {
    let root = external("localdep");
    write(
        &root,
        "packages/localdep/src/localdep.ax",
        "module localdep\npub fn answer() -> u64 { 42 }\n",
    );
    consumer(
        &root,
        "localdep",
        "path = '../packages/localdep'",
        "fn main() -> u64 { dep::answer() }",
    );
    success(
        &root,
        guarded(
            &root,
            &["build", "app", "--target", "wasm", "-o", "app.wasm"],
        ),
    );
    assert_no_tools(&root);
    assert!(fs::read(root.join("app.wasm"))
        .unwrap()
        .starts_with(b"\0asm"));
}

#[test]
fn no_native_allows_a_manually_linked_mock() {
    let root = external("localdep");
    write(
        &root,
        "mock.c",
        "long long adapter_answer(void) { return 17; }\n",
    );
    let mut cc = Command::new("cc");
    cc.args(["-c", "mock.c", "-o", "mock.o"]);
    success(&root, cc);
    build_and_run(&root, &["--no-native", "--link-object", "mock.o"], "17");
}

#[test]
fn locked_single_file_dependency_has_no_native_adapter() {
    let root = temp_folder();
    write(
        &root,
        "util.ax",
        "module util\npub fn answer() -> u64 { 42 }\n",
    );
    consumer(
        &root,
        "util",
        r#"path = "../util.ax""#,
        "fn main() -> u64 { dep::answer() }",
    );
    success(&root, axiom(&["pkg", "resolve", "app"]));
    let lock = root.join("app/axiom.lock");
    let before = fs::read(&lock).unwrap();

    let out = success(
        &root,
        guarded(
            &root,
            &["pkg", "native", "app", "--locked", "--offline", "--json"],
        ),
    );
    assert_no_tools(&root);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["native"], serde_json::json!([]), "{out}");
    assert_eq!(fs::read(&lock).unwrap(), before);

    build_and_run(&root, &["--locked", "--offline"], "42");
    assert_eq!(fs::read(&lock).unwrap(), before);
}
