#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use axiom::backend::native_obj;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("axiom-link-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

fn build_fast(root: &Path, tmp: &Path, source: &str, flags: &[&str]) -> String {
    fs::write(root.join("main.ax"), source).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(root)
        .env("TMPDIR", tmp)
        .env("PATH", "/nonexistent")
        .args(["build", "main.ax", "--fast", "-o", "./app"])
        .args(flags)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    String::from_utf8(built.stdout).unwrap()
}

fn run_app(app: &Path) -> String {
    #[cfg(target_os = "macos")]
    {
        let signature = Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(app)
            .output()
            .unwrap();
        assert!(signature.status.success(), "{signature:?}");
    }
    let run = Command::new(app).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    String::from_utf8(run.stdout).unwrap()
}

#[test]
fn fast_links_runtime_without_external_tools() {
    let root = test_dir("fast");
    let app = root.join("app");
    let build = |name: &str, value: u64, expected: u64| {
        let tmp = root.join(name);
        fs::create_dir(&tmp).unwrap();
        let source = format!(
            "module demo
            fn main() -> u64 {{
                let mut v: Vec<u64> = [];
                v.push({value});
                let mut m = Map<u64, u64>.new();
                m[7] = v[0];
                m.get_or(7, 0) + 2
            }}"
        );
        let built = build_fast(&root, &tmp, &source, &[]);
        assert!(built.contains("built-in linker"), "{built}");
        let mut folders = vec![tmp];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let file = path.file_name().unwrap().to_string_lossy();
                assert!(
                    !file.ends_with(".o") && !file.starts_with("axiom_fast_link_cache"),
                    "unexpected linker artifact: {path:?}"
                );
                if path.is_dir() {
                    folders.push(path);
                }
            }
        }
        assert_eq!(run_app(&app), format!("[Axiom Native] {expected}\n"));
        fs::read(&app).unwrap()
    };

    let first = build("first", 40, 42);
    fs::remove_file(&app).unwrap();
    assert!(first == build("repeat", 40, 42), "non-deterministic binary");
    assert!(first != build("overwrite", 91, 93), "stale binary");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fast_linked_runtime_grows_when_json_is_used() {
    let root = test_dir("runtime-size");
    let app = root.join("app");
    let build = |source: &str, expected: u64| {
        let built = build_fast(&root, &root, source, &[]);
        assert!(built.contains("built-in linker"), "{built}");
        assert_eq!(run_app(&app), format!("[Axiom Native] {expected}\n"));
        fs::metadata(&app).unwrap().len()
    };

    let small = build(
        "module demo
        fn main() -> u64 {
            let mut v: Vec<u64> = [];
            v.push(40);
            v[0]
        }",
        40,
    );
    let with_json = build(
        r#"module demo
        fn main() -> u64 {
            let mut v: Vec<u64> = [];
            v.push(40);
            let doc = Json.parse("{\"n\":2}");
            v[0] + sanitize(doc.get_u64("n"))
        }"#,
        42,
    );
    fs::remove_dir_all(root).unwrap();

    // ELF grows by the extra call sites and literals even with a fixed runtime.
    assert!(
        with_json > small + 4096,
        "expected a smaller runtime for Vec alone: Vec={small} bytes, Vec+JSON={with_json} bytes"
    );
}

