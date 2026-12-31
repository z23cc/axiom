#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::process::Command;

fn run(command: &mut Command) {
    let result = command.output().unwrap();
    assert!(result.status.success(), "{command:?}: {result:?}");
}

#[test]
fn c_calls_selected_functions_in_both_library_formats() {
    let source = temp::temp_path("arithmetic.ax");
    let root = source.parent().unwrap();
    let functions = r#"module arithmetic
fn helper(a: i64, b: i64) -> i64 { a + b }
fn ax_add(a: i64, b: i64) -> i64 { helper(a, b) }
fn ax_flip(b: bool) -> bool { b == false }
fn ax_scale(x: f64) -> f64 { x * 2.0 }
fn ax_word(x: u64) -> u64 { x }
fn ax_noop() -> unit {}
"#;
    let host = root.join("host.c");
    fs::write(
        &host,
        r#"
#include "libmath.h"
#include <assert.h>
#include <dlfcn.h>
int main(int argc, char **argv) {
    assert(ax_add(-9007199254740995LL, 2) == -9007199254740993LL);
    assert(ax_add(21, 21) == 42);
    assert(ax_flip(false) && !ax_flip(true));
    assert(ax_word(UINT64_MAX) == UINT64_MAX);
    assert(ax_scale(0.25) == 0.5);
    ax_noop();
    if (argc == 2) {
        void *lib = dlopen(argv[1], RTLD_NOW);
        assert(lib && dlsym(lib, "ax_add"));
        assert(!dlsym(lib, "helper") && !dlsym(lib, "axiom_fn_helper"));
        assert(!dlsym(lib, "axiom_fault"));
        dlclose(lib);
    }
}
"#,
    )
    .unwrap();

    for (kind, extension) in [("shared", std::env::consts::DLL_EXTENSION), ("static", "a")] {
        // A source main must not collide with the static host's entry point.
        let main = if kind == "static" {
            "fn main() -> u64 { 3 }"
        } else {
            ""
        };
        fs::write(&source, format!("{functions}{main}")).unwrap();
        let dir = root.join(kind);
        let lib = dir.join(format!("libmath.{extension}"));
        let mut build = Command::new(env!("CARGO_BIN_EXE_axiom"));
        build
            .arg("build")
            .arg(&source)
            .args(["--emit", kind, "-o"])
            .arg(&lib);
        for name in ["ax_add", "ax_flip", "ax_scale", "ax_word", "ax_noop"] {
            build.args(["--export", name]);
        }
        run(&mut build);
        let header = fs::read_to_string(lib.with_extension("h")).unwrap();
        assert!(!header.contains("helper"));
        assert!(header.contains("void ax_noop(void)"));

        let binary = dir.join("host");
        let mut cc = Command::new("clang");
        cc.args(["-std=c11", "-Werror", "-I"])
            .arg(&dir)
            .arg(&host)
            .arg(&lib);
        if cfg!(target_os = "linux") {
            cc.args(["-lm", "-lpthread", "-ldl"]);
        }
        run(cc.arg("-o").arg(&binary));
        let mut invoke = Command::new(binary);
        if kind == "shared" {
            invoke.arg(lib);
        }
        run(&mut invoke);
    }
}

#[test]
fn invalid_c_signatures_fail_before_emitting_files() {
    let source = temp::temp_path("unsupported.ax");
    let lib = source.with_extension("a");
    for (declaration, name, reason) in [
        (
            "fn echo(s: str) -> str { s }",
            "echo",
            "unsupported C ABI type 'str'",
        ),
        (
            "fn change(mut x: u64) -> unit { x = 1; }",
            "change",
            "passed by value",
        ),
        ("fn double() -> u64 { 1 }", "double", "reserved C symbol"),
    ] {
        fs::write(&source, format!("module unsupported\n{declaration}\n")).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .arg("build")
            .arg(&source)
            .args(["--emit", "static", "--export", name, "-o"])
            .arg(&lib)
            .output()
            .unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(reason),
            "{result:?}"
        );
        assert!(!lib.exists() && !lib.with_extension("h").exists());
    }
}
