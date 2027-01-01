mod advice;
mod audit_diff;
mod docs;
pub mod holes;
mod inputs;
mod nav;
mod profile;
mod proof;
mod sessions;
pub(crate) mod tools;

pub use audit_diff::{
    AuditDiffReport, AxiomViolation, Gate, audit_diff_command, audit_diff_modules,
    audit_diff_modules_with_opts, audit_diff_paths, audit_diff_with_strength,
    render_audit_diff_human, render_audit_diff_json, run_audit_diff_worker,
};

use crate::ai::recheck::{self, Recheck};
use crate::ast::*;
use crate::autofix::{auto_fix_source, render_autofix_json};
use crate::backend::worker::{self, Worker};
use crate::check::{CheckResult, Diagnostic, TypedHoleInfo, check_module};
use crate::cluster_sim::{ChaosConfig, render_cluster_sim_json, simulate_cluster};
use crate::codegen_arm64::compile_to_arm64_fast;
use crate::codegen_x86_64::jit_run_native;
use crate::csg::{ContextSlice, SemanticGraph};
use crate::fmt;
use crate::frontend::workspace::{LoadError, Origins, Sources};
use crate::json;
use crate::migrate::{migrate_to_axiom, render_migrate_json};
use crate::opt::generic_types::written_types;
use crate::oracle::{
    build_context_pack, build_workspace_context_pack, explain_module_perf,
    render_context_pack_json, render_debug_trace_json, render_perf_explain_json,
    render_tournament_json, render_workspace_context_pack_json, run_patch_tournament,
    trace_module_counterexamples,
};
use crate::parser::parse_module;
use crate::patch::{PatchOp, apply_transactional_patch, render_patch_json};
use crate::sim::FnSimReport;
use crate::smt::{FnVerification, VerifyStatus, verify_linked};
use crate::synth::strength;
use crate::util::rpc;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::LazyLock;

#[derive(Debug, Clone)]
pub struct FullCheckReport {
    pub module_name: String,
    pub csg: SemanticGraph,
    pub tier0: CheckResult,
    pub tier1: Vec<FnVerification>,
    /// What the runs of the proven functions say. Only `recheck` fills it.
    pub rechecks: Vec<Recheck>,
    /// The files of the symbols, when the module comes from files.
    pub origins: Origins,
    advice: BTreeMap<String, advice::Advice>,
}

pub(super) fn allows_codegen(tier0: &CheckResult, tier1: &[FnVerification]) -> bool {
    !tier0.has_errors() && !tier1.iter().any(|v| v.status.blocks_codegen())
}

impl FullCheckReport {
    pub fn allows_codegen(&self) -> bool {
        allows_codegen(&self.tier0, &self.tier1)
    }

    fn source_advice(&self, name: &str) -> Option<std::borrow::Cow<'_, advice::Advice>> {
        let advice = self.advice.get(name)?;
        Some(match self.origins.renamed_functions.get(name) {
            Some(source) => std::borrow::Cow::Owned(advice.for_source(name, source)),
            None => std::borrow::Cow::Borrowed(advice),
        })
    }

    /// Runs the functions that are proven. `m` is the module of this report.
    pub fn recheck(&mut self, m: &Module) {
        self.rechecks = recheck::recheck(m, &mut self.tier1);
        for check in &self.rechecks {
            if let recheck::RecheckResult::Contradicts(test) = &check.result {
                self.advice
                    .insert(check.fn_name.clone(), advice::contradiction(test.clone()));
            }
        }
    }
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
pub struct Verification {
    pub tier0: CheckResult,
    pub tier1: Vec<FnVerification>,
}

impl Verification {
    pub(crate) fn incremental(
        db: &mut crate::incremental::IncrementalDb,
        m: &Module,
    ) -> (Self, usize, usize, usize) {
        let inc = db.check_in_place(m);
        let verification = Self {
            tier0: inc.tier0,
            tier1: inc.verifications,
        };
        (
            verification,
            inc.cache_hits,
            inc.z3_invocations,
            inc.early_cutoffs,
        )
    }

    pub fn check(m: &Module) -> Self {
        let (tier0, linked) = crate::check::check_and_link(m);
        let tier1 = if !tier0.has_errors() {
            verify_linked(linked)
        } else {
            Vec::new()
        };
        Self { tier0, tier1 }
    }

    pub fn allows_codegen(&self) -> bool {
        allows_codegen(&self.tier0, &self.tier1)
    }

