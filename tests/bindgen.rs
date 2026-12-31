//! End-to-end coverage of the CLI boundary between Axiom and Clang.
#[path = "support/process.rs"]
mod process;
#[path = "support/temp.rs"]
mod temp;

use std::{fs, path::Path, process::Command};

fn bindgen(root: &Path, args: &[&str], success: bool) -> (String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.arg("bindgen").args(args);
    let (status, out, err) = process::run(command, root);
    assert_eq!(
        status.success(),
        success,
        "{args:?}: {status}\n{out}\n{err}"
    );
    (out, err)
}

#[test]
fn same_flags_select_declarations_and_evaluate_macros() {
    let root = temp::temp_folder();
    fs::create_dir(root.join("sdk headers")).unwrap();
    fs::write(
        root.join("sdk headers/types.h"),
        "typedef unsigned int count_t;\nint internal(void);\n",
    )
    .unwrap();
    fs::write(
        root.join("api.h"),
        r#"#include <types.h>
#if FEATURE && !defined(OLD) && __STDC_VERSION__ == 201112L
#define LIMIT (FEATURE + 1)
count_t count(count_t n);
int many(const char *fmt, ...);
#else
#error unexpected configuration
#endif
"#,
    )
    .unwrap();
    let (out, _) = bindgen(
        &root,
        &[
            "--json",
            "api.h",
            "-o",
            "api.ax",
            "--",
            "-I",
            "sdk headers",
            "-DFEATURE=41",
            "-D",
            "OLD",
            "-UOLD",
            "-std=c11",
        ],
        true,
    );
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let source = fs::read_to_string(root.join("api.ax")).unwrap();
    assert_eq!(report["axiom_source"], source);
    assert_eq!(report["tier0_verified"], true);
    assert_eq!(report["functions_bound"], 1);
    assert_eq!(report["skipped"][0]["name"], "many");
    assert!(
        source.contains("pub extern fn count(n: u32) -> u32;"),
        "{source}"
    );
    assert!(source.contains("pub fn LIMIT() -> u64 { 42 }"), "{source}");
    assert!(!source.contains("internal"), "{source}");
}

#[test]
fn invalid_flags_and_c_errors_preserve_existing_output() {
    let header = temp::temp_path("api.h");
    let root = header.parent().unwrap();
    fs::write(&header, "#error missing_configuration\n").unwrap();
    fs::write(root.join("api.ax"), "existing").unwrap();
    for (flags, diagnostic) in [
        (&["-I"][..], "needs a value"),
        (&["-isystem-after"], "needs a value"),
        (&["-o", "other.ax"], "unsupported Clang flag `-o`"),
        (&["--json"], "unsupported Clang flag `--json`"),
        (&["-std=wrong"], "wrong"),
        (&["-DUSE_API"], "missing_configuration"),
    ] {
        let mut args = vec!["api.h", "-o", "api.ax", "--"];
        args.extend_from_slice(flags);
        let (out, err) = bindgen(root, &args, false);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("api.h") && err.contains(diagnostic), "{err}");
        assert_eq!(fs::read_to_string(root.join("api.ax")).unwrap(), "existing");
        assert!(!root.join("other.ax").exists());
    }
}
