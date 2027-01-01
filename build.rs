use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The names and contents of all files below `root`.
fn hash_tree(root: &str) -> u64 {
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::from(root)];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).expect("failed to list sources") {
            let path = entry.expect("failed to list sources").path();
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
    hasher.finish()
}

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=runtime");
    println!("cargo:rerun-if-env-changed=AXIOM_BUNDLE_LINUX_X86_64");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    // Identifies the compiler by its sources. Written to a file included by one leaf module
    // (`src/build_id.rs`) instead of `cargo:rustc-env` so an edit to `src/` does not change the
    // compiler environment or force recompilation of unrelated modules and integration tests.
    let build_id = format!("{:016x}", hash_tree("src"));
    let build_id_path = out_dir.join("build_id.txt");
    if fs::read_to_string(&build_id_path).ok().as_deref() != Some(build_id.as_str()) {
        fs::write(&build_id_path, &build_id).expect("record the build id");
    }
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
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
    // Each edit of `src` runs this script, but only the inputs of the C runtime build it again.
    let stamp = out_dir.join("runtime.stamp");
    let version = Command::new(compiler).arg("--version").output();
    let mut hasher = DefaultHasher::new();
    hash_tree("runtime").hash(&mut hasher);
    include_str!("build.rs").hash(&mut hasher);
    version
        .expect("run the C compiler")
        .stdout
        .hash(&mut hasher);
    for name in ["TARGET", "SDKROOT", "AXIOM_BUNDLE_LINUX_X86_64"] {
        env::var_os(name).hash(&mut hasher);
    }
    let inputs = format!("{:016x}", hasher.finish());
    if fs::read_to_string(&stamp).ok().as_ref() != Some(&inputs) {
        let _ = fs::remove_file(&stamp);
        compile_runtime(&out_dir, &target_os, compiler);
        fs::write(&stamp, inputs).expect("record the inputs of the runtime");
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=axiom_rt");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_SQLITE");
    if env::var_os("CARGO_FEATURE_SQLITE").is_some() {
        println!("cargo:rustc-link-lib=sqlite3");
    }
    if mac {
        println!("cargo:rustc-link-lib=framework=Metal");
        println!("cargo:rustc-link-lib=framework=Foundation");
    } else {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
    }
}

fn compile_runtime(out_dir: &Path, target_os: &str, compiler: &str) {
    let mac = target_os == "macos";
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
    // Keep debug sections and frame pointers out of release and fast builds.
    for debug in [false, true] {
        let dir = if debug {
            out_dir.join("dwarf")
        } else {
            out_dir.to_path_buf()
        };
        fs::create_dir_all(&dir).expect("create runtime output directory");
        let lib_path = dir.join("libaxiom_rt.a");
        let mut archive = if mac {
            let mut cmd = Command::new("libtool");
            cmd.args(["-static", "-o"]);
            cmd
        } else {
            let mut cmd = Command::new("ar");
            cmd.arg("rcs");
            cmd
        };
        archive.arg(&lib_path);
        let mut compilers = Vec::new();
        for (source, object) in &sources {
            let object = dir.join(object.file_name().unwrap());
            let mut cmd = Command::new(compiler);
            if debug {
                cmd.args([
                    "-gdwarf-5",
                    "-fno-omit-frame-pointer",
                    "-fno-optimize-sibling-calls",
                ]);
            }
            if mac {
                cmd.args(["-DAXIOM_METAL", "-mmacosx-version-min=11.0"]);
                if *source == platform {
                    cmd.arg("-fobjc-arc");
                }
            }
            if target_os == "linux" {
                cmd.args(["-fPIC", "-ffunction-sections", "-fdata-sections"]);
            }
            let child = cmd
                .args(["-O3", "-c", source, "-o"])
                .arg(&object)
                .spawn()
                .expect("failed to invoke runtime compiler");
            compilers.push((source, child));
            archive.arg(object);
        }
        for (source, mut child) in compilers {
            let status = child.wait().expect("wait for the runtime compiler");
            assert!(status.success(), "compiling {source} failed with {status}");
        }
        let status = archive.status().expect("invoke runtime archiver");
        assert!(
            status.success(),
            "creating {} failed with {status}",
            lib_path.display()
        );
    }
    bundle_fast_runtime(out_dir, target_os, compiler, &sources);
}

