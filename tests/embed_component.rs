use crate::temp;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn build(dir: &Path, source: &str, exports: &[&str]) -> Output {
    fs::write(dir.join("math.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.current_dir(dir).args([
        "build",
        "math.ax",
        "--emit",
        "component",
        "-o",
        "out/math.wasm",
    ]);
    for name in exports {
        command.args(["--export", name]);
    }
    command.output().unwrap()
}

#[test]
fn component_lifts_selected_exports_and_matches_its_wit_world() {
    let source = r#"module math
fn helper(x: i64) -> i64 { x / 3 }
pub fn ax_third(input_value: i64) -> i64 { helper(input_value) }
pub fn less(a: u64, b: u64) -> bool { a < b }
pub fn twice(world: f64) -> f64 { world + world }
pub fn done(flag: bool) {}
fn other() uses { Console } { Console.print(1); }
"#;
    let path = temp::temp_path("out/math.wasm");
    let dir = path.parent().unwrap().parent().unwrap();
    let result = build(dir, source, &["less", "done", "ax_third", "twice"]);
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"\0asm\x0d\0\x01\0"));
    assert_eq!(
        fs::read_to_string(path.with_extension("wit")).unwrap(),
        "package axiom:library;\n\nworld library {\n    export less: func(a: u64, b: u64) -> bool;\n    export done: func(flag: bool);\n    export ax-third: func(input-value: s64) -> s64;\n    export twice: func(%world: f64) -> f64;\n}\n"
    );
    validate_component(dir);
}

fn validate_component(dir: &Path) {
    if Command::new("wasm-tools").arg("--version").output().is_ok() {
        for args in [
            &["validate", "out/math.wasm"][..],
            &["component", "targets", "out/math.wit", "out/math.wasm"],
        ] {
            let check = Command::new("wasm-tools")
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(check.status.success(), "{args:?}: {check:?}");
        }
    }
}

#[test]
fn component_host_calls_readonly_slices_records_and_results() {
    let dir = temp::temp_folder();
    let result = build(
        &dir,
        include_str!("fixtures/embedding.ax"),
        &[
            "ax_read",
            "ax_shift",
            "ax_adjust",
            "ax_try_shift",
            "ax_word",
        ],
    );
    assert!(result.status.success(), "{result:?}");
    let wit = fs::read_to_string(dir.join("out/math.wit")).unwrap();
    for ty in [
        "list<u8>",
        "string",
        "record point",
        "result<s64, u64>",
        "result<point, u64>",
    ] {
        assert!(wit.contains(ty), "missing {ty} in {wit}");
    }
    validate_component(&dir);

    // Linux CI installs Wasmtime in the component example's virtual environment.
    let python = std::env::var_os("RUNNER_TEMP")
        .map(|root| Path::new(&root).join("component-env/bin/python"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| "python3".into());
    if !Command::new(&python)
        .args(["-c", "import wasmtime.component"])
        .output()
        .is_ok_and(|output| output.status.success())
    {
        eprintln!("Skipping host calls: install wasmtime==51.0.0 for Python");
        return;
    }
    let host = Command::new(python)
        .arg("tests/fixtures/embed_component.py")
        .arg(dir.join("out/math.wasm"))
        .output()
        .unwrap();
    assert!(host.status.success(), "{host:?}");
}

#[test]
fn component_rejects_unsupported_interfaces_before_writing() {
    let params = (0..17)
        .map(|i| format!("a{i}: u64"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "module math
pub fn text(x: str) -> str {{ x }}
pub fn noisy() uses {{ Console }} {{ Console.print(1); }}
pub fn huge({params}) -> u64 {{ a0 }}
pub fn count() -> u64 {{ 1 }}
pub fn COUNT() -> u64 {{ 2 }}
"
    );
    let dir = temp::temp_folder();
    for (exports, expected) in [
        (&["text"][..], "unsupported type 'str'"),
        (&["noisy"], "without uses or fails"),
        (&["huge"], "at most 16"),
        (&["count", "COUNT"], "conflicts with another WIT name"),
    ] {
        let result = build(&dir, &source, exports);
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
        assert!(!dir.join("out/math.wasm").exists());
        assert!(!dir.join("out/math.wit").exists());
    }
}
