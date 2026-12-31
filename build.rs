use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Identifies the compiler by its sources. Caches on disk carry it, so results from an older
/// compiler are never reused and nobody has to remember to bump a version.
fn build_id() -> String {
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::from("src")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).expect("failed to list src") {
            let path = entry.expect("failed to list src").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut hasher = DefaultHasher::new();
    for file in files {
        // Editors leave dangling links in the tree, such as Emacs lock files.
        let Ok(text) = fs::read(&file) else { continue };
        text.hash(&mut hasher);
        file.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rustc-env=AXIOM_BUILD_ID={}", build_id());
    println!("cargo:rerun-if-changed=runtime/axiom_core.c");
    println!("cargo:rerun-if-changed=runtime/ax_table.c");
    println!("cargo:rerun-if-changed=runtime/ax_json.c");
    println!("cargo:rerun-if-changed=runtime/ax_tensor.c");
    println!("cargo:rerun-if-changed=runtime/ax_net.c");
    println!("cargo:rerun-if-changed=runtime/ax_hal.c");
    println!("cargo:rerun-if-changed=runtime/ax_bytes_hw.c");
    println!("cargo:rerun-if-changed=runtime/axiom_core.h");
    println!("cargo:rerun-if-changed=runtime/axiom_events.h");
    println!("cargo:rerun-if-changed=runtime/axiom_silicon.m");
    println!("cargo:rerun-if-changed=runtime/axiom_portable.c");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let lib_path = out_dir.join("libaxiom_rt.a");
    let mac = target_os == "macos";
    if mac {
        // `parser::STACK_SIZE`
        println!("cargo:rustc-link-arg-bins=-Wl,-stack_size,0x4000000");
    }
    let compiler = if mac || Command::new("clang").arg("--version").output().is_ok() {
        "clang"
    } else {
        "cc"
    };
    let platform = if mac {
        "runtime/axiom_silicon.m"
    } else {
        "runtime/axiom_portable.c"
    };
    let sources = [
        ("runtime/axiom_core.c", out_dir.join("axiom_core.o")),
        ("runtime/ax_table.c", out_dir.join("ax_table.o")),
        ("runtime/ax_json.c", out_dir.join("ax_json.o")),
        ("runtime/ax_tensor.c", out_dir.join("ax_tensor.o")),
        ("runtime/ax_net.c", out_dir.join("ax_net.o")),
        ("runtime/ax_hal.c", out_dir.join("ax_hal.o")),
        ("runtime/ax_bytes_hw.c", out_dir.join("ax_bytes_hw.o")),
        (platform, out_dir.join("axiom_rt.o")),
    ];
    for (source, object) in &sources {
        let mut cmd = Command::new(compiler);
        if mac {
            cmd.args(["-DAXIOM_METAL", "-mmacosx-version-min=11.0"]);
            if *source == platform {
                cmd.arg("-fobjc-arc");
            }
        }
        if target_os == "linux" {
            cmd.args(["-fPIC", "-ffunction-sections", "-fdata-sections"]);
        }
        let status = cmd
            .args(["-O3", "-c", source, "-o"])
            .arg(object)
            .status()
            .expect("failed to invoke runtime compiler");
        assert!(status.success(), "compiling {source} failed with {status}");
    }

    bundle_fast_runtime(&out_dir, &target_os, compiler, &sources);

    let ar_status = if target_os == "macos" {
        let mut cmd = Command::new("libtool");
        cmd.args(["-static", "-o"]).arg(&lib_path);
        for (_, obj) in &sources {
            cmd.arg(obj);
        }
        cmd.status()
            .expect("failed to invoke libtool for libaxiom_rt.a")
    } else {
        let mut cmd = Command::new("ar");
        cmd.arg("rcs").arg(&lib_path);
        for (_, obj) in &sources {
            cmd.arg(obj);
        }
        cmd.status().expect("failed to invoke ar for libaxiom_rt.a")
    };
    assert!(
        ar_status.success(),
        "creating libaxiom_rt.a failed with {:?}",
        ar_status
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=axiom_rt");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_SQLITE");
    if env::var_os("CARGO_FEATURE_SQLITE").is_some() {
        println!("cargo:rustc-link-lib=sqlite3");
    }
    if target_os == "macos" {
        println!("cargo:rustc-link-lib=framework=Metal");
        println!("cargo:rustc-link-lib=framework=Foundation");
    } else {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
    }
}

// Resolve the platform ABI once, alongside the compiler's C runtime. User
// programs only need relocations against these images, never an SDK or ld.
fn bundle_fast_runtime(out: &Path, os: &str, cc: &str, sources: &[(&str, PathBuf)]) {
    for path in ["fast_macos.s", "fast_linux.S", "fast_linux.ld"] {
        println!("cargo:rerun-if-changed=runtime/{path}");
    }
    println!("cargo:rerun-if-env-changed=AXIOM_BUNDLE_LINUX_X86_64");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let mac = os == "macos" && arch == "aarch64";
    let linux = os == "linux" && arch == "x86_64";
    let link = |cmd: &mut Command, name: &str| {
        let status = cmd
            .arg("-o")
            .arg(out.join(name))
            .status()
            .expect("link runtime");
        assert!(status.success(), "building {name} failed: {status}");
    };
    // Keep common entry points and let the platform linker retain their
    // transitive dependencies. The object linker checks actual exports.
    let compact = |cmd: &mut Command, apple: bool| {
        let prefix = if apple { "_" } else { "" };
        cmd.arg(if apple {
            "-Wl,-dead_strip"
        } else {
            "-Wl,--gc-sections"
        });
        for suffix in [
            "io_set_args",
            "program_end",
            "fault",
            "arena_enter",
            "arena_exit",
            "print_ret_bool",
            "print_ret_f64",
            "print_ret_i64",
            "print_ret_u64",
            "console_bool",
            "console_f64",
            "console_i64",
            "console_u64",
            "console_str",
            "console_end",
            "vec_new",
            "vec_drop",
            "vec_clear",
            "vec_with_capacity",
            "vec_zeroed",
            "vec_sum",
            "checked_reduce",
            "vec_sort",
            "vec_reserve",
            "vec_u8_zeroed",
            "vec_u8_new",
            "vec_u8_with_capacity",
            "vec_u8_crc32c",
            "vec_u8_crc32",
            "vec_u8_to_base64",
            "vec_u8_from_base64",
            "vec_u8_sha256",
            "str_len",
            "vec_u8_drop",
            "vec_u8_get",
            "vec_u8_set",
            "vec_u8_get_unchecked",
            "vec_u8_set_unchecked",
            "vec_u8_push",
            "vec_u8_len",
            "vec_push",
            "vec_get",
            "vec_set",
            "vec_get_unchecked",
            "vec_set_unchecked",
            "vec_len",
            "map_new",
            "map_with_capacity",
            "map_remove",
            "map_reserve",
            "map_drop",
            "map_set",
            "map_get",
            "map_has",
            "map_len",
        ] {
            cmd.arg(format!("-Wl,-u,{prefix}axiom_{suffix}"));
        }
    };
    for (name, metal) in [("fast-macos", false), ("fast-metal", true)] {
        if !mac {
            if !metal {
                fs::write(out.join("fast-macos-small"), []).unwrap();
            }
            fs::write(out.join(name), []).unwrap();
            continue;
        }
        let mut cmd = Command::new(cc);
        cmd.args([
            "-mmacosx-version-min=11.0",
            "-Wl,-segprot,__AXIOM,rx,rx",
            "-Wl,-adhoc_codesign",
            "runtime/fast_macos.s",
        ]);
        for (source, obj) in sources {
            if metal || !matches!(*source, "runtime/axiom_silicon.m" | "runtime/ax_tensor.c") {
                cmd.arg(obj);
            }
        }
        if metal {
            cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
        }
        if !metal {
            let mut small = Command::new(cc);
            small.args(cmd.get_args());
            compact(&mut small, true);
            link(&mut small, "fast-macos-small");
        }
        link(&mut cmd, name);
    }
    let mut cmd = if linux {
        let mut cmd = Command::new(cc);
        cmd.arg("-pie").args(sources.iter().map(|(_, obj)| obj));
        cmd
    } else if env::var("AXIOM_BUNDLE_LINUX_X86_64").as_deref() == Ok("1") {
        // Opt-in cross packaging. Zig supplies the Linux headers, CRT and musl.
        let mut cmd = Command::new("zig");
        cmd.args([
            "cc",
            "-target",
            "x86_64-linux-musl",
            "-static",
            "-O3",
            "-g0",
        ]);
        for (source, _) in sources {
            cmd.arg(if *source == "runtime/axiom_silicon.m" {
                "runtime/axiom_portable.c"
            } else {
                source
            });
        }
        cmd
    } else {
        fs::write(out.join("fast-linux-small"), []).unwrap();
        fs::write(out.join("fast-linux"), []).unwrap();
        return;
    };
    cmd.args([
        "runtime/fast_linux.S",
        "-Wl,-T,runtime/fast_linux.ld",
        "-Wl,--build-id=none",
        "-lm",
        "-lpthread",
    ]);
    let mut small = Command::new(cmd.get_program());
    small.args(cmd.get_args());
    if !linux {
        small.args(["-ffunction-sections", "-fdata-sections"]);
    }
    compact(&mut small, false);
    link(&mut small, "fast-linux-small");
    cmd.arg("-Wl,--no-gc-sections");
    link(&mut cmd, "fast-linux");
}
