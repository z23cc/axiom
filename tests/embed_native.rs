use crate::temp;

use std::fs;
use std::process::Command;

fn run(command: &mut Command) {
    let result = command.output().unwrap();
    assert!(result.status.success(), "{command:?}: {result:?}");
}

#[test]
fn c_calls_selected_functions_in_both_library_formats() {
    let source = temp::temp_path("embedding.ax");
    let root = source.parent().unwrap();
    let functions = include_str!("fixtures/embedding.ax");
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
    assert(ax_byte(200, 55) == 255);
    assert(ax_flip(false) && !ax_flip(true));
    assert(ax_word(UINT64_MAX) == UINT64_MAX);
    assert(ax_scale(0.25) == 0.5);
    ax_noop();

    const uint8_t data[] = {1, 0, 255, 42};
    const char text[] = "\xc3\xa9!";
    assert(ax_read(data, 3, text, 2) == 3255);
    assert(ax_read(data, 2, text, 3) == 0);
    assert(ax_read(data, 2, text, 2) == 2000);
    assert(ax_read(data, 0, "a\0b", 3) == 3);
    assert(ax_read(data, 0, text, 0) == 0);

    const axiom_Point point = {.x = -9007199254740995LL, .active = true, .scale = 0.25};
    axiom_Point shifted;
    ax_shift(&point, &shifted);
    assert(shifted.x == -9007199254740994LL && !shifted.active && shifted.scale == 0.5);

    const axiom_result_i64_u64 ok = {.is_ok = true, .ok = -43};
    const axiom_result_i64_u64 err = {.is_ok = false, .err = UINT64_MAX};
    const axiom_result_i64_u64 zero = {.is_ok = false, .err = 0};
    axiom_result_i64_u64 result;
    ax_adjust(&ok, &result);
    assert(result.is_ok && result.ok == -42);
    ax_adjust(&err, &result);
    assert(!result.is_ok && result.err == UINT64_MAX - 1);
    ax_adjust(&zero, &result);
    assert(result.is_ok && result.ok == 42);

    const axiom_result_Point_u64 sample = {.is_ok = true, .ok = point};
    axiom_result_Point_u64 moved;
    ax_try_shift(&sample, &moved);
    assert(moved.is_ok && moved.ok.x == shifted.x && moved.ok.scale == shifted.scale);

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
        for name in [
            "ax_add",
            "ax_byte",
            "ax_flip",
            "ax_scale",
            "ax_word",
            "ax_noop",
            "ax_read",
            "ax_shift",
            "ax_adjust",
            "ax_try_shift",
        ] {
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
fn independent_headers_share_results_but_reject_conflicting_record_layouts() {
    let dir = temp::temp_folder();
    for (name, fields) in [
        ("first", ""),
        ("second", ""),
        ("narrow", "pub x: u64"),
        ("wide", "pub x: u64, pub y: u64"),
    ] {
        let export = format!("ax_{name}");
        let declaration = if fields.is_empty() {
            format!("pub fn {export}(r: Result<u64, u64>) -> Result<u64, u64> {{ r }}")
        } else {
            format!("pub struct Point {{ {fields} }}\npub fn {export}(p: Point) -> u64 {{ p.x }}")
        };
        let source = format!("{name}.ax");
        fs::write(dir.join(&source), format!("module {name}\n{declaration}\n")).unwrap();
        run(Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .args([
                "build", &source, "--emit", "static", "--export", &export, "-o",
            ])
            .arg(format!("{name}.a")));
    }
    fs::write(
        dir.join("host.c"),
        r#"#include "first.h"
#include "second.h"
void compose(const axiom_result_u64_u64 *input, axiom_result_u64_u64 *output) {
    axiom_result_u64_u64 tmp;
    ax_first(input, &tmp);
    ax_second(&tmp, output);
}
"#,
    )
    .unwrap();
    for language in ["c", "c++"] {
        let compile = || {
            let mut cc = Command::new("clang");
            cc.current_dir(&dir)
                .args(["-x", language, "-Werror", "-fsyntax-only", "host.c"]);
            cc
        };
        for header in ["narrow.h", "wide.h"] {
            run(compile().args(["-include", header]));
        }
        let result = compile()
            .args(["-include", "narrow.h", "-include", "wide.h"])
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "{language} accepted conflicting Point layouts"
        );
    }
}

#[test]
fn invalid_c_signatures_fail_before_emitting_files() {
    let source = temp::temp_path("unsupported.ax");
    let lib = source.with_extension("a");
    for (declaration, name, reason) in [
        (
            "pub fn echo(s: str) -> str { s }",
            "echo",
            "unsupported C ABI type 'str'",
        ),
        (
            "type Name = str;\npub fn echo(s: Name) -> u64 { s.len() }",
            "echo",
            "unsupported C ABI type 'str'",
        ),
        (
            "type Few = u8 where self < 9;\npub fn few(n: Few) -> u64 { n }",
            "few",
            "unsupported C ABI type 'Few'",
        ),
        (
            "pub fn change(mut x: u64) { x = 1; }",
            "change",
            "passed by value",
        ),
        (
            "pub fn double() -> u64 { 1 }",
            "double",
            "reserved C symbol",
        ),
        (
            "pub struct Data { pub class: u64 }\npub fn read_field(d: Data) -> u64 { d.class }",
            "read_field",
            "reserved C symbol",
        ),
        (
            "pub struct Data { pub UINT64_MAX: u64 }\npub fn read_field(d: Data) -> u64 { d.UINT64_MAX }",
            "read_field",
            "reserved C symbol",
        ),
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
            "{declaration}: {result:?}"
        );
        assert!(!lib.exists() && !lib.with_extension("h").exists());
    }
}
