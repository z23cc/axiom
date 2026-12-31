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
use crate::ai::evidence;
use crate::ai::program::Program;
use crate::ast::{Item, Module};
use crate::autofix::{auto_fix, auto_fix_source, AutoFixReport};
use crate::check::check_module;
use crate::frontend::namespaces::merge_namespaced_modules_with_aliases;
use crate::infer_specs::{
    infer_file, infer_module, own_modules, project_inferred_specs_to_files, InferredClause,
};
use crate::json::{self, esc};
use crate::mem_profile::{profile_memory_module, MemProfileReport};
use crate::parser::parse_module;
use crate::rewrite::{write_sources, SourceChange};
use crate::smt::{FnVerification, VerifyStatus};
use crate::workspace::load_workspace;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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
    /// The functions with a failed or missing proof.
    pub unproven_after: Vec<String>,
    pub total_fns: usize,
    pub autofixes_applied: usize,
    pub clauses_inferred: usize,
    pub mem_hints_before: usize,
    pub mem_hints_after: usize,
    pub auto_soa_dead_cols: usize,
    pub auto_arena_fns: usize,
    /// Nothing that held before is lost. Only then are files written.
    pub no_regression: bool,
    /// The healed program passes `check` with at least one proof, and nothing is lost.
    pub audit_gate_passed: bool,
    pub healed_source: Option<String>,
    pub actions: Vec<HealAction>,
}

/// What a check of the program says before or after healing.
struct Health {
    errors: usize,
    proven: BTreeSet<String>,
    blocked: BTreeSet<String>,
    /// Whether the program has no error, no hole and no failed proof.
    sound: bool,
    /// Whether it is sound, and at least one function of its own modules has a complete proof.
    verified: bool,
    memory: Option<MemProfileReport>,
}

impl Health {
    /// `own` are the modules that belong to the user.
    fn of(m: &Module, own: &BTreeSet<String>) -> Self {
        let report = acp::analyze_module(m);
        let is_own = |v: &FnVerification| {
            m.items.iter().any(|item| {
                matches!(item, Item::Fn(f) if f.name == v.fn_name
                    && f.origin_module.as_ref().is_some_and(|module| own.contains(module)))
            })
        };
        let mut proofs = report.tier1.iter().filter(|v| evidence::proof_complete(v));
        let named = |test: fn(&FnVerification) -> bool| {
            let reports = report.tier1.iter().filter(|v| test(v));
            reports.map(|v| v.fn_name.clone()).collect()
        };
        Health {
            errors: evidence::error_count(&report),
            proven: named(|v| v.status == VerifyStatus::Proven),
            blocked: named(|v| v.status.blocks_codegen()),
            sound: report.allows_codegen() && report.tier0.holes.is_empty(),
            verified: evidence::module_verified(&report) && proofs.any(is_own),
            memory: profile_memory_module(m, false).ok(),
        }
    }

    fn hints(&self) -> &[String] {
        self.memory.as_ref().map_or(&[], |m| &m.hints)
    }

    /// Whether the program `new` keeps what the program `old` had.
    fn keeps(&self, old: &Module, before: &Health, new: &Module, check_mem: bool) -> bool {
        // An error stops the proofs, so nobody knows what they would have said before.
        let blocked = before.errors > 0 || self.blocked.is_subset(&before.blocked);
        self.errors <= before.errors
            && before.proven.is_subset(&self.proven)
            && blocked
            && evidence::unmet_preconditions(new, &evidence::strengthened(old, new)).is_empty()
            && (!check_mem || self.hints().len() <= before.hints().len())
    }
}

fn autofix_actions(fixed: &AutoFixReport, target: &str) -> Vec<HealAction> {
    let applied = fixed.applied_fixes.iter().cloned();
    let refused = fixed.refused.iter().map(|why| format!("refused: {why}"));
    let actions = applied.chain(refused).map(|detail| HealAction {
        stage: "autofix".into(),
        target: target.to_string(),
        detail,
    });
    actions.collect()
}

fn spec_actions(inferred: &[InferredClause]) -> impl Iterator<Item = HealAction> + '_ {
    inferred.iter().map(|c| HealAction {
        stage: "infer-specs".into(),
        target: c.fn_name.clone(),
        detail: format!("{} {{ {} }} ({})", c.kind, c.clause, c.basis()),
    })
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
    heal_file(&Program::alone(), src, check_mem)
}

