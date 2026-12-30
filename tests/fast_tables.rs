#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use axiom::codegen_arm64::JitValue;
use axiom::inc_jit::{AxiomDaemonEngine, IncrementalJitEngine};
use axiom::parser::parse_module;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("axiom-fast-tables-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn fast(&self, source: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
        cmd.current_dir(&self.0)
            .env("TMPDIR", &self.0)
            .env("PATH", "/nonexistent")
            .args(["build", source, "--fast", "-o", "./app"]);
        cmd
    }

    fn build(&self, source: &str) {
        let out = self.fast(source).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("built-in linker"),
            "{out:?}"
        );
    }

    fn run(&self) -> Command {
        let mut cmd = Command::new(self.0.join("app"));
        cmd.current_dir(&self.0).env("PATH", "/nonexistent");
        cmd
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn wide_rows_and_column_operations_without_external_tools() {
    let source = r#"module wide
        table Rows {
            id: u64, title: str, active: bool, amount: i64, rate: f64,
            a: u64, b: u64, c: u64, d: u64, total: u64,
        }
        fn main() -> u64 uses { Rows } {
            Rows.reserve(1);
            if Rows.len() != 0 { return 1; }
            let first = Rows.insert(11, "alpha", true, -17, 2.5, 6, 7, 8, 9, 10);
            let second = Rows.insert(22, "b", false, -3, 0.5, 16, 17, 18, 19, 20);
            Rows.reserve(32);
            if Rows.len() != 2 || Rows[first].id != 11 || Rows[second].id != 22 { return 2; }
            if Str.len(Rows[first].title) != 5 || !Rows[first].active { return 3; }
            if Rows[first].amount != -17 || Rows[first].rate != 2.5 { return 4; }
            if Rows[first].a != 6 || Rows[first].b != 7 || Rows[first].c != 8 { return 5; }
            if Rows[first].d != 9 || Rows[first].total != 10 || Rows[second].total != 20 { return 6; }
            Rows[second].title = "beta";
            Rows[second].active = true;
            Rows[second].amount = -31;
            Rows[second].rate = 3.25;
            Rows[second].total = Rows[first].total + 1;
            if Str.len(Rows[second].title) != 4 || !Rows[second].active { return 7; }
            if Rows[second].amount != -31 || Rows[second].rate != 3.25 { return 8; }
            if Rows.sum(total) != 21 { return 9; }

            Rows.fill_seq(4, 3);
            if Rows.len() != 4 || Rows[3].id != 6 || Rows[0].total != 3 { return 10; }
            if Rows[first].title != "alpha" || !Rows[first].active || Rows[first].rate != 2.5 { return 11; }
            if Rows[second].title != "beta" || !Rows[second].active || Rows[second].rate != 3.25 { return 12; }
            if Rows[2].title != "" || Rows[2].active || Rows[2].rate != 0.0 { return 13; }
            if Rows[3].title != "" || Rows[3].active || Rows[3].rate != 0.0 { return 14; }
            Rows.add_all(total, 6);
            if Rows.sum(id) != 18 || Rows[3].total != 12 { return 15; }
            let result = Rows.sum(total);
            Rows.clear();
            if Rows.len() != 0 || Rows.sum(total) != 0 { return 16; }
            result
        }"#;
    let dir = TestDir::new("wide");
    fs::write(dir.0.join("main.ax"), source).unwrap();
    dir.build("main.ax");
    let out = dir.run().output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "[Axiom Native] 42"
    );
}

#[test]
fn native_and_jit_report_bounds_and_capacity_faults() {
    for (name, op, expected) in [
        ("load", "T[1].x", "table index out of bounds"),
        ("store", "T[1].x = 2; 0", "table index out of bounds"),
        (
            "reserve",
            "T.reserve(18446744073709551615); 0",
            "table capacity exceeded",
        ),
    ] {
        let source = format!(
            "module bounds
            table T {{ x: u64, }}
            fn main() -> u64 uses {{ T }} {{
                T.reserve(8);
                let _k = T.insert(1);
                {op}
            }}"
        );
        let dir = TestDir::new(name);
        fs::write(dir.0.join("main.ax"), &source).unwrap();
        dir.build("main.ax");
        let out = dir.run().output().unwrap();
        assert_eq!(out.status.code(), Some(101), "{name}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{name}: {out:?}"
        );
        let err = AxiomDaemonEngine::new().run_source(&source).unwrap_err();
        assert!(err.contains(expected), "{name}: {err}");
    }
}

#[test]
fn cached_jit_image_starts_with_empty_tables_each_run() {
    let source = "module isolated
        table A { x: u64, }
        table B { x: u64, }
        fn main() -> u64 uses { A, B } {
            let _a = A.insert(40);
            let _b = B.insert(2);
            A[0].x + B[0].x + A.len() + B.len()
        }";
    let mut engine = AxiomDaemonEngine::new();
    assert_eq!(engine.run_source(source).unwrap().value, JitValue::U64(44));
    let warm = engine.run_source(source).unwrap();
    assert_eq!(warm.cache_hits, 1);
    assert_eq!(warm.value, JitValue::U64(44));
}

#[test]
fn preceding_unrelated_table_invalidates_embedded_table_id() {
    let source = "module shifted
        table Rows { x: u64, }
        fn main() -> u64 uses { Rows } { Rows.len() }";
    let before = parse_module(source).unwrap();
    let after =
        parse_module(&source.replace("table Rows", "table Other { y: u64, }\ntable Rows")).unwrap();

    macro_rules! compare {
        ($compile:ident) => {{
            let mut engine = IncrementalJitEngine::new();
            let old = engine.$compile(&before).unwrap().unwrap();
            let warm = engine.$compile(&after).unwrap().unwrap();
            let cold = IncrementalJitEngine::new()
                .$compile(&after)
                .unwrap()
                .unwrap();
            assert_ne!(
                old.0,
                cold.0,
                "table ID unchanged on {}",
                stringify!($compile)
            );
            assert_eq!(warm.0, cold.0, "stale table ID on {}", stringify!($compile));
        }};
    }
    compare!(compile_arm64_incremental);
    compare!(compile_x86_64_incremental);
}

#[test]
fn fast_rejects_gpu_table_operations() {
    let dir = TestDir::new("gpu");
    let out = dir
        .fast(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/systems/silicon_10m_gpu.ax"
        ))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("does not support GPU table operations"),
        "{out:?}"
    );
    assert!(!dir.0.join("app").exists());
}

#[test]
fn fast_and_llvm_stage_one_emit_identical_sample_ir() {
    const COMPILER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bootstrap/axiomc_self.ax");
    const SAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/bootstrap/bootstrap_target.ax"
    );
    let dir = TestDir::new("stage1");
    dir.build(COMPILER);
    let fast = dir.run().args([SAMPLE, "fast.ll"]).output().unwrap();
    assert!(fast.status.success(), "{fast:?}");
    let ir = fs::read_to_string(dir.0.join("fast.ll")).unwrap();
    assert!(ir.contains("define i64 @s1_fn_fib("), "{fast:?}");

    let build = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&dir.0)
        .env("TMPDIR", &dir.0)
        .args(["build", COMPILER, "--target", "native", "-o", "./llvm"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let llvm = Command::new(dir.0.join("llvm"))
        .current_dir(&dir.0)
        .args([SAMPLE, "llvm.ll"])
        .output()
        .unwrap();
    assert!(llvm.status.success(), "{llvm:?}");
    assert_eq!(ir, fs::read_to_string(dir.0.join("llvm.ll")).unwrap());
}
