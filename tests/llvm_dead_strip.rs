#![cfg(target_os = "macos")]

#[path = "support/temp.rs"]
mod temp;

use axiom::codegen_llvm::{compile_to_native, link_llvm_ir_with_runtime};
use axiom::parser::parse_module;
use std::path::Path;
use std::process::Command;

fn symbols(bin: &Path) -> String {
    let output = Command::new("nm").arg("-j").arg(bin).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn check_native(source: &str, expected: u64) {
    let module = parse_module(source).unwrap();
    let native = temp::temp_path("native");
    let standalone = native.with_file_name("standalone");
    let built = compile_to_native(&module, &Default::default(), &native, true).unwrap();
    // Relink the exact same IR through the standalone API, which preserves unused symbols.
    link_llvm_ir_with_runtime(&built.ll_path, &standalone).unwrap();

    for bin in [&*native, &standalone] {
        let run = Command::new(bin).output().unwrap();
        assert!(run.status.success(), "{bin:?}: {run:?}");
        assert_eq!(
            String::from_utf8(run.stdout).unwrap(),
            format!("[Axiom Native] {expected}\n"),
            "{bin:?}"
        );
    }

    let full = symbols(&standalone);
    let stripped = symbols(&native);
    for unused in ["_axiom_vec_sort", "_axiom_str_split"] {
        assert!(full.lines().any(|s| s == unused), "baseline lacks {unused}");
        assert!(!stripped.lines().any(|s| s == unused), "retained {unused}");
    }

    let before = standalone.metadata().unwrap().len();
    let after = native.metadata().unwrap().len();
    assert!(after < before, "native={after}, standalone={before}");
}

#[test]
fn tiny_native_drops_unused_runtime() {
    check_native("module tiny\nfn main() -> u64 { 7 }", 7);
}

#[test]
fn native_keeps_used_containers_and_strings() {
    check_native(
        r#"module data
        fn main() -> u64 {
            let mut v = Vec<u64>.new();
            v.push(37);
            let mut m = Map.new();
            m.set(7, v.get(0));
            let label = Str.concat("axi", "om");
            m.get(7) + Str.len(label)
        }"#,
        42,
    );
}