    pub fn into_report(self, m: &Module) -> FullCheckReport {
        FullCheckReport {
            module_name: m.name.clone(),
            csg: SemanticGraph::build(m),
            tier0: self.tier0,
            advice: advice::collect(m, &self.tier1),
            tier1: self.tier1,
            rechecks: Vec::new(),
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
    let (verification, hits, calls, cutoffs) = Verification::incremental(db, m);
    (verification.into_report(m), hits, calls, cutoffs)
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
            advice: advice::collect(m, &tier1),
            tier0,
            tier1,
            rechecks: Vec::new(),
            origins: Origins::default(),
        },
        stats,
    )
}

/// The hash of the symbol with the code of `name`. `Type.method` stands in the impls of its type.
fn proven_hash<'a>(csg: &'a SemanticGraph, name: &str) -> Option<&'a str> {
    let owner = name.split_once('.').map(|(ty, _)| format!("impl::{ty}"));
    let node = csg.nodes.get(owner.as_deref().unwrap_or(name))?;
    Some(&node.hash)
}

/// Counts only reported Tier 1 results, including functions without obligations.
pub fn proof_coverage(rows: &[FnVerification]) -> serde_json::Value {
    let (mut proven, mut unchecked, mut failed, mut fallback) = (0usize, 0usize, 0usize, 0usize);
    let (mut checked, mut discharged) = (0usize, 0usize);
    for row in rows {
        match row.status {
            VerifyStatus::Proven => proven += 1,
            VerifyStatus::Unchecked => unchecked += 1,
            VerifyStatus::ProofFailed => failed += 1,
            VerifyStatus::FallbackSim => fallback += 1,
        }
        checked += row.obligations_checked;
        discharged += row.obligations_proven;
    }
    serde_json::json!({
        "functions": rows.len(), "proven": proven, "unchecked": unchecked,
        "proof_failed": failed, "fallback_sim": fallback,
        "obligations_checked": checked, "obligations_proven": discharged,
    })
}

pub fn frontend_error(e: &LoadError, file: Option<&str>) -> serde_json::Value {
    let mut report = serde_json::json!({
        "status": "FRONTEND_ERROR",
        "ok": false,
        "tier0_diagnostics": [{
            "severity": "ERROR", "code": e.code, "message": e.message,
            "file": file, "line": e.span.line, "col": e.span.col,
            "suggestions": [], "auto_patches": []
        }],
        "typed_holes": [],
        "tier1_verifications": []
    });
    if let Some(fix) = &e.quick_fix {
        report["tier0_diagnostics"][0]["quick_fix"] = fix.json();
    }
    report
}

