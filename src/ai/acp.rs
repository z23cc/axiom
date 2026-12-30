pub(crate) mod holes;
mod nav;
mod proof;

use crate::ast::*;
use crate::autofix::{auto_fix_source, render_autofix_json};
use crate::backend::worker::{self, Worker};
use crate::check::{check_module, CheckResult, Diagnostic, TypedHoleInfo};
use crate::cluster_sim::{render_cluster_sim_json, simulate_cluster, ChaosConfig};
use crate::codegen_arm64::compile_to_arm64_fast;
use crate::codegen_x86_64::jit_run_native;
use crate::csg::{ContextSlice, SemanticGraph};
use crate::fmt;
use crate::frontend::workspace::{LoadError, Origins, Sources};
use crate::json;
use crate::migrate::{migrate_to_axiom, render_migrate_json};
use crate::oracle::{
    build_context_pack, build_workspace_context_pack, explain_module_perf,
    render_context_pack_json, render_debug_trace_json, render_perf_explain_json,
    render_tournament_json, render_workspace_context_pack_json, run_patch_tournament,
    trace_module_counterexamples,
};
use crate::parser::parse_module;
use crate::patch::{apply_transactional_patch, render_patch_json, PatchOp};
use crate::runtime::Interpreter;
use crate::sim::FnSimReport;
use crate::smt::{verify_module, FnVerification, VerifyStatus};
use crate::synth::strength;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};

#[derive(Debug, Clone)]
pub struct FullCheckReport {
    pub module_name: String,
    pub csg: SemanticGraph,
    pub tier0: CheckResult,
    pub tier1: Vec<FnVerification>,
    /// The files of the symbols, when the module comes from files.
    pub origins: Origins,
}

fn allows_codegen(tier0: &CheckResult, tier1: &[FnVerification]) -> bool {
    !tier0.has_errors() && !tier1.iter().any(|v| v.status.blocks_codegen())
}

impl FullCheckReport {
    pub fn allows_codegen(&self) -> bool {
        allows_codegen(&self.tier0, &self.tier1)
    }

    pub(crate) fn for_codegen<'a>(&self, module: &'a Module) -> Cow<'a, Module> {
        guarded_module(&self.tier1, Cow::Borrowed(module))
    }
}

/// A caller without a proof may never have entered the SMT encoder. Guard its
/// callees after binding the arguments, before the body can rely on them.
pub(crate) fn guarded_module<'a>(
    tier1: &[FnVerification],
    mut module: Cow<'a, Module>,
) -> Cow<'a, Module> {
    use crate::verify::effects::collect_block_calls;
    if !module
        .items
        .iter()
        .any(|it| matches!(it, Item::Fn(f) if !f.requires.is_empty()))
    {
        return module;
    }
    let proven: BTreeSet<_> = tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.as_str())
        .collect();
    let mut calls = BTreeSet::from(["fn:main".to_string()]);
    for item in &module.items {
        match item {
            Item::Fn(f) if !proven.contains(f.name.as_str()) => {
                collect_block_calls(&f.body, &mut calls)
            }
            Item::Impl(i) => {
                for method in &i.methods {
                    collect_block_calls(&method.body, &mut calls);
                }
            }
            _ => {}
        }
    }
    for i in 0..module.items.len() {
        let Item::Fn(f) = &module.items[i] else {
            continue;
        };
        if f.requires.is_empty() || !calls.contains(&format!("fn:{}", f.name)) {
            continue;
        }
        // Delay cloning a borrowed AST until a guard is actually necessary.
        let Item::Fn(f) = &mut module.to_mut().items[i] else {
            unreachable!()
        };
        // Move, don't copy. An llvm.assume before the assertion could erase the guard.
        let guards = std::mem::take(&mut f.requires).into_iter().map(|expr| {
            let span = expr.span();
            Stmt::ExprStmt {
                expr: Expr::Call {
                    callee: "assert".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr,
                        span,
                    }],
                    span,
                },
                span,
            }
        });
        f.body.stmts.splice(0..0, guards);
    }
    module
}

pub fn analyze_source(src: &str) -> Result<FullCheckReport, String> {
    let m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    Ok(analyze_module(&m))
}

/// A successful run or unsigned build does not need the formatted text,
/// dependencies or content hashes of each symbol. Keep identical checks and
/// materialize the graph only for reports and certificates.
pub(crate) struct Verification {
    pub tier0: CheckResult,
    pub tier1: Vec<FnVerification>,
}

impl Verification {
    pub(crate) fn check(m: &Module) -> Self {
        let tier0 = check_module(m);
        let tier1 = if !tier0.has_errors() {
            verify_module(m)
        } else {
            Vec::new()
        };
        Self { tier0, tier1 }
    }

    pub(crate) fn allows_codegen(&self) -> bool {
        allows_codegen(&self.tier0, &self.tier1)
    }

    pub(crate) fn into_report(self, m: &Module) -> FullCheckReport {
        FullCheckReport {
            module_name: m.name.clone(),
            csg: SemanticGraph::build(m),
            tier0: self.tier0,
            tier1: self.tier1,
            origins: Origins::default(),
        }
    }
}

pub fn analyze_module(m: &Module) -> FullCheckReport {
    Verification::check(m).into_report(m)
}

/// Incremental analysis backed by a warm `IncrementalDb` Z3 early-cutoff proof cache.
pub fn analyze_module_incremental(
    db: &mut crate::incremental::IncrementalDb,
    m: &Module,
) -> (FullCheckReport, usize, usize, usize) {
    let csg = SemanticGraph::build(m);
    let inc = db.check_incremental(m);
    let report = FullCheckReport {
        module_name: m.name.clone(),
        csg,
        tier0: inc.tier0,
        tier1: inc.verifications,
        origins: Origins::default(),
    };
    (
        report,
        inc.cache_hits,
        inc.z3_invocations,
        inc.early_cutoffs,
    )
}

/// Persistent disk-backed CSG Z3 analysis (reuses `.axiom/proof_cache.tsv` across CLI runs).
pub fn analyze_module_with_disk_cache(
    m: &Module,
    cache_dir: &std::path::Path,
) -> (FullCheckReport, crate::incremental::ProofCacheStats) {
    let csg = SemanticGraph::build(m);
    let (tier0, tier1, stats) = crate::incremental::verify_module_with_disk_cache(m, cache_dir);
    (
        FullCheckReport {
            module_name: m.name.clone(),
            csg,
            tier0,
            tier1,
            origins: Origins::default(),
        },
        stats,
    )
}

pub fn render_check_json(report: &FullCheckReport) -> String {
    let diags = report.tier0.diagnostics.iter();
    let diags: Vec<String> = diags.map(|d| diag_to_json(d, &report.origins)).collect();
    let holes: Vec<String> = report.tier0.holes.iter().map(hole_to_json).collect();
    let verifs: Vec<String> = report
        .tier1
        .iter()
        .map(|v| {
            let hash = report
                .csg
                .nodes
                .get(&v.fn_name)
                .map(|n| n.hash.as_str())
                .unwrap_or("#00000000");
            verif_to_json(&report.module_name, v, hash)
        })
        .collect();
    let symbols: Vec<String> = report
        .csg
        .nodes
        .values()
        .map(|n| {
            format!(
                "{{\"name\": {}, \"kind\": {}, \"hash\": {}, \"deps\": {}}}",
                json::esc(&n.name),
                json::esc(&n.kind),
                json::esc(&n.hash),
                json::str_array(&n.deps)
            )
        })
        .collect();

    let status = if report.tier0.has_errors() {
        "TIER0_ERROR"
    } else if report
        .tier1
        .iter()
        .any(|v| v.status == VerifyStatus::ProofFailed)
    {
        "PROOF_FAILED"
    } else if !report.tier0.holes.is_empty() {
        "HAS_HOLES"
    } else if report
        .tier1
        .iter()
        .any(|v| v.status == VerifyStatus::FallbackSim)
    {
        "FALLBACK_SIM"
    } else {
        "OK"
    };

    format!(
        "{{\n  \"module\": {},\n  \"status\": {},\n  \"symbols\": {},\n  \"tier0_diagnostics\": {},\n  \"typed_holes\": {},\n  \"tier1_verifications\": {}\n}}",
        json::esc(&report.module_name),
        json::esc(status),
        json::raw_array(&symbols),
        json::raw_array(&diags),
        json::raw_array(&holes),
        json::raw_array(&verifs)
    )
}

pub fn render_check_human(report: &FullCheckReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Axiom Check: module `{}` ===\n",
        report.module_name
    ));
    out.push_str(&format!(
        "Semantic Graph: {} content-addressed symbols\n",
        report.csg.nodes.len()
    ));

    if !report.tier0.diagnostics.is_empty() {
        out.push_str("\n[Tier 0 Static Safety Errors]\n");
        for d in &report.tier0.diagnostics {
            out.push_str(&format!(
                "  ✗ [{}] {}: {} — {}\n",
                d.code,
                report.origins.at(&d.symbol, d.line, d.col),
                d.symbol,
                d.message
            ));
            for s in &d.suggestions {
                out.push_str(&format!("      hint: {}\n", s));
            }
            for p in &d.auto_patches {
                out.push_str(&format!(
                    "      auto_patch [{}]: `{}` -> `{}` ({})\n",
                    p.op, p.find, p.replace, p.description
                ));
            }
        }
    } else {
        out.push_str("  ✓ Tier 0 Safety (MVS Ownership, Effects, Info-Flow, Tiers): PASSED\n");
    }

    if !report.tier0.holes.is_empty() {
        out.push_str("\n[Typed Holes for AI Completion]\n");
        for h in &report.tier0.holes {
            out.push_str(&format!(
                "  ?{} in `{}` ({}) -> expects `{}` | uses: [{}]\n",
                h.id,
                h.fn_name,
                report.origins.at(&h.fn_name, h.line, h.col),
                h.expected_type,
                h.available_effects.join(", ")
            ));
        }
    }

    if !report.tier1.is_empty() {
        out.push_str("\n[Tier 1 Z3 Formal Verification]\n");
        for v in &report.tier1 {
            let hash = report
                .csg
                .nodes
                .get(&v.fn_name)
                .map(|n| n.hash.as_str())
                .unwrap_or("");
            out.push_str(&format!(
                "  {}  {}{} ({}/{} obligations proven)\n",
                v.status.badge(),
                v.fn_name,
                hash,
                v.obligations_proven,
                v.obligations_checked
            ));
            if let Some(ref note) = v.note {
                out.push_str(&format!("      note: {}\n", note));
            }
            if let Some(ref ce) = v.counterexample {
                out.push_str(&format!("      violated: {}\n", ce.violated_clause));
                out.push_str(&format!("      fault:    {}\n", ce.fault));
                out.push_str("      minimal_counterexample:\n");
                for (k, val) in &ce.values {
                    out.push_str(&format!("        {} = {}\n", k, val));
                }
                for s in &ce.suggested_constraints {
                    out.push_str(&format!("      fix:      {}\n", s));
                }
            }
        }
    }
    out
}

