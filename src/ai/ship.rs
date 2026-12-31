//! Axiom v1.9 One-Command Certified Shipping (`axiom ship` / MCP `axiom_ship`)
//! and Whole-Repo Semantic Impact Analyzer (`axiom impact` / MCP `axiom_impact`).
//!
//! 1. `axiom ship <spec.ax> -o <bin>`:
//!    Spec -> Auto-Fix -> Hole/Spec Synthesis -> Tier 0 + Z3 Safety & Termination ->
//!    Tests -> In-Process `--jit` Concolic Fuzzing + Automatic Fuzz-Heal Patching ->
//!    Native Compilation (`--fast` or LLVM) -> SHA-256 `AXCERT01` Proof Certificate ->
//!    Offline Self-Verification (`verify_proof_binary`).
//!
//! 2. `axiom impact <file.ax|dir> <symbol>`:
//!    Whole-repository transitive reverse-dependency & blast-radius analyzer over all `.ax`
//!    files: computes direct callers, transitive callers, affected files, affected Z3
//!    contracts (`requires`/`ensures`/`decreases`), affected tests, affected effect
//!    capabilities, and exact AI token savings vs scanning the whole repo.

use crate::acp;
use crate::ai::evidence::{error_count, fuzz_executed, run_tests};
use crate::ai::program::Program;
use crate::ast::*;
use crate::autofix::auto_fix;
use crate::cert::{embed_proof_certificate, verify_proof_binary};
use crate::codegen_llvm::compile_to_native;
use crate::csg::SemanticGraph;
use crate::fmt;
use crate::fuzzer::{fuzz_module, FuzzStatus};
use crate::json;
use crate::parser::parse_module;
use crate::rewrite::files_that_can_call;
use crate::smt::VerifyStatus;
use crate::synth::synth;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::Instant;

// ============================================================================
// 1. One-Command Certified Shipping (`axiom ship`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct ShipReport {
    pub shipped: bool,
    pub module_name: String,
    pub binary_path: String,
    pub target: String,
    pub final_source: String,
    pub auto_fixes_applied: usize,
    pub z3_proven_fns: Vec<String>,
    pub obligations_proven: usize,
    pub obligations_checked: usize,
    pub tests_passed: usize,
    pub tests_total: usize,
    pub fuzz_iters: u64,
    pub cert_valid: bool,
    pub binary_sha256: String,
    pub cert_sha256: String,
    pub elapsed_us: u128,
    pub stages: Vec<String>,
    pub error: Option<String>,
}

fn compile_native_target(
    m: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
    fast: bool,
) -> Result<String, String> {
    if fast {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            if crate::codegen_arm64::compile_to_arm64_fast(m, out_bin).is_ok() {
                return Ok("arm64-fast".into());
            }
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            if crate::codegen_x86_64::compile_to_x86_64_fast(m, out_bin).is_ok() {
                return Ok("x86_64-fast".into());
            }
        }
    }
    compile_to_native(m, proven_fns, out_bin, false)?;
    Ok("native-llvm".into())
}

/// Execute the full autonomous `axiom ship` pipeline from source/spec to a tamper-evident
/// SHA-256 Proof-Carrying Native Binary (`AXCERT01`).
pub fn ship_project(
    src: &str,
    out_bin: &Path,
    fuzz_iters: u64,
    fast: bool,
) -> Result<ShipReport, String> {
    ship(&Program::alone(), src, out_bin, fuzz_iters, fast)
}