pub fn render_check_json(report: &FullCheckReport) -> String {
    let diags = report.tier0.diagnostics.iter();
    let diags: Vec<String> = diags.map(|d| diag_to_json(d, &report.origins)).collect();
    let holes: Vec<String> = report.tier0.holes.iter().map(hole_to_json).collect();
    let verifs: Vec<String> = report
        .tier1
        .iter()
        .map(|v| {
            let hash = proven_hash(&report.csg, &v.fn_name).unwrap_or("#00000000");
            verif_to_json(
                &report.module_name,
                v,
                hash,
                report.source_advice(&v.fn_name).as_deref(),
            )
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
        "{{\n  \"module\": {},\n  \"status\": {},\n  \"symbols\": {},\n  \"tier0_diagnostics\": {},\n  \"typed_holes\": {},\n  \"proof_coverage\": {},\n  \"tier1_verifications\": {},\n  \"proof_rechecks\": {}\n}}",
        json::esc(&report.module_name),
        json::esc(status),
        json::raw_array(&symbols),
        json::raw_array(&diags),
        json::raw_array(&holes),
        proof_coverage(&report.tier1),
        json::raw_array(&verifs),
        recheck::render_json(&report.rechecks)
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
        report.csg.symbol_count()
    ));

    if !report.tier0.diagnostics.is_empty() {
        out.push_str("\n[Tier 0 Static Safety Errors]\n");
        for d in &report.tier0.diagnostics {
            out.push_str(&format!(
                "  ✗ [{}] {}: {} — {}\n",
                d.code,
                report.origins.at(&d.symbol, d.line, d.col),
                written_types(&d.symbol),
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
                written_types(&h.fn_name),
                report.origins.at(&h.fn_name, h.line, h.col),
                h.expected_type,
                h.available_effects.join(", ")
            ));
        }
    }

    if !report.tier1.is_empty() {
        out.push_str("\n[Tier 1 Z3 Formal Verification]\n");
        for v in &report.tier1 {
            let hash = proven_hash(&report.csg, &v.fn_name).unwrap_or("");
            out.push_str(&format!(
                "  {}  {}{} ({}/{} obligations proven)\n",
                v.status.badge(),
                written_types(&v.fn_name),
                hash,
                v.obligations_proven,
                v.obligations_checked
            ));
            if let Some(a) = report.source_advice(&v.fn_name) {
                a.human(&mut out);
            }
            if let Some(ref note) = v.note {
                out.push_str(&format!("      note: {}\n", note));
            }
            if let Some(runs) = report.rechecks.iter().find(|r| r.fn_name == v.fn_name) {
                out.push_str(&format!("      recheck: {}\n", runs.human()));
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
    let Verification { tier0, tier1 } = Verification::check(&m);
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
                let hash = csg.nodes.get(&f.name).map(|n| n.short_hash()).unwrap_or("");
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
    let fix = d
        .quick_fix
        .as_ref()
        .map(|f| format!(r#""quick_fix": {}, "#, f.json()))
        .unwrap_or_default();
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
        "{{\"code\": {}, \"severity\": {}, \"symbol\": {}, {file}{fix}\"line\": {}, \"col\": {}, \"message\": {}, \"suggestions\": {}, \"auto_patches\": {}}}",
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

fn verif_to_json(
    module: &str,
    v: &FnVerification,
    hash: &str,
    advice: Option<&advice::Advice>,
) -> String {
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
        "{{\"symbol\": {}, \"status\": {}, \"tier\": \"SMT_T1\", \"obligations_proven\": {}, \"obligations_checked\": {}, \"counterexample\": {}, \"note\": {}{}}}",
        json::esc(&sym),
        json::esc(v.status.as_str()),
        v.obligations_proven,
        v.obligations_checked,
        ce_json,
        v.note
            .as_deref()
            .map(json::esc)
            .unwrap_or_else(|| "null".into()),
        advice.map(advice::Advice::fields).unwrap_or_default()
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

/// Persistent state for a native MCP JSON-RPC 2.0 session (keeps warm IncrementalJitEngine
/// and IncrementalDb Z3 early-cutoff proof cache across repeated AI agent tool calls).
#[derive(Default)]
pub struct McpState {
    pub sessions: crate::ai::semantic::protocol::Sessions,
    pub jit: crate::backend::inc_jit::IncrementalJitEngine,
    pub proof_db: crate::incremental::IncrementalDb,
    pub eval_cache: crate::verify::test_cache::EvalCache,
}

/// Accepts a program without errors in Tier 0. The interpreter relies on it.
pub fn accept(module: &Module) -> Result<(), String> {
    let report = check_module(module);
    let errors = report.diagnostics.iter().filter(|d| d.severity == "ERROR");
    let errors: Vec<String> = errors
        .map(|d| {
            format!(
                "[{}] {}:{}: {}: {}",
                d.code, d.line, d.col, d.symbol, d.message
            )
        })
        .collect();
    match report.has_errors() {
        true => Err(format!("Tier 0 check failed:\n{}", errors.join("\n"))),
        false => Ok(()),
    }
}

/// The program of a request that gives only its text.
fn linked(source: &str) -> Result<Module, LoadError> {
    Sources::link_text(source).map(|ws| ws.merged)
}

/// Native MCP JSON-RPC 2.0 stdio server for AI Coding Agents!
///
/// A tool can run a program of the user, so every tool runs in the worker.
pub fn run_mcp_stdio_server(allow_tests: bool, full: bool) -> io::Result<()> {
    if allow_tests && !cfg!(unix) {
        return Err(io::Error::other("--allow-tests requires Unix"));
    }
    let mut args = vec!["mcp".into()];
    if allow_tests {
        args.push("--allow-tests".into());
    }
    let tools = catalog(allow_tests, full);
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();
    let mut worker = Worker::new(args);

    while let Some(line) = rpc::read_line(&mut stdin, rpc::LIMIT)? {
        let reply = rpc::answer(&line, |call| {
            answer_mcp(call, &tools, |params| call_in_worker(&mut worker, params))
        });
        if let Some(reply) = reply {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

fn session_op(params: &json::Value) -> Option<&str> {
    let name = params.get("name")?.as_str()?;
    if name == "axiom_session" {
        params.get("arguments")?.get("op")?.as_str()
    } else {
        name.strip_prefix("axiom_session_")
    }
}

fn call_in_worker(worker: &mut Worker, params: &json::Value) -> String {
    let writes = params.get("arguments").and_then(|args| args.get("write"));
    // Never stop a tool in the middle of the files that it writes.
    let limit = if session_op(params) == Some("flush") {
        None
    } else if matches!(session_op(params), Some("test" | "edit_and_verify")) {
        // Allow the nested test worker to time out and return its report before killing the draft.
        Some(worker::REQUEST * 2)
    } else {
        (writes != Some(&json::Value::Bool(true))).then_some(worker::REQUEST)
    };
    let outcome = worker.ask(&params.to_string(), limit);
    let mut reply = outcome.result.unwrap_or_else(|e| tool_result(Err(e)));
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

fn tool_result(result: Result<String, String>) -> String {
    let failed = result.is_err();
    let text =
        result.unwrap_or_else(|e| format!("{{\"ok\": false, \"error\": {}}}", json::esc(&e)));
    tool_text(&text, failed)
}

fn tool_text(text: &str, failed: bool) -> String {
    format!(
        "{{\"content\":[{{\"type\":\"text\",\"text\":{}}}],\"isError\":{failed}}}",
        json::esc(text)
    )
}

fn call_tool(state: &mut McpState, docs: &mut docs::Cache, params: &json::Value) -> String {
    let name = params.get("name").and_then(json::Value::as_str);
    let args = params.get("arguments").unwrap_or(&json::Value::Null);
    if let Some(action) = name.and_then(|n| n.strip_prefix(docs::PREFIX)) {
        return tool_result(docs.query(action, args));
    }
    if name == Some("axiom_check") {
        return match tools::check(state, args) {
            Ok(report) => tool_result(profile::filter(args, report)),
            Err(e) => {
                let file = if args.get("workspace_root").is_some() {
                    e.file
                        .as_deref()
                        .and_then(|p| p.to_str())
                        .or_else(|| args.get("file_path").and_then(json::Value::as_str))
                } else {
                    Some(crate::frontend::workspace::SOURCE)
                };
                let mut report = frontend_error(&e, file);
                report["error"] = e.message.into();
                tool_text(&report.to_string(), true)
            }
        };
    }
    match session_op(params) {
        Some(op) => sessions::call(&mut state.sessions, op, args),
        None => {
            let name = name.unwrap_or_default();
            let report = tools::run(state, name, args);
            if matches!(name, "axiom_test" | "axiom_impact") {
                tool_result(report.and_then(|report| profile::filter(args, report)))
            } else {
                tool_result(report)
            }
        }
    }
}

/// The process that `run_mcp_stdio_server` starts for the tools.
pub fn run_mcp_worker(allow_tests: bool) -> io::Result<()> {
    let mut hub = crate::ai::semantic::protocol::SessionHub::default();
    hub.allow_tests = allow_tests;
    let mut state = McpState {
        sessions: hub.connect(),
        ..Default::default()
    };
    let mut docs = docs::Cache::default();
    worker::serve(|params| {
        let params = json::parse(params).unwrap_or(json::Value::Null);
        call_tool(&mut state, &mut docs, &params)
    })
}

/// Process one JSON-RPC 2.0 MCP line against `state` and return an optional JSON response line.
pub fn handle_mcp_message(state: &mut McpState, line: &str) -> Option<String> {
    rpc::answer(line.as_bytes(), |call| {
        answer_mcp(call, &TOOLS, |params| {
            call_tool(state, &mut docs::Cache::default(), params)
        })
    })
}

fn answer_mcp(
    call: &rpc::Call,
    catalog: &Catalog,
    run: impl FnOnce(&json::Value) -> String,
) -> rpc::Answer {
    match call.method {
        "initialize" => Ok(serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "axiomd", "version": env!("CARGO_PKG_VERSION") }
        })
        .to_string()),
        "ping" => Ok("{}".into()),
        "tools/list" => Ok(catalog.list.clone()),
        // Nobody would read the result.
        "tools/call" if call.id.is_some() => {
            let name = call.params.get("name").and_then(json::Value::as_str);
            let tools = catalog.parsed.get("tools").and_then(json::Value::as_array);
            let mut tools = tools.into_iter().flatten();
            let tool = tools.find(|t| t.get("name").and_then(json::Value::as_str) == name);
            let schema = tool.and_then(|tool| tool.get("inputSchema"));
            let name = name.unwrap_or_default();
            let schema =
                schema.ok_or_else(|| (rpc::INVALID_PARAMS, format!("unknown tool '{name}'")))?;
            let none = json::Value::Object(BTreeMap::new());
            let args = call.params.get("arguments").unwrap_or(&none);
            // Documentation defaults to the embedded library without a source location.
            if name == "axiom_session" {
                rpc::check_fields(schema, args).and_then(|()| {
                    let op = session_op(call.params).ok_or("missing op")?;
                    let schema = catalog.sessions.get(op).ok_or("unknown session op")?;
                    rpc::check_arguments(schema, args)
                })
            } else if name.starts_with(docs::PREFIX) {
                rpc::check_fields(schema, args)
            } else {
                rpc::check_arguments(schema, args)
            }
            .map_err(|e| (rpc::INVALID_PARAMS, format!("{name}: {e}")))?;
            Ok(run(call.params))
        }
        method => Err((rpc::METHOD_NOT_FOUND, format!("unknown method '{method}'"))),
    }
}

/// The tools with the schemas of their arguments, as the client gets them and parsed.
static TOOLS: LazyLock<Catalog> = LazyLock::new(|| catalog(false, true));

struct Catalog {
    list: String,
    parsed: json::Value,
    sessions: BTreeMap<String, json::Value>,
}

fn catalog(allow_tests: bool, full: bool) -> Catalog {
    let mut list: serde_json::Value = serde_json::from_str(&tool_list()).expect("valid MCP tools");
    let tools = list["tools"].as_array_mut().unwrap();
    inputs::advertise(tools);
    let session_tools = sessions::tools(allow_tests);
    let (session, sessions) = profile::session(&session_tools);
    tools.extend(docs::tools());
    if full {
        tools.extend(session_tools);
    } else {
        tools.retain(|tool| profile::CORE.contains(&tool["name"].as_str().unwrap()));
    }
    tools.push(session);
    for tool in tools {
        profile::options(tool);
    }
    let list = list.to_string();
    let parsed = json::parse(&list).expect("the list of tools is JSON");
    Catalog {
        list,
        parsed,
        sessions,
    }
}

#[rustfmt::skip]
fn tool_list() -> String {
    format!(concat!(
                r#"{{"tools":["#,
                r#"{{"name":"axiom_prove","description":"Prove a postcondition or use noninterference=true (--noninterference) to check public return independence with Secret inputs and no requires. Pure loop-free scalar functions without calls only. No timing guarantee. --alethe NEW_DIR is CLI-only (cvc5 and Carcara).","inputSchema":{{"type":"object","properties":{{"source":{{"type":"string"}},"fn":{{"type":"string"}},"noninterference":{{"type":"boolean"}}}},"required":["source","fn"],"additionalProperties":false}}}},"#,
                r#"{{"name":"axiom_captures","description":"Conservative effects, callback and parameter escape summaries for complete source. Inspect limitations. Empty captures do not prove purity.","inputSchema":{{"type":"object","properties":{{"source":{{"type":"string"}}}},"required":["source"],"additionalProperties":false}}}},"#,
                "{{\"name\":\"axiom_check\",\"description\":\"Run Tier 0 static safety + Tier 1 Z3 proofs and return counterexamples and typed holes. Set check_strength=true for bounded --strength checks.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"check_strength\":{strength},\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_fix\",\"description\":\"Auto-normalize AI cross-language syntax slips, repair effects/failures, run Z3 CEGIS branched hole synthesis & loop invariants to ✓ Proven\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_holes\",\"description\":\"List typed holes and constraints. Supply live=true (holes --live) for tests or fn and inputs for bounded executions until the first hole in each run. No external or method calls.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"live\":{{\"type\":\"boolean\"}},\"fn\":{{\"type\":\"string\"}},\"inputs\":{{\"type\":\"array\",\"minItems\":1,\"maxItems\":16,\"items\":{{\"type\":\"object\"}}}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_synth\",\"description\":\"Spec-driven whole-module synthesis: takes requires/ensures/test + ?synth holes and synthesizes a Z3-proven, test-passing implementation\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_diff_verify\",\"description\":\"Z3 mathematical equivalence & Axiom-Lock diff prover: proves ∀x old(x)==new(x) across refactors/optimizations or returns exact diverging counterexample\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"old_source\":{{\"type\":\"string\"}},\"new_source\":{{\"type\":\"string\"}}}},\"required\":[\"old_source\",\"new_source\"]}}}},{{\"name\":\"axiom_migrate\",\"description\":\"Migrate Python/Go/Rust source code directly into Z3-verified, optimized Axiom with performance report\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"from\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_debug_trace\",\"description\":\"Time-travel counterexample debugger: replays Z3 ProofFailed counterexamples and failing tests step-by-step and returns line-by-line branch/variable JSON traces\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_jit_run\",\"description\":\"Zero-disk in-process native JIT compile+execute (Apple Silicon MAP_JIT + Linux x86_64 mmap) with optional warm incremental function cache (`incremental: true`)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"incremental\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_perf_explain\",\"description\":\"AI Performance Oracle: explain which optimizations fired (Z3 O(1) loops, k-order O(log n) matrix fast-pow, auto-@memo, Metal 3 GPU fusion) and give actionable hints\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_tournament\",\"description\":\"Speculative Parallel Patch Tournament: evaluate K candidate bodies in parallel with Axiom Lock + Z3 + sub-ms ARM64 codegen and return the mathematically proven fastest winner\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"fn_name\":{{\"type\":\"string\"}},\"candidates\":{{\"type\":\"array\",\"items\":{{\"type\":\"string\"}}}}}},\"required\":[\"source\",\"fn_name\",\"candidates\"]}}}},{{\"name\":\"axiom_context_pack\",\"description\":\"Zero-redundancy AI workspace pack (supports single-file `source` or multi-file `root` + optional `focus` symbol blast-radius slicing; saves 85-99% tokens)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"focus\":{{\"type\":\"string\"}},\"bodies\":{{\"type\":\"string\",\"enum\":[\"focus_only\"]}},\"hops\":{{\"type\":\"integer\"}}}}}}}},{{\"name\":\"axiom_build_fast\",\"description\":\"Sub-millisecond direct ARM64 Mach-O compilation (ZERO LLVM/clang/ld/codesign) returning instruction count, compile_us & optimization stats\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_test\",\"description\":\"Run Tier 0 + Z3 proofs + all embedded `test` blocks deterministically\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_slice\",\"description\":\"Return minimal token-budgeted context slice for a target Axiom symbol\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"bodies\":{{\"type\":\"string\",\"enum\":[\"focus_only\"]}},\"budget\":{{\"type\":\"integer\"}}}},\"required\":[\"source\",\"symbol\"]}}}},{{\"name\":\"axiom_patch\",\"description\":\"Apply an atomic transactional AST patch (fill_hole, replace_body, add_fn, add_test) with Axiom Lock and automatic Z3 verification rollback\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"fn_name\":{{\"type\":\"string\"}},\"op\":{{\"type\":\"string\",\"enum\":[\"fill_hole\",\"replace_body\",\"add_fn\",\"add_test\"]}},\"hole_id\":{{\"type\":\"string\"}},\"code\":{{\"type\":\"string\"}}}},\"required\":[\"source\",\"op\",\"code\"]}}}},{{\"name\":\"axiom_sim\",\"description\":\"Run Tier 2 deterministic virtual world simulation with seed replay, input shrinking, and optional native JIT acceleration (`jit: true`) under Virtual OS/Fs HAL\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"seed\":{{\"type\":\"string\"}},\"seeds\":{{\"type\":\"integer\",\"minimum\":1}},\"jit\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_cluster_sim\",\"description\":\"Run multi-node deterministic distributed chaos simulation (drops, duplicates, reorders) with automatic trace shrinking\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"nodes\":{{\"type\":\"integer\",\"minimum\":1}},\"seed\":{{\"type\":\"string\"}},\"drop_pct\":{{\"type\":\"integer\",\"maximum\":100}},\"dup_pct\":{{\"type\":\"integer\",\"maximum\":100}},\"seeds\":{{\"type\":\"integer\",\"minimum\":1}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_audit\",\"description\":\"Generate 5% Human Audit Manifest (specs, policies, effects, proof badges)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_fuzz\",\"description\":\"In-process --jit million-exec/s concolic fuzzer with delta shrinking and regression test generation\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"fn_name\":{{\"type\":\"string\"}},\"iters\":{{\"type\":\"integer\",\"minimum\":1}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_bindgen\",\"description\":\"Zero-Trust C header (.h) bindgen into Tainted/uses{{Ffi}} Axiom extern fn declarations\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"header\":{{\"type\":\"string\"}},\"module_name\":{{\"type\":\"string\"}}}},\"required\":[\"header\"]}}}},{{\"name\":\"axiom_verify_loop\",\"description\":\"Single-call Autonomous AI Verification Loop: Auto-Fix + Spec Synth + Tier 0 + Multi-Core Z3 + Tests + --jit Concolic Fuzzer + Perf Oracle + Proof Certificate metadata\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"iters\":{{\"type\":\"integer\",\"minimum\":1}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_verify_bin\",\"description\":\"Check binary and certificate integrity only. Use the CLI with --trusted-key to authenticate a signer.\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"binary_path\":{{\"type\":\"string\"}}}},\"required\":[\"binary_path\"]}}}},{{\"name\":\"axiom_ship\",\"description\":\"One-command autonomous shipping: Auto-Fix + Spec Synth + Z3 Safety/Termination + --jit Concolic Fuzz-Heal + Native Build + SHA-256 AXCERT01 Certified Binary\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"out_path\":{{\"type\":\"string\"}},\"iters\":{{\"type\":\"integer\",\"minimum\":1}},\"fast\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_impact\",\"description\":\"Whole-repository semantic blast-radius analyzer: computes direct & transitive callers, affected files, affected Z3 theorems, affected tests, capabilities & token savings\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"root\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}}}},\"required\":[\"symbol\"]}}}},{{\"name\":\"axiom_repo_map\",\"description\":\"Spec-First Whole-Repo Semantic Index: strips 100% of function bodies to emit types, contracts, effects & CSG hashes (85-99% token savings)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"root\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"axiom_superopt\",\"description\":\"Z3-Verified Auto-Superoptimizer & Live JIT Microbenchmark Tournament: proves ∀x equivalence and races SSA-Direct 4x Unrolled JIT & Z3 O(1) rewrites on bare metal\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_apply_patches\",\"description\":\"Apply all compiler-emitted Tier 0 AutoPatches (ownership take, mutability, effects, impl stubs) in 1 deterministic round\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_diff_fuzz\",\"description\":\"Zero-Miscompilation Differential Compiler Fuzzer: generates random stress programs across 9 families (spilling, 4x unroll, IEEE-754 f64, signed i64, nested calls, structs/mut, payload enums, Vec/take/Drop, generics), or with suite `ownership` programs with moves, second names and closure captures, and cross-verifies Interpreter vs SSA vs ARM64/x86_64 Native JIT\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"suite\":{{\"type\":\"string\",\"enum\":[\"stress\",\"ownership\"]}},\"seeds\":{{\"type\":\"integer\",\"minimum\":1}},\"seed\":{{\"type\":\"integer\"}}}}}}}},{{\"name\":\"axiom_audit_diff\",\"description\":\"Axiom Lock PR/Agent hard gate: verifies 0 axiom violations, 0 Z3 proof regressions, and optional memory/perf regressions (`check_mem`, `check_perf`) across revisions\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"check_strength\":{strength},\"old_source\":{{\"type\":\"string\"}},\"new_source\":{{\"type\":\"string\"}},\"check_mem\":{{\"type\":\"boolean\"}},\"check_perf\":{{\"type\":\"boolean\"}}}},\"required\":[\"old_source\",\"new_source\"]}}}},{{\"name\":\"axiom_fmt\",\"description\":\"Format an Axiom source file into canonical style\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_symbols\",\"description\":\"List semantic symbols (functions, structs, tables, typestates, effects, impl methods) in a source file or multi-file workspace with optional query filter\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"query\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"axiom_definition\",\"description\":\"Go to definition for an Axiom symbol by name (`Type.method` or `ident`) or 1-indexed (`line`, `col`) across single-file or multi-file workspace\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"line\":{{\"type\":\"integer\",\"minimum\":1}},\"col\":{{\"type\":\"integer\",\"minimum\":1}}}}}}}},{{\"name\":\"axiom_references\",\"description\":\"Find all semantic references to an Axiom symbol (scope-aware for locals, workspace-wide for top-level symbols) by name or 1-indexed (`line`, `col`)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"line\":{{\"type\":\"integer\",\"minimum\":1}},\"col\":{{\"type\":\"integer\",\"minimum\":1}},\"include_declaration\":{{\"type\":\"boolean\"}}}}}}}},{{\"name\":\"axiom_call_hierarchy\",\"description\":\"Return full incoming callers and outgoing callees with call-site ranges for an Axiom function in one roundtrip (single file or multi-file workspace)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"file\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"symbol\":{{\"type\":\"string\"}},\"line\":{{\"type\":\"integer\",\"minimum\":1}},\"col\":{{\"type\":\"integer\",\"minimum\":1}}}}}}}},{{\"name\":\"axiom_autofix_and_bench\",\"description\":\"Single-round AI optimization loop: AutoFix 3.0 (syntax, effects, types, Z3 guards, invariants, decreases, cross-fn contracts) + Z3 verification + native in-process JIT benchmark\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_infer_specs\",\"description\":\"AI-Native 6.0 Automatic Specification Inference: synthesizes and Z3-proves missing requires, ensures, decreases, and loop invariants bottom-up across a single file (`source`) or multi-file workspace (`root`, optional `write`: true)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"check_strength\":{strength},\"source\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"write\":{{\"type\":\"boolean\"}}}}}}}},{{\"name\":\"axiom_heal_workspace\",\"description\":\"AI-Native 6.0 Autonomous Workspace Heal: chains AutoFix + bottom-up cross-file Z3 infer-specs + static memory non-regression gate across a workspace (`root`) or `source` with optional atomic disk writeback (`write`: true)\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"root\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}},\"write\":{{\"type\":\"boolean\"}},\"check_mem\":{{\"type\":\"boolean\"}}}}}}}},{{\"name\":\"axiom_profile_mem\",\"description\":\"AI-Native 4.5 Memory Profiler: reports Auto-SoA DCE columns, Auto-Arena promotions, deterministic MVS drops, Metal linking status, allocation hints, and live OS RSS / peak footprint / heap leak delta\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"live\":{{\"type\":\"boolean\"}}}},\"required\":[\"source\"]}}}},{{\"name\":\"axiom_export_migration\",\"description\":\"Export a Unison-inspired hash-pinned semantic migration patch (axiom.migration.v1) by comparing old_source and new_source using alpha-equivalent AST hashes\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"old_source\":{{\"type\":\"string\"}},\"new_source\":{{\"type\":\"string\"}}}},\"required\":[\"old_source\",\"new_source\"]}}}},{{\"name\":\"axiom_apply_migration\",\"description\":\"Atomically replay a hash-pinned semantic migration patch (axiom.migration.v1) across a single file (`source`) or multi-file workspace (`root`), gated by Tier 0, Tier 1 Z3 proofs, Axiom Lock, and Z3 diff-verify\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"patch\":{{\"type\":\"string\"}},\"verify_equiv\":{{\"type\":\"boolean\"}},\"write\":{{\"type\":\"boolean\"}}}},\"required\":[\"patch\"]}}}},{{\"name\":\"axiom_eval\",\"description\":\"Evaluate a pure Axiom expression (or all `//>` watch comments when `watch: true`) against `source` or `root` with Unison-style alpha-equivalent content-addressed caching\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"source\":{{\"type\":\"string\"}},\"root\":{{\"type\":\"string\"}},\"expr\":{{\"type\":\"string\"}},\"watch\":{{\"type\":\"boolean\"}}}}}}}}]}}",
    ), strength = r#"{"type":"boolean","description":"Like --strength, run bounded scalar postcondition vacuity and mutation checks"}"#)
}

#[test]
fn audit_uses_checked_option_types_and_skips_proofs_on_static_errors() {
    for (body, clean, badge) in [
        ("Some(1)", true, "PROVEN"),
        ("None", true, "PROVEN"),
        ("Some(2)", true, "PROOF_FAILED"),
        ("Some(true)", false, "UNCHECKED"),
    ] {
        let src = format!(
            "module app\nfn f() -> Option<u64> {{ {body} }}\nfn g() -> u64 ensures |r| {{ r <= 1 }} {{ match f() {{ Some(v) => v, None => 0 }} }}"
        );
        let manifest: serde_json::Value =
            serde_json::from_str(&render_audit_manifest(&src, true).unwrap()).unwrap();
        assert_eq!(manifest["tier0_clean"], clean, "{body}");
        let caller = &manifest["audit_manifest"][1];
        assert_eq!(caller["fn"], "g");
        assert_eq!(caller["verification"], badge, "{body}");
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
            "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_check\",\"arguments\":{{\"source\":{},\"compact\":false}}}}}}",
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
            (
                r#","suite":"nope""#,
                r#""error":{"code":-32602,"message":"axiom_diff_fuzz: 'suite' is not one of \"stress\", \"ownership\""}"#,
            ),
            (
                r#","suite":7"#,
                r#""error":{"code":-32602,"message":"axiom_diff_fuzz: 'suite' is not of type string"}"#,
            ),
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