pub fn render_slice_json(slice: &ContextSlice) -> String {
    let syms: Vec<String> = slice
        .included_symbols
        .iter()
        .map(|(n, h, r)| {
            format!(
                "{{\"name\": {}, \"hash\": {}, \"role\": {}}}",
                json::esc(n),
                json::esc(h),
                json::esc(r)
            )
        })
        .collect();
    format!(
        "{{\n  \"target\": {},\n  \"target_hash\": {},\n  \"estimated_tokens\": {},\n  \"budget_tokens\": {},\n  \"included_symbols\": {},\n  \"slice_source\": {}\n}}",
        json::esc(&slice.target),
        json::esc(&slice.target_hash),
        slice.estimated_tokens,
        slice.budget_tokens,
        json::raw_array(&syms),
        json::esc(&slice.slice_source)
    )
}

pub fn render_holes_json(holes: &[TypedHoleInfo]) -> String {
    holes::render(holes, None)
}

pub fn render_sim_json(reports: &[FnSimReport]) -> String {
    let items: Vec<String> = reports.iter().map(sim_to_json).collect();
    format!(
        "{{\n  \"tier2_simulations\": {}\n}}",
        json::raw_array(&items)
    )
}

pub fn render_sim_human(reports: &[FnSimReport]) -> String {
    let mut out = String::from("=== Axiom Tier 2 Deterministic Virtual World Simulation ===\n");
    if reports.is_empty() {
        out.push_str("  (no contract-bearing functions to simulate)\n");
        return out;
    }
    for r in reports {
        match r.status.as_str() {
            "SIM_VERIFIED" => {
                out.push_str(&format!(
                    "  ◉ Sim-Verified  {} ({} valid cases across {} deterministic seeds, 0 faults)\n",
                    r.fn_name, r.valid_cases_run, r.seeds_tested
                ));
            }
            "SIM_FAILED" => {
                out.push_str(&format!(
                    "  ✗ Sim-Failed    {} (seed #{})\n",
                    r.fn_name, r.seeds_tested
                ));
                if let Some(ref f) = r.failure {
                    out.push_str(&format!("      replay: {}\n", f.replay_seed));
                    out.push_str(&format!("      fault:  {}\n", f.fault));
                    out.push_str("      shrunk_counterexample:\n");
                    for (k, v) in &f.shrunk_inputs {
                        out.push_str(&format!("        {} = {}\n", k, v));
                    }
                }
            }
            _ => {
                out.push_str(&format!(
                    "  ○ Inconclusive  {} ({}; {} valid cases in {} seeds)\n",
                    r.fn_name,
                    r.inconclusive.as_deref().unwrap_or_default(),
                    r.valid_cases_run,
                    r.seeds_tested
                ));
            }
        }
    }
    out
}

/// 5% Human Audit Manifest: exposes ONLY Axioms (Policies, Typestates, Capabilities, Contracts, Proof Badges)
pub fn render_audit_manifest(src: &str, as_json: bool) -> Result<String, String> {
    let m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    let csg = SemanticGraph::build(&m);
    let tier0 = check_module(&m);
    let tier1 = if !tier0.has_errors() {
        verify_module(&m)
    } else {
        Vec::new()
    };
    let verif_map: BTreeMap<String, &FnVerification> =
        tier1.iter().map(|v| (v.fn_name.clone(), v)).collect();

    if as_json {
        let mut entries = Vec::new();
        for item in &m.items {
            if let Item::Fn(f) = item {
                let hash = csg
                    .nodes
                    .get(&f.name)
                    .map(|n| n.hash.as_str())
                    .unwrap_or("");
                let badge = verif_map
                    .get(&f.name)
                    .map(|v| v.status.as_str())
                    .unwrap_or("UNCHECKED");
                let reqs: Vec<String> = f.requires.iter().map(fmt::format_expr).collect();
                let ens: Vec<String> = f.ensures.iter().map(fmt::format_expr).collect();
                entries.push(format!(
                    "{{\"fn\": {}, \"hash\": {}, \"tier\": {}, \"uses\": {}, \"fails\": {}, \"requires\": {}, \"ensures\": {}, \"verification\": {}}}",
                    json::esc(&f.name),
                    json::esc(hash),
                    json::esc(f.tier.as_str()),
                    json::str_array(&f.uses),
                    json::str_array(&f.fails),
                    json::str_array(&reqs),
                    json::str_array(&ens),
                    json::esc(badge)
                ));
            }
        }
        return Ok(format!(
            "{{\n  \"module\": {},\n  \"tier0_clean\": {},\n  \"audit_manifest\": {}\n}}",
            json::esc(&m.name),
            !tier0.has_errors(),
            json::raw_array(&entries)
        ));
    }

    let mut out = format!(
        "=== Axiom 5% Human Audit Manifest: module `{}` ===\n",
        m.name
    );
    out.push_str(
        "(Implementation bodies hidden — review only Axioms, Policies, Effects & Proof Badges)\n\n",
    );

    for item in &m.items {
        match item {
            Item::Table(t) => {
                out.push_str(&format!("[Table] {}\n", fmt::format_item(item)));
                let _ = t;
            }
            Item::Typestate(_) => {
                out.push_str(&format!("[Typestate] {}\n", fmt::format_item(item)));
            }
            Item::Fn(f) => {
                let hash = csg
                    .nodes
                    .get(&f.name)
                    .map(|n| n.hash.as_str())
                    .unwrap_or("");
                let badge = verif_map
                    .get(&f.name)
                    .map(|v| v.status.badge())
                    .unwrap_or("○ Unchecked");
                out.push_str(&format!(
                    "\n[{}] {}{}\n{}\n",
                    badge,
                    f.name,
                    hash,
                    fmt::format_fn_signature(f)
                ));
            }
            _ => {}
        }
    }
    Ok(out)
}

fn diag_to_json(d: &Diagnostic, origins: &Origins) -> String {
    let file = match origins.display(&d.symbol, d.line, d.col) {
        Some(file) => format!("\"file\": {}, ", json::esc(&file)),
        None => String::new(),
    };
    let patches: Vec<String> = d
        .auto_patches
        .iter()
        .map(|p| {
            format!(
                "{{\"op\": {}, \"fn\": {}, \"line\": {}, \"find\": {}, \"replace\": {}, \"description\": {}}}",
                json::esc(&p.op),
                json::esc(&p.fn_name),
                p.line,
                json::esc(&p.find),
                json::esc(&p.replace),
                json::esc(&p.description)
            )
        })
        .collect();
    format!(
        "{{\"code\": {}, \"severity\": {}, \"symbol\": {}, {file}\"line\": {}, \"col\": {}, \"message\": {}, \"suggestions\": {}, \"auto_patches\": {}}}",
        json::esc(&d.code),
        json::esc(&d.severity),
        json::esc(&d.symbol),
        d.line,
        d.col,
        json::esc(&d.message),
        json::str_array(&d.suggestions),
        json::raw_array(&patches)
    )
}

fn hole_to_json(h: &TypedHoleInfo) -> String {
    let scope: Vec<String> = h
        .in_scope
        .iter()
        .map(|(n, m, t)| {
            format!(
                "{{\"name\": {}, \"mode\": {}, \"type\": {}}}",
                json::esc(n),
                json::esc(m),
                json::esc(t)
            )
        })
        .collect();
    format!(
        "{{\"id\": {}, \"fn\": {}, \"line\": {}, \"col\": {}, \"expected_type\": {}, \"available_effects\": {}, \"in_scope\": {}, \"ensures_constraints\": {}}}",
        json::esc(&h.id),
        json::esc(&h.fn_name),
        h.line,
        h.col,
        json::esc(&h.expected_type),
        json::str_array(&h.available_effects),
        json::raw_array(&scope),
        json::str_array(&h.ensures_clauses)
    )
}

fn verif_to_json(module: &str, v: &FnVerification, hash: &str) -> String {
    let sym = format!("{}.{}{}", module, v.fn_name, hash);
    let ce_json = match &v.counterexample {
        Some(ce) => {
            let kvs: Vec<String> = ce
                .values
                .iter()
                .map(|(k, val)| format!("{}: {}", json::esc(k), json::esc(val)))
                .collect();
            format!(
                "{{\"violated_clause\": {}, \"fault\": {}, \"minimal_counterexample\": {{{}}}, \"suggested_constraints\": {}}}",
                json::esc(&ce.violated_clause),
                json::esc(&ce.fault),
                kvs.join(", "),
                json::str_array(&ce.suggested_constraints)
            )
        }
        None => "null".into(),
    };
    format!(
        "{{\"symbol\": {}, \"status\": {}, \"tier\": \"SMT_T1\", \"obligations_proven\": {}, \"obligations_checked\": {}, \"counterexample\": {}, \"note\": {}}}",
        json::esc(&sym),
        json::esc(v.status.as_str()),
        v.obligations_proven,
        v.obligations_checked,
        ce_json,
        v.note.as_deref().map(json::esc).unwrap_or_else(|| "null".into())
    )
}

fn sim_to_json(r: &FnSimReport) -> String {
    let fail_json = match &r.failure {
        Some(f) => serde_json::json!({
            "replay_seed": f.replay_seed,
            "fault": f.fault,
            "original_inputs": f.original_inputs,
            "shrunk_inputs": f.shrunk_inputs,
        })
        .to_string(),
        None => "null".into(),
    };
    format!(
        "{{\"fn\": {}, \"status\": {}, \"seeds_tested\": {}, \"valid_cases_run\": {}, \"inconclusive\": {}, \"failure\": {}}}",
        json::esc(&r.fn_name),
        json::esc(&r.status),
        r.seeds_tested,
        r.valid_cases_run,
        r.inconclusive.as_deref().map_or("null".into(), json::esc),
        fail_json
    )
}

/// One detected violation of the 5% Human Axiom surface between an old and new revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiomViolation {
    pub symbol: String,
    pub kind: String,
    pub detail: String,
}

/// Machine-auditable Axiom Lock diff report comparing two revisions of a module.
/// Passes ONLY when zero axioms were weakened/escalated, Tier 0 is clean, no Tier 1
/// proof fails, and no previously `PROVEN` function regressed in proof status.
#[derive(Debug, Clone)]
pub struct AuditDiffReport {
    pub contract_strength: Option<Vec<strength::Assessment>>,
    pub old_module: String,
    pub new_module: String,
    pub passed: bool,
    pub verdict: String, // "AXIOM_LOCK_PASS" | "AXIOM_LOCK_VIOLATED"
    pub axiom_violations: Vec<AxiomViolation>,
    pub proof_regressions: Vec<String>,
    pub mem_regressions: Vec<String>,
    pub perf_regressions: Vec<String>,
    pub fns_body_changed: Vec<String>,
    pub tier0_errors: usize,
    pub tier1_proven: usize,
    pub tier1_failed: usize,
    pub tier1_fallback: usize,
    pub tier1_unchecked: usize,
}

