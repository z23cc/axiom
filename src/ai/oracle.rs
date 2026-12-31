//! AI-Native Performance Oracle (`axiom_perf_explain`), Speculative Parallel Patch Tournament
//! (`axiom_tournament`), and Zero-Redundancy Workspace Context Pack (`axiom_context_pack`).

use crate::acp;
use crate::ast::*;
use crate::codegen_arm64::compile_to_arm64_fast;
use crate::csg::SemanticGraph;
use crate::egraph::{optimize_module, OptStats};
use crate::fmt;
use crate::frontend::fn_key::visit_strings;
use crate::json;
use crate::mono::specialize_module;
use crate::parser::parse_module;
use crate::patch::{apply_transactional_patch, PatchOp};
use crate::runtime::{Interpreter, TraceEvent, Value};
use crate::smt::VerifyStatus;
use crate::superopt::read_module;
use crate::util::own_folder::Scratch;
use crate::workspace::{parse_import_spec, walk_ax_files};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::Hash;
use std::path::Path;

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
            let mut loops = Vec::new();
            collect_loops(&f.body, &mut loops);
            let mut by_table: BTreeMap<Option<&String>, usize> = BTreeMap::new();
            for names in &loops {
                let table =
                    |used: &BTreeSet<String>| table_names.iter().find(|t| used.contains(*t));
                let table = table(&names.limits).or_else(|| table(&names.body));
                *by_table.entry(table).or_default() += 1;
            }
            for (table, count) in by_table {
                missed.push(match table {
                    Some(table) => format!(
                        "{count} remaining table loop(s) did not auto-offload to Metal GPU — a loop is offloaded when it is `for i in 0..{table}.len() {{ {table}[i].col = {table}[i].col *% 3 +% 7; }}` (any numbers) or `for i in 0..{table}.len() {{ acc = acc +% {table}[i].col; }}`, and wraps on overflow"
                    ),
                    None => format!(
                        "{count} remaining loop(s) did not collapse to O(1) — ensure induction var starts at 0, uses constant step `i += s`, and accumulates an affine/quadratic polynomial of `i`"
                    ),
                });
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
        "{{\n  \"module\": {},\n  \"fast_arm64_module_eligible\": {},\n  \"summary\": {{\n    \"exprs_optimized\": {},\n    \"closed_form_loops_synthesized\": {},\n    \"matrix_fast_pow_synthesized\": {},\n    \"auto_memoized_fns\": {},\n    \"auto_gpu_loops_offloaded\": {},\n    \"gpu_kernels_fused\": {},\n    \"map_reduce_fusions\": {},\n    \"z3_validations_proven\": {},\n    \"effects_inlined\": {},\n    \"generics_specialized\": {},\n    \"ssa_functions_lowered\": {},\n    \"ssa_phis_inserted\": {},\n    \"ssa_constants_folded\": {},\n    \"ssa_branches_pruned\": {},\n    \"ssa_gvn_eliminated\": {},\n    \"ssa_licm_hoisted\": {},\n    \"ssa_bounds_elided\": {},\n    \"ssa_dce_removed\": {}\n  }},\n  \"functions\": {}\n}}",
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
        rep.opt_stats.ssa_functions_lowered,
        rep.opt_stats.ssa_phis_inserted,
        rep.opt_stats.ssa_constants_folded,
        rep.opt_stats.ssa_branches_pruned,
        rep.opt_stats.ssa_gvn_eliminated,
        rep.opt_stats.ssa_licm_hoisted,
        rep.opt_stats.ssa_bounds_elided,
        rep.opt_stats.ssa_dce_removed,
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
    out.push_str(&format!(
        "  SSA IR (A-IR): fns={} | phis={} | SCCP const={} branches_pruned={} | GVN CSE={} | LICM hoisted={} | bounds_elided={} | DCE={}\n",
        rep.opt_stats.ssa_functions_lowered,
        rep.opt_stats.ssa_phis_inserted,
        rep.opt_stats.ssa_constants_folded,
        rep.opt_stats.ssa_branches_pruned,
        rep.opt_stats.ssa_gvn_eliminated,
        rep.opt_stats.ssa_licm_hoisted,
        rep.opt_stats.ssa_bounds_elided,
        rep.opt_stats.ssa_dce_removed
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
    let scratch = Scratch::new()?;
    let folder = scratch.path();

    let mut results: Vec<Option<TournamentCandidateResult>> = vec![None; candidates.len()];
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(candidates.len());
        for (idx, body_src) in candidates.iter().enumerate() {
            let thread = crate::parser::pass_thread().spawn_scoped(s, move || {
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
                            let tmp_bin = folder.join(idx.to_string());
                            if let Ok(pm_raw) = parse_module(&out.patched_source) {
                                if let Ok(built) = compile_to_arm64_fast(&pm_raw, &tmp_bin) {
                                    insn_count = Some(built.insn_count);
                                    score -= (built.insn_count as i64) * 2;
                                    score += (built.inlined_calls as i64) * 200;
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
            });
            handles.push(thread.expect("start a tournament thread"));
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

/// An outline with at most one selected implementation.
fn outline(
    m: &Module,
    item: &Item,
    csg: &SemanticGraph,
    tagged: bool,
    focus: Option<&(&Item, String)>,
) -> String {
    let node = match item {
        Item::Impl(im) => csg.nodes.get(&format!("impl::{}", im.target_ty)),
        _ => fmt::item_name(item).and_then(|name| csg.nodes.get(name)),
    };
    let selected = focus.filter(|(it, _)| std::ptr::eq(*it, item));
    let tag = if tagged || selected.is_some() {
        " [FOCUS]"
    } else {
        ""
    };
    let head = node.map_or(String::new(), |node| {
        format!("// {}{tag}\n", node.short_hash())
    });
    if let Some((_, name)) = selected {
        return format!("{head}{}\n", expand(m, item, name));
    }
    let body = match item {
        Item::Fn(_) if focus.is_some() => ";",
        Item::Fn(_) => " { /* ... */ }",
        _ => "",
    };
    format!("{head}{}{body}\n", fmt::outline(m, item))
}

pub fn build_context_pack(m: &Module) -> ContextPack {
    module_pack(m, None)
}

fn focus_name(focus: &str) -> String {
    match focus.rsplit_once('.') {
        Some((ty, method)) => format!("{}__{method}", ty.split('<').next().unwrap_or(ty)),
        None => focus.to_string(),
    }
}

fn expand(m: &Module, item: &Item, name: &str) -> String {
    match item {
        Item::Impl(im) => fmt::format_impl(im, |f| {
            format!(
                "{}__{}",
                last_name(im.target_ty.split('<').next().unwrap_or_default()),
                f.name
            ) == name
        }),
        _ => format!("{}{}", fmt::visibility(m, item), fmt::format_item(item)),
    }
}

fn resolve_focus<'a>(m: &'a Module, focus: &str) -> Result<(&'a Item, String), String> {
    let name = focus_name(focus);
    let mut matches = m
        .items
        .iter()
        .filter(|it| matches!(it, Item::Fn(_) | Item::Impl(_)))
        .flat_map(|it| {
            declared(it)
                .into_iter()
                .filter(|d| d.name == name || d.method.as_deref() == Some(&name))
                .map(move |d| (it, d.name))
        });
    let found = matches
        .next()
        .ok_or_else(|| format!("function not found: {focus}"))?;
    if matches.next().is_some() {
        return Err(format!("ambiguous function: {focus}"));
    }
    Ok(found)
}

pub fn focused_context_pack(m: &Module, focus: &str) -> Result<ContextPack, String> {
    Ok(module_pack(m, Some(resolve_focus(m, focus)?)))
}

/// Keep the CSG hashes and budget accounting, projecting compound symbols before slicing.
pub fn focused_slice(
    m: &Module,
    focus: &str,
    budget: usize,
) -> Result<crate::csg::ContextSlice, String> {
    let (target, name) = resolve_focus(m, focus)?;
    let mut graph = SemanticGraph::build(m);
    let key = match target {
        Item::Impl(im) => format!("impl::{}", im.target_ty),
        _ => name.clone(),
    };
    let mut implementations: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Impl(im) => {
                let text = if std::ptr::eq(item, target) {
                    expand(m, item, &name)
                } else {
                    fmt::outline(m, item)
                };
                implementations
                    .entry(format!("impl::{}", im.target_ty))
                    .or_default()
                    .push(text);
            }
            Item::Test(t) => {
                if let Some(node) = graph.nodes.get_mut(&format!("test::{}", t.name)) {
                    node.full_canonical = fmt::outline(m, item);
                }
            }
            _ => (),
        }
    }
    for (id, parts) in implementations {
        if let Some(node) = graph.nodes.get_mut(&id) {
            node.full_canonical = parts.join("\n");
        }
    }
    let callers: Vec<_> = graph
        .nodes
        .values()
        .filter(|n| matches!(n.kind.as_str(), "fn" | "impl") && n.deps.contains(&key))
        .map(|n| n.name.clone())
        .collect();
    let root = graph
        .nodes
        .get_mut(&key)
        .ok_or_else(|| format!("symbol not found: {focus}"))?;
    if matches!(target, Item::Fn(_)) {
        root.full_canonical = expand(m, target, &name);
    }
    root.name = focus.into();
    root.deps.splice(0..0, callers.iter().cloned());
    let mut slice = graph.slice(&key, budget).unwrap();
    for (id, _, role) in &mut slice.included_symbols {
        if callers.contains(id) {
            *role = "caller_contract".into();
        } else if id.starts_with("impl::") {
            *role = "callee_contract".into();
        }
    }
    Ok(slice)
}

fn module_pack(m: &Module, focus: Option<(&Item, String)>) -> ContextPack {
    let full_src = fmt::format_module(m);
    let csg = SemanticGraph::build(m);

    let mut skel = format!("{}\n", fmt::module_line(m));
    for imp in &m.imports {
        skel.push_str(&format!("import {imp};\n"));
    }
    skel.push('\n');

    for item in &m.items {
        skel.push_str(&outline(m, item, &csg, false, focus.as_ref()));
    }

    let raw_tokens = (full_src.len() / 4).max(1);
    let pack_tokens = (skel.len() / 4).max(1);
    let compression_ratio = raw_tokens as f64 / pack_tokens as f64;

    ContextPack {
        module_name: m.name.clone(),
        raw_tokens,
        pack_tokens,
        compression_ratio,
        symbol_count: csg.symbol_count(),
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
// 4. Multi-File Workspace Blast-Radius Context Pack (`axiom context-pack <dir> --focus <fn>`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct WorkspaceContextPack {
    pub root: String,
    pub focus: Option<String>,
    pub hops: usize,
    pub files_scanned: usize,
    pub files_included: usize,
    pub symbols_total: usize,
    pub symbols_included: usize,
    pub raw_tokens: usize,
    pub pack_tokens: usize,
    pub compression_ratio: f64,
    pub skeleton: String,
}

/// The names in a part of a program, `f` as well as `lib::f`.
fn words(part: &impl Hash) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    visit_strings(part, |text| {
        // A number and a length come as their bytes, and 97 is not the name `a`.
        if !text.contains('\0') {
            let names = text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':');
            let names = names.map(|name| name.trim_matches(':'));
            words.extend(names.filter(|name| !name.is_empty()).map(String::from));
        }
    });
    words
}

/// `c` of `a::b::c`.
fn last_name(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// The last name of the module that a file with these `imports` calls `module`.
fn imported<'a>(imports: &'a [String], module: &'a str) -> &'a str {
    let mut imports = imports.iter().map(|spec| parse_import_spec(spec));
    let found = imports.find(|(path, alias)| {
        module == *path || module == alias.unwrap_or_else(|| last_name(path))
    });
    last_name(found.map_or(module, |(path, _)| path))
}

/// Something that an item declares.
struct Declared {
    /// The method `m` of the type `T<A>` is `T__m`.
    name: String,
    method: Option<String>,
    /// The names in it, for a method without its own.
    refs: BTreeSet<String>,
}

fn declared(item: &Item) -> Vec<Declared> {
    let Item::Impl(im) = item else {
        let name = fmt::item_name(item).map(String::from);
        let one = name.map(|name| Declared {
            name,
            method: None,
            refs: words(item),
        });
        return one.into_iter().collect();
    };
    let head = words(&(&im.trait_name, &im.target_ty));
    let ty = last_name(im.target_ty.split('<').next().unwrap_or_default());
    let methods = im.methods.iter();
    methods
        .map(|f| {
            let mut f = f.clone();
            let method = std::mem::take(&mut f.name);
            Declared {
                name: format!("{ty}__{method}"),
                refs: head.union(&words(&f)).cloned().collect(),
                method: Some(method),
            }
        })
        .collect()
}

/// Build a multi-file workspace blast-radius context pack!
/// Walks all `.ax` files under `root`, constructs the cross-file call & type dependency graph,
/// and when `focus_fn` is provided extracts ONLY the target symbol + `hops`-bounded callers,
/// callees, and referenced structs/tables/enums/effects (achieving 20x-50x token compression!).
pub fn build_workspace_context_pack(
    root: &Path,
    focus_fn: Option<&str>,
    hops: usize,
) -> Result<WorkspaceContextPack, String> {
    workspace_pack(root, focus_fn, hops, false)
}

pub fn workspace_pack(
    root: &Path,
    focus_fn: Option<&str>,
    hops: usize,
    focus_only: bool,
) -> Result<WorkspaceContextPack, String> {
    if focus_only && focus_fn.is_none() {
        return Err("focus_only requires focus".into());
    }
    let files = walk_ax_files(root)?;
    if files.is_empty() {
        return Err(format!("no `.ax` files found under `{}`", root.display()));
    }

    let mut parsed: Vec<(String, Module, usize)> = Vec::new();
    let mut raw_bytes_total = 0usize;
    let mut skel = String::new();
    for fp in &files {
        let rel = fp
            .strip_prefix(root)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(fp)
            .display()
            .to_string();
        match read_module(fp) {
            Ok((src, m)) => {
                raw_bytes_total += src.len();
                parsed.push((rel, m, src.len()));
            }
            Err(why) => skel.push_str(&format!("// === file: {rel} is not in this pack: {why}\n")),
        }
    }
    if parsed.is_empty() {
        let root = root.display();
        return Err(format!("no valid `.ax` modules under `{root}`\n{skel}"));
    }

    // Build cross-file symbol graph keyed by `(file_idx, symbol_name)` so module-local `main`
    // functions never bleed across unrelated files while cross-file symbols resolve cleanly!
    let mut all_symbols: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut name_to_nodes: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut methods: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut fn_nodes: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut raw_refs: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();

    for (fi, (_, m, _)) in parsed.iter().enumerate() {
        for item in &m.items {
            for Declared { name, method, refs } in declared(item) {
                let key = (fi, name.clone());
                all_symbols.insert(key.clone());
                if matches!(item, Item::Fn(_) | Item::Impl(_)) {
                    fn_nodes.insert(key.clone());
                }
                if let Some(method) = method {
                    methods.entry(method).or_default().push(key.clone());
                }
                name_to_nodes.entry(name).or_default().push(key.clone());
                raw_refs.entry(key).or_default().extend(refs);
            }
        }
    }

    let mut outgoing: BTreeMap<(usize, String), BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut incoming: BTreeMap<(usize, String), BTreeSet<(usize, String)>> = BTreeMap::new();
    for (src_node, refs) in &raw_refs {
        for rname in refs {
            let imports = &parsed[src_node.0].1.imports;
            let (module, name) = match rname.rsplit_once("::") {
                Some((module, name)) => (Some(imported(imports, module)), name),
                None => (None, rname.as_str()),
            };
            let named = name_to_nodes.get(name).map_or(&[][..], Vec::as_slice);
            // `lib::f` is the one in `lib`, and `f` the one in the same file. Without that one,
            // every `f` counts. No file calls the `main` of another.
            let near: Vec<&(usize, String)> = named
                .iter()
                .filter(|(file, _)| match module {
                    Some(module) => last_name(&parsed[*file].1.name) == module,
                    None => *file == src_node.0,
                })
                .collect();
            let resolved = if !near.is_empty() {
                near
            } else if name == "main" {
                vec![]
            } else {
                named.iter().collect()
            };
            // A call of a method does not name its type, so each type with this method counts.
            for tgt in resolved
                .into_iter()
                .chain(methods.get(name).into_iter().flatten())
            {
                outgoing
                    .entry(src_node.clone())
                    .or_default()
                    .insert(tgt.clone());
                incoming
                    .entry(tgt.clone())
                    .or_default()
                    .insert(src_node.clone());
            }
        }
    }

    // Determine included symbol set (full workspace if focus_fn is None, else bounded BFS!)
    let mut starts: BTreeSet<&(usize, String)> = BTreeSet::new();
    if let Some(focus) = focus_fn {
        let name = focus_name(focus);
        starts.extend(name_to_nodes.get(&name).into_iter().flatten());
        starts.extend(methods.get(&name).into_iter().flatten());
        if starts.is_empty() {
            return Err(format!("no file declares `{focus}`"));
        }
    }
    let expanded = if focus_only {
        if starts.len() != 1 {
            return Err("focus_only requires one unambiguous function".into());
        }
        let key = starts.first().unwrap();
        Some(resolve_focus(&parsed[key.0].1, focus_fn.unwrap())?)
    } else {
        None
    };
    let included: BTreeSet<(usize, String)> = if !starts.is_empty() {
        let mut keep = BTreeSet::new();
        let mut q: VecDeque<((usize, String), usize)> = VecDeque::new();
        for &st in &starts {
            if keep.insert(st.clone()) {
                q.push_back((st.clone(), 0));
            }
        }
        while let Some((cur, depth)) = q.pop_front() {
            if depth >= hops {
                continue;
            }
            if let Some(callees) = outgoing.get(&cur) {
                for nxt in callees {
                    if keep.insert(nxt.clone()) {
                        q.push_back((nxt.clone(), depth + 1));
                    }
                }
            }
            if let Some(callers) = incoming.get(&cur) {
                for prv in callers {
                    if keep.insert(prv.clone()) {
                        q.push_back((prv.clone(), depth + 1));
                    }
                }
            }
        }
        // Pull in type/table/effect definitions referenced directly by kept symbols
        let snap: Vec<(usize, String)> = keep.iter().cloned().collect();
        for sym in snap {
            if let Some(outs) = outgoing.get(&sym) {
                for tgt in outs {
                    if !fn_nodes.contains(tgt) {
                        keep.insert(tgt.clone());
                    }
                }
            }
        }
        keep
    } else {
        all_symbols.clone()
    };

    let mut files_included = 0usize;
    let mut symbols_included = 0usize;

    for (fi, (rel, m, _)) in parsed.iter().enumerate() {
        let csg = SemanticGraph::build(m);
        let mut file_buf = String::new();
        let mut file_syms = 0usize;

        for item in &m.items {
            let mut names: Vec<(usize, String)> =
                declared(item).into_iter().map(|d| (fi, d.name)).collect();
            names.retain(|name| included.contains(name));
            if names.is_empty() {
                continue;
            }
            let focused = names.iter().any(|name| starts.contains(name));
            file_buf.push_str(&outline(m, item, &csg, focused, expanded.as_ref()));
            file_syms += names.len();
        }

        if file_syms > 0 {
            files_included += 1;
            symbols_included += file_syms;
            let module = fmt::module_line(m);
            skel.push_str(&format!("// === file: {rel} ({module}) ===\n"));
            skel.push_str(&file_buf);
            skel.push('\n');
        }
    }

    let raw_tokens = (raw_bytes_total / 4).max(1);
    let pack_tokens = (skel.len() / 4).max(1);
    let compression_ratio = raw_tokens as f64 / pack_tokens as f64;

    Ok(WorkspaceContextPack {
        root: root.display().to_string(),
        focus: focus_fn.map(|s| s.to_string()),
        hops,
        files_scanned: parsed.len(),
        files_included,
        symbols_total: all_symbols.len(),
        symbols_included,
        raw_tokens,
        pack_tokens,
        compression_ratio,
        skeleton: skel,
    })
}

pub fn render_workspace_context_pack_json(cp: &WorkspaceContextPack) -> String {
    let focus_json = match &cp.focus {
        Some(f) => json::esc(f),
        None => "null".to_string(),
    };
    format!(
        "{{\n  \"root\": {},\n  \"focus\": {},\n  \"hops\": {},\n  \"files_scanned\": {},\n  \"files_included\": {},\n  \"symbols_total\": {},\n  \"symbols_included\": {},\n  \"raw_tokens\": {},\n  \"pack_tokens\": {},\n  \"compression_ratio\": {:.2},\n  \"skeleton\": {}\n}}",
        json::esc(&cp.root),
        focus_json,
        cp.hops,
        cp.files_scanned,
        cp.files_included,
        cp.symbols_total,
        cp.symbols_included,
        cp.raw_tokens,
        cp.pack_tokens,
        cp.compression_ratio,
        json::esc(&cp.skeleton)
    )
}

// ============================================================================
// 5. AI Time-Travel Counterexample Trace Debugger (`axiom trace` / `axiom_debug_trace`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct FailureTrace {
    pub source_kind: String, // "z3_counterexample" | "test_failure"
    pub target_name: String,
    pub inputs: Vec<(String, String)>,
    pub fault: String,
    pub events: Vec<TraceEvent>,
}

#[derive(Debug, Clone)]
pub struct DebugTraceReport {
    pub module_name: String,
    pub traces: Vec<FailureTrace>,
}

fn parse_scalar_ce(ty: &TypeExpr, raw: &str) -> Value {
    let t = raw.trim();
    match ty {
        TypeExpr::U64 => Value::U64(t.parse::<u64>().unwrap_or(0)),
        TypeExpr::I64 => Value::I64(t.parse::<i64>().unwrap_or(0)),
        TypeExpr::Bool => Value::Bool(t == "true"),
        TypeExpr::Str => Value::Str(t.into()),
        TypeExpr::Key(tbl) => Value::Key(tbl.clone(), t.parse::<u64>().unwrap_or(0)),
        _ => Value::U64(t.parse::<u64>().unwrap_or(0)),
    }
}

fn hydrate_ce_param(
    m: &Module,
    name: &str,
    ty: &TypeExpr,
    values: &BTreeMap<String, String>,
) -> Option<Value> {
    match ty {
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Str | TypeExpr::Key(_) => {
            let raw = values.get(name).map(|s| s.as_str()).unwrap_or("0");
            Some(parse_scalar_ce(ty, raw))
        }
        TypeExpr::Named(sn) => {
            let sd = m.items.iter().find_map(|it| match it {
                Item::Struct(s) if &s.name == sn => Some(s),
                _ => None,
            })?;
            let mut flds = BTreeMap::new();
            for f in &sd.fields {
                let k = format!("{}.{}", name, f.name);
                let raw = values.get(&k).map(|s| s.as_str()).unwrap_or("0");
                flds.insert(f.name.clone(), parse_scalar_ce(&f.ty, raw));
            }
            Some(Value::Struct(sn.clone(), flds))
        }
        TypeExpr::Typestate(ts_name, var_name) => {
            let ts = m.items.iter().find_map(|it| match it {
                Item::Typestate(t) if &t.name == ts_name => Some(t),
                _ => None,
            })?;
            let vdef = ts.variants.iter().find(|v| &v.name == var_name)?;
            let mut flds = BTreeMap::new();
            for f in &vdef.fields {
                let k = format!("{}.{}", name, f.name);
                let raw = values.get(&k).map(|s| s.as_str()).unwrap_or("0");
                flds.insert(f.name.clone(), parse_scalar_ce(&f.ty, raw));
            }
            Some(Value::Variant(ts_name.clone(), var_name.clone(), flds))
        }
        _ => None,
    }
}

fn seed_ce_tables(
    m: &Module,
    values: &BTreeMap<String, String>,
    tables: &mut BTreeMap<String, Vec<BTreeMap<String, Value>>>,
) {
    for (k, v) in values {
        let stripped = k
            .strip_prefix("old(")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(k.as_str());
        let Some((tbl, rest)) = stripped.split_once('[') else {
            continue;
        };
        let Some((key_expr, col)) = rest.split_once("].") else {
            continue;
        };
        let row_idx = key_expr
            .parse::<usize>()
            .ok()
            .or_else(|| {
                values
                    .get(key_expr)
                    .and_then(|s| s.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        if row_idx > 64 {
            continue;
        }
        let tdef = m.items.iter().find_map(|it| match it {
            Item::Table(t) if t.name == tbl => Some(t),
            _ => None,
        });
        let col_ty = tdef
            .and_then(|t| t.fields.iter().find(|f| f.name == col))
            .map(|f| f.ty.clone())
            .unwrap_or(TypeExpr::U64);
        let rows = tables.entry(tbl.to_string()).or_default();
        while rows.len() <= row_idx {
            let mut blank = BTreeMap::new();
            if let Some(td) = tdef {
                for f in &td.fields {
                    blank.insert(f.name.clone(), parse_scalar_ce(&f.ty, "0"));
                }
            }
            rows.push(blank);
        }
        rows[row_idx].insert(col.to_string(), parse_scalar_ce(&col_ty, v));
    }
}

pub fn trace_module_counterexamples(m: &Module) -> DebugTraceReport {
    let rep = acp::analyze_module(m);
    let mut traces = Vec::new();

    // 1. Replay every Z3 ProofFailed counterexample step-by-step in the deterministic interpreter!
    for fv in &rep.tier1 {
        if fv.status == VerifyStatus::ProofFailed {
            if let Some(ref ce) = fv.counterexample {
                if let Some(f) = m.items.iter().find_map(|it| match it {
                    Item::Fn(fd) if fd.name == fv.fn_name => Some(fd),
                    _ => None,
                }) {
                    let mut args = Vec::with_capacity(f.params.len());
                    let mut ok = true;
                    for p in &f.params {
                        if let Some(val) = hydrate_ce_param(m, &p.name, &p.ty, &ce.values) {
                            args.push(val);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        let mut interp = Interpreter::new(m, 42);
                        seed_ce_tables(m, &ce.values, &mut interp.world.tables);
                        interp.world.trace_enabled = true;
                        let fault = match interp.call_fn(&fv.fn_name, &mut args) {
                            Ok(val) => format!(
                                "Z3 fault `{}` (concrete replay returned {})",
                                ce.fault,
                                val.display()
                            ),
                            Err(fl) => fl.display(),
                        };
                        traces.push(FailureTrace {
                            source_kind: "z3_counterexample".into(),
                            target_name: fv.fn_name.clone(),
                            inputs: ce
                                .values
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                            fault,
                            events: interp.world.trace_log,
                        });
                    }
                }
            }
        }
    }

    // 2. Replay any failing `test` blocks with step-by-step trace enabled!
    for item in &m.items {
        if let Item::Test(t) = item {
            let mut probe = Interpreter::new(m, 0xA10_7E57);
            if probe.run_test(t).is_err() {
                let mut traced = Interpreter::new(m, 0xA10_7E57);
                traced.world.trace_enabled = true;
                let fault = match traced.run_test(t) {
                    Ok(()) => "passed on replay".into(),
                    Err(fl) => fl.display(),
                };
                traces.push(FailureTrace {
                    source_kind: "test_failure".into(),
                    target_name: t.name.clone(),
                    inputs: Vec::new(),
                    fault,
                    events: traced.world.trace_log,
                });
            }
        }
    }

    DebugTraceReport {
        module_name: m.name.clone(),
        traces,
    }
}

pub fn render_debug_trace_json(rep: &DebugTraceReport) -> String {
    let mut ts = Vec::new();
    for tr in &rep.traces {
        let ins: Vec<String> = tr
            .inputs
            .iter()
            .map(|(k, v)| {
                format!(
                    "{{\"name\": {}, \"value\": {}}}",
                    json::esc(k),
                    json::esc(v)
                )
            })
            .collect();
        let evs: Vec<String> = tr
            .events
            .iter()
            .map(|e| {
                let snap: Vec<String> = e
                    .env_snapshot
                    .iter()
                    .map(|(k, v)| format!("{}: {}", json::esc(k), json::esc(v)))
                    .collect();
                format!(
                    "{{\"step\": {}, \"line\": {}, \"kind\": {}, \"detail\": {}, \"env\": {{{}}}}}",
                    e.step,
                    e.line,
                    json::esc(&e.kind),
                    json::esc(&e.detail),
                    snap.join(", ")
                )
            })
            .collect();
        ts.push(format!(
            "    {{\"source\": {}, \"target\": {}, \"inputs\": [{}], \"fault\": {}, \"events\": [{}]}}",
            json::esc(&tr.source_kind),
            json::esc(&tr.target_name),
            ins.join(", "),
            json::esc(&tr.fault),
            evs.join(", ")
        ));
    }
    format!(
        "{{\n  \"module\": {},\n  \"trace_count\": {},\n  \"traces\": [\n{}\n  ]\n}}",
        json::esc(&rep.module_name),
        rep.traces.len(),
        ts.join(",\n")
    )
}

pub fn render_debug_trace_human(rep: &DebugTraceReport) -> String {
    let mut out = format!(
        "=== Axiom Time-Travel Debug Trace: module `{}` ({} trace(s)) ===\n",
        rep.module_name,
        rep.traces.len()
    );
    if rep.traces.is_empty() {
        out.push_str("  ✓ No Z3 counterexamples or test failures detected.\n");
        return out;
    }
    for tr in &rep.traces {
        let in_str: Vec<String> = tr
            .inputs
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect();
        out.push_str(&format!(
            "\n[{}] `{}` ({}) -> FAULT: {}\n",
            tr.source_kind,
            tr.target_name,
            in_str.join(", "),
            tr.fault
        ));
        for e in &tr.events {
            let env_s: Vec<String> = e
                .env_snapshot
                .iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect();
            out.push_str(&format!(
                "  #{:<3} L{:<3} {:<7} {:<38} | {{{}}}\n",
                e.step,
                e.line,
                e.kind,
                e.detail,
                env_s.join(", ")
            ));
        }
    }
    out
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
    let mut loops = Vec::new();
    collect_loops(blk, &mut loops);
    loops.len()
}

/// The names that a loop uses itself. The names in a loop inside of it belong to that one.
struct LoopNames {
    limits: BTreeSet<String>,
    body: BTreeSet<String>,
}

/// Adds the loops of `blk`. Returns the names outside of them.
fn collect_loops(blk: &Block, loops: &mut Vec<LoopNames>) -> BTreeSet<String> {
    let mut outside = words(&blk.tail);
    for s in &blk.stmts {
        let (limits, body) = match s {
            Stmt::While { cond, body, .. } => (words(cond), body),
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => (words(&(start, end)), body),
            Stmt::ForIn { iter, body, .. } => (words(iter), body),
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                outside.extend(collect_loops(body, loops));
                continue;
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                outside.extend(words(cond));
                for blk in [Some(then_blk), else_blk.as_ref()].into_iter().flatten() {
                    outside.extend(collect_loops(blk, loops));
                }
                continue;
            }
            Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::ExprStmt { .. } => {
                outside.extend(words(s));
                continue;
            }
        };
        let body = collect_loops(body, loops);
        loops.push(LoopNames { limits, body });
    }
    outside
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