#[test]
fn fast_links_runtime_and_c_externs_with_repeated_objects_or_libraries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, source) in [
        (
            "axscale",
            "uint64_t ax_scale(uint64_t x, uint64_t y) { return x * 2 + y; }",
        ),
        ("axoffset", "uint64_t ax_offset(void) { return 2; }"),
    ] {
        let object = format!("{name}.o");
        let archive = format!("lib{name}.a");
        let file = format!("{name}.c");
        fs::write(root.join(&file), format!("#include <stdint.h>\n{source}\n")).unwrap();
        let compile = Command::new("cc")
            .current_dir(root)
            .args(["-c", &file, "-o", &object])
            .output()
            .unwrap();
        assert!(compile.status.success(), "{compile:?}");
        let (tool, args) = if cfg!(target_os = "macos") {
            ("libtool", &["-static", "-o"][..])
        } else {
            ("ar", &["rcs"][..])
        };
        let packed = Command::new(tool)
            .current_dir(root)
            .args(args)
            .args([archive, object])
            .output()
            .unwrap();
        assert!(packed.status.success(), "{packed:?}");
    }
    fs::write(
        root.join("main.ax"),
        "module demo
        extern fn ax_scale(x: u64, y: u64) -> u64;
        extern fn ax_offset() -> u64;
        fn main() -> u64 uses { Ffi } {
            let mut v: Vec<u64> = [];
            v.push(4294967316);
            let offset = sanitize(ax_offset());
            sanitize(ax_scale(v[0], offset))
        }",
    )
    .unwrap();
    for (app, flags) in [
        (
            "objects",
            [
                "--link-object",
                "axscale.o",
                "--link-object",
                "libaxoffset.a",
            ],
        ),
        ("libs", ["--link-lib", "axscale", "--link-lib", "axoffset"]),
    ] {
        let built = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(root)
            .env("LIBRARY_PATH", root)
            .args(["build", "main.ax", "--fast", "-o", app])
            .args(flags)
            .output()
            .unwrap();
        assert!(built.status.success(), "{flags:?}: {built:?}");
        let out = String::from_utf8(built.stdout).unwrap();
        assert!(
            out.contains("Built Direct") && out.contains("system linker"),
            "{out}"
        );
        assert_eq!(run_app(&root.join(app)), "[Axiom Native] 8589934634\n");
    }
}

#[test]
fn fast_requires_trust_before_building_and_running_a_native_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dep = root.join("localdep");
    fs::create_dir(&dep).unwrap();
    fs::write(
        dep.join("axiom.toml"),
        "[package]\nname = 'localdep'\nversion = '1.0.0'\nentry = 'localdep.ax'\n[capabilities]\nallow = ['Ffi']\n",
    )
    .unwrap();
    fs::write(
        dep.join("localdep.ax"),
        "module localdep\npub extern fn adapter_answer() -> i64;",
    )
    .unwrap();
    fs::write(dep.join("native.json"), r#"{"sources":["answer.c"]}"#).unwrap();
    fs::write(
        dep.join("answer.c"),
        "long long adapter_answer(void) { return 42; }",
    )
    .unwrap();
    fs::write(
        root.join("axiom.toml"),
        "[package]\nname = 'consumer'\nversion = '1.0.0'\nentry = 'main.ax'\n\
         [dependencies]\nlocaldep = { path = 'localdep' }\n[capabilities]\nallow = ['Ffi']\n",
    )
    .unwrap();
    fs::write(
        root.join("main.ax"),
        "module consumer
        import localdep as dep;
        fn main() -> i64 uses { Ffi } { sanitize(dep::adapter_answer()) }",
    )
    .unwrap();

    let mut build = Command::new(env!("CARGO_BIN_EXE_axiom"));
    build
        .current_dir(root)
        .args(["build", ".", "--fast", "-o", "./app", "--run"]);
    let denied = build.output().unwrap();
    let err = String::from_utf8_lossy(&denied.stderr);
    assert!(
        !denied.status.success() && err.contains("--trust-native localdep"),
        "{denied:?}"
    );
    assert!(!root.join("app").exists());

    let trusted = build.args(["--trust-native", "localdep"]).output().unwrap();
    assert!(trusted.status.success(), "{trusted:?}");
    let out = String::from_utf8(trusted.stdout).unwrap();
    assert!(
        out.contains("system linker") && out.trim_end().ends_with("[Axiom Native] 42"),
        "{out}"
    );
}