fn canonical_sig(f: &FnDef) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}{}: {}", p.mode.prefix(), p.name, p.ty.display()))
        .collect();
    let tps = if f.type_params.is_empty() {
        String::new()
    } else {
        format!("<{}>", f.type_params.join(", "))
    };
    format!(
        "fn {}{}({}) -> {}",
        f.name,
        tps,
        params.join(", "),
        f.ret_ty.display()
    )
}

fn canonical_fields(fields: &[FieldDef]) -> Vec<String> {
    fields
        .iter()
        .map(|f| format!("{}: {}", f.name, f.ty.display()))
        .collect()
}

pub fn audit_diff_modules(old_src: &str, new_src: &str) -> Result<AuditDiffReport, String> {
    audit_diff_modules_with_opts(old_src, new_src, false, false)
}

/// Machine-auditable Axiom Lock diff gate with optional static/live memory regression checking
/// (`check_mem`) and JIT performance regression checking (`check_perf`).
pub fn audit_diff_modules_with_opts(
    old_src: &str,
    new_src: &str,
    check_mem: bool,
    check_perf: bool,
) -> Result<AuditDiffReport, String> {
    audit_diff_with_strength(old_src, new_src, check_mem, check_perf, false)
}

pub fn audit_diff_with_strength(
    old_src: &str,
    new_src: &str,
    check_mem: bool,
    check_perf: bool,
    check_strength: bool,
) -> Result<AuditDiffReport, String> {
    let old_mod =
        parse_module(old_src).map_err(|e| format!("old module parse error: {}", e.message))?;
    let new_mod =
        parse_module(new_src).map_err(|e| format!("new module parse error: {}", e.message))?;

    let mut violations: Vec<AxiomViolation> = Vec::new();
    let mut fns_body_changed: Vec<String> = Vec::new();

    let mut old_tables: BTreeMap<String, &TableDef> = BTreeMap::new();
    let mut new_tables: BTreeMap<String, &TableDef> = BTreeMap::new();
    let mut old_typestates: BTreeMap<String, &TypestateDef> = BTreeMap::new();
    let mut new_typestates: BTreeMap<String, &TypestateDef> = BTreeMap::new();
    let mut old_refinements: BTreeMap<String, &RefinementTypeDef> = BTreeMap::new();
    let mut new_refinements: BTreeMap<String, &RefinementTypeDef> = BTreeMap::new();
    let mut old_effects: BTreeMap<String, &EffectDef> = BTreeMap::new();
    let mut new_effects: BTreeMap<String, &EffectDef> = BTreeMap::new();
    let mut old_externs: BTreeMap<String, &ExternFnDef> = BTreeMap::new();
    let mut new_externs: BTreeMap<String, &ExternFnDef> = BTreeMap::new();
    let mut old_fns: BTreeMap<String, &FnDef> = BTreeMap::new();
    let mut new_fns: BTreeMap<String, &FnDef> = BTreeMap::new();
    let mut old_module_caps: BTreeSet<String> = BTreeSet::new();

    for it in &old_mod.items {
        match it {
            Item::Table(t) => {
                old_tables.insert(t.name.clone(), t);
            }
            Item::Typestate(ts) => {
                old_typestates.insert(ts.name.clone(), ts);
            }
            Item::TypeAlias(ta) => {
                old_refinements.insert(ta.name.clone(), ta);
            }
            Item::Effect(e) => {
                old_effects.insert(e.name.clone(), e);
            }
            Item::ExternFn(ef) => {
                old_externs.insert(ef.name.clone(), ef);
            }
            Item::Fn(f) => {
                for u in &f.uses {
                    old_module_caps.insert(u.clone());
                }
                old_fns.insert(f.name.clone(), f);
            }
            _ => {}
        }
    }
    for it in &new_mod.items {
        match it {
            Item::Table(t) => {
                new_tables.insert(t.name.clone(), t);
            }
            Item::Typestate(ts) => {
                new_typestates.insert(ts.name.clone(), ts);
            }
            Item::TypeAlias(ta) => {
                new_refinements.insert(ta.name.clone(), ta);
            }
            Item::Effect(e) => {
                new_effects.insert(e.name.clone(), e);
            }
            Item::ExternFn(ef) => {
                new_externs.insert(ef.name.clone(), ef);
            }
            Item::Fn(f) => {
                new_fns.insert(f.name.clone(), f);
            }
            _ => {}
        }
    }

    // 1. Table schemas, tiers, durability, and Secret/Tainted column policies
    for (name, ot) in &old_tables {
        match new_tables.get(name) {
            None => violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "TABLE_REMOVED".into(),
                detail: format!("table `{}` was removed", name),
            }),
            Some(nt) => {
                if ot.tier != nt.tier
                    || ot.durable != nt.durable
                    || canonical_fields(&ot.fields) != canonical_fields(&nt.fields)
                {
                    violations.push(AxiomViolation {
                        symbol: name.clone(),
                        kind: "TABLE_SCHEMA_CHANGED".into(),
                        detail: format!(
                            "table `{}` tier/durability/columns changed (may alter Secret/policy guarantees)",
                            name
                        ),
                    });
                }
            }
        }
    }

    // 2. Linear typestates / sum types
    for (name, ots) in &old_typestates {
        match new_typestates.get(name) {
            None => violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "TYPESTATE_REMOVED".into(),
                detail: format!("typestate/enum `{}` was removed", name),
            }),
            Some(nts) => {
                let ov: Vec<_> = ots
                    .variants
                    .iter()
                    .map(|v| (v.name.clone(), canonical_fields(&v.fields)))
                    .collect();
                let nv: Vec<_> = nts
                    .variants
                    .iter()
                    .map(|v| (v.name.clone(), canonical_fields(&v.fields)))
                    .collect();
                if ots.is_linear != nts.is_linear || ov != nv {
                    violations.push(AxiomViolation {
                        symbol: name.clone(),
                        kind: "TYPESTATE_CHANGED".into(),
                        detail: format!("typestate/enum `{}` linearity or variants changed", name),
                    });
                }
            }
        }
    }

    // 3. Refinement types
    for (name, ota) in &old_refinements {
        match new_refinements.get(name) {
            None => violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "REFINEMENT_REMOVED".into(),
                detail: format!("refinement type `{}` was removed", name),
            }),
            Some(nta) => {
                if ota.base_ty != nta.base_ty
                    || fmt::format_expr(&ota.predicate) != fmt::format_expr(&nta.predicate)
                {
                    violations.push(AxiomViolation {
                        symbol: name.clone(),
                        kind: "REFINEMENT_CHANGED".into(),
                        detail: format!(
                            "refinement `{}` changed from `where {}` to `where {}`",
                            name,
                            fmt::format_expr(&ota.predicate),
                            fmt::format_expr(&nta.predicate)
                        ),
                    });
                }
            }
        }
    }

    // 4. Effects & Extern FFI attack surface
    for (name, oe) in &old_effects {
        match new_effects.get(name) {
            None => violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "EFFECT_REMOVED".into(),
                detail: format!("effect `{}` was removed", name),
            }),
            Some(ne) => {
                let oops: Vec<_> = oe
                    .ops
                    .iter()
                    .map(|op| {
                        (
                            op.name.clone(),
                            op.params.iter().map(|p| p.ty.display()).collect::<Vec<_>>(),
                            op.ret_ty.display(),
                        )
                    })
                    .collect();
                let nops: Vec<_> = ne
                    .ops
                    .iter()
                    .map(|op| {
                        (
                            op.name.clone(),
                            op.params.iter().map(|p| p.ty.display()).collect::<Vec<_>>(),
                            op.ret_ty.display(),
                        )
                    })
                    .collect();
                if oops != nops {
                    violations.push(AxiomViolation {
                        symbol: name.clone(),
                        kind: "EFFECT_CHANGED".into(),
                        detail: format!("effect `{}` operation signatures changed", name),
                    });
                }
            }
        }
    }
    for (name, nef) in &new_externs {
        match old_externs.get(name) {
            None => violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "FFI_SURFACE_ADDED".into(),
                detail: format!(
                    "new `extern fn {}` added (requires human zero-trust audit)",
                    name
                ),
            }),
            Some(oef) => {
                let op: Vec<_> = oef.params.iter().map(|p| p.ty.display()).collect();
                let np: Vec<_> = nef.params.iter().map(|p| p.ty.display()).collect();
                if op != np || oef.ret_ty != nef.ret_ty || oef.uses != nef.uses {
                    violations.push(AxiomViolation {
                        symbol: name.clone(),
                        kind: "FFI_SURFACE_CHANGED".into(),
                        detail: format!("`extern fn {}` signature or effects changed", name),
                    });
                }
            }
        }
    }

    // 5. Function axioms (signatures, tiers, visibility, capabilities, fails, contracts, decreases)
    for (name, of) in &old_fns {
        let Some(nf) = new_fns.get(name) else {
            if !of.is_priv {
                violations.push(AxiomViolation {
                    symbol: name.clone(),
                    kind: "PUBLIC_FN_REMOVED".into(),
                    detail: format!("public function `{}` was removed", name),
                });
            }
            continue;
        };

        if of.tier != nf.tier {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "TIER_CHANGED".into(),
                detail: format!(
                    "execution tier changed from `{}` to `{}`",
                    of.tier.as_str(),
                    nf.tier.as_str()
                ),
            });
        }
        if of.is_priv != nf.is_priv {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "VISIBILITY_CHANGED".into(),
                detail: format!(
                    "visibility changed ({} -> {})",
                    if of.is_priv { "priv" } else { "pub" },
                    if nf.is_priv { "priv" } else { "pub" }
                ),
            });
        }
        let osig = canonical_sig(of);
        let nsig = canonical_sig(nf);
        if osig != nsig {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "SIGNATURE_CHANGED".into(),
                detail: format!("signature changed: `{}` -> `{}`", osig, nsig),
            });
        }

        let old_uses: BTreeSet<&String> = of.uses.iter().collect();
        let added_uses: Vec<String> = nf
            .uses
            .iter()
            .filter(|u| !old_uses.contains(u))
            .cloned()
            .collect();
        if !added_uses.is_empty() {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "CAPABILITY_ESCALATED".into(),
                detail: format!("added undeclared capabilities: {}", added_uses.join(", ")),
            });
        }

        let old_fails: BTreeSet<&String> = of.fails.iter().collect();
        let added_fails: Vec<String> = nf
            .fails
            .iter()
            .filter(|fl| !old_fails.contains(fl))
            .cloned()
            .collect();
        if !added_fails.is_empty() {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "FAILURE_SURFACE_EXPANDED".into(),
                detail: format!("added new error modes: {}", added_fails.join(", ")),
            });
        }

        let old_req: BTreeSet<String> = of.requires.iter().map(fmt::format_expr).collect();
        let new_req: BTreeSet<String> = nf.requires.iter().map(fmt::format_expr).collect();
        if !new_req.is_subset(&old_req) {
            let added: Vec<_> = new_req.difference(&old_req).cloned().collect();
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "REQUIRES_STRENGTHENED".into(),
                detail: format!(
                    "added stricter precondition(s) that may break callers: {}",
                    added.join("; ")
                ),
            });
        }

        let old_ens: BTreeSet<String> = of.ensures.iter().map(fmt::format_expr).collect();
        let new_ens: BTreeSet<String> = nf.ensures.iter().map(fmt::format_expr).collect();
        if !old_ens.is_subset(&new_ens) || of.ensures_bind != nf.ensures_bind {
            let dropped: Vec<_> = old_ens.difference(&new_ens).cloned().collect();
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "ENSURES_WEAKENED".into(),
                detail: if dropped.is_empty() {
                    "changed `ensures` result binding".into()
                } else {
                    format!(
                        "dropped or altered postcondition(s): {}",
                        dropped.join("; ")
                    )
                },
            });
        }

        let old_dec = of.decreases.as_ref().map(fmt::format_expr);
        let new_dec = nf.decreases.as_ref().map(fmt::format_expr);
        if old_dec.is_some() && old_dec != new_dec {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "DECREASES_CHANGED".into(),
                detail: format!(
                    "termination measure changed ({:?} -> {:?})",
                    old_dec, new_dec
                ),
            });
        }

        if fmt::format_block(&of.body, 0) != fmt::format_block(&nf.body, 0) {
            fns_body_changed.push(name.clone());
        }
    }

    // Check newly added functions for brand-new module capabilities
    for (name, nf) in &new_fns {
        if old_fns.contains_key(name) {
            continue;
        }
        let brand_new_caps: Vec<String> = nf
            .uses
            .iter()
            .filter(|u| !old_module_caps.contains(*u))
            .cloned()
            .collect();
        if !brand_new_caps.is_empty() {
            violations.push(AxiomViolation {
                symbol: name.clone(),
                kind: "NEW_MODULE_CAPABILITY".into(),
                detail: format!(
                    "new function `{}` introduces module-level capabilities: {}",
                    name,
                    brand_new_caps.join(", ")
                ),
            });
        }
    }

    // 6. Run full Tier 0 + Tier 1 verification on old and new to catch any proof regression!
    let old_rep = analyze_module(&old_mod);
    let new_rep = analyze_module(&new_mod);
    let old_proven: BTreeSet<String> = old_rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();

    let new_statuses: BTreeMap<&str, VerifyStatus> = new_rep
        .tier1
        .iter()
        .map(|v| (v.fn_name.as_str(), v.status.clone()))
        .collect();
    let mut proof_regressions = Vec::new();
    for fname in &old_proven {
        match new_statuses.get(fname.as_str()) {
            Some(VerifyStatus::Proven) => {}
            Some(st) => {
                proof_regressions.push(format!("{}: PROVEN -> {}", fname, st.as_str()));
            }
            None => {
                proof_regressions.push(format!("{}: PROVEN -> UNVERIFIED", fname));
            }
        }
    }

    let tier0_errors = new_rep
        .tier0
        .diagnostics
        .iter()
        .filter(|d| d.severity == "ERROR")
        .count();
    let tier1_proven = new_rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count();
    let tier1_failed = new_rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::ProofFailed)
        .count();
    let tier1_fallback = new_rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::FallbackSim)
        .count();
    let tier1_unchecked = new_rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Unchecked)
        .count();

    let mut mem_regressions: Vec<String> = Vec::new();
    let mut perf_regressions: Vec<String> = Vec::new();

    if (check_mem || check_perf) && tier0_errors == 0 {
        if let (Ok(old_mp), Ok(new_mp)) = (
            crate::mem_profile::profile_memory_module(&old_mod, false),
            crate::mem_profile::profile_memory_module(&new_mod, false),
        ) {
            if check_mem {
                if !old_mp.metal_linked && new_mp.metal_linked {
                    mem_regressions.push(
                        "unexpected Metal/Foundation linking introduced (+~12 MB baseline RSS)"
                            .into(),
                    );
                }
                if new_mp.soa_vecs_lowered < old_mp.soa_vecs_lowered {
                    mem_regressions.push(format!(
                        "Auto-SoA Vec<Struct> lowering regressed: {} -> {}",
                        old_mp.soa_vecs_lowered, new_mp.soa_vecs_lowered
                    ));
                }
                if new_mp.soa_dead_cols_eliminated < old_mp.soa_dead_cols_eliminated {
                    mem_regressions.push(format!(
                        "Auto-SoA dead-column DCE regressed: {} -> {} eliminated columns",
                        old_mp.soa_dead_cols_eliminated, new_mp.soa_dead_cols_eliminated
                    ));
                }
                if new_mp.auto_arenas_promoted < old_mp.auto_arenas_promoted {
                    mem_regressions.push(format!(
                        "Auto-Arena escape promotion regressed: {} -> {} arenas",
                        old_mp.auto_arenas_promoted, new_mp.auto_arenas_promoted
                    ));
                }
                let old_fn_hints: BTreeSet<(&str, &str)> = old_mp
                    .functions
                    .iter()
                    .flat_map(|f| {
                        f.hints
                            .iter()
                            .map(move |h| (f.fn_name.as_str(), h.as_str()))
                    })
                    .collect();
                for f in &new_mp.functions {
                    for h in &f.hints {
                        if !old_fn_hints.contains(&(f.fn_name.as_str(), h.as_str())) {
                            mem_regressions.push(format!(
                                "new allocation hotspot in fn `{}`: {}",
                                f.fn_name, h
                            ));
                        }
                    }
                }
            }
        }
        let has_main = |m: &Module| {
            m.items
                .iter()
                .any(|it| matches!(it, Item::Fn(f) if f.name == "main" && f.params.is_empty()))
        };
        if has_main(&old_mod) && has_main(&new_mod) {
            let measure_jit = |m: &Module, iters: usize| -> Option<(i64, u64)> {
                let mut m_spec = m.clone();
                let _ = crate::mono::specialize_module(&mut m_spec);
                let live_before = unsafe { crate::backend::jit_rt::axiom_mem_live_allocs() };
                let mut times = Vec::with_capacity(iters);
                for _ in 0..iters {
                    let res = crate::backend::codegen_x86_64::jit_run_native(&m_spec).ok()?;
                    times.push((res.exec_ns / 1000) as u64);
                }
                let live_after = unsafe { crate::backend::jit_rt::axiom_mem_live_allocs() };
                times.sort_unstable();
                let median_us = times[times.len() / 2];
                Some((live_after as i64 - live_before as i64, median_us))
            };
            let iters = if check_perf { 5 } else { 1 };
            if let (Some((old_leak, old_us)), Some((new_leak, new_us))) =
                (measure_jit(&old_mod, iters), measure_jit(&new_mod, iters))
            {
                if check_mem && new_leak > old_leak && new_leak > 0 {
                    mem_regressions.push(format!(
                        "heap allocation leak detected in main(): live_allocs delta {} -> +{}",
                        old_leak, new_leak
                    ));
                }
                if check_perf
                    && new_us > old_us.saturating_mul(3) / 2
                    && new_us.saturating_sub(old_us) > 100
                {
                    let ratio = (new_us as f64) / (old_us.max(1) as f64);
                    perf_regressions.push(format!(
                        "JIT execution regressed {:.2}x: {} us -> {} us",
                        ratio, old_us, new_us
                    ));
                }
            }
        }
    }

    let contract_strength = check_strength.then(|| strength::assess(&new_mod, &new_rep.tier1));
    if let Some(rows) = &contract_strength {
        for row in rows {
            if let Some(code) = row.warning {
                violations.push(AxiomViolation {
                    symbol: row.function.clone(),
                    kind: code.into(),
                    detail: row.reason().into(),
                });
            }
        }
    }
    let passed = violations.is_empty()
        && proof_regressions.is_empty()
        && mem_regressions.is_empty()
        && perf_regressions.is_empty()
        && tier0_errors == 0
        && tier1_failed == 0;

    Ok(AuditDiffReport {
        contract_strength,
        old_module: old_mod.name,
        new_module: new_mod.name,
        passed,
        verdict: if passed {
            "AXIOM_LOCK_PASS".into()
        } else {
            "AXIOM_LOCK_VIOLATED".into()
        },
        axiom_violations: violations,
        proof_regressions,
        mem_regressions,
        perf_regressions,
        fns_body_changed,
        tier0_errors,
        tier1_proven,
        tier1_failed,
        tier1_fallback,
        tier1_unchecked,
    })
}

