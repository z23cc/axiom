use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=runtime/axiom_silicon.m");
    println!("cargo:rerun-if-changed=runtime/axiom_portable.c");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let obj_path = out_dir.join("axiom_rt.o");
    let lib_path = out_dir.join("libaxiom_rt.a");

    let status = if target_os == "macos" {
        Command::new("clang")
            .args([
                "-O3",
                "-fobjc-arc",
                "-mmacosx-version-min=11.0",
                "-c",
                "runtime/axiom_silicon.m",
                "-o",
            ])
            .arg(&obj_path)
            .status()
            .expect("failed to invoke clang on runtime/axiom_silicon.m")
    } else {
        let compiler = if Command::new("clang").arg("--version").output().is_ok() {
            "clang"
        } else {
            "cc"
        };
        Command::new(compiler)
            .args(["-O3", "-c", "runtime/axiom_portable.c", "-o"])
            .arg(&obj_path)
            .status()
            .expect("failed to invoke C compiler on runtime/axiom_portable.c")
    };
    assert!(
        status.success(),
        "compiling native Axiom JIT runtime failed with {:?}",
        status
    );

    let ar_status = if target_os == "macos" {
        Command::new("libtool")
            .args(["-static", "-o"])
            .arg(&lib_path)
            .arg(&obj_path)
            .status()
            .expect("failed to invoke libtool for libaxiom_rt.a")
    } else {
        Command::new("ar")
            .arg("rcs")
            .arg(&lib_path)
            .arg(&obj_path)
            .status()
            .expect("failed to invoke ar for libaxiom_rt.a")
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