// Resolve the platform ABI once, alongside the compiler's C runtime. User
// programs only need relocations against these images, never an SDK or ld.
fn bundle_fast_runtime(out: &Path, os: &str, cc: &str, sources: &[(&str, PathBuf)]) {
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
    const BASIC: &[&str] = &[
        "io_set_args",
        "program_end",
        "fault",
        "print_ret_u64",
        "vec_with_capacity",
        "vec_new",
        "vec_drop",
        "vec_clear",
        "vec_push",
        "vec_get",
        "vec_set",
        "vec_len",
        "vec_zeroed",
        "vec_sum",
        "vec_get_unchecked",
        "vec_set_unchecked",
    ];
    const EXTRA: &[&str] = &[
        "arena_enter",
        "arena_exit",
        "print_ret_bool",
        "print_ret_f64",
        "print_ret_i64",
        "console_bool",
        "console_f64",
        "console_i64",
        "console_u64",
        "console_str",
        "console_end",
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
        "map_new",
        "map_with_capacity",
        "map_remove",
        "map_reserve",
        "map_drop",
        "map_set",
        "map_at",
        "map_len",
    ];
    let compact = |cmd: &mut Command, apple: bool, extra: &[&str]| {
        // Both object linkers resolve only external definitions.
        cmd.arg("-Wl,-x");
        let prefix = if apple { "_" } else { "" };
        cmd.arg(if apple {
            "-Wl,-dead_strip"
        } else {
            "-Wl,--gc-sections"
        });
        for suffix in BASIC.iter().chain(extra) {
            cmd.arg(format!("-Wl,-u,{prefix}axiom_{suffix}"));
        }
    };
    // The HAL constructor roots the network dispatch table even under dead stripping.
    // Programs importing any HAL operation still select the full runtime.
    let compact_source =
        |path: &str| matches!(path, "runtime/axiom_core.c" | "runtime/ax_bytes_hw.c");
    for (name, metal) in [("fast-macos", false), ("fast-metal", true)] {
        if !mac {
            if !metal {
                fs::write(out.join("fast-macos-small"), []).unwrap();
                fs::write(out.join("fast-macos-basic"), []).unwrap();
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
        if !metal {
            let mut small = Command::new(cc);
            small.args(cmd.get_args());
            for (source, obj) in sources {
                if compact_source(source) {
                    small.arg(obj);
                }
            }
            let mut basic = Command::new(cc);
            basic.args(small.get_args());
            compact(&mut basic, true, &[]);
            link(&mut basic, "fast-macos-basic");
            compact(&mut small, true, EXTRA);
            link(&mut small, "fast-macos-small");
        }
        for (source, obj) in sources {
            if metal || !matches!(*source, "runtime/axiom_silicon.m" | "runtime/ax_tensor.c") {
                cmd.arg(obj);
            }
        }
        if metal {
            cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
        }
        link(&mut cmd, name);
    }
    if !linux && env::var("AXIOM_BUNDLE_LINUX_X86_64").as_deref() != Ok("1") {
        fs::write(out.join("fast-linux-basic"), []).unwrap();
        fs::write(out.join("fast-linux-small"), []).unwrap();
        fs::write(out.join("fast-linux"), []).unwrap();
        return;
    }
    for (name, roots) in [
        ("fast-linux-basic", Some(&[][..])),
        ("fast-linux-small", Some(EXTRA)),
        ("fast-linux", None),
    ] {
        let small = roots.is_some();
        let mut cmd = Command::new(if linux { cc } else { "zig" });
        if linux {
            cmd.arg("-pie");
        } else {
            // Opt-in cross packaging. Zig supplies the Linux headers, CRT and musl.
            cmd.args([
                "cc",
                "-target",
                "x86_64-linux-musl",
                "-static",
                "-O3",
                "-g0",
            ]);
            if small {
                cmd.args(["-ffunction-sections", "-fdata-sections"]);
            }
        }
        for (source, obj) in sources {
            if small && !compact_source(source) {
                continue;
            }
            if linux {
                cmd.arg(obj);
            } else if *source == "runtime/axiom_silicon.m" {
                cmd.arg("runtime/axiom_portable.c");
            } else {
                cmd.arg(source);
            }
        }
        cmd.args([
            "runtime/fast_linux.S",
            "-Wl,-T,runtime/fast_linux.ld",
            "-Wl,--build-id=none",
            "-lm",
            "-lpthread",
        ]);
        if let Some(extra) = roots {
            compact(&mut cmd, false, extra);
        } else {
            cmd.arg("-Wl,--no-gc-sections");
        }
        link(&mut cmd, name);
    }
}