/// `ship_project` for the text `src` of the file of `program`.
pub fn ship(
    program: &Program,
    src: &str,
    out_bin: &Path,
    fuzz_iters: u64,
    fast: bool,
) -> Result<ShipReport, String> {
    let t0 = Instant::now();
    let mut stages = Vec::new();
    let mut cur_src = src.to_string();
    let mut auto_fixes_applied = 0usize;

    // Stage 1: Auto-fix syntax / effects / guards / typed holes / invariants
    let fix = auto_fix(program, &cur_src)?;
    if !fix.applied_fixes.is_empty() && fix.fixed_source != cur_src {
        auto_fixes_applied += fix.applied_fixes.len();
        cur_src = fix.fixed_source;
        stages.push(format!("auto-fix: {} repair(s)", fix.applied_fixes.len()));
    }

    // Stage 2: Spec-driven synthesis if any typed holes remain
    if !fix.final_check.tier0.holes.is_empty() {
        if let Ok(syn) = synth(program, &cur_src) {
            if syn.fully_proven || !syn.synthesized_fns.is_empty() {
                auto_fixes_applied += syn.synthesized_fns.len();
                cur_src = syn.synthesized_source;
                stages.push(format!(
                    "spec-synth: {} fn(s) synthesized",
                    syn.synthesized_fns.len()
                ));
            }
        }
    }

    let loaded = program.load(&cur_src)?;
    let cur_mod = loaded.whole();
    let mut report = loaded.analyze();

    let fuzz_executions = Cell::new(0);
    let failed_early = |err: String,
                        cur_mod: &Module,
                        cur_src: String,
                        report: &acp::FullCheckReport,
                        stages: Vec<String>,
                        tests_passed: usize,
                        tests_total: usize|
     -> ShipReport {
        let z3_fns: Vec<String> = report
            .tier1
            .iter()
            .filter(|v| v.status == VerifyStatus::Proven)
            .map(|v| v.fn_name.clone())
            .collect();
        ShipReport {
            shipped: false,
            module_name: cur_mod.name.clone(),
            binary_path: out_bin.display().to_string(),
            target: String::new(),
            final_source: cur_src,
            auto_fixes_applied,
            z3_proven_fns: z3_fns,
            obligations_proven: report.tier1.iter().map(|v| v.obligations_proven).sum(),
            obligations_checked: report.tier1.iter().map(|v| v.obligations_checked).sum(),
            tests_passed,
            tests_total,
            fuzz_iters: fuzz_executions.get(),
            cert_valid: false,
            binary_sha256: String::new(),
            cert_sha256: String::new(),
            elapsed_us: t0.elapsed().as_micros(),
            stages,
            error: Some(err),
        }
    };

    if report.tier0.has_errors() {
        stages.push("tier0: FAILED".into());
        return Ok(failed_early(
            format!(
                "Tier 0 static safety failed ({} error(s))",
                error_count(&report)
            ),
            cur_mod,
            cur_src,
            &report,
            stages,
            0,
            0,
        ));
    }
    if let Some(hole) = report.tier0.holes.first() {
        let error = format!(
            "the hole `?{}` in `{}` is not filled",
            hole.id, hole.fn_name
        );
        stages.push("holes: FAILED".into());
        return Ok(failed_early(error, cur_mod, cur_src, &report, stages, 0, 0));
    }
    if report.tier1.iter().any(|v| v.status.blocks_codegen()) {
        stages.push("z3: initial proof failed".into());
    } else {
        stages.push(format!(
            "verify: Tier 0 clean + Z3 {} obligation(s) proven",
            report
                .tier1
                .iter()
                .map(|v| v.obligations_proven)
                .sum::<usize>()
        ));
    }

    // Stage 3: Concolic `--jit` Fuzzer. Only the author knows the right value for a counterexample.
    let frep = fuzz_module(cur_mod, None, fuzz_iters);
    fuzz_executions.set(fuzz_executed(&frep));
    if frep.found_bug() {
        let findings: Vec<String> = frep
            .functions
            .iter()
            .filter_map(|f| f.finding.as_ref())
            .map(|finding| {
                let inputs = finding.shrunk_inputs.iter();
                let inputs: Vec<String> = inputs.map(|(k, v)| format!("{k} == {v}")).collect();
                format!("`{}` fails for {}", finding.fn_name, inputs.join(" && "))
            })
            .collect();
        stages.push(format!("fuzz: FAILED ({})", findings.join("; ")));
        return Ok(failed_early(
            format!("the fuzzer found a bug: {}", findings.join("; ")),
            cur_mod,
            cur_src,
            &report,
            stages,
            0,
            0,
        ));
    }
    stages.push(if frep.functions.is_empty() {
        "fuzz: nothing to check, no function has an `ensures`".into()
    } else {
        let speed = frep.overall_execs_per_sec;
        format!(
            "fuzz: {} iters clean ({speed:.0} exec/s)",
            fuzz_executions.get()
        )
    });
    for f in frep.with_status(FuzzStatus::Inconclusive) {
        let reason = f.reason.as_deref().unwrap_or_default();
        stages.push(format!("fuzz: `{}` INCONCLUSIVE: {reason}", f.fn_name));
    }
    let unchecked = frep.unchecked(&report.tier1);
    if !unchecked.is_empty() {
        return Ok(failed_early(
            format!(
                "neither the prover nor the fuzzer could check: {}",
                unchecked.join(", ")
            ),
            cur_mod,
            cur_src,
            &report,
            stages,
            0,
            0,
        ));
    }

    // Stage 4: Final Tier 0 + Z3 + Embedded Tests check
    report = loaded.analyze();
    if !report.allows_codegen() {
        stages.push("z3: verification incomplete or failed".into());
        return Ok(failed_early(
            "Tier 1 Z3 safety/termination proof failed".into(),
            cur_mod,
            cur_src,
            &report,
            stages,
            0,
            0,
        ));
    }
    let tests = run_tests(cur_mod);
    let (tests_passed, tests_total) = (tests.passed.len(), tests.total);
    stages.push(tests.summary());
    if let Some(failure) = tests.failures.first() {
        return Ok(failed_early(
            failure.clone(),
            cur_mod,
            cur_src,
            &report,
            stages,
            tests_passed,
            tests_total,
        ));
    }
    if !loaded.has_own_test(&tests) && !loaded.has_own_proof(&report) {
        return Ok(failed_early(
            "nothing shows that the program is right: it has no contract with a proof and no test that checks something"
                .into(),
            cur_mod,
            cur_src,
            &report,
            stages,
            tests_passed,
            tests_total,
        ));
    }

    // Stage 5: Native compilation + AXCERT01 Proof Certificate embedding + offline self-check
    let proven_set: BTreeSet<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    let target = compile_native_target(cur_mod, &proven_set, out_bin, fast)?;
    stages.push(format!("build: {} -> {}", target, out_bin.display()));

    let cert = embed_proof_certificate(out_bin, cur_mod, &report, &target)?;
    let verify = verify_proof_binary(out_bin)?;
    if verify.status != "INTEGRITY_ONLY" {
        return Err(format!(
            "proof certificate self-verification failed: {}",
            verify.status
        ));
    }
    stages.push(format!(
        "cert: AXCERT01 INTEGRITY_ONLY (unsigned) ({} µs, sha256={}..)",
        verify.verify_us,
        &cert.cert_sha256[..12.min(cert.cert_sha256.len())]
    ));

    Ok(ShipReport {
        shipped: true,
        module_name: cur_mod.name.clone(),
        binary_path: out_bin.display().to_string(),
        target,
        final_source: cur_src,
        auto_fixes_applied,
        z3_proven_fns: cert.z3_proven_fns,
        obligations_proven: cert.obligations_proven,
        obligations_checked: cert.obligations_checked,
        tests_passed,
        tests_total,
        fuzz_iters: fuzz_executions.get(),
        cert_valid: verify.valid,
        binary_sha256: cert.binary_sha256,
        cert_sha256: cert.cert_sha256,
        elapsed_us: t0.elapsed().as_micros(),
        stages,
        error: None,
    })
}

