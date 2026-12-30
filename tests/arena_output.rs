use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[derive(Deserialize)]
struct Report {
    detected_tools: Vec<String>,
    workloads: Vec<Workload>,
}

#[derive(Deserialize)]
struct Workload {
    id: String,
    expected_checksum: u64,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    engine: String,
    checksum: u64,
}

#[test]
fn quick_arena_stdout_is_one_checksum_verified_json_report() {
    // LLVM needs clang even when no optional comparison engines are installed.
    if !Path::new("/opt/homebrew/opt/llvm/bin/clang").exists()
        && !Command::new("clang")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    {
        eprintln!("skipping arena because clang is unavailable");
        return;
    }

    let out = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["compare", "--arena", "--quick", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Report = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
        panic!(
            "expected one JSON report ({err}), stdout starts with {:.200}",
            String::from_utf8_lossy(&out.stdout)
        )
    });

    let mut required = vec!["Axiom (LLVM -O3)", "C (clang -O3)"];
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        required.push("Axiom (ARM64 JIT)");
    }
    for (tool, engine) in [
        ("rustc -O", "Rust (rustc -O)"),
        ("go", "Go (go build)"),
        ("python3", "Python 3"),
    ] {
        if report.detected_tools.iter().any(|name| name == tool) {
            required.push(engine);
        }
    }

    let mut ids = BTreeSet::new();
    for workload in &report.workloads {
        let id = &workload.id;
        assert!(ids.insert(id), "duplicate workload {id}");
        for engine in &required {
            assert!(
                workload.entries.iter().any(|e| e.engine == *engine),
                "{id} missing {engine}"
            );
        }
        for entry in &workload.entries {
            assert_eq!(
                entry.checksum, workload.expected_checksum,
                "{id} checksum mismatch for {}",
                entry.engine
            );
        }
    }
    assert_eq!(ids.len(), 7, "unexpected workloads: {ids:?}");
}
