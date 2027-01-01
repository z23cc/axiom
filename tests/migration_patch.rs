//! Unison-inspired first-class hash-pinned semantic migration patches (`axiom.migration.v1`).

use axiom::ai::acp::{McpState, handle_mcp_message};
use axiom::migration_patch::{
    MIGRATION_PATCH_SCHEMA, MigrationEntry, MigrationPatch, apply_migration_patch_path,
    apply_migration_patch_source, export_migration_patch,
};
use std::fs;
use std::process::Command;

#[test]
fn exports_and_replays_hash_pinned_rename_add_param_and_diff_verified_body_across_workspace() {
    // 1. Export patch from old -> new:
    //    - `calc` renamed to `compute_total` (even with α-renamed param `v` -> `amount`!)
    //    - `scale` gains a trailing param `offset: u64`
    //    - `double` refactors body `x * 2` -> `x + x` (Z3-proven equivalent!)
    let old_lib = r#"module math
pub fn calc(v: u64) -> u64 requires { v < 1000 } {
    let base = v + 10;
    base
}
pub fn scale(x: u64) -> u64 requires { x < 1000 } { x * 3 }
pub fn double(x: u64) -> u64 requires { x < 1000 } ensures |r| { r == x + x } {
    x * 2
}
"#;
    let new_lib = r#"module math
pub fn compute_total(amount: u64) -> u64 requires { amount < 1000 } {
    let result = amount + 10;
    result
}
pub fn scale(x: u64, offset: u64) -> u64 requires { x < 1000, offset < 1000 } { x * 3 + offset }
pub fn double(x: u64) -> u64 requires { x < 1000 } ensures |r| { r == x + x } {
    x + x
}
"#;

    let patch = export_migration_patch(old_lib, new_lib).expect("export migration patch");
    assert_eq!(patch.schema, MIGRATION_PATCH_SCHEMA);
    assert!(
        patch.entries.iter().any(|e| matches!(
            e,
            MigrationEntry::Rename {
                from_symbol,
                from_hash: Some(_),
                to_symbol
            } if from_symbol == "calc" && to_symbol == "compute_total"
        )),
        "expected α-equivalent rename entry: {:#?}",
        patch.entries
    );
    assert!(
        patch.entries.iter().any(|e| matches!(
            e,
            MigrationEntry::AddParam {
                from_symbol,
                param_name,
                ..
            } if from_symbol == "scale" && param_name == "offset"
        )),
        "expected add_param entry: {:#?}",
        patch.entries
    );
    assert!(
        patch.entries.iter().any(|e| matches!(
            e,
            MigrationEntry::ReplaceBody {
                from_symbol,
                from_hash: Some(_),
                ..
            } if from_symbol == "double"
        )),
        "expected replace_body entry: {:#?}",
        patch.entries
    );

    // 2. Replay the exported patch across a multi-file workspace (even after α-renaming `calc`'s
    //    local variable in `math.ax` — the α-digest pin MUST still match!).
    let root = crate::temp::temp_folder();
    let math_path = root.join("math.ax");
    let main_path = root.join("main.ax");
    let alpha_lib = old_lib.replace("let base = v + 10;\n    base", "let tmp = v + 10;\n    tmp");
    let main_src = r#"module app
import math;
fn main() -> u64 {
    math::calc(5) + math::scale(4) + math::double(7)
}
test "migration works" {
    assert_eq(main(), 41);
}
"#;
    fs::write(&math_path, &alpha_lib).unwrap();
    fs::write(&main_path, main_src).unwrap();

    let report = apply_migration_patch_path(&main_path, &patch, true).expect("apply patch");
    assert!(report.committed, "expected commit, got: {report:#?}");
    assert_eq!(report.applied_entries.len(), 3);
    assert!(report.applied_entries.iter().all(|e| e.hash_verified));
    assert!(
        report
            .diff_verify_equivalent
            .iter()
            .any(|name| name.contains("double")),
        "expected Z3 diff-verify equivalence for `double`: {report:#?}"
    );
    let new_main = report
        .changed_files
        .iter()
        .find(|(k, _)| k.ends_with("main.ax"))
        .map(|(_, v)| v.as_str())
        .expect("main.ax in changed_files");
    assert!(new_main.contains("math::compute_total(5)"), "{new_main}");
    assert!(new_main.contains("math::scale(4, 0)"), "{new_main}");

    // 3. CLI round-trip: `--export-patch` + `--apply-patch --write --json`, then `axiom test`!
    let patch_file = root.join("migration.json");
    let old_file = root.join("old_snap.ax");
    let new_file = root.join("new_snap.ax");
    fs::write(&old_file, old_lib).unwrap();
    fs::write(&new_file, new_lib).unwrap();

    let bin = env!("CARGO_BIN_EXE_axiom");
    let exp = Command::new(bin)
        .args([
            "patch",
            old_file.to_str().unwrap(),
            "--export-patch",
            patch_file.to_str().unwrap(),
            "--new",
            new_file.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(exp.status.success(), "{exp:?}");

    let app = Command::new(bin)
        .args([
            "patch",
            main_path.to_str().unwrap(),
            "--apply-patch",
            patch_file.to_str().unwrap(),
            "--verify-equiv",
            "--write",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(app.status.success(), "{app:?}");
    let app_json: serde_json::Value = serde_json::from_slice(&app.stdout).unwrap();
    assert_eq!(app_json["committed"], true, "{app_json}");

    // Migrated multi-file workspace passes `axiom test` cleanly!
    let tst = Command::new(bin)
        .args(["test", main_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        tst.status.success(),
        "migrated workspace test failed:\n{}\n{}",
        String::from_utf8_lossy(&tst.stdout),
        String::from_utf8_lossy(&tst.stderr)
    );
}

#[test]
fn rejects_hash_mismatch_and_divergent_body_with_atomic_rollback_and_mcp_support() {
    let base_src = r#"module guard
fn double(x: u64) -> u64 requires { x < 1000 } {
    x * 2
}
fn main() -> u64 { double(5) }
"#;
    // 1. Stale/forged hash pin MUST reject with HASH_MISMATCH!
    let wrong_hash = MigrationPatch {
        schema: MIGRATION_PATCH_SCHEMA.into(),
        description: "wrong hash".into(),
        entries: vec![MigrationEntry::Rename {
            from_symbol: "double".into(),
            from_hash: Some("0".repeat(64)),
            to_symbol: "times_two".into(),
        }],
    };
    let rep_hash = apply_migration_patch_source(base_src, &wrong_hash, false).unwrap();
    assert!(!rep_hash.committed);
    assert!(
        rep_hash.errors.iter().any(|e| e.contains("HASH_MISMATCH")),
        "{rep_hash:#?}"
    );
    assert!(rep_hash.changed_files.is_empty());

    // 2. Divergent ReplaceBody (`x * 2` -> `x + 1`) MUST roll back via Z3 diff-verify!
    let broken_body = MigrationPatch {
        schema: MIGRATION_PATCH_SCHEMA.into(),
        description: "broken body".into(),
        entries: vec![MigrationEntry::ReplaceBody {
            from_symbol: "double".into(),
            from_hash: None,
            new_body: "{ x + 1 }".into(),
        }],
    };
    let rep_div = apply_migration_patch_source(base_src, &broken_body, true).unwrap();
    assert!(
        !rep_div.committed,
        "expected rollback on divergent body: {rep_div:#?}"
    );
    assert!(
        rep_div
            .errors
            .iter()
            .any(|e| e.contains("DIFF_VERIFY_DIVERGENT")),
        "{rep_div:#?}"
    );

    // 3. MCP round-trip (`axiom_export_migration` + `axiom_apply_migration`).
    let mut mcp = McpState::default();
    let new_src = base_src.replace("x * 2", "x + x");
    let export_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "axiom_export_migration",
            "arguments": {
                "old_source": base_src,
                "new_source": new_src
            }
        }
    });
    let export_resp: serde_json::Value =
        serde_json::from_str(&handle_mcp_message(&mut mcp, &export_req.to_string()).unwrap())
            .unwrap();
    let patch_text = export_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("patch JSON text");

    let apply_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "axiom_apply_migration",
            "arguments": {
                "source": base_src,
                "patch": patch_text,
                "verify_equiv": true
            }
        }
    });
    let apply_resp: serde_json::Value =
        serde_json::from_str(&handle_mcp_message(&mut mcp, &apply_req.to_string()).unwrap())
            .unwrap();
    let apply_text = apply_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("apply report text");
    let report_json: serde_json::Value = serde_json::from_str(apply_text).unwrap();
    assert_eq!(report_json["committed"], true, "{report_json}");
}
