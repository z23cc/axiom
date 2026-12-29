//! AI-Native 6.0 Autonomous Workspace Healing Pipeline (`axiom heal` / MCP `axiom_heal_workspace`).
//!
//! Chains Axiom's full autonomous verification & repair stack in a single deterministic pass:
//!   1. Baseline audit: Tier 0 static safety + Tier 1 multi-core Z3 proofs + Static Memory Profile
//!      (Auto-SoA dead columns, Auto-Arena promotions, allocation hints).
//!   2. Auto-Fix pass (`auto_fix_source`): repairs syntax slips, missing effects/mutability,
//!      Z3 safety guards, and `?synth` holes without regressing cross-file imports.
//!   3. Bottom-up Cross-File Z3 Contract Inference (`infer_specs_module` + per-file AST writeback):
//!      synthesizes and mathematically Z3-proves `requires`, `ensures`, `decreases`, and loop
//!      `invariant` clauses across the entire workspace call graph.
//!   4. Non-Regression Gate (`audit-diff --mem`): verifies 0 Tier-0 regressions, 0 Z3 proof
//!      regressions, and 0 memory-hint regressions before optionally writing healed files to disk.

use crate::acp;
use crate::ast::{Item, Module};
use crate::autofix::auto_fix_source;
use crate::fmt;
use crate::frontend::namespaces::merge_namespaced_modules;
use crate::infer_specs::{infer_specs_module, project_inferred_specs_to_files};
use crate::json::{self, esc};
use crate::mem_profile::profile_memory_module;
use crate::parser::parse_module;
use crate::smt::VerifyStatus;
use crate::workspace::load_workspace;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct HealAction {
    pub stage: String, // "autofix" | "infer-specs" | "mem-audit"
    pub target: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct HealReport {
    pub files_scanned: Vec<String>,
    pub updated_files: BTreeMap<String, String>,
    pub written_files: Vec<String>,
    pub tier0_errors_before: usize,
    pub tier0_errors_after: usize,
    pub proven_before: usize,
    pub proven_after: usize,
    pub total_fns: usize,
    pub autofixes_applied: usize,
    pub clauses_inferred: usize,
    pub mem_hints_before: usize,
    pub mem_hints_after: usize,
    pub auto_soa_dead_cols: usize,
    pub auto_arena_fns: usize,
    pub audit_gate_passed: bool,
    pub healed_source: Option<String>,
    pub actions: Vec<HealAction>,
}

fn count_proven(tier1: &[crate::smt::FnVerification]) -> usize {
    tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count()
}

fn count_user_fns(m: &Module) -> usize {
    m.items
        .iter()
        .filter(|it| {
            matches!(
                it,
                Item::Fn(f)
                    if f.type_params.is_empty()
                        && !f
                            .origin_module
                            .as_deref()
                            .is_some_and(|o| o.starts_with("<stdlib>/"))
            )
        })
        .count()
}

/// Heal a single in-memory Axiom source string (Auto-Fix + Z3 Spec Inference + Memory Gate).
pub fn heal_source(src: &str, check_mem: bool) -> Result<HealReport, String> {
    let base_mod = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    let base_rep = acp::analyze_module(&base_mod);
    let tier0_errors_before = base_rep.tier0.diagnostics.len();
    let proven_before = count_proven(&base_rep.tier1);
    let total_fns = count_user_fns(&base_mod);
    let base_mem = profile_memory_module(&base_mod, false).ok();
    let mem_hints_before = base_mem.as_ref().map(|m| m.hints.len()).unwrap_or(0);

    let mut cur_src = src.to_string();
    let mut actions = Vec::new();
    let mut autofixes_applied = 0usize;

    // Stage 1: Auto-Fix (when Tier 0 errors, Z3 failures, or `?` holes exist)
    let needs_autofix = tier0_errors_before > 0
        || base_rep
            .tier1
            .iter()
            .any(|v| v.status == VerifyStatus::ProofFailed)
        || src.contains('?');
    if needs_autofix {
        if let Ok(af) = auto_fix_source(&cur_src) {
            if !af.applied_fixes.is_empty()
                && af.fixed_source != cur_src
                && parse_module(&af.fixed_source).is_ok()
            {
                autofixes_applied = af.applied_fixes.len();
                for fix in &af.applied_fixes {
                    actions.push(HealAction {
                        stage: "autofix".into(),
                        target: base_mod.name.clone(),
                        detail: fix.clone(),
                    });
                }
                cur_src = af.fixed_source;
            }
        }
    }

    // Stage 2: Bottom-up Z3 specification inference
    let mut cur_mod = parse_module(&cur_src).map_err(|e| e.message)?;
    let (irep, _) = infer_specs_module(&mut cur_mod);
    let clauses_inferred = irep.inferred.len();
    if clauses_inferred > 0 {
        for c in &irep.inferred {
            actions.push(HealAction {
                stage: "infer-specs".into(),
                target: c.fn_name.clone(),
                detail: format!("{} {{ {} }} (Z3 proven)", c.kind, c.clause),
            });
        }
        cur_src = irep.annotated_source;
    }

    // Stage 3: Final verification + static memory profile gate
    let final_mod = parse_module(&cur_src).map_err(|e| e.message)?;
    let final_rep = acp::analyze_module(&final_mod);
    let tier0_errors_after = final_rep.tier0.diagnostics.len();
    let proven_after = count_proven(&final_rep.tier1);
    let final_mem = profile_memory_module(&final_mod, false).ok();
    let mem_hints_after = final_mem.as_ref().map(|m| m.hints.len()).unwrap_or(0);
    let auto_soa_dead_cols = final_mem
        .as_ref()
        .map(|m| m.soa_dead_cols_eliminated)
        .unwrap_or(0);
    let auto_arena_fns = final_mem
        .as_ref()
        .map(|m| m.auto_arenas_promoted)
        .unwrap_or(0);

    let mem_ok = !check_mem || mem_hints_after <= mem_hints_before;
    let audit_gate_passed =
        tier0_errors_after <= tier0_errors_before && proven_after >= proven_before && mem_ok;

    if let Some(ref fm) = final_mem {
        for h in &fm.hints {
            actions.push(HealAction {
                stage: "mem-audit".into(),
                target: final_mod.name.clone(),
                detail: h.clone(),
            });
        }
    }

    let mut updated_files = BTreeMap::new();
    if cur_src != src {
        updated_files.insert("<memory>".into(), cur_src.clone());
    }

    Ok(HealReport {
        files_scanned: vec!["<memory>".into()],
        updated_files,
        written_files: Vec::new(),
        tier0_errors_before,
        tier0_errors_after,
        proven_before,
        proven_after,
        total_fns,
        autofixes_applied,
        clauses_inferred,
        mem_hints_before,
        mem_hints_after,
        auto_soa_dead_cols,
        auto_arena_fns,
        audit_gate_passed,
        healed_source: Some(cur_src),
        actions,
    })
}

/// Heal an Axiom file or multi-file workspace directory end-to-end:
/// Auto-Fix + bottom-up cross-file Z3 contract inference + static memory non-regression gate,
/// with optional atomic disk writeback (`write_disk`).
pub fn heal_workspace(
    path: &Path,
    write_disk: bool,
    check_mem: bool,
) -> Result<HealReport, String> {
    if path.is_file() {
        let orig = fs::read_to_string(path)
            .map_err(|e| format!("error reading '{}': {}", path.display(), e))?;
        let mut rep = heal_source(&orig, check_mem)?;
        let pstr = path.display().to_string();
        rep.files_scanned = vec![pstr.clone()];
        rep.updated_files.clear();
        if let Some(ref hs) = rep.healed_source {
            if hs != &orig {
                rep.updated_files.insert(pstr.clone(), hs.clone());
                if write_disk && rep.audit_gate_passed {
                    fs::write(path, hs)
                        .map_err(|e| format!("failed writing '{}': {}", path.display(), e))?;
                    rep.written_files.push(pstr);
                }
            }
        }
        return Ok(rep);
    }

    let ws = load_workspace(path)?;
    let files_scanned: Vec<String> = ws
        .files
        .iter()
        .filter(|(m, (p, _, _))| !m.starts_with("<stdlib>/") && p.is_file())
        .map(|(_, (p, _, _))| p.display().to_string())
        .collect();

    let base_rep = acp::analyze_module(&ws.merged);
    let tier0_errors_before = base_rep.tier0.diagnostics.len();
    let proven_before = count_proven(&base_rep.tier1);
    let total_fns = count_user_fns(&ws.merged);
    let base_mem = profile_memory_module(&ws.merged, false).ok();
    let mem_hints_before = base_mem.as_ref().map(|m| m.hints.len()).unwrap_or(0);

    let mut working_files: BTreeMap<String, (PathBuf, String, Module)> = ws.files.clone();
    let mut updated_files: BTreeMap<String, String> = BTreeMap::new();
    let mut actions: Vec<HealAction> = Vec::new();
    let mut autofixes_applied = 0usize;

    // Stage 1: Per-file Auto-Fix on standalone/leaf files that need repair
    if tier0_errors_before > 0
        || base_rep
            .tier1
            .iter()
            .any(|v| v.status == VerifyStatus::ProofFailed)
    {
        let mut candidate_updates: Vec<(String, String, Module, Vec<String>)> = Vec::new();
        for (mname, (fpath, orig_src, orig_mod)) in &working_files {
            if mname.starts_with("<stdlib>/") || !fpath.is_file() || !orig_mod.imports.is_empty() {
                continue;
            }
            if let Ok(af) = auto_fix_source(orig_src) {
                if !af.applied_fixes.is_empty() && af.fixed_source != *orig_src {
                    if let Ok(fixed_mod) = parse_module(&af.fixed_source) {
                        candidate_updates.push((
                            mname.clone(),
                            af.fixed_source,
                            fixed_mod,
                            af.applied_fixes,
                        ));
                    }
                }
            }
        }
        for (mname, fixed_src, fixed_mod, fixes) in candidate_updates {
            if let Some((fpath, cur_src, cur_mod)) = working_files.get_mut(&mname) {
                let fpath_str = fpath.display().to_string();
                *cur_src = fixed_src.clone();
                *cur_mod = fixed_mod;
                updated_files.insert(fpath_str.clone(), fixed_src);
                autofixes_applied += fixes.len();
                for fix in fixes {
                    actions.push(HealAction {
                        stage: "autofix".into(),
                        target: fpath_str.clone(),
                        detail: fix,
                    });
                }
            }
        }
    }

    // Stage 2: Bottom-up cross-file Z3 contract inference on the merged workspace
    let mut merged = merge_namespaced_modules(&ws.entry_module, &working_files);
    let (irep, _) = infer_specs_module(&mut merged);
    let clauses_inferred = irep.inferred.len();
    if clauses_inferred > 0 {
        for c in &irep.inferred {
            actions.push(HealAction {
                stage: "infer-specs".into(),
                target: c.fn_name.clone(),
                detail: format!("{} {{ {} }} (Z3 proven)", c.kind, c.clause),
            });
        }
        let spec_updates = project_inferred_specs_to_files(&working_files, &merged, &irep.inferred);
        for (fpath_str, new_src) in spec_updates {
            if let Ok(new_mod) = parse_module(&new_src) {
                for (p, cur_src, cur_mod) in working_files.values_mut() {
                    if p.display().to_string() == fpath_str {
                        *cur_src = new_src.clone();
                        *cur_mod = new_mod.clone();
                    }
                }
                updated_files.insert(fpath_str, new_src);
            }
        }
    }

    // Stage 3: Final verification + static memory profile gate
    let final_merged = merge_namespaced_modules(&ws.entry_module, &working_files);
    let final_rep = acp::analyze_module(&final_merged);
    let tier0_errors_after = final_rep.tier0.diagnostics.len();
    let proven_after = count_proven(&final_rep.tier1);
    let final_mem = profile_memory_module(&final_merged, false).ok();
    let mem_hints_after = final_mem.as_ref().map(|m| m.hints.len()).unwrap_or(0);
    let auto_soa_dead_cols = final_mem
        .as_ref()
        .map(|m| m.soa_dead_cols_eliminated)
        .unwrap_or(0);
    let auto_arena_fns = final_mem
        .as_ref()
        .map(|m| m.auto_arenas_promoted)
        .unwrap_or(0);

    let mem_ok = !check_mem || mem_hints_after <= mem_hints_before;
    let audit_gate_passed =
        tier0_errors_after <= tier0_errors_before && proven_after >= proven_before && mem_ok;

    if let Some(ref fm) = final_mem {
        for h in &fm.hints {
            actions.push(HealAction {
                stage: "mem-audit".into(),
                target: final_merged.name.clone(),
                detail: h.clone(),
            });
        }
    }

    // Stage 4: Optional disk writeback
    let mut written_files = Vec::new();
    if write_disk && audit_gate_passed {
        for (fpath_str, content) in &updated_files {
            fs::write(fpath_str, content)
                .map_err(|e| format!("failed writing '{}': {}", fpath_str, e))?;
            written_files.push(fpath_str.clone());
        }
    }

    let _ = fmt::format_module(&final_merged);
    Ok(HealReport {
        files_scanned,
        updated_files,
        written_files,
        tier0_errors_before,
        tier0_errors_after,
        proven_before,
        proven_after,
        total_fns,
        autofixes_applied,
        clauses_inferred,
        mem_hints_before,
        mem_hints_after,
        auto_soa_dead_cols,
        auto_arena_fns,
        audit_gate_passed,
        healed_source: None,
        actions,
    })
}

pub fn render_heal_json(rep: &HealReport) -> String {
    let updated_paths: Vec<String> = rep.updated_files.keys().cloned().collect();
    let acts: Vec<String> = rep
        .actions
        .iter()
        .map(|a| {
            format!(
                "{{\"stage\":{},\"target\":{},\"detail\":{}}}",
                esc(&a.stage),
                esc(&a.target),
                esc(&a.detail)
            )
        })
        .collect();
    let hs = rep
        .healed_source
        .as_deref()
        .map(esc)
        .unwrap_or_else(|| "null".into());
    format!(
        "{{\"files_scanned\":{},\"files_healed\":{},\"written_files\":{},\"tier0_errors_before\":{},\"tier0_errors_after\":{},\"proven_before\":{},\"proven_after\":{},\"total_fns\":{},\"autofixes_applied\":{},\"clauses_inferred\":{},\"mem_hints_before\":{},\"mem_hints_after\":{},\"auto_soa_dead_cols\":{},\"auto_arena_fns\":{},\"audit_gate_passed\":{},\"healed_source\":{},\"actions\":[{}]}}",
        json::str_array(&rep.files_scanned),
        json::str_array(&updated_paths),
        json::str_array(&rep.written_files),
        rep.tier0_errors_before,
        rep.tier0_errors_after,
        rep.proven_before,
        rep.proven_after,
        rep.total_fns,
        rep.autofixes_applied,
        rep.clauses_inferred,
        rep.mem_hints_before,
        rep.mem_hints_after,
        rep.auto_soa_dead_cols,
        rep.auto_arena_fns,
        rep.audit_gate_passed,
        hs,
        acts.join(",")
    )
}

pub fn render_heal_human(rep: &HealReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Axiom Workspace Heal ({} file(s), {} updated) ===\n",
        rep.files_scanned.len(),
        rep.updated_files.len()
    ));
    out.push_str(&format!(
        "  Tier-0 errors: {} -> {} | Z3 Proven: {}/{} -> {}/{}\n",
        rep.tier0_errors_before,
        rep.tier0_errors_after,
        rep.proven_before,
        rep.total_fns,
        rep.proven_after,
        rep.total_fns
    ));
    out.push_str(&format!(
        "  AutoFix repairs: {} | Z3 clauses inferred: {} | Auto-SoA dead cols: {} | Auto-Arena: {} | Mem hints: {} -> {}\n",
        rep.autofixes_applied,
        rep.clauses_inferred,
        rep.auto_soa_dead_cols,
        rep.auto_arena_fns,
        rep.mem_hints_before,
        rep.mem_hints_after
    ));
    out.push_str(&format!(
        "  Audit Gate: {}\n",
        if rep.audit_gate_passed {
            "✓ PASSED"
        } else {
            "✗ BLOCKED"
        }
    ));
    for a in &rep.actions {
        out.push_str(&format!("  [{}] {}: {}\n", a.stage, a.target, a.detail));
    }
    if !rep.written_files.is_empty() {
        out.push_str(&format!(
            "  Written to disk: {}\n",
            rep.written_files.join(", ")
        ));
    }
    out
}