pub fn render_audit_diff_json(rep: &AuditDiffReport) -> String {
    let viols: Vec<String> = rep
        .axiom_violations
        .iter()
        .map(|v| {
            format!(
                "{{\"symbol\": {}, \"kind\": {}, \"detail\": {}}}",
                json::esc(&v.symbol),
                json::esc(&v.kind),
                json::esc(&v.detail)
            )
        })
        .collect();
    let json = format!(
        "{{\n  \"old_module\": {},\n  \"new_module\": {},\n  \"verdict\": {},\n  \"passed\": {},\n  \"axiom_violations\": {},\n  \"proof_regressions\": {},\n  \"mem_regressions\": {},\n  \"perf_regressions\": {},\n  \"fns_body_changed\": {},\n  \"tier0_errors\": {},\n  \"tier1_proven\": {},\n  \"tier1_failed\": {},\n  \"tier1_fallback\": {},\n  \"tier1_unchecked\": {}\n}}",
        json::esc(&rep.old_module),
        json::esc(&rep.new_module),
        json::esc(&rep.verdict),
        rep.passed,
        json::raw_array(&viols),
        json::str_array(&rep.proof_regressions),
        json::str_array(&rep.mem_regressions),
        json::str_array(&rep.perf_regressions),
        json::str_array(&rep.fns_body_changed),
        rep.tier0_errors,
        rep.tier1_proven,
        rep.tier1_failed,
        rep.tier1_fallback,
        rep.tier1_unchecked
    );
    strength::append_json(json, rep.contract_strength.as_deref())
}