pub fn render_ship_json(r: &ShipReport) -> String {
    format!(
        "{{\n  \"shipped\": {},\n  \"module\": {},\n  \"binary_path\": {},\n  \"target\": {},\n  \"auto_fixes_applied\": {},\n  \"z3_proven_fns\": {},\n  \"obligations_proven\": {},\n  \"obligations_checked\": {},\n  \"tests_passed\": {},\n  \"tests_total\": {},\n  \"fuzz_iters\": {},\n  \"cert_valid\": {},\n  \"binary_sha256\": {},\n  \"cert_sha256\": {},\n  \"elapsed_us\": {},\n  \"stages\": {},\n  \"error\": {},\n  \"final_source\": {}\n}}",
        r.shipped,
        json::esc(&r.module_name),
        json::esc(&r.binary_path),
        json::esc(&r.target),
        r.auto_fixes_applied,
        json::str_array(&r.z3_proven_fns),
        r.obligations_proven,
        r.obligations_checked,
        r.tests_passed,
        r.tests_total,
        r.fuzz_iters,
        r.cert_valid,
        json::esc(&r.binary_sha256),
        json::esc(&r.cert_sha256),
        r.elapsed_us,
        json::str_array(&r.stages),
        match &r.error {
            Some(e) => json::esc(e),
            None => "null".into(),
        },
        json::esc(&r.final_source),
    )
}

