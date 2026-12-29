use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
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
    println!("cargo:rerun-if-changed=runtime/ax_json.c");
    println!("cargo:rerun-if-changed=runtime/ax_tensor.c");
    println!("cargo:rerun-if-changed=runtime/ax_net.c");
    println!("cargo:rerun-if-changed=runtime/ax_hal.c");
    println!("cargo:rerun-if-changed=runtime/axiom_core.h");
    println!("cargo:rerun-if-changed=runtime/axiom_events.h");
    println!("cargo:rerun-if-changed=runtime/axiom_silicon.m");
    println!("cargo:rerun-if-changed=runtime/axiom_portable.c");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let lib_path = out_dir.join("libaxiom_rt.a");
    let mac = target_os == "macos";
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
        ("runtime/ax_json.c", out_dir.join("ax_json.o")),
        ("runtime/ax_tensor.c", out_dir.join("ax_tensor.o")),
        ("runtime/ax_net.c", out_dir.join("ax_net.o")),
        ("runtime/ax_hal.c", out_dir.join("ax_hal.o")),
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
        let status = cmd
            .args(["-O3", "-c", source, "-o"])
            .arg(object)
            .status()
            .expect("failed to invoke runtime compiler");
        assert!(status.success(), "compiling {source} failed with {status}");
    }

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
    println!("cargo:rustc-link-lib=sqlite3");
    if target_os == "macos" {
        println!("cargo:rustc-link-lib=framework=Metal");
        println!("cargo:rustc-link-lib=framework=Foundation");
    } else {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
    }
}
