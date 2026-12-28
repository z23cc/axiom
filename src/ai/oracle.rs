//! AI-Native Performance Oracle (`axiom_perf_explain`), Speculative Parallel Patch Tournament
//! (`axiom_tournament`), and Zero-Redundancy Workspace Context Pack (`axiom_context_pack`).

use crate::ast::*;
use crate::codegen_arm64::compile_to_arm64_fast;
use crate::csg::SemanticGraph;
use crate::egraph::{optimize_module, OptStats};
use crate::fmt;
use crate::json;
use crate::mono::specialize_module;
use crate::parser::parse_module;
use crate::patch::{apply_transactional_patch, PatchOp};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

// ============================================================================
// 1. AI Performance Oracle (`axiom_perf_explain`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct FnPerfInsight {
    pub fn_name: String,
    pub optimizations_fired: Vec<String>,
    pub missed_opportunities: Vec<String>,
    pub fast_arm64_eligible: bool,
    pub estimated_local_slots: usize,
}

#[derive(Debug, Clone)]
pub struct PerfExplainReport {
    pub module_name: String,
    pub opt_stats: OptStats,
    pub mono_effects_inlined: usize,
    pub mono_generics_specialized: usize,
    pub fast_arm64_module_eligible: bool,
    pub functions: Vec<FnPerfInsight>,
}

pub fn explain_module_perf(m_in: &Module) -> PerfExplainReport {
    let before_loops: Vec<(String, usize, bool)> = m_in
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), count_loops_in_block(&f.body), f.memo)),
            _ => None,
        })
        .collect();

    let mut m = m_in.clone();
    let mono_stats = specialize_module(&mut m);
    let opt_stats = optimize_module(&mut m);

    let has_tables_or_extern = m
        .items
        .iter()
        .any(|it| matches!(it, Item::Table(_) | Item::ExternFn(_)));

    let table_names: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();

    let mut functions = Vec::new();
    for item in &m.items {
        let Item::Fn(f) = item else { continue };
        if !f.type_params.is_empty() {
            continue;
        }
        let mut fired = Vec::new();
        let mut missed = Vec::new();

        let (orig_loops, was_memo) = before_loops
            .iter()
            .find(|(n, _, _)| n == &f.name)
            .map(|(_, l, m)| (*l, *m))
            .unwrap_or((0, f.memo));
        let rem_loops = count_loops_in_block(&f.body);
        if orig_loops > rem_loops {
            fired.push(format!(
                "Z3-proven O(1) closed-form synthesis eliminated {} loop(s)",
                orig_loops - rem_loops
            ));
        }
        if orig_loops == 0 && rem_loops == 1 && block_has_var_named(&f.body, "__fk") {
            fired.push(
                "Z3-verified O(log n) symmetric Q-matrix fast-pow replaced exponential recursion"
                    .into(),
            );
        }
        if f.memo && !was_memo {
            fired
                .push("Auto-promoted pure exponential recursion to hardware L1 @memo cache".into());
        } else if f.memo {
            fired.push(
                "Explicit @memo pure function compiled to lock-free L1 hardware cache".into(),
            );
        }
        if block_has_gpu_call(&f.body) {
            fired.push("Dispatches zero-copy Metal 3 GPU compute / tensor kernel".into());
        }
        if f.uses.is_empty() && f.fails.is_empty() {
            fired.push(
                "Pure function (`uses {}`) eligible for constant folding & leaf inlining".into(),
            );
        }

        // Actionable missed-optimization hints for AI Agents!
        let is_synth_fast_pow =
            orig_loops == 0 && rem_loops == 1 && block_has_var_named(&f.body, "__fk");
        if rem_loops > 0 && !is_synth_fast_pow {
            let touches_table = block_mentions_any_table(&f.body, &table_names);
            if touches_table {
                missed.push(format!(
                    "{} remaining table loop(s) did not auto-offload to Metal GPU — rewrite body as affine `T[i].col = T[i].col * m + a` or `acc += T[i].col` for single-pass Metal 3 fusion",
                    rem_loops
                ));
            } else {
                missed.push(format!(
                    "{} remaining loop(s) did not collapse to O(1) — ensure induction var starts at 0, uses constant step `i += s`, and accumulates an affine/quadratic polynomial of `i`",
                    rem_loops
                ));
            }
        }
        if !f.memo && !f.uses.is_empty() && count_fn_self_calls(&f.body, &f.name) >= 2 {
            missed.push(format!(
                "Tree-recursive fn `{}` declares `uses {{ {} }}`, blocking auto-@memo — move side effects out of the recursive core for automatic O(2^n)->O(n) speedup",
                f.name,
                f.uses.join(", ")
            ));
        }
        let est_slots = f.params.len() + count_lets_in_block(&f.body);
        if est_slots > 8 {
            missed.push(format!(
                "Function uses ~{} local slots (>8 hardware callee-saved regs X19..X26) — reducing live locals eliminates stack spills in `--fast` ARM64",
                est_slots
            ));
        }

        let fn_fast_ok = !has_tables_or_extern
            && !f.uses.iter().any(|u| u != "Console" && u != "Gpu")
            && !block_has_gpu_call(&f.body);

        functions.push(FnPerfInsight {
            fn_name: f.name.clone(),
            optimizations_fired: fired,
            missed_opportunities: missed,
            fast_arm64_eligible: fn_fast_ok,
            estimated_local_slots: est_slots,
        });
    }

    let fast_arm64_module_eligible =
        !has_tables_or_extern && functions.iter().all(|fi| fi.fast_arm64_eligible);

    PerfExplainReport {
        module_name: m.name.clone(),
        opt_stats,
        mono_effects_inlined: mono_stats.effect_handlers_inlined,
        mono_generics_specialized: mono_stats.generic_instances_created,
        fast_arm64_module_eligible,
        functions,
    }
}