pub fn render_ship_human(r: &ShipReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Axiom Ship: `{}` ({} in {:.2} ms) ===\n",
        r.module_name,
        if r.shipped {
            "✓ SHIPPED"
        } else {
            "✗ BLOCKED"
        },
        r.elapsed_us as f64 / 1000.0
    ));
    for st in &r.stages {
        out.push_str(&format!("  • {}\n", st));
    }
    if r.shipped {
        out.push_str(&format!(
            "  Binary: {} ({})\n  Cert  : AXCERT01 INTEGRITY_ONLY (unsigned) (cert_sha256={})\n",
            r.binary_path, r.target, r.cert_sha256
        ));
    } else if let Some(ref e) = r.error {
        out.push_str(&format!("  Error : {}\n", e));
    }
    out
}

// ============================================================================
// 2. Whole-Repo Semantic Impact Analyzer (`axiom impact`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct ImpactReport {
    pub root: String,
    pub symbol: String,
    pub found: bool,
    pub defining_file: String,
    pub files_scanned: usize,
    pub repo_total_symbols: usize,
    pub direct_callers: Vec<String>,
    pub transitive_callers: Vec<String>,
    pub affected_files: Vec<String>,
    pub affected_contracts: Vec<String>,
    pub affected_tests: Vec<String>,
    pub affected_capabilities: Vec<String>,
    pub repo_tokens_est: usize,
    pub impact_tokens_est: usize,
    pub token_savings_pct: f64,
}