pub fn render_audit_diff_human(rep: &AuditDiffReport) -> String {
    let mut out = format!(
        "=== Axiom Lock Audit Diff: `{}` -> `{}` ===\n",
        rep.old_module, rep.new_module
    );
    out.push_str(&format!(
        "  Verdict:           {} (tier0_errors={}, proven={}, failed={}, fallback={}, unchecked={})\n",
        rep.verdict,
        rep.tier0_errors,
        rep.tier1_proven,
        rep.tier1_failed,
        rep.tier1_fallback,
        rep.tier1_unchecked
    ));
    if !rep.fns_body_changed.is_empty() {
        out.push_str(&format!(
            "  Bodies Refactored: {}\n",
            rep.fns_body_changed.join(", ")
        ));
    }
    for v in &rep.axiom_violations {
        out.push_str(&format!(
            "  ✗ AXIOM VIOLATION [{} @ {}]: {}\n",
            v.kind, v.symbol, v.detail
        ));
    }
    for r in &rep.proof_regressions {
        out.push_str(&format!("  ✗ PROOF REGRESSION: {}\n", r));
    }
    for m in &rep.mem_regressions {
        out.push_str(&format!("  ✗ MEMORY REGRESSION: {}\n", m));
    }
    for p in &rep.perf_regressions {
        out.push_str(&format!("  ✗ PERF REGRESSION: {}\n", p));
    }
    if let Some(rows) = &rep.contract_strength {
        out.push_str(&strength::human(rows));
    }
    out
}

/// Persistent state for a native MCP JSON-RPC 2.0 session (keeps warm IncrementalJitEngine
/// and IncrementalDb Z3 early-cutoff proof cache across repeated AI agent tool calls).
#[derive(Default)]
pub struct McpState {
    pub jit: crate::backend::inc_jit::IncrementalJitEngine,
    pub proof_db: crate::incremental::IncrementalDb,
}

/// The program of a request that gives only its text.
fn linked(source: &str) -> Result<Module, LoadError> {
    Sources::link_text(source).map(|ws| ws.merged)
}

/// Native MCP JSON-RPC 2.0 stdio server for AI Coding Agents!
///
/// A tool can run a program of the user, so every tool runs in the worker.
pub fn run_mcp_stdio_server() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut worker = Worker::new(vec!["mcp".into()]);

    for line in stdin.lock().lines().map_while(Result::ok) {
        let message = json::parse(&line).unwrap_or(json::Value::Null);
        let method = message.get("method").and_then(json::Value::as_str);
        let resp = match method {
            Some("tools/call") => Some(call_in_worker(&mut worker, &message, &line)),
            _ => handle_mcp_message(&mut McpState::default(), &line),
        };
        if let Some(resp) = resp {
            let _ = writeln!(stdout, "{}", resp);
            let _ = stdout.flush();
        }
    }
}

fn call_in_worker(worker: &mut Worker, message: &json::Value, line: &str) -> String {
    let writes = message
        .get("params")
        .and_then(|p| p.get("arguments")?.get("write"));
    // Never stop a tool in the middle of the files that it writes.
    let limit = (writes != Some(&json::Value::Bool(true))).then_some(worker::REQUEST);
    let outcome = worker.ask(line, limit);
    let mut reply = match outcome.result {
        Ok(reply) => reply,
        Err(e) => tool_reply(
            &message.rpc_id().unwrap_or_else(|| "null".into()),
            &format!("{{\"ok\": false, \"error\": {}}}", json::esc(&e)),
        ),
    };
    if !outcome.output.is_empty() {
        let block = format!(
            ",{{\"type\":\"text\",\"text\":{}}}",
            json::esc(&format!("Output of the program:\n{}", outcome.output))
        );
        if let Some(end) = reply.rfind(']') {
            reply.insert_str(end, &block);
        }
    }
    reply
}

fn tool_reply(id: &str, text: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":{}}}]}}}}",
        json::esc(text)
    )
}

/// The process that `run_mcp_stdio_server` starts for the tools.
pub fn run_mcp_worker() -> io::Result<()> {
    let mut state = McpState::default();
    worker::serve(|line| handle_mcp_message(&mut state, line).unwrap_or_default())
}