pub fn render_perf_explain_json(rep: &PerfExplainReport) -> String {
    let fns_json: Vec<String> = rep
        .functions
        .iter()
        .map(|f| {
            format!(
                "{{\"fn\": {}, \"fast_arm64_eligible\": {}, \"estimated_local_slots\": {}, \"optimizations_fired\": {}, \"missed_opportunities\": {}}}",
                json::esc(&f.fn_name),
                f.fast_arm64_eligible,
                f.estimated_local_slots,
                json::str_array(&f.optimizations_fired),
                json::str_array(&f.missed_opportunities),
            )
        })
        .collect();
    format!(
        "{{\n  \"module\": {},\n  \"fast_arm64_module_eligible\": {},\n  \"summary\": {{\n    \"exprs_optimized\": {},\n    \"closed_form_loops_synthesized\": {},\n    \"matrix_fast_pow_synthesized\": {},\n    \"auto_memoized_fns\": {},\n    \"auto_gpu_loops_offloaded\": {},\n    \"gpu_kernels_fused\": {},\n    \"map_reduce_fusions\": {},\n    \"z3_validations_proven\": {},\n    \"effects_inlined\": {},\n    \"generics_specialized\": {}\n  }},\n  \"functions\": {}\n}}",
        json::esc(&rep.module_name),
        rep.fast_arm64_module_eligible,
        rep.opt_stats.exprs_optimized,
        rep.opt_stats.closed_form_loops_synthesized,
        rep.opt_stats.matrix_fast_pow_synthesized,
        rep.opt_stats.auto_memoized_fns,
        rep.opt_stats.auto_gpu_loops_offloaded,
        rep.opt_stats.gpu_kernels_fused,
        rep.opt_stats.map_reduce_fusions,
        rep.opt_stats.translation_validations_proven,
        rep.mono_effects_inlined,
        rep.mono_generics_specialized,
        json::raw_array(&fns_json)
    )
}