/// `heal_source` for the text `src` of the file of `program`. No other file changes.
fn heal_file(program: &Program, src: &str, check_mem: bool) -> Result<HealReport, String> {
    parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    let base = program.load(src)?;
    let base_mod = base.whole();
    let own = BTreeSet::from([base.ws.entry_module.clone()]);
    let before = Health::of(base_mod, &own);
    let mut cur_src = src.to_string();
    let mut actions = Vec::new();
    let mut autofixes_applied = 0usize;

    // Stage 1: Auto-Fix (when Tier 0 errors, Z3 failures, or `?` holes exist)
    if !before.sound {
        let fixed = auto_fix(program, &cur_src)?;
        actions.extend(autofix_actions(&fixed, &base_mod.name));
        autofixes_applied = fixed.applied_fixes.len();
        cur_src = fixed.fixed_source;
    }

    // Stage 2: Bottom-up Z3 specification inference
    let mut healed = program.load(&cur_src)?;
    let mut inferred = Vec::new();
    if !check_module(healed.whole()).has_errors() {
        let specs = infer_file(program, &cur_src, false)?;
        (inferred, cur_src) = (specs.inferred, specs.annotated_source);
        healed = program.load(&cur_src)?;
    }
    actions.extend(spec_actions(&inferred));

    // Stage 3: Final verification + static memory profile gate
    let final_mod = healed.whole();
    let after = Health::of(final_mod, &own);
    let no_regression = after.keeps(base_mod, &before, final_mod, check_mem);
    let mut updated_files = BTreeMap::new();
    if cur_src != src {
        updated_files.insert("<memory>".into(), cur_src.clone());
    }
    let mut report = HealReport::new(&before, &after, no_regression, actions, final_mod);
    report.files_scanned = vec!["<memory>".into()];
    report.updated_files = updated_files;
    report.total_fns = count_user_fns(base_mod);
    report.autofixes_applied = autofixes_applied;
    report.clauses_inferred = inferred.len();
    report.healed_source = Some(cur_src);
    Ok(report)
}

impl HealReport {
    fn new(
        before: &Health,
        after: &Health,
        no_regression: bool,
        mut actions: Vec<HealAction>,
        healed: &Module,
    ) -> Self {
        actions.extend(after.hints().iter().map(|hint| HealAction {
            stage: "mem-audit".into(),
            target: healed.name.clone(),
            detail: hint.clone(),
        }));
        let memory = after.memory.as_ref();
        HealReport {
            files_scanned: Vec::new(),
            updated_files: BTreeMap::new(),
            written_files: Vec::new(),
            tier0_errors_before: before.errors,
            tier0_errors_after: after.errors,
            proven_before: before.proven.len(),
            proven_after: after.proven.len(),
            unproven_after: after.blocked.iter().cloned().collect(),
            total_fns: 0,
            autofixes_applied: 0,
            clauses_inferred: 0,
            mem_hints_before: before.hints().len(),
            mem_hints_after: after.hints().len(),
            auto_soa_dead_cols: memory.map_or(0, |m| m.soa_dead_cols_eliminated),
            auto_arena_fns: memory.map_or(0, |m| m.auto_arenas_promoted),
            no_regression,
            audit_gate_passed: no_regression && after.verified,
            healed_source: None,
            actions,
        }
    }
}

