#[path = "support/temp.rs"]
mod temp;
use std::process::Command;

#[test]
fn library_build_rejects_ambiguous_or_unchecked_exports() {
    let dir = temp::temp_folder();
    std::fs::write(
        dir.join("math.ax"),
        "module math\nfn identity(x: u64) -> u64 { x }\nfn positive(x: u64) -> u64 requires { x > 0 } { x }\n",
    )
    .unwrap();
    for (flags, message) in [
        ("--export identity", "requires --emit"),
        ("--emit shared", "requires --export"),
        ("--emit component --export missing", "unknown export"),
        (
            "--emit static --export identity --export identity",
            "duplicate",
        ),
        ("--emit shared --export positive", "requires clauses"),
        ("--emit component --export positive", "requires clauses"),
        (
            "--emit shared --export identity --run",
            "cannot be combined",
        ),
        (
            "--emit static --export identity --link-lib m",
            "linker inputs",
        ),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .args(["build", "math.ax", "-o", "artifact"])
            .args(flags.split_whitespace())
            .output()
            .unwrap();
        assert!(!result.status.success(), "{flags}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{flags}: {result:?}"
        );
        for path in ["artifact", "artifact.h", "artifact.wit"] {
            assert!(!dir.join(path).exists());
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn c_header_to_axiom_to_shared_library() {
    use std::fs;
    let source = temp::temp_path("bridge.ax");
    let dir = source.parent().unwrap();
    let run = |program: &str, args: &[&str]| {
        let output = Command::new(program)
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    };
    let axiom = env!("CARGO_BIN_EXE_axiom");
    fs::write(
        dir.join("vendor.h"),
        "#include <stdint.h>\nint64_t vendor_value(int64_t x);\n",
    )
    .unwrap();
    fs::write(
        dir.join("vendor.c"),
        "#include \"vendor.h\"\nint64_t vendor_value(int64_t x) { return x / 2; }\n",
    )
    .unwrap();
    run("clang", &["-fPIC", "-c", "vendor.c", "-o", "vendor.o"]);
    run(axiom, &["bindgen", "vendor.h", "-o", "vendor.ax"]);
    fs::write(&source, "module bridge\nimport vendor;\nfn ax_half(x: i64) -> i64 uses { Ffi } { sanitize(vendor::vendor_value(x)) }\n").unwrap();
    let library = if cfg!(target_os = "macos") {
        "libbridge.dylib"
    } else {
        "libbridge.so"
    };
    run(
        axiom,
        &[
            "build",
            "bridge.ax",
            "--emit",
            "shared",
            "--export",
            "ax_half",
            "--link-object",
            "vendor.o",
            "-o",
            library,
        ],
    );
    fs::write(
        dir.join("host.c"),
        "#include \"libbridge.h\"\nint main(void) { return ax_half(-84) != -42; }\n",
    )
    .unwrap();
    run(
        "clang",
        &["host.c", "-L.", "-lbridge", "-Wl,-rpath,.", "-o", "host"],
    );
    run("./host", &[]);
}