pub fn render_perf_explain_human(rep: &PerfExplainReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Axiom AI Performance Oracle: `{}` ===\n",
        rep.module_name
    ));
    out.push_str(&format!(
        "  --fast ARM64 eligible: {} | O(1) loops: {} | O(log n) matrix fast-pow: {} | auto-@memo: {} | auto-GPU loops: {} | GPU fusions: {} | map-reduce: {}\n",
        rep.fast_arm64_module_eligible,
        rep.opt_stats.closed_form_loops_synthesized,
        rep.opt_stats.matrix_fast_pow_synthesized,
        rep.opt_stats.auto_memoized_fns,
        rep.opt_stats.auto_gpu_loops_offloaded,
        rep.opt_stats.gpu_kernels_fused,
        rep.opt_stats.map_reduce_fusions
    ));
    for f in &rep.functions {
        out.push_str(&format!(
            "\n  fn `{}` (slots={}, --fast={}):\n",
            f.fn_name, f.estimated_local_slots, f.fast_arm64_eligible
        ));
        for ok in &f.optimizations_fired {
            out.push_str(&format!("    ✓ {}\n", ok));
        }
        for hint in &f.missed_opportunities {
            out.push_str(&format!("    ⚡ HINT: {}\n", hint));
        }
    }
    out
}

// ============================================================================
// 2. Speculative Parallel Patch Tournament (`axiom_tournament`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct TournamentCandidateResult {
    pub index: usize,
    pub committed: bool,
    pub axioms_preserved: bool,
    pub score: i64,
    pub insn_count: Option<usize>,
    pub closed_form_loops: usize,
    pub auto_memoized: usize,
    pub remaining_loops: usize,
    pub summary: String,
    pub patched_source: String,
}

#[derive(Debug, Clone)]
pub struct TournamentReport {
    pub fn_name: String,
    pub winner_index: Option<usize>,
    pub winner_source: Option<String>,
    pub candidates: Vec<TournamentCandidateResult>,
}

/// Evaluates K candidate implementations for `fn_name` IN PARALLEL across CPU cores:
///   1. Enforces Axiom Lock + Tier 0 + Tier 1 Z3 formal proofs
///   2. Optimizes & compiles proven candidates via `--fast` direct ARM64 to score real machine instructions & O(1) collapses
///   3. Selects the mathematically proven + highest-performance champion in 1 round!
pub fn run_patch_tournament(
    src: &str,
    fn_name: &str,
    candidates: &[String],
) -> Result<TournamentReport, String> {
    if candidates.is_empty() {
        return Err("tournament requires at least 1 candidate body".into());
    }
    static TMP_SEQ: AtomicUsize = AtomicUsize::new(1);

    let mut results: Vec<Option<TournamentCandidateResult>> = vec![None; candidates.len()];
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(candidates.len());
        for (idx, body_src) in candidates.iter().enumerate() {
            handles.push(s.spawn(move || {
                let op = PatchOp::ReplaceBody {
                    fn_name: fn_name.to_string(),
                    body_src: body_src.clone(),
                };
                match apply_transactional_patch(src, &op) {
                    Ok(out) => {
                        if !out.committed {
                            return TournamentCandidateResult {
                                index: idx,
                                committed: false,
                                axioms_preserved: out.axioms_preserved,
                                score: -1_000_000,
                                insn_count: None,
                                closed_form_loops: 0,
                                auto_memoized: 0,
                                remaining_loops: 0,
                                summary: out.summary,
                                patched_source: String::new(),
                            };
                        }
                        let mut score: i64 = 10_000;
                        let mut insn_count = None;
                        let mut closed_form_loops = 0usize;
                        let mut auto_memoized = 0usize;
                        let mut remaining_loops = 0usize;

                        if let Ok(mut pm) = parse_module(&out.patched_source) {
                            let _ = specialize_module(&mut pm);
                            let st = optimize_module(&mut pm);
                            closed_form_loops = st.closed_form_loops_synthesized;
                            auto_memoized = st.auto_memoized_fns;
                            remaining_loops = pm
                                .items
                                .iter()
                                .filter_map(|it| match it {
                                    Item::Fn(f) if f.name == fn_name => {
                                        Some(count_loops_in_block(&f.body))
                                    }
                                    _ => None,
                                })
                                .sum();
                            score += (closed_form_loops as i64) * 5_000;
                            score += (st.matrix_fast_pow_synthesized as i64) * 6_000;
                            score += (auto_memoized as i64) * 4_000;
                            score += (st.gpu_kernels_fused as i64 + st.map_reduce_fusions as i64)
                                * 3_000;
                            score -= (remaining_loops as i64) * 2_000;

                            // Measure exact native ARM64 instruction count via sub-ms `--fast`!
                            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
                            let tmp_bin = std::env::temp_dir().join(format!(
                                "axiom_tourn_{}_{}",
                                std::process::id(),
                                seq
                            ));
                            if let Ok(pm_raw) = parse_module(&out.patched_source) {
                                if let Ok(built) = compile_to_arm64_fast(&pm_raw, &tmp_bin) {
                                    insn_count = Some(built.insn_count);
                                    score -= (built.insn_count as i64) * 2;
                                    score += (built.inlined_calls as i64) * 200;
                                    let _ = std::fs::remove_file(&tmp_bin);
                                }
                            }
                        }

                        TournamentCandidateResult {
                            index: idx,
                            committed: true,
                            axioms_preserved: out.axioms_preserved,
                            score,
                            insn_count,
                            closed_form_loops,
                            auto_memoized,
                            remaining_loops,
                            summary: out.summary,
                            patched_source: out.patched_source,
                        }
                    }
                    Err(e) => TournamentCandidateResult {
                        index: idx,
                        committed: false,
                        axioms_preserved: false,
                        score: -2_000_000,
                        insn_count: None,
                        closed_form_loops: 0,
                        auto_memoized: 0,
                        remaining_loops: 0,
                        summary: format!("PARSE/PATCH ERROR: {}", e),
                        patched_source: String::new(),
                    },
                }
            }));
        }
        for h in handles {
            if let Ok(r) = h.join() {
                let idx = r.index;
                results[idx] = Some(r);
            }
        }
    });

    let cands: Vec<TournamentCandidateResult> = results.into_iter().flatten().collect();
    let winner = cands.iter().filter(|c| c.committed).max_by_key(|c| c.score);
    let winner_index = winner.map(|w| w.index);
    let winner_source = winner.map(|w| w.patched_source.clone());

    Ok(TournamentReport {
        fn_name: fn_name.to_string(),
        winner_index,
        winner_source,
        candidates: cands,
    })
}