/// Heal an Axiom file or multi-file workspace directory end-to-end:
/// Auto-Fix + bottom-up cross-file Z3 contract inference + static memory non-regression gate.
/// With `write_disk`, a result without a regression replaces all changed files or none of them.
pub fn heal_workspace(
    path: &Path,
    write_disk: bool,
    check_mem: bool,
) -> Result<HealReport, String> {
    if path.is_file() {
        let orig = fs::read_to_string(path)
            .map_err(|e| format!("error reading '{}': {}", path.display(), e))?;
        let mut rep = heal_file(&Program::at(path), &orig, check_mem)?;
        let pstr = path.display().to_string();
        rep.files_scanned = vec![pstr.clone()];
        rep.updated_files.clear();
        let healed = rep.healed_source.as_deref().filter(|new| *new != orig);
        if let Some(new) = healed {
            if write_disk && rep.no_regression {
                let old = &orig;
                write_sources(None, &[SourceChange { path, old, new }], &[])?;
                rep.written_files.push(pstr.clone());
            }
            rep.updated_files.insert(pstr, new.to_string());
        }
        return Ok(rep);
    }

    let ws = load_workspace(path)?;
    let own = own_modules(&ws.root_dir, &ws.files);
    let before = Health::of(&ws.merged, &own);
    let mut working_files = ws.files.clone();
    let mut actions: Vec<HealAction> = Vec::new();
    let mut autofixes_applied = 0usize;

    // Stage 1: Per-file Auto-Fix on standalone/leaf files that need repair
    if !before.sound {
        for (mname, (path, src, module)) in &mut working_files {
            if !own.contains(mname) || !module.imports.is_empty() {
                continue;
            }
            let fixed = auto_fix_source(src)?;
            actions.extend(autofix_actions(&fixed, &path.display().to_string()));
            autofixes_applied += fixed.applied_fixes.len();
            *module = parse_module(&fixed.fixed_source).map_err(|e| e.message)?;
            *src = fixed.fixed_source;
        }
    }

    // Stage 2: Bottom-up cross-file Z3 contract inference on the merged workspace
    let entry = &ws.entry_module;
    let unspecified = merge_namespaced_modules_with_aliases(entry, &working_files, &ws.aliases);
    let mut merged = unspecified.clone();
    let mut inferred = Vec::new();
    if !check_module(&merged).has_errors() {
        inferred = infer_module(&mut merged, false, Some(&own))?.0.inferred;
    }
    let new_texts =
        project_inferred_specs_to_files(&working_files, &unspecified, &merged, &mut inferred)?;
    actions.extend(spec_actions(&inferred));
    for (path, src, module) in working_files.values_mut() {
        if let Some(new) = new_texts.get(&path.display().to_string()) {
            *module = parse_module(new).map_err(|e| e.message)?;
            src.clone_from(new);
        }
    }

    // Stage 3: Final verification + static memory profile gate
    let final_merged = merge_namespaced_modules_with_aliases(entry, &working_files, &ws.aliases);
    let after = Health::of(&final_merged, &own);
    let no_regression = after.keeps(&ws.merged, &before, &final_merged, check_mem);

    // Stage 4: Optional disk writeback
    let changes: Vec<SourceChange> = working_files
        .iter()
        .map(|(mname, (path, new, _))| SourceChange {
            path,
            old: &ws.files[mname].1,
            new,
        })
        .filter(|change| change.old != change.new)
        .collect();
    let mut written = Vec::new();
    if write_disk && no_regression {
        let checked: Vec<&Path> = ws.files.values().map(|(p, _, _)| p.as_path()).collect();
        written = write_sources(Some(&ws.root_dir), &changes, &checked)?;
    }

    let mut report = HealReport::new(&before, &after, no_regression, actions, &final_merged);
    report.files_scanned = ws
        .files
        .iter()
        .filter(|(m, (p, _, _))| !m.starts_with("<stdlib>/") && p.is_file())
        .map(|(_, (p, _, _))| p.display().to_string())
        .collect();
    report.updated_files = changes
        .iter()
        .map(|c| (c.path.display().to_string(), c.new.to_string()))
        .collect();
    report.written_files = written.iter().map(|p| p.display().to_string()).collect();
    report.total_fns = count_user_fns(&ws.merged);
    report.autofixes_applied = autofixes_applied;
    report.clauses_inferred = inferred.len();
    Ok(report)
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
        "{{\"files_scanned\":{},\"files_healed\":{},\"written_files\":{},\"tier0_errors_before\":{},\"tier0_errors_after\":{},\"proven_before\":{},\"proven_after\":{},\"total_fns\":{},\"autofixes_applied\":{},\"clauses_inferred\":{},\"mem_hints_before\":{},\"mem_hints_after\":{},\"auto_soa_dead_cols\":{},\"auto_arena_fns\":{},\"unproven_after\":{},\"no_regression\":{},\"audit_gate_passed\":{},\"healed_source\":{},\"actions\":[{}]}}",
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
        json::str_array(&rep.unproven_after),
        rep.no_regression,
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
        } else if rep.no_regression {
            "✗ FAILED: nothing is lost, but the program does not pass `check` or has no proof"
        } else {
            "✗ BLOCKED: the changes would lose something, so no file is written"
        }
    ));
    if !rep.unproven_after.is_empty() {
        out.push_str(&format!(
            "  Not proven: {}\n",
            rep.unproven_after.join(", ")
        ));
    }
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