/// Linked inputs have a single entry and a resolved import graph. Keep item
/// identities through the traversal so unrelated declarations never share edges.
pub(crate) fn analyze_linked_impact(
    ws: &crate::frontend::workspace::LoadedWorkspace,
    symbol: &str,
) -> Result<ImpactReport, String> {
    use crate::frontend::namespaces::{item_name, resolved_file_edges};

    // Match the resolver's item order, with the entry module last.
    let files = ws
        .files
        .iter()
        .filter(|(m, _)| *m != &ws.entry_module)
        .chain(ws.files.get_key_value(&ws.entry_module));
    let mut items = Vec::new();
    let mut counts = BTreeMap::new();
    let mut repo_tokens_est = 0;
    for (module, (path, text, parsed)) in files {
        repo_tokens_est += (text.len() / 4).max(1);
        for item in &parsed.items {
            let name = match item {
                Item::Test(t) => format!("test::{}", t.name),
                Item::Impl(i) => format!("impl::{}", i.target_ty),
                _ => item_name(item).unwrap().to_owned(),
            };
            *counts.entry(name.clone()).or_insert(0usize) += 1;
            items.push((module, path, item, name));
        }
    }
    let mut root = None;
    for (i, (module, _, _, name)) in items.iter().enumerate() {
        let qualified = symbol
            .strip_prefix(module.as_str())
            .and_then(|s| s.strip_prefix("::"));
        if symbol != name && qualified != Some(name) {
            continue;
        }
        if root.replace(i).is_some() {
            return Err(format!(
                "ambiguous symbol '{symbol}', qualify it as module::name"
            ));
        }
    }
    let label = |i: usize| {
        let (module, _, _, name) = &items[i];
        if counts[name] > 1 {
            format!("{module}::{name}")
        } else {
            name.clone()
        }
    };
    let mut reverse = vec![Vec::new(); items.len()];
    for (caller, deps) in resolved_file_edges(&ws.entry_module, &ws.files, &ws.aliases)
        .into_iter()
        .enumerate()
    {
        for dep in deps {
            if caller != dep {
                reverse[dep].push(caller);
            }
        }
    }
    let mut direct_callers = Vec::new();
    let mut transitive_callers = BTreeSet::new();
    let mut affected_files = BTreeSet::new();
    let mut affected_contracts = Vec::new();
    let mut affected_tests = Vec::new();
    let mut affected_capabilities = BTreeSet::new();
    let mut impact_tokens_est = 0;
    let mut seen = vec![false; items.len()];
    let mut stack = Vec::new();
    if let Some(i) = root {
        direct_callers.extend(reverse[i].iter().copied().map(label));
        direct_callers.sort();
        direct_callers.dedup();
        stack.push(i);
    }
    while let Some(i) = stack.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        stack.extend(&reverse[i]);
        let (_, path, item, _) = &items[i];
        affected_files.insert(path.display().to_string());
        if Some(i) != root {
            transitive_callers.insert(label(i));
        }
        match item {
            Item::Fn(f) => {
                if !f.requires.is_empty() || !f.ensures.is_empty() || f.decreases.is_some() {
                    affected_contracts.push(label(i));
                }
                affected_capabilities.extend(f.uses.iter().cloned());
                impact_tokens_est += (fmt::format_fn_signature(f).len() / 4).max(12);
            }
            Item::Test(t) => {
                affected_tests.push(t.name.clone());
                impact_tokens_est += 16;
            }
            _ => impact_tokens_est += 16,
        }
    }
    affected_contracts.sort();
    affected_tests.sort();
    let token_savings_pct = if repo_tokens_est == 0 {
        0.0
    } else {
        (1.0 - impact_tokens_est.min(repo_tokens_est) as f64 / repo_tokens_est as f64) * 100.0
    };
    Ok(ImpactReport {
        root: ws.root_dir.display().to_string(),
        symbol: symbol.to_owned(),
        found: root.is_some(),
        defining_file: root
            .map(|i| items[i].1.display().to_string())
            .unwrap_or_default(),
        files_scanned: ws.files.len(),
        repo_total_symbols: items.len(),
        direct_callers,
        transitive_callers: transitive_callers.into_iter().collect(),
        affected_files: affected_files.into_iter().collect(),
        affected_contracts,
        affected_tests,
        affected_capabilities: affected_capabilities.into_iter().collect(),
        repo_tokens_est,
        impact_tokens_est,
        token_savings_pct,
    })
}