pub fn render_tournament_json(rep: &TournamentReport) -> String {
    let items: Vec<String> = rep
        .candidates
        .iter()
        .map(|c| {
            format!(
                "{{\"index\": {}, \"committed\": {}, \"axioms_preserved\": {}, \"score\": {}, \"insn_count\": {}, \"closed_form_loops\": {}, \"auto_memoized\": {}, \"remaining_loops\": {}, \"summary\": {}}}",
                c.index,
                c.committed,
                c.axioms_preserved,
                c.score,
                c.insn_count.map(|n| n.to_string()).unwrap_or_else(|| "null".into()),
                c.closed_form_loops,
                c.auto_memoized,
                c.remaining_loops,
                json::esc(&c.summary)
            )
        })
        .collect();
    format!(
        "{{\n  \"fn\": {},\n  \"winner_index\": {},\n  \"winner_source\": {},\n  \"candidates\": {}\n}}",
        json::esc(&rep.fn_name),
        rep.winner_index
            .map(|i| i.to_string())
            .unwrap_or_else(|| "null".into()),
        rep.winner_source
            .as_deref()
            .map(json::esc)
            .unwrap_or_else(|| "null".into()),
        json::raw_array(&items)
    )
}

// ============================================================================
// 3. Zero-Redundancy AI Context Pack (`axiom_context_pack`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct ContextPack {
    pub module_name: String,
    pub raw_tokens: usize,
    pub pack_tokens: usize,
    pub compression_ratio: f64,
    pub symbol_count: usize,
    pub skeleton: String,
}