#[test]
fn fast_links_libc_llabs() {
    let root = test_dir("ffi");
    let source = "module demo
        extern fn llabs(x: i64) -> i64;
        fn main() -> i64 uses { Ffi } { let raw = llabs(-42); sanitize(raw) }";
    let built = build_fast(&root, &root, source, &[]);
    assert!(built.contains("built-in linker"), "{built}");
    assert_eq!(run_app(&root.join("app")), "[Axiom Native] 42\n");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn fast_prints_float_return_value() {
    let root = test_dir("float");
    build_fast(&root, &root, "module demo\nfn main() -> f64 { 1.5 }", &[]);
    let output = run_app(&root.join("app"));
    assert!(output.ends_with(" 1.5\n"), "{output}");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn fast_console_prints_values_without_debug_map_helpers() {
    let root = test_dir("console");
    let source = "module demo
        fn main() -> u64 uses { Console } {
            let mut m = Map<u64, u64>.new();
            m[7] = 42;
            Console.print(m.get_or(7, 0));
            Console.print(1.5);
            42
        }";
    build_fast(&root, &root, source, &["--debug"]);
    let app = root.join("app");
    assert_eq!(run_app(&app), "42\n1.5\n[Axiom Native] 42\n");
    let map = axiom::debug_map::inspect_debug_binary(&app).unwrap();
    let names: Vec<_> = map.functions.iter().map(|f| f.fn_name.as_str()).collect();
    assert_eq!(names, ["main"]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fast_run_executes_bare_output_name_in_working_directory() {
    let root = test_dir("bare");
    fs::write(
        root.join("main.ax"),
        "module demo
        fn main() -> u64 { let mut m = Map<u64, u64>.new(); m[7] = 42; m.get_or(7, 0) }",
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&root)
        .env("TMPDIR", &root)
        .env("PATH", "/nonexistent")
        .args(["build", "main.ax", "--fast", "-o", "app", "--run"])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(run.status.success(), "{run:?}");
    let stdout = String::from_utf8(run.stdout).unwrap();
    assert!(stdout.contains("built-in linker"), "{stdout}");
    let results: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("[Axiom Native]"))
        .collect();
    assert_eq!(results, ["[Axiom Native] 42"], "{stdout}");
}

// Place the runtime call beyond two 16 KiB pages of NOPs.
#[cfg(target_os = "macos")]
fn print_object() -> Vec<u8> {
    let mut words = vec![0xd503201f; 32 * 1024 / 4];
    // Save fp/lr, set fp, pass 42 in w0.
    words.extend([0xa9bf7bfd, 0x910003fd, 0x52800540]);
    let call = words.len();
    // bl, return 0, restore fp/lr, ret.
    words.extend([0x94000000, 0x52800000, 0xa8c17bfd, 0xd65f03c0]);
    native_obj::emit_arm64_macho_object(&words, "_main", &[(call, "_axiom_print_ret_u64".into())])
}

#[cfg(target_os = "linux")]
fn print_object() -> Vec<u8> {
    let mut code = vec![0x90; 32 * 1024];
    // push rbp for stack alignment, mov edi, 42, call rel32.
    code.extend([0x55, 0xbf, 42, 0, 0, 0, 0xe8]);
    let displacement = code.len();
    code.extend([0, 0, 0, 0, 0x31, 0xc0, 0x5d, 0xc3]); // xor eax, eax; pop rbp; ret
    native_obj::emit_x86_64_elf_object(
        &code,
        "main",
        &[(displacement, "axiom_print_ret_u64".into())],
    )
}

#[test]
fn links_runtime_call_beyond_32_kib() {
    let root = test_dir("large");
    let app = root.join("app");
    native_obj::link_native_object_with_runtime(&print_object(), &app).unwrap();
    assert_eq!(run_app(&app), "[Axiom Native] 42\n");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed_objects_preserve_existing_output() {
    let root = test_dir("malformed");
    let app = root.join("app");
    fs::write(&app, b"previous output").unwrap();
    let object = print_object();
    #[cfg(target_os = "macos")]
    let past_end = native_obj::emit_arm64_macho_object(
        &[0x94000000],
        "_main",
        &[(1, "_axiom_print_ret_u64".into())],
    );
    #[cfg(target_os = "linux")]
    let past_end = native_obj::emit_x86_64_elf_object(
        &[0xe8, 0, 0, 0],
        "main",
        &[(1, "axiom_print_ret_u64".into())],
    );
    for (case, bytes) in [
        ("truncated", &object[..object.len() / 2]),
        ("out of bounds", &past_end[..]),
    ] {
        assert!(
            native_obj::link_native_object_with_runtime(bytes, &app).is_err(),
            "{case}"
        );
        assert_eq!(fs::read(&app).unwrap(), b"previous output", "{case}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unresolved_symbol_preserves_existing_output() {
    let root = test_dir("missing");
    let app = root.join("app");
    fs::write(&app, b"previous output").unwrap();
    #[cfg(target_os = "macos")]
    let object = native_obj::emit_arm64_macho_object(
        &[0x94000000, 0xd65f03c0],
        "_main",
        &[(0, "_axiom_missing_symbol".into())],
    );
    #[cfg(target_os = "linux")]
    let object = native_obj::emit_x86_64_elf_object(
        &[0xe8, 0, 0, 0, 0, 0xc3],
        "main",
        &[(1, "axiom_missing_symbol".into())],
    );
    let error = native_obj::link_native_object_with_runtime(&object, &app).unwrap_err();
    assert!(error.contains("axiom_missing_symbol"), "{error}");
    assert_eq!(fs::read(app).unwrap(), b"previous output");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn identical_fast_images_reuse_only_regular_executables() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let root = test_dir("reuse");
    let app = root.join("app");
    let other = root.join("other");
    for body in ["42", "let mut v: Vec<u64> = []; v.push(42); v[0]"] {
        let source = format!("module demo\nfn main() -> u64 {{ {body} }}");
        let build = || build_fast(&root, &root, &source, &[]);
        build();
        let original = fs::read(&app).unwrap();
        let inode = || fs::symlink_metadata(&app).unwrap().ino();
        let first = inode();
        build();
        assert_eq!(first, inode());
        fs::set_permissions(&app, fs::Permissions::from_mode(0o644)).unwrap();
        build();
        assert_ne!(first, inode());
        assert!(run_app(&app).trim_end().ends_with(" 42"));
        fs::rename(&app, &other).unwrap();
        symlink(&other, &app).unwrap();
        build();
        assert!(!app.is_symlink());
        assert_eq!(fs::read(&other).unwrap(), original);
        let mut changed = original.clone();
        changed[0] ^= 1;
        fs::write(&app, changed).unwrap();
        build();
        assert_eq!(fs::read(&app).unwrap(), original);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compact_programs_do_not_link_the_hal_dispatch_table() {
    let root = test_dir("hal-roots");
    let app = root.join("app");
    let build = |body: &str| {
        let source = format!("module demo\nfn main() -> u64 {{ {body} }}");
        build_fast(&root, &root, &source, &[]);
        let bytes = fs::read(&app).unwrap();
        let sym = b"axiom_hal_set_virtual";
        bytes.windows(sym.len()).any(|w| w == sym)
    };
    assert!(!build("let b = Bytes.zeroed(17); b.crc32c()"));
    assert!(build(
        r#"let doc = Json.parse("{\"n\":42}"); sanitize(doc.get_u64("n"))"#
    ));
    assert!(run_app(&app).trim_end().ends_with(" 42"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fast_timings_are_opt_in_and_report_fallback_costs() {
    let root = test_dir("build-timings");
    fs::write(
        root.join("main.ax"),
        "module m\nfn main() -> u64 { let mut v: Vec<u64> = []; v.push(3); v[0] }",
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.current_dir(&root)
        .env("AXIOM_PROOF_CACHE_DIR", &root)
        .args(["build", "main.ax", "--fast", "-o", "./app"])
        .env_remove("AXIOM_BUILD_TIMINGS");
    let plain = cmd.output().unwrap();
    assert!(plain.status.success(), "{plain:?}");
    assert!(!String::from_utf8_lossy(&plain.stderr).contains("axiom-build "));
    let timed = cmd.env("AXIOM_BUILD_TIMINGS", "1").output().unwrap();
    assert!(timed.status.success(), "{timed:?}");
    let stderr = String::from_utf8_lossy(&timed.stderr);
    for stage in ["workspace", "verify", "direct", "linked"] {
        let key = format!("axiom-build {stage}_us=");
        assert!(
            stderr.lines().any(|s| s
                .strip_prefix(&key)
                .is_some_and(|t| t.parse::<u128>().is_ok())),
            "{stderr}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