pub(crate) fn analyze_modules_impact(
    root_label: &str,
    parsed_files: &[(String, String, Module)],
    symbol: &str,
) -> ImpactReport {
    let mut merged = Module {
        name: "workspace".into(),
        imports: Vec::new(),
        items: Vec::new(),
        public_symbols: BTreeSet::new(),
        private_symbols: BTreeSet::new(),
        pure_modules: parsed_files
            .iter()
            .flat_map(|(_, _, m)| m.pure_modules.iter().cloned())
            .collect(),
        visibility_violations: Vec::new(),
    };
    let mut sym_file: BTreeMap<String, String> = BTreeMap::new();
    let mut sym_has_contract: BTreeSet<String> = BTreeSet::new();
    let mut sym_caps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut sym_tokens: BTreeMap<String, usize> = BTreeMap::new();
    let mut tests: Vec<(String, String, Block)> = Vec::new();
    let mut repo_tokens_est = 0usize;

    for (fpath, src, m) in parsed_files {
        repo_tokens_est += (src.len() / 4).max(1);
        for item in &m.items {
            match item {
                Item::Fn(f) => {
                    sym_file.insert(f.name.clone(), fpath.clone());
                    if !f.requires.is_empty() || !f.ensures.is_empty() || f.decreases.is_some() {
                        sym_has_contract.insert(f.name.clone());
                    }
                    sym_caps.insert(f.name.clone(), f.uses.clone());
                    let sz = (fmt::format_fn_signature(f).len() / 4).max(12);
                    sym_tokens.insert(f.name.clone(), sz);
                }
                Item::Struct(s) => {
                    sym_file.insert(s.name.clone(), fpath.clone());
                }
                Item::Table(t) => {
                    sym_file.insert(t.name.clone(), fpath.clone());
                }
                Item::Typestate(ts) => {
                    sym_file.insert(ts.name.clone(), fpath.clone());
                }
                Item::Effect(ef) => {
                    sym_file.insert(ef.name.clone(), fpath.clone());
                }
                Item::Trait(tr) => {
                    sym_file.insert(tr.name.clone(), fpath.clone());
                }
                Item::Test(t) => {
                    tests.push((t.name.clone(), fpath.clone(), t.body.clone()));
                }
                _ => {}
            }
            merged.items.push(item.clone());
        }
    }

    let csg = SemanticGraph::build(&merged);
    let found = csg.nodes.contains_key(symbol) || sym_file.contains_key(symbol);
    let defining_file = sym_file.get(symbol).cloned().unwrap_or_default();

    // Reverse edges: dep -> callers
    let mut rev: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, node) in &csg.nodes {
        for dep in &node.deps {
            if dep != name {
                rev.entry(dep.clone()).or_default().insert(name.clone());
            }
        }
    }

    let direct_callers: Vec<String> = rev
        .get(symbol)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();

    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(symbol.to_string());
    queue.push_back(symbol.to_string());
    while let Some(cur) = queue.pop_front() {
        if let Some(callers) = rev.get(&cur) {
            for c in callers {
                if visited.insert(c.clone()) {
                    queue.push_back(c.clone());
                }
            }
        }
    }

    let mut transitive_callers: Vec<String> = visited
        .iter()
        .filter(|s| s.as_str() != symbol)
        .cloned()
        .collect();
    transitive_callers.sort();

    let mut affected_files_set = BTreeSet::new();
    let mut affected_contracts = Vec::new();
    let mut affected_caps_set = BTreeSet::new();
    let mut impact_tokens_est = 0usize;

    for s in &visited {
        if let Some(fp) = sym_file.get(s) {
            affected_files_set.insert(fp.clone());
        }
        if sym_has_contract.contains(s) {
            affected_contracts.push(s.clone());
        }
        if let Some(caps) = sym_caps.get(s) {
            for c in caps {
                affected_caps_set.insert(c.clone());
            }
        }
        impact_tokens_est += sym_tokens.get(s).copied().unwrap_or(16);
    }

    // Determine which `test "..."` blocks call any impacted symbol
    let mut affected_tests = Vec::new();
    for (tname, tfp, tbody) in &tests {
        let mut tsyms = BTreeSet::new();
        collect_callees_in_block(tbody, &mut tsyms);
        if tsyms.iter().any(|c| visited.contains(c)) {
            affected_tests.push(tname.clone());
            affected_files_set.insert(tfp.clone());
        }
    }
    affected_tests.sort();
    affected_contracts.sort();

    let token_savings_pct = if repo_tokens_est > 0 {
        let clamped = impact_tokens_est.min(repo_tokens_est);
        (1.0 - (clamped as f64 / repo_tokens_est as f64)) * 100.0
    } else {
        0.0
    };

    ImpactReport {
        root: root_label.to_string(),
        symbol: symbol.to_string(),
        found,
        defining_file,
        files_scanned: parsed_files.len(),
        repo_total_symbols: csg.symbol_count(),
        direct_callers,
        transitive_callers,
        affected_files: affected_files_set.into_iter().collect(),
        affected_contracts,
        affected_tests,
        affected_capabilities: affected_caps_set.into_iter().collect(),
        repo_tokens_est,
        impact_tokens_est,
        token_savings_pct,
    }
}