pub fn build_context_pack(m: &Module) -> ContextPack {
    let full_src = fmt::format_module(m);
    let csg = SemanticGraph::build(m);

    let mut skel = String::new();
    skel.push_str(&format!("module {}\n", m.name));
    for imp in &m.imports {
        skel.push_str(&format!("import {}\n", imp));
    }
    skel.push('\n');

    for item in &m.items {
        match item {
            Item::Struct(s) => {
                let h = csg
                    .nodes
                    .get(&s.name)
                    .map(|n| n.hash.as_str())
                    .unwrap_or("");
                skel.push_str(&format!("// {}\nstruct {} {{ ", h, s.name));
                for (i, f) in s.fields.iter().enumerate() {
                    if i > 0 {
                        skel.push_str(", ");
                    }
                    skel.push_str(&format!("{}: {}", f.name, f.ty.display()));
                }
                skel.push_str(" }\n");
            }
            Item::Table(t) => {
                let h = csg
                    .nodes
                    .get(&t.name)
                    .map(|n| n.hash.as_str())
                    .unwrap_or("");
                skel.push_str(&format!(
                    "// {}\n{}table {} {{ ",
                    h,
                    if t.durable { "durable " } else { "" },
                    t.name
                ));
                for (i, f) in t.fields.iter().enumerate() {
                    if i > 0 {
                        skel.push_str(", ");
                    }
                    skel.push_str(&format!("{}: {}", f.name, f.ty.display()));
                }
                skel.push_str(" }\n");
            }
            Item::Typestate(ts) => {
                let kw = if ts.is_linear { "typestate" } else { "enum" };
                let vars: Vec<&str> = ts.variants.iter().map(|v| v.name.as_str()).collect();
                skel.push_str(&format!("{} {} {{ {} }}\n", kw, ts.name, vars.join(", ")));
            }
            Item::Effect(e) => {
                let ops: Vec<String> = e
                    .ops
                    .iter()
                    .map(|op| format!("fn {}(...) -> {}", op.name, op.ret_ty.display()))
                    .collect();
                skel.push_str(&format!("effect {} {{ {} }}\n", e.name, ops.join("; ")));
            }
            Item::ExternFn(ef) => {
                let ps: Vec<String> = ef
                    .params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, p.ty.display()))
                    .collect();
                skel.push_str(&format!(
                    "extern fn {}({}) -> {}\n",
                    ef.name,
                    ps.join(", "),
                    ef.ret_ty.display()
                ));
            }
            Item::Fn(f) => {
                let h = csg
                    .nodes
                    .get(&f.name)
                    .map(|n| n.hash.as_str())
                    .unwrap_or("");
                skel.push_str(&format!(
                    "// {}\n{} {{ /* ... */ }}\n",
                    h,
                    fmt::format_fn_signature(f)
                ));
            }
            Item::Test(t) => {
                skel.push_str(&format!("test \"{}\"\n", t.name));
            }
        }
    }

    let raw_tokens = (full_src.len() / 4).max(1);
    let pack_tokens = (skel.len() / 4).max(1);
    let compression_ratio = raw_tokens as f64 / pack_tokens as f64;

    ContextPack {
        module_name: m.name.clone(),
        raw_tokens,
        pack_tokens,
        compression_ratio,
        symbol_count: csg.nodes.len(),
        skeleton: skel,
    }
}

pub fn render_context_pack_json(cp: &ContextPack) -> String {
    format!(
        "{{\n  \"module\": {},\n  \"symbol_count\": {},\n  \"raw_tokens\": {},\n  \"pack_tokens\": {},\n  \"compression_ratio\": {:.2},\n  \"skeleton\": {}\n}}",
        json::esc(&cp.module_name),
        cp.symbol_count,
        cp.raw_tokens,
        cp.pack_tokens,
        cp.compression_ratio,
        json::esc(&cp.skeleton)
    )
}

// ============================================================================
// AST Inspection Helpers
// ============================================================================

fn block_has_var_named(blk: &Block, var_name: &str) -> bool {
    blk.stmts
        .iter()
        .any(|s| matches!(s, Stmt::Let { name, .. } if name == var_name))
}