/// Process one JSON-RPC 2.0 MCP line against `state` and return an optional JSON response line.
pub fn handle_mcp_message(state: &mut McpState, line: &str) -> Option<String> {
    fn checked_jit_run(module: &Module) -> Result<crate::codegen_arm64::Arm64JitResult, String> {
        let report = analyze_module(module);
        if !report.allows_codegen() {
            return Err(render_check_human(&report));
        }
        worker::program_starts();
        Ok(jit_run_native(module)?)
    }

    let Some(message) = json::parse(line) else {
        return Some(
            "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}"
                .to_string(),
        );
    };
    let id = message.rpc_id().unwrap_or_else(|| "null".into());
    let method = message.get("method").and_then(json::Value::as_str)?;

    match method {
            "initialize" => Some(format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"axiomd\",\"version\":\"3.2.0\"}}}}}}",
                id
            )),
            "notifications/initialized" => None,
            "tools/list" => Some(format!(
                concat!(
                r#"{{"jsonrpc":"2.0","id":{},"result":{{"tools":["#,
                r#"{{"name":"axiom_prove","description":"Prove a postcondition or use noninterference=true (--noninterference) to check public return independence with Secret inputs and no requires. Pure loop-free scalar functions without calls only. No timing guarantee. --alethe NEW_DIR is CLI-only (cvc5 and Carcara).","inputSchema":{{"type":"object","properties":{{"source":{{"type":"string"}},"fn":{{"type":"string"}},"noninterference":{{"type":"boolean"}}}},"required":["source","fn"],"additionalProperties":false}}}},"#,
                r#"{{"name":"axiom_captures","description":"Conservative effects, callback and parameter escape summaries for complete source. Inspect limitations. Empty captures do not prove purity.","inputSchema":{{"type":"object","properties":{{"source":{{"type":"string"}}}},"required":["source"],"additionalProperties":false}}}},"#,
                "{{\"name\":\"axiom_check\",\"description\":\"Run Tier 0 static safety + Tier 1 Z3 proofs and return counterexamples and typed holes. Set check_strength=true for bounded --strength checks.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"check_strength\":{{\"type\":\"boolean\",\"description\":\"Like --strength, run bounded scalar postcondition vacuity and mutation checks\"}},\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_fix\",\"description\":\"Auto-normalize AI cross-language syntax slips, repair effects/failures, run Z3 CEGIS branched hole synthesis & loop invariants to ✓ Proven\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_holes\",\"description\":\"List typed holes and constraints. Supply live=true (holes --live) for tests or fn and inputs for bounded executions until the first hole in each run. No external or method calls.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"live\":{{\"type\":\"boolean\"}},\"fn\":{{\"type\":\"string\"}},\"inputs\":{{\"type\":\"array\",\"minItems\":1,\"maxItems\":16,\"items\":{{\"type\":\"object\"}}}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_synth\",\"description\":\"Spec-driven whole-module synthesis: takes requires/ensures/test + ?synth holes and synthesizes a Z3-proven, test-passing implementation\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_diff_verify\",\"description\":\"Z3 mathematical equivalence & Axiom-Lock diff prover: proves ∀x old(x)==new(x) across refactors/optimizations or returns exact diverging counterexample\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"old_source\":{{\"type\":\"string\"}},\"new_source\":{{\"type\":\"string\"}}}},\"required\":[\"old_source\",\"new_source\"]}}}},{{\"name\":\"axiom_migrate\",\"description\":\"Migrate Python/Go/Rust/Blood source code directly into Z3-verified, optimized Axiom with performance report\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"from\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_debug_trace\",\"description\":\"Time-travel counterexample debugger: replays Z3 ProofFailed counterexamples and failing tests step-by-step and returns line-by-line branch/variable JSON traces\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_jit_run\",\"description\":\"Zero-disk in-process native JIT compile+execute (Apple Silicon MAP_JIT + Linux x86_64 mmap) with optional warm incremental function cache (`incremental: true`)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"incremental\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_perf_explain\",\"description\":\"AI Performance Oracle: explain which optimizations fired (Z3 O(1) loops, k-order O(log n) matrix fast-pow, auto-@memo, Metal 3 GPU fusion) and give actionable hints\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_tournament\",\"description\":\"Speculative Parallel Patch Tournament: evaluate K candidate bodies in parallel with Axiom Lock + Z3 + sub-ms ARM64 codegen and return the mathematically proven fastest winner\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"fn_name\":{{\"type\":\"string\"}},\"candidates\":{{\"type\":\"array\",\"items\":{{\"type\":\"string\"}}}}}},\"required\":[\"source\",\"fn_name\",\"candidates\"]}}}},{{\"name\":\"axiom_context_pack\",\"description\":\"Zero-redundancy AI workspace pack (supports single-file `source` or multi-file `root` + optional `focus` symbol blast-radius slicing; saves 85-99% tokens)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"focus\":{{\"type\":\"string\"}},\"hops\":{{\"type\":\"integer\"}}}}}}}},{{\"name\":\"axiom_build_fast\",\"description\":\"Sub-millisecond direct ARM64 Mach-O compilation (ZERO LLVM/clang/ld/codesign) returning instruction count, compile_us & optimization stats\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_test\",\"description\":\"Run Tier 0 + Z3 proofs + all embedded `test` blocks deterministically\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_slice\",\"description\":\"Return minimal token-budgeted context slice for a target Axiom symbol\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"budget\":{{\"type\":\"integer\"}}}},\"required\":[\"source\",\"symbol\"]}}}},{{\"name\":\"axiom_patch\",\"description\":\"Apply an atomic transactional AST patch (fill_hole, replace_body, add_fn, add_test) with Axiom Lock and automatic Z3 verification rollback\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"fn_name\":{{\"type\":\"string\"}},\"op\":{{\"type\":\"string\",\"enum\":[\"fill_hole\",\"replace_body\",\"add_fn\",\"add_test\"]}},\"hole_id\":{{\"type\":\"string\"}},\"code\":{{\"type\":\"string\"}}}},\"required\":[\"source\",\"op\",\"code\"]}}}},{{\"name\":\"axiom_sim\",\"description\":\"Run Tier 2 deterministic virtual world simulation with seed replay, input shrinking, and optional native JIT acceleration (`jit: true`) under Virtual OS/Fs HAL\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"seed\":{{\"type\":\"string\"}},\"seeds\":{{\"type\":\"integer\"}},\"jit\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_cluster_sim\",\"description\":\"Run multi-node deterministic distributed chaos simulation (drops, duplicates, reorders) with automatic trace shrinking\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"nodes\":{{\"type\":\"integer\"}},\"seed\":{{\"type\":\"string\"}},\"drop_pct\":{{\"type\":\"integer\"}},\"dup_pct\":{{\"type\":\"integer\"}},\"seeds\":{{\"type\":\"integer\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_audit\",\"description\":\"Generate 5% Human Audit Manifest (specs, policies, effects, proof badges)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_fuzz\",\"description\":\"In-process --jit million-exec/s concolic fuzzer with delta shrinking and regression test generation\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"fn_name\":{{\"type\":\"string\"}},\"iters\":{{\"type\":\"integer\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_bindgen\",\"description\":\"Zero-Trust C header (.h) bindgen into Tainted/uses{{Ffi}} Axiom extern fn declarations\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"header\":{{\"type\":\"string\"}},\"module_name\":{{\"type\":\"string\"}}}},\"required\":[\"header\"]}}}},{{\"name\":\"axiom_verify_loop\",\"description\":\"Single-call Autonomous AI Verification Loop: Auto-Fix + Spec Synth + Tier 0 + Multi-Core Z3 + Tests + --jit Concolic Fuzzer + Perf Oracle + Proof Certificate metadata\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"iters\":{{\"type\":\"integer\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_verify_bin\",\"description\":\"Check binary and certificate integrity only. Use the CLI with --trusted-key to authenticate a signer.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"binary_path\":{{\"type\":\"string\"}}}},\"required\":[\"binary_path\"]}}}},{{\"name\":\"axiom_ship\",\"description\":\"One-command autonomous shipping: Auto-Fix + Spec Synth + Z3 Safety/Termination + --jit Concolic Fuzz-Heal + Native Build + SHA-256 AXCERT01 Certified Binary\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"out_path\":{{\"type\":\"string\"}},\"iters\":{{\"type\":\"integer\"}},\"fast\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_impact\",\"description\":\"Whole-repository semantic blast-radius analyzer: computes direct & transitive callers, affected files, affected Z3 theorems, affected tests, capabilities & token savings\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"root\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}}}},\"required\":[\"symbol\"]}}}},{{\"name\":\"axiom_repo_map\",\"description\":\"Spec-First Whole-Repo Semantic Index: strips 100% of function bodies to emit types, contracts, effects & CSG hashes (85-99% token savings)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"root\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"axiom_superopt\",\"description\":\"Z3-Verified Auto-Superoptimizer & Live JIT Microbenchmark Tournament: proves ∀x equivalence and races SSA-Direct 4x Unrolled JIT & Z3 O(1) rewrites on bare metal\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_apply_patches\",\"description\":\"Apply all compiler-emitted Tier 0 AutoPatches (ownership take, mutability, effects, impl stubs) in 1 deterministic round\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_diff_fuzz\",\"description\":\"Zero-Miscompilation Differential Compiler Fuzzer: generates random stress programs across 9 families (spilling, 4x unroll, IEEE-754 f64, signed i64, nested calls, structs/mut, payload enums, Vec/take/Drop, generics), or with suite `ownership` programs with moves, second names and closure captures, and cross-verifies Interpreter vs SSA vs ARM64/x86_64 Native JIT\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"suite\":{{\"type\":\"string\",\"enum\":[\"stress\",\"ownership\"]}},\"seeds\":{{\"type\":\"integer\"}},\"seed\":{{\"type\":\"integer\"}}}}}}}},{{\"name\":\"axiom_audit_diff\",\"description\":\"Axiom Lock PR/Agent hard gate: verifies 0 axiom violations, 0 Z3 proof regressions, and optional memory/perf regressions (`check_mem`, `check_perf`) across revisions\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"check_strength\":{{\"type\":\"boolean\",\"description\":\"Like --strength, run bounded scalar postcondition vacuity and mutation checks\"}},\"old_source\":{{\"type\":\"string\"}},\"new_source\":{{\"type\":\"string\"}},\"check_mem\":{{\"type\":\"boolean\"}},\"check_perf\":{{\"type\":\"boolean\"}}}},\"required\":[\"old_source\",\"new_source\"]}}}},{{\"name\":\"axiom_fmt\",\"description\":\"Format an Axiom source file into canonical style\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_symbols\",\"description\":\"List semantic symbols (functions, structs, tables, typestates, effects, impl methods) in a source file or multi-file workspace with optional query filter\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"query\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"axiom_definition\",\"description\":\"Go to definition for an Axiom symbol by name (`Type.method` or `ident`) or 1-indexed (`line`, `col`) across single-file or multi-file workspace\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"line\":{{\"type\":\"integer\"}},\"col\":{{\"type\":\"integer\"}}}}}}}},{{\"name\":\"axiom_references\",\"description\":\"Find all semantic references to an Axiom symbol (scope-aware for locals, workspace-wide for top-level symbols) by name or 1-indexed (`line`, `col`)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"line\":{{\"type\":\"integer\"}},\"col\":{{\"type\":\"integer\"}},\"include_declaration\":{{\"type\":\"boolean\"}}}}}}}},{{\"name\":\"axiom_call_hierarchy\",\"description\":\"Return full incoming callers and outgoing callees with call-site ranges for an Axiom function in one roundtrip (single file or multi-file workspace)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"line\":{{\"type\":\"integer\"}},\"col\":{{\"type\":\"integer\"}}}}}}}},{{\"name\":\"axiom_autofix_and_bench\",\"description\":\"Single-round AI optimization loop: AutoFix 3.0 (syntax, effects, types, Z3 guards, invariants, decreases, cross-fn contracts) + Z3 verification + native in-process JIT benchmark\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_infer_specs\",\"description\":\"AI-Native 6.0 Automatic Specification Inference: synthesizes and Z3-proves missing requires, ensures, decreases, and loop invariants bottom-up across a single file (`source`) or multi-file workspace (`root`, optional `write`: true)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"check_strength\":{{\"type\":\"boolean\",\"description\":\"Like --strength, run bounded scalar postcondition vacuity and mutation checks\"}},\"source\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"write\":{{\"type\":\"boolean\"}}}}}}}},{{\"name\":\"axiom_heal_workspace\",\"description\":\"AI-Native 6.0 Autonomous Workspace Heal: chains AutoFix + bottom-up cross-file Z3 infer-specs + static memory non-regression gate across a workspace (`root`) or `source` with optional atomic disk writeback (`write`: true)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"root\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}},\"write\":{{\"type\":\"boolean\"}},\"check_mem\":{{\"type\":\"boolean\"}}}}}}}},{{\"name\":\"axiom_profile_mem\",\"description\":\"AI-Native 4.5 Memory Profiler: reports Auto-SoA DCE columns, Auto-Arena promotions, deterministic MVS drops, Metal linking status, allocation hints, and live OS RSS / peak footprint / heap leak delta\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"live\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}}]}}}}",
                ), id
            )),
            "tools/call" => {
                let params = message.get("params").unwrap_or(&json::Value::Null);
                let tool_name = params.get("name").and_then(json::Value::as_str).unwrap_or_default();
                let args = params.get("arguments").unwrap_or(&json::Value::Null);
                let string = |key: &str| args.get(key)?.as_str().map(str::to_owned);
                let number = |key: &str| args.get(key)?.as_u64();
                let source = string("source").unwrap_or_default();
                let check_strength = matches!(args.get("check_strength"), Some(json::Value::Bool(true)));
                let result_text = match tool_name {
                    "axiom_captures" | "axiom_prove" => proof::call(tool_name, args)
                        .unwrap_or_else(|error| serde_json::json!({"status":"ERROR","error":error}))
                        .to_string(),
                    "axiom_check" => match linked(&source) {
                        Ok(m) => {
                            let (r, hits, z3_calls, cutoffs) =
                                analyze_module_incremental(&mut state.proof_db, &m);
                            let rows = check_strength.then(|| strength::assess(&m, &r.tier1));
                            let base = strength::append_json(render_check_json(&r), rows.as_deref());
                            let trimmed = base.trim_end().strip_suffix('}').unwrap_or(&base);
                            format!(
                                "{},\n  \"z3_cache_hits\": {},\n  \"z3_invocations\": {},\n  \"early_cutoffs\": {}\n}}",
                                trimmed, hits, z3_calls, cutoffs
                            )
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_fix" => match auto_fix_source(&source) {
                        Ok(r) => render_autofix_json(&r),
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                    },
                    "axiom_autofix_and_bench" => match auto_fix_source(&source) {
                        Ok(rep) => {
                            let fixes_json: Vec<String> =
                                rep.applied_fixes.iter().map(|s| json::esc(s)).collect();
                            let proven = rep
                                .final_check
                                .tier1
                                .iter()
                                .filter(|v| v.status == VerifyStatus::Proven)
                                .count();
                            let jit_json = if rep.fully_clean && rep.fully_proven {
                                match parse_module(&rep.fixed_source)
                                    .map_err(|e| e.message)
                                    .and_then(|m| checked_jit_run(&m))
                                {
                                    Ok(jr) => format!(
                                        "{{\"ok\":true,\"value\":{},\"compile_us\":{},\"exec_ns\":{},\"insn_count\":{}}}",
                                        json::esc(&jr.value.display()),
                                        jr.compile_us,
                                        jr.exec_ns,
                                        jr.insn_count
                                    ),
                                    Err(e) => {
                                        format!("{{\"ok\":false,\"error\":{}}}", json::esc(&e))
                                    }
                                }
                            } else {
                                "null".into()
                            };
                            format!(
                                "{{\"fully_clean\":{},\"fully_proven\":{},\"proven_fns\":{},\"applied_fixes\":[{}],\"fixed_source\":{},\"jit\":{}}}",
                                rep.fully_clean,
                                rep.fully_proven,
                                proven,
                                fixes_json.join(","),
                                json::esc(&rep.fixed_source),
                                jit_json
                            )
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                    },
                    "axiom_infer_specs" => {
                        if let Some(root) = string("root") {
                            let write_disk =
                                matches!(args.get("write"), Some(json::Value::Bool(true)));
                            match crate::infer_specs::infer_workspace_with_strength(std::path::Path::new(&root), check_strength) {
                                Ok(r) => {
                                    if write_disk {
                                        if let Err(e) =
                                            crate::infer_specs::write_workspace_infer_specs(&r)
                                        {
                                            format!("{{\"error\": {}}}", json::esc(&e))
                                        } else {
                                            crate::infer_specs::render_workspace_infer_specs_json(
                                                &r,
                                            )
                                        }
                                    } else {
                                        crate::infer_specs::render_workspace_infer_specs_json(&r)
                                    }
                                }
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        } else {
                            match crate::infer_specs::infer_source_with_strength(&source, check_strength) {
                                Ok(r) => crate::infer_specs::render_infer_specs_json(&r),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        }
                    }
                    "axiom_heal_workspace" => {
                        let write_disk = matches!(args.get("write"), Some(json::Value::Bool(true)));
                        let check_mem =
                            !matches!(args.get("check_mem"), Some(json::Value::Bool(false)));
                        if let Some(root) = string("root") {
                            match crate::heal::heal_workspace(
                                std::path::Path::new(&root),
                                write_disk,
                                check_mem,
                            ) {
                                Ok(r) => crate::heal::render_heal_json(&r),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        } else {
                            match crate::heal::heal_source(&source, check_mem) {
                                Ok(r) => crate::heal::render_heal_json(&r),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        }
                    }
                    "axiom_profile_mem" => {
                        let live = !matches!(args.get("live"), Some(json::Value::Bool(false)));
                        match crate::mem_profile::profile_memory_source(&source, live) {
                            Ok(r) => crate::mem_profile::render_mem_profile_json(&r),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_holes" => holes::mcp(args, &source).unwrap_or_else(|e| format!("{{\"error\": {}}}", json::esc(&e))),
                    "axiom_synth" => match crate::ai::synth::synth_from_spec(&source) {
                        Ok(r) => crate::ai::synth::render_synth_json(&r),
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                    },
                    "axiom_diff_verify" => {
                        let old_s = string("old_source")
                            .unwrap_or_default();
                        let new_s = string("new_source")
                            .unwrap_or_default();
                        match crate::ai::synth::diff_verify_modules(&old_s, &new_s) {
                            Ok(r) => crate::ai::synth::render_diff_verify_json(&r),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_migrate" => {
                        let from = string("from")
                            .unwrap_or_else(|| "auto".into());
                        match migrate_to_axiom(&source, &from) {
                            Ok(r) => render_migrate_json(&r),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_debug_trace" => match linked(&source) {
                        Ok(m) => render_debug_trace_json(&trace_module_counterexamples(&m)),
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_jit_run" => match linked(&source) {
                        Ok(m) => {
                            let use_inc =
                                matches!(args.get("incremental"), Some(json::Value::Bool(true)));
                            if use_inc {
                                let (report, z3_hits, _, _) =
                                    analyze_module_incremental(&mut state.proof_db, &m);
                                if !report.allows_codegen() {
                                    format!(
                                        "{{\"ok\": false, \"error\": {}}}",
                                        json::esc(&render_check_human(&report))
                                    )
                                } else {
                                    worker::program_starts();
                                    match state.jit.run_incremental(&m) {
                                        Ok(r) => format!(
                                            "{{\"ok\": true, \"value\": {}, \"compile_us\": {}, \"exec_ns\": {}, \"total_us\": {}, \"insn_count\": {}, \"fn_cache_hits\": {}, \"recompiled_fns\": {}, \"z3_cache_hits\": {}}}",
                                            json::esc(&r.value.display()),
                                            r.compile_us,
                                            r.exec_ns,
                                            r.total_us,
                                            r.code_units,
                                            r.cache_hits,
                                            r.recompiled_fns,
                                            z3_hits
                                        ),
                                        Err(e) => format!(
                                            "{{\"ok\": false, \"error\": {}}}",
                                            json::esc(&e.to_string())
                                        ),
                                    }
                                }
                            } else {
                                match checked_jit_run(&m) {
                                    Ok(r) => format!(
                                        "{{\"ok\": true, \"value\": {}, \"compile_us\": {}, \"exec_ns\": {}, \"total_us\": {}, \"insn_count\": {}, \"fn_cache_hits\": {}}}",
                                        json::esc(&r.value.display()),
                                        r.compile_us,
                                        r.exec_ns,
                                        r.total_us,
                                        r.insn_count,
                                        r.fn_cache_hits
                                    ),
                                    Err(e) => {
                                        format!("{{\"ok\": false, \"error\": {}}}", json::esc(&e))
                                    }
                                }
                            }
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_perf_explain" => match linked(&source) {
                        Ok(m) => render_perf_explain_json(&explain_module_perf(&m)),
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_tournament" => {
                        let fn_name = string("fn_name").unwrap_or_default();
                        let cands = args.get("candidates").and_then(json::Value::as_array)
                            .and_then(|items| items.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>())
                            .unwrap_or_default();
                        match run_patch_tournament(&source, &fn_name, &cands) {
                            Ok(rep) => render_tournament_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_context_pack" => {
                        if let Some(root_str) = string("root") {
                            let focus = string("focus");
                            let hops = number("hops")
                                .and_then(|s| usize::try_from(s).ok())
                                .unwrap_or(1);
                            match build_workspace_context_pack(
                                std::path::Path::new(&root_str),
                                focus.as_deref(),
                                hops,
                            ) {
                                Ok(cp) => render_workspace_context_pack_json(&cp),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        } else {
                            match parse_module(&source) {
                                Ok(m) => render_context_pack_json(&build_context_pack(&m)),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                            }
                        }
                    }
                    "axiom_build_fast" => match linked(&source) {
                        Ok(m) => {
                            let tmp_bin = std::env::temp_dir()
                                .join(format!("axiom_mcp_fast_{}", std::process::id()));
                            let res = compile_to_arm64_fast(&m, &tmp_bin);
                            let _ = std::fs::remove_file(&tmp_bin);
                            match res {
                                Ok(r) => format!(
                                    "{{\"ok\": true, \"compile_us\": {}, \"insn_count\": {}, \"macho_bytes\": {}, \"closed_form_loops\": {}, \"auto_memoized\": {}, \"inlined_calls\": {}, \"fn_cache_hits\": {}}}",
                                    r.compile_us,
                                    r.insn_count,
                                    r.macho_bytes,
                                    r.opt_stats.closed_form_loops_synthesized,
                                    r.opt_stats.auto_memoized_fns,
                                    r.inlined_calls,
                                    r.fn_cache_hits
                                ),
                                Err(e) => format!("{{\"ok\": false, \"error\": {}}}", json::esc(&e)),
                            }
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_test" => match linked(&source) {
                        Ok(m) => {
                            let mut passed = 0usize;
                            let mut failures = Vec::new();
                            for item in &m.items {
                                if let Item::Test(t) = item {
                                    let mut interp = Interpreter::new(&m, 0xA10_7E57);
                                    match interp.run_test(t) {
                                        Ok(()) => passed += 1,
                                        Err(f) => failures.push(format!("{}: {}", t.name, f.display())),
                                    }
                                }
                            }
                            format!(
                                "{{\"passed\": {}, \"failed\": {}, \"failures\": {}}}",
                                passed,
                                failures.len(),
                                json::str_array(&failures)
                            )
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_slice" => {
                        let sym = string("symbol").unwrap_or_default();
                        match parse_module(&source) {
                            Ok(m) => {
                                let csg = SemanticGraph::build(&m);
                                match csg.slice(&sym, 600) {
                                    Some(s) => render_slice_json(&s),
                                    None => format!("{{\"error\": \"symbol not found: {}\"}}", sym),
                                }
                            }
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                        }
                    }
                    "axiom_patch" => {
                        let fn_name = string("fn_name").unwrap_or_default();
                        let op_str = string("op").unwrap_or_else(|| "fill_hole".into());
                        let code = string("code").unwrap_or_default();
                        let op = match op_str.as_str() {
                            "replace_body" => PatchOp::ReplaceBody { fn_name, body_src: code },
                            "add_fn" => PatchOp::AddFn { fn_src: code },
                            "add_test" => PatchOp::AddTest { test_src: code },
                            _ => {
                                let hole_id = string("hole_id").unwrap_or_else(|| "*".into());
                                PatchOp::FillHole { fn_name, hole_id, expr_src: code }
                            }
                        };
                        match apply_transactional_patch(&source, &op) {
                            Ok(outcome) => render_patch_json(&outcome),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_sim" => match linked(&source) {
                        Ok(m) => {
                            let seeds = number("seeds")
                                .and_then(|s| usize::try_from(s).ok())
                                .unwrap_or(200);
                            let use_jit = matches!(args.get("jit"), Some(json::Value::Bool(true)));
                            match crate::runtime::sim::simulate_with_replay(
                                &m, seeds, string("seed").as_deref(), use_jit,
                            ) {
                                Ok(reports) => render_sim_json(&reports),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_cluster_sim" => match linked(&source) {
                        Ok(m) => {
                            let defaults = ChaosConfig::default();
                            let cfg = ChaosConfig {
                                num_nodes: number("nodes").and_then(|v| v.try_into().ok()).unwrap_or(defaults.num_nodes),
                                seeds: number("seeds").and_then(|v| v.try_into().ok()).unwrap_or(defaults.seeds),
                                drop_pct: number("drop_pct").unwrap_or(defaults.drop_pct),
                                dup_pct: number("dup_pct").unwrap_or(defaults.dup_pct),
                                fixed_seed: None,
                            };
                            match cfg.with_replay(string("seed").as_deref()).and_then(|cfg| simulate_cluster(&m, cfg)) {
                                Ok(rep) => render_cluster_sim_json(&rep),
                                Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                            }
                        }
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_audit" => match render_audit_manifest(&source, true) {
                        Ok(s) => s,
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                    },
                    "axiom_fuzz" => {
                        let fn_name = string("fn_name");
                        let iters = number("iters")
                            .unwrap_or(100_000);
                        match crate::ai::fuzzer::fuzz_source(&source, fn_name.as_deref(), iters) {
                            Ok(rep) => crate::ai::fuzzer::render_fuzz_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_bindgen" => {
                        let header = string("header")
                            .unwrap_or(source);
                        let mname = string("module_name")
                            .unwrap_or_else(|| "c_ffi".into());
                        let rep = crate::ai::bindgen::bindgen_c_header(&header, &mname);
                        crate::ai::bindgen::render_bindgen_json(&rep)
                    }
                    "axiom_verify_loop" => {
                        let iters = number("iters")
                            .unwrap_or(50_000);
                        match crate::ai::cert::run_verify_loop(&source, iters) {
                            Ok(rep) => crate::ai::cert::render_verify_loop_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_verify_bin" => {
                        let bpath = string("binary_path")
                            .unwrap_or_default();
                        match crate::ai::cert::verify_proof_binary(std::path::Path::new(&bpath)) {
                            Ok(rep) => crate::ai::cert::render_cert_verify_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_ship" => {
                        let out_p = string("out_path")
                            .unwrap_or_else(|| {
                                std::env::temp_dir()
                                    .join("axiom_mcp_shipped_bin")
                                    .display()
                                    .to_string()
                            });
                        let iters = number("iters")
                            .unwrap_or(50_000);
                        let fast = matches!(args.get("fast"), Some(json::Value::Bool(true)));
                        match crate::ai::ship::ship_project(
                            &source,
                            std::path::Path::new(&out_p),
                            iters,
                            fast,
                        ) {
                            Ok(rep) => crate::ai::ship::render_ship_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_impact" => {
                        let sym =
                            string("symbol").unwrap_or_default();
                        let res = if let Some(root) = string("root") {
                            crate::ai::ship::analyze_workspace_impact(
                                std::path::Path::new(&root),
                                &sym,
                            )
                        } else {
                            crate::ai::ship::analyze_source_impact(&source, &sym)
                        };
                        match res {
                            Ok(rep) => crate::ai::ship::render_impact_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_repo_map" => {
                        let res = if let Some(root) = string("root") {
                            crate::ai::superopt::build_repo_spec_index(std::path::Path::new(&root))
                        } else {
                            crate::ai::superopt::build_source_spec_index(&source)
                        };
                        match res {
                            Ok(idx) => crate::ai::superopt::render_repo_spec_json(&idx),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_superopt" => match crate::ai::superopt::superoptimize_source(&source) {
                        Ok(rep) => crate::ai::superopt::render_superopt_json(&rep),
                        Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                    },
                    "axiom_apply_patches" => {
                        match crate::ai::superopt::apply_diagnostic_patches(&source) {
                            Ok(rep) => crate::ai::superopt::render_autopatch_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_diff_fuzz" => {
                        let count = number("seeds")
                            .and_then(|s| usize::try_from(s).ok())
                            .unwrap_or(100);
                        let base_seed = number("seed")
                            .unwrap_or(0x0310_0A10);
                        let suite = match args.get("suite") {
                            Some(name) => crate::ai::diff_fuzz::Suite::parse(name.as_str().unwrap_or_default()),
                            None => Ok(Default::default()),
                        };
                        match suite {
                            Ok(suite) => crate::ai::diff_fuzz::render_diff_fuzz_json(
                                &crate::ai::diff_fuzz::run_suite(suite, count, base_seed),
                            ),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_audit_diff" => {
                        let old_s = string("old_source").unwrap_or_default();
                        let new_s = string("new_source").unwrap_or_default();
                        let check_mem =
                            matches!(args.get("check_mem"), Some(json::Value::Bool(true)));
                        let check_perf =
                            matches!(args.get("check_perf"), Some(json::Value::Bool(true)));
                        match audit_diff_with_strength(&old_s, &new_s, check_mem, check_perf, check_strength) {
                            Ok(rep) => render_audit_diff_json(&rep),
                            Err(e) => format!("{{\"error\": {}}}", json::esc(&e)),
                        }
                    }
                    "axiom_fmt" => match parse_module(&source) {
                        Ok(m) => format!(
                            "{{\"ok\": true, \"formatted\": {}}}",
                            json::esc(&fmt::format_module(&m))
                        ),
                        Err(e) => format!("{{\"ok\": false, \"error\": {}}}", json::esc(&e.message)),
                    },
                    "axiom_symbols" => nav::handle_axiom_symbols(args, &source),
                    "axiom_definition" => nav::handle_axiom_definition(args, &source),
                    "axiom_references" => nav::handle_axiom_references(args, &source),
                    "axiom_call_hierarchy" => nav::handle_axiom_call_hierarchy(args, &source),
                    other => format!("{{\"error\": \"unknown tool {}\"}}", other),
                };
                Some(tool_reply(&id, &result_text))
            }
            _ => Some(format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32601,\"message\":\"method not found\"}}}}",
                id
            )),
    }
}

#[cfg(test)]
mod mcp_tests {
    use super::*;

    #[test]
    fn mcp_incremental_jit_sim_jit_and_fmt_tools() {
        let mut st = McpState::default();
        let list = handle_mcp_message(
            &mut st,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
        )
        .unwrap();
        assert!(list.contains("\"axiom_fmt\""), "{list}");
        assert!(list.contains("\"axiom_sim\""), "{list}");
        assert!(list.contains("\"axiom_jit_run\""), "{list}");

        let messy = "module m\nfn add(a:u64,b:u64)->u64{a+b}\nfn main()->u64{add(19,23)}\n";
        let fmt_resp = handle_mcp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_fmt\",\"arguments\":{{\"source\":{}}}}}}}",
                json::esc(messy)
            ),
        )
        .unwrap();
        assert!(
            fmt_resp.contains("\\\"ok\\\": true") && fmt_resp.contains("fn add(a: u64, b: u64)"),
            "{fmt_resp}"
        );

        let sim_src = "module s\nfn bounded(x: u64) -> u64 requires { x < 50 } ensures |res| { res >= x } { x + 1 }\n";
        let sim_resp = handle_mcp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_sim\",\"arguments\":{{\"source\":{},\"seeds\":100,\"jit\":true}}}}}}",
                json::esc(sim_src)
            ),
        )
        .unwrap();
        assert!(
            sim_resp.contains("SIM_VERIFIED") && sim_resp.contains("\\\"seeds_tested\\\": 100"),
            "{sim_resp}"
        );

        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let run_req = format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_jit_run\",\"arguments\":{{\"source\":{},\"incremental\":true}}}}}}",
                json::esc(messy)
            );
            let r1 = handle_mcp_message(&mut st, &run_req).unwrap();
            assert!(r1.contains("\\\"value\\\": \\\"42\\\""), "{r1}");
            let r2 = handle_mcp_message(&mut st, &run_req).unwrap();
            assert!(
                r2.contains("\\\"value\\\": \\\"42\\\"") && r2.contains("\\\"fn_cache_hits\\\": 2"),
                "{r2}"
            );
        }

        // Incremental Z3 proof cache across repeated `axiom_check` calls
        let chk_src = "module mc\nfn inc(x: u64) -> u64 requires { x < 100 } ensures |r| { r == x + 1 } { x + 1 }\n";
        let chk_req = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_check\",\"arguments\":{{\"source\":{}}}}}}}",
            json::esc(chk_src)
        );
        let c1 = handle_mcp_message(&mut st, &chk_req).unwrap();
        assert!(c1.contains("\\\"z3_invocations\\\": 1"), "{c1}");
        let c2 = handle_mcp_message(&mut st, &chk_req).unwrap();
        assert!(
            c2.contains("\\\"z3_cache_hits\\\": 1") && c2.contains("\\\"z3_invocations\\\": 0"),
            "{c2}"
        );
    }

    #[test]
    fn mcp_diff_fuzz_runs_the_suite_that_it_gets() {
        let mut st = McpState::default();
        for (suite, answer) in [
            ("", r#"\"suite\": \"stress\""#),
            (r#","suite":"ownership""#, r#"\"suite\": \"ownership\""#),
            (r#","suite":"nope""#, "unknown suite 'nope'"),
            (r#","suite":7"#, "unknown suite"),
        ] {
            let request = format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"axiom_diff_fuzz","arguments":{{"seeds":2{suite}}}}}}}"#
            );
            let got = handle_mcp_message(&mut st, &request).unwrap();
            assert!(got.contains(answer), "{suite}: {got}");
        }
    }

    #[test]
    fn mcp_semantic_navigation_tools_work_single_file_and_workspace() {
        let mut st = McpState::default();
        let list = handle_mcp_message(
            &mut st,
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/list","params":{}}"#,
        )
        .unwrap();
        for tool in [
            "axiom_symbols",
            "axiom_definition",
            "axiom_references",
            "axiom_call_hierarchy",
        ] {
            assert!(list.contains(tool), "missing MCP tool `{tool}`: {list}");
        }

        let dir = std::env::temp_dir().join(format!("axiom-mcp-nav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lib_path = dir.join("math.ax");
        let app_path = dir.join("app.ax");
        std::fs::write(
            &lib_path,
            "module math\nstruct Box { val: u64 }\nimpl Box {\n    fn double(self) -> u64 { self.val * 2 }\n}\nfn helper(x: u64) -> u64 { x + 1 }\n",
        )
        .unwrap();
        std::fs::write(
            &app_path,
            "module app\nimport math;\nfn compute(n: u64) -> u64 { helper(n) + helper(2) }\nfn main() -> u64 { compute(10) }\n",
        )
        .unwrap();

        let call = |st: &mut McpState, id: u64, name: &str, args_json: &str| -> String {
            let req = format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":{},\"arguments\":{args_json}}}}}",
                json::esc(name)
            );
            let resp = handle_mcp_message(st, &req).unwrap();
            let v = json::parse(&resp).unwrap();
            v.get("result")
                .unwrap()
                .get("content")
                .unwrap()
                .as_array()
                .unwrap()[0]
                .get("text")
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        };

        let root_esc = json::esc(&dir.to_string_lossy());
        let app_esc = json::esc(&app_path.to_string_lossy());

        // 1. axiom_symbols across workspace + query filter
        let syms = call(
            &mut st,
            11,
            "axiom_symbols",
            &format!("{{\"root\":{root_esc},\"query\":\"help\"}}"),
        );
        assert!(
            syms.contains("\"files_indexed\": 2") && syms.contains("\"name\":\"helper\""),
            "{syms}"
        );

        // 2. axiom_definition cross-file (both cursor & qualified symbol `Box.double`)
        let def_cursor = call(
            &mut st,
            12,
            "axiom_definition",
            &format!("{{\"root\":{root_esc},\"file\":{app_esc},\"line\":3,\"col\":30}}"),
        );
        assert!(
            def_cursor.contains("\"found\": true") && def_cursor.contains("math.ax"),
            "{def_cursor}"
        );
        let def_method = call(
            &mut st,
            13,
            "axiom_definition",
            &format!("{{\"root\":{root_esc},\"symbol\":\"Box.double\"}}"),
        );
        assert!(
            def_method.contains("\"found\": true") && def_method.contains("\"line\":3"),
            "{def_method}"
        );

        // 3. axiom_references across workspace (`helper` defined in math.ax + 2 calls in app.ax = 3 total)
        let refs_all = call(
            &mut st,
            14,
            "axiom_references",
            &format!("{{\"root\":{root_esc},\"symbol\":\"helper\"}}"),
        );
        assert!(refs_all.contains("\"count\": 3"), "{refs_all}");
        let refs_no_decl = call(
            &mut st,
            15,
            "axiom_references",
            &format!("{{\"root\":{root_esc},\"symbol\":\"helper\",\"include_declaration\":false}}"),
        );
        assert!(refs_no_decl.contains("\"count\": 2"), "{refs_no_decl}");

        // 4. axiom_call_hierarchy single-roundtrip incoming + outgoing across files
        let hier = call(
            &mut st,
            16,
            "axiom_call_hierarchy",
            &format!("{{\"root\":{root_esc},\"symbol\":\"compute\"}}"),
        );
        assert!(
            hier.contains("\"found\": true")
                && hier.contains("\"incoming\": [{\"from\":{\"name\":\"main\"")
                && hier.contains("\"outgoing\": [{\"to\":{\"name\":\"helper\""),
            "{hier}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