fn collect_callees_in_block(b: &Block, out: &mut BTreeSet<String>) {
    for s in &b.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => collect_callees_in_expr(value, out),
            Stmt::Return { value: Some(v), .. } => collect_callees_in_expr(v, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_callees_in_expr(cond, out);
                collect_callees_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_callees_in_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_callees_in_expr(cond, out);
                collect_callees_in_block(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_callees_in_expr(start, out);
                collect_callees_in_expr(end, out);
                collect_callees_in_block(body, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_callees_in_expr(iter, out);
                collect_callees_in_block(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_callees_in_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_callees_in_expr(t, out);
    }
}

fn collect_callees_in_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            out.insert(callee.clone());
            for a in args {
                collect_callees_in_expr(&a.expr, out);
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args {
                collect_callees_in_expr(&a.expr, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_callees_in_expr(lhs, out);
            collect_callees_in_expr(rhs, out);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_callees_in_expr(x, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_callees_in_expr(cond, out);
            collect_callees_in_block(then_blk, out);
            collect_callees_in_block(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_callees_in_expr(scrutinee, out);
            for a in arms {
                collect_callees_in_expr(&a.body, out);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_callees_in_expr(el, out);
            }
        }
        _ => {}
    }
}

pub fn analyze_workspace_impact(root: &Path, symbol: &str) -> Result<ImpactReport, String> {
    let files = files_that_can_call(root)?;
    if files.is_empty() {
        return Err(format!("no `.ax` files found under `{}`", root.display()));
    }
    let mut parsed = Vec::new();
    for fp in files {
        if let Ok(src) = fs::read_to_string(&fp) {
            if let Ok(m) = parse_module(&src) {
                parsed.push((fp.display().to_string(), src, m));
            }
        }
    }
    Ok(analyze_modules_impact(
        &root.display().to_string(),
        &parsed,
        symbol,
    ))
}

pub fn analyze_source_impact(src: &str, symbol: &str) -> Result<ImpactReport, String> {
    let m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    Ok(analyze_modules_impact(
        "<inline>",
        &[("<inline>".into(), src.to_string(), m)],
        symbol,
    ))
}

pub fn render_impact_json(r: &ImpactReport) -> String {
    format!(
        "{{\n  \"root\": {},\n  \"symbol\": {},\n  \"found\": {},\n  \"defining_file\": {},\n  \"files_scanned\": {},\n  \"repo_total_symbols\": {},\n  \"direct_callers\": {},\n  \"transitive_callers\": {},\n  \"affected_files\": {},\n  \"affected_contracts\": {},\n  \"affected_tests\": {},\n  \"affected_capabilities\": {},\n  \"repo_tokens_est\": {},\n  \"impact_tokens_est\": {},\n  \"token_savings_pct\": {:.1}\n}}",
        json::esc(&r.root),
        json::esc(&r.symbol),
        r.found,
        json::esc(&r.defining_file),
        r.files_scanned,
        r.repo_total_symbols,
        json::str_array(&r.direct_callers),
        json::str_array(&r.transitive_callers),
        json::str_array(&r.affected_files),
        json::str_array(&r.affected_contracts),
        json::str_array(&r.affected_tests),
        json::str_array(&r.affected_capabilities),
        r.repo_tokens_est,
        r.impact_tokens_est,
        r.token_savings_pct,
    )
}

pub fn render_impact_human(r: &ImpactReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Axiom Whole-Repo Impact Analyzer: `{}` (files={}, symbols={}) ===\n",
        r.symbol, r.files_scanned, r.repo_total_symbols
    ));
    if !r.found {
        out.push_str("  Symbol not found in scanned workspace.\n");
        return out;
    }
    out.push_str(&format!("  Defined in          : {}\n", r.defining_file));
    out.push_str(&format!(
        "  Direct callers ({})  : {}\n",
        r.direct_callers.len(),
        r.direct_callers.join(", ")
    ));
    out.push_str(&format!(
        "  Transitive blast ({}): {}\n",
        r.transitive_callers.len(),
        r.transitive_callers.join(", ")
    ));
    out.push_str(&format!(
        "  Affected Z3 theorems: {}\n",
        if r.affected_contracts.is_empty() {
            "(none)".into()
        } else {
            r.affected_contracts.join(", ")
        }
    ));
    out.push_str(&format!(
        "  Affected tests      : {}\n",
        if r.affected_tests.is_empty() {
            "(none)".into()
        } else {
            r.affected_tests.join(", ")
        }
    ));
    out.push_str(&format!(
        "  Affected effects    : {}\n",
        if r.affected_capabilities.is_empty() {
            "pure".into()
        } else {
            r.affected_capabilities.join(", ")
        }
    ));
    out.push_str(&format!(
        "  AI token budget     : ~{} / {} tokens ({:.1}% saved vs full repo)\n",
        r.impact_tokens_est, r.repo_tokens_est, r.token_savings_pct
    ));
    out
}