fn count_loops_in_block(blk: &Block) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } => {
                n += 1 + count_loops_in_block(body);
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                n += count_loops_in_block(then_blk)
                    + else_blk.as_ref().map_or(0, count_loops_in_block);
            }
            _ => {}
        }
    }
    n
}

fn count_lets_in_block(blk: &Block) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { .. } => n += 1,
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                n += count_lets_in_block(then_blk)
                    + else_blk.as_ref().map_or(0, count_lets_in_block);
            }
            Stmt::While { body, .. } => n += count_lets_in_block(body),
            Stmt::ForRange { body, .. } => n += 2 + count_lets_in_block(body),
            _ => {}
        }
    }
    n
}

fn block_has_gpu_call(blk: &Block) -> bool {
    blk.stmts.iter().any(stmt_has_gpu_call) || blk.tail.as_deref().is_some_and(expr_has_gpu_call)
}

fn stmt_has_gpu_call(s: &Stmt) -> bool {
    match s {
        Stmt::Let { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::ExprStmt { expr: value, .. } => expr_has_gpu_call(value),
        Stmt::Return { value: Some(v), .. } => expr_has_gpu_call(v),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_has_gpu_call(cond)
                || block_has_gpu_call(then_blk)
                || else_blk.as_ref().is_some_and(block_has_gpu_call)
        }
        Stmt::While { cond, body, .. } => expr_has_gpu_call(cond) || block_has_gpu_call(body),
        Stmt::ForRange { body, .. } => block_has_gpu_call(body),
        _ => false,
    }
}

fn expr_has_gpu_call(e: &Expr) -> bool {
    match e {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            receiver == "Gpu"
                || matches!(
                    method.as_str(),
                    "map_gpu" | "map_reduce_sum_gpu" | "gpu_apply"
                )
                || args.iter().any(|a| expr_has_gpu_call(&a.expr))
        }
        Expr::Binary { lhs, rhs, .. } => expr_has_gpu_call(lhs) || expr_has_gpu_call(rhs),
        Expr::Call { args, .. } => args.iter().any(|a| expr_has_gpu_call(&a.expr)),
        Expr::Unary { expr, .. } => expr_has_gpu_call(expr),
        _ => false,
    }
}

fn block_mentions_any_table(blk: &Block, tables: &BTreeSet<String>) -> bool {
    if tables.is_empty() {
        return false;
    }
    for s in &blk.stmts {
        match s {
            Stmt::Assign {
                target: LValue::TableField { table, .. },
                ..
            } if tables.contains(table) => return true,
            Stmt::While { body, .. } | Stmt::ForRange { body, .. }
                if block_mentions_any_table(body, tables) =>
            {
                return true;
            }
            Stmt::If {
                then_blk, else_blk, ..
            } if block_mentions_any_table(then_blk, tables)
                || else_blk
                    .as_ref()
                    .is_some_and(|eb| block_mentions_any_table(eb, tables)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn count_fn_self_calls(blk: &Block, name: &str) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => n += count_expr_self_calls(value, name),
            Stmt::Return { value: Some(v), .. } => n += count_expr_self_calls(v, name),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_expr_self_calls(cond, name)
                    + count_fn_self_calls(then_blk, name)
                    + else_blk
                        .as_ref()
                        .map_or(0, |eb| count_fn_self_calls(eb, name));
            }
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } => {
                n += count_fn_self_calls(body, name);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_expr_self_calls(t, name);
    }
    n
}

fn count_expr_self_calls(e: &Expr, name: &str) -> usize {
    match e {
        Expr::Call { callee, args, .. } => {
            usize::from(callee == name)
                + args
                    .iter()
                    .map(|a| count_expr_self_calls(&a.expr, name))
                    .sum::<usize>()
        }
        Expr::Binary { lhs, rhs, .. } => {
            count_expr_self_calls(lhs, name) + count_expr_self_calls(rhs, name)
        }
        Expr::Unary { expr, .. } => count_expr_self_calls(expr, name),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            count_expr_self_calls(cond, name)
                + count_fn_self_calls(then_blk, name)
                + count_fn_self_calls(else_blk, name)
        }
        _ => 0,
    }
}
