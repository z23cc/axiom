//! What each tool of the MCP server does. The arguments already fit the schema of the tool.

use super::inputs::Location;
use super::*;
use crate::ai::evidence::run_tests;
use crate::ai::{
    bindgen, cert, diff_fuzz, eval_probe, fuzzer, heal, infer_specs, mem_profile, migration_patch,
    ship, superopt, synth,
};
use crate::json::Value;
use crate::parser::ParseError;
use crate::util::own_folder::{Scratch, own_folder};
use std::path::Path;

struct Args<'a>(&'a Value, Option<Location<'a>>);

impl Args<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str()
    }

    fn need(&self, key: &str) -> Result<&str, String> {
        self.text(key)
            .ok_or_else(|| format!("the argument '{key}' is missing"))
    }

    fn focus_only(&self) -> Result<bool, String> {
        match self.0.get("bodies") {
            None => Ok(false),
            Some(v) if v.as_str() == Some("focus_only") => Ok(true),
            _ => Err("bodies must be focus_only".into()),
        }
    }

    fn source(&self) -> Result<&str, String> {
        match &self.1 {
            Some(location) => Ok(location.source()),
            None => self.need("source"),
        }
    }

    fn load(&self) -> Result<crate::frontend::workspace::LoadedWorkspace, LoadError> {
        match &self.1 {
            Some(location) => location.load(),
            None => Sources::link_text(self.source()?),
        }
    }

    fn module(&self) -> Result<Module, String> {
        if self.1.is_some() {
            Ok(self.load()?.merged)
        } else {
            parsed(self.source()?)
        }
    }

    /// The folder of a workspace. Without it the tool works on `source` alone, and the arguments
    /// `only_with_root` have no meaning.
    fn root(&self, only_with_root: &[&str]) -> Result<Option<&Path>, String> {
        let root = self.text("root").map(Path::new);
        if root.is_some() && self.text("source").is_some() {
            return Err("give either 'source' or 'root'".into());
        }
        match only_with_root.iter().find(|key| self.0.get(key).is_some()) {
            Some(key) if root.is_none() => Err(format!("'{key}' needs 'root'")),
            _ => Ok(root),
        }
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        match self.0.get(key) {
            Some(Value::Bool(b)) => *b,
            _ => default,
        }
    }

    fn number(&self, key: &str, default: u64) -> u64 {
        self.0.get(key).and_then(Value::as_u64).unwrap_or(default)
    }

    fn size(&self, key: &str, default: usize) -> usize {
        let number = self.0.get(key).and_then(Value::as_u64);
        number.map_or(default, |n| usize::try_from(n).unwrap_or(usize::MAX))
    }
}

fn checked(source: &str) -> Result<Module, String> {
    let module = linked(source)?;
    accept(&module)?;
    Ok(module)
}

fn checked_jit_run(module: &Module) -> Result<crate::codegen_arm64::Arm64JitResult, String> {
    let report = analyze_module(module);
    if !report.allows_codegen() {
        return Err(render_check_human(&report));
    }
    worker::program_starts();
    Ok(jit_run_native(module)?)
}

pub(super) fn check(state: &mut McpState, args: &Value) -> Result<String, LoadError> {
    let a = Args(args, Location::resolve(&state.sessions, args)?);
    let strength = a.flag("check_strength", false);
    let ws = a.load()?;
    let m = &ws.merged;
    let (mut r, hits, z3_calls, cutoffs) = analyze_module_incremental(&mut state.proof_db, m);
    r.origins = match a.1 {
        Some(Location::Draft { .. }) => ws.origins_in(ws.root_dir.clone()),
        Some(Location::Disk { .. }) => ws.origins(),
        None => Origins::default(),
    };
    r.recheck(m);
    let rows = strength.then(|| strength::assess(m, &r.tier1));
    let base = strength::append_json(render_check_json(&r), rows.as_deref());
    let trimmed = base.trim_end().strip_suffix('}').unwrap_or(&base);
    Ok(format!(
        "{trimmed},\n  \"z3_cache_hits\": {hits},\n  \"z3_invocations\": {z3_calls},\n  \"early_cutoffs\": {cutoffs}\n}}"
    ))
}

pub(super) fn run(state: &mut McpState, tool: &str, args: &Value) -> Result<String, String> {
    let a = Args(args, Location::resolve(&state.sessions, args)?);
    let strength = a.flag("check_strength", false);
    Ok(match tool {
        "axiom_captures" | "axiom_prove" => proof::call(tool, args, a.load()?.merged)?.to_string(),
        "axiom_fix" => render_autofix_json(&match &a.1 {
            Some(loc) => crate::autofix::auto_fix(&loc.program(), loc.source())?,
            None => auto_fix_source(a.source()?)?,
        }),
        "axiom_autofix_and_bench" => autofix_and_bench(a.source()?)?,
        "axiom_infer_specs" => match a.root(&["write"])? {
            Some(root) => {
                let r = infer_specs::infer_workspace_with_strength(root, strength)?;
                if a.flag("write", false) {
                    infer_specs::write_workspace_infer_specs(&r)?;
                }
                infer_specs::render_workspace_infer_specs_json(&r)
            }
            None => infer_specs::render_infer_specs_json(&infer_specs::infer_source_with_strength(
                a.source()?,
                strength,
            )?),
        },
        "axiom_heal_workspace" => {
            let check_mem = a.flag("check_mem", true);
            heal::render_heal_json(&match a.root(&["write"])? {
                Some(root) => heal::heal_workspace(root, a.flag("write", false), check_mem)?,
                None => heal::heal_source(a.source()?, check_mem)?,
            })
        }
        "axiom_profile_mem" => mem_profile::render_mem_profile_json(
            &mem_profile::profile_memory_source(a.source()?, a.flag("live", true))?,
        ),
        "axiom_holes" => holes::mcp(args, a.module()?)?,
        "axiom_synth" => synth::render_synth_json(&synth::synth_from_spec(a.source()?)?),
        "axiom_diff_verify" => synth::render_diff_verify_json(&synth::diff_verify_modules(
            a.need("old_source")?,
            a.need("new_source")?,
        )?),
        "axiom_export_migration" => {
            let patch = migration_patch::export_migration_patch(
                a.need("old_source")?,
                a.need("new_source")?,
            )?;
            migration_patch::render_migration_patch_json(&patch)?
        }
        "axiom_apply_migration" => {
            let patch_json = a.need("patch")?;
            let patch: migration_patch::MigrationPatch = serde_json::from_str(patch_json)
                .map_err(|e| format!("invalid migration patch JSON: {e}"))?;
            let verify_equiv = a.flag("verify_equiv", false);
            let report = match a.root(&["write"])? {
                Some(root) => {
                    let rep =
                        migration_patch::apply_migration_patch_path(root, &patch, verify_equiv)?;
                    if rep.committed && a.flag("write", false) {
                        for (path_str, content) in &rep.changed_files {
                            let old = std::fs::read_to_string(path_str).unwrap_or_default();
                            crate::rewrite::write_sources(
                                None,
                                &[crate::rewrite::SourceChange {
                                    path: Path::new(path_str),
                                    old: &old,
                                    new: content,
                                }],
                                &[],
                            )?;
                        }
                    }
                    rep
                }
                None => migration_patch::apply_migration_patch_source(
                    a.source()?,
                    &patch,
                    verify_equiv,
                )?,
            };
            migration_patch::render_migration_report_json(&report)?
        }
        "axiom_eval" => {
            let (module, entry_src) = match a.root(&[])? {
                Some(root) => {
                    let ws = crate::workspace::load_workspace(root)?;
                    let src = ws.entry().1.to_owned();
                    (ws.merged, src)
                }
                None => {
                    let ws = a.load()?;
                    let src = ws.entry().1.to_owned();
                    (ws.merged, src)
                }
            };
            if a.flag("watch", false) {
                let probes = eval_probe::eval_watch_probes(
                    &module,
                    &entry_src,
                    Some(&mut state.eval_cache),
                    Some(&mut state.jit),
                );
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": probes.iter().all(|p| p.ok),
                    "probes": probes,
                }))
                .map_err(|e| e.to_string())?
            } else {
                let expr = a.need("expr")?;
                let res = eval_probe::eval_pure_expr(
                    &module,
                    expr,
                    Some(&mut state.eval_cache),
                    Some(&mut state.jit),
                )?;
                serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
            }
        }
        "axiom_migrate" => render_migrate_json(&migrate_to_axiom(
            a.source()?,
            a.text("from").unwrap_or("auto"),
        )?),
        "axiom_debug_trace" => {
            render_debug_trace_json(&trace_module_counterexamples(&a.load()?.merged))
        }
        "axiom_jit_run" => {
            let m = a.load()?.merged;
            if a.flag("incremental", false) {
                let (report, z3_hits, _, _) = analyze_module_incremental(&mut state.proof_db, &m);
                if !report.allows_codegen() {
                    return Err(render_check_human(&report));
                }
                worker::program_starts();
                let r = state.jit.run_incremental(&m)?;
                format!(
                    "{{\"ok\": true, \"value\": {}, \"compile_us\": {}, \"exec_ns\": {}, \"total_us\": {}, \"insn_count\": {}, \"fn_cache_hits\": {}, \"recompiled_fns\": {}, \"z3_cache_hits\": {}}}",
                    json::esc(&r.value.display()),
                    r.compile_us,
                    r.exec_ns,
                    r.total_us,
                    r.code_units,
                    r.cache_hits,
                    r.recompiled_fns,
                    z3_hits
                )
            } else {
                let r = checked_jit_run(&m)?;
                format!(
                    "{{\"ok\": true, \"value\": {}, \"compile_us\": {}, \"exec_ns\": {}, \"total_us\": {}, \"insn_count\": {}, \"fn_cache_hits\": {}}}",
                    json::esc(&r.value.display()),
                    r.compile_us,
                    r.exec_ns,
                    r.total_us,
                    r.insn_count,
                    r.fn_cache_hits
                )
            }
        }
        "axiom_perf_explain" => render_perf_explain_json(&explain_module_perf(&a.load()?.merged)),
        "axiom_tournament" => {
            let candidates = args.get("candidates").and_then(Value::as_array);
            let candidates = candidates.into_iter().flatten().filter_map(Value::as_str);
            let candidates: Vec<String> = candidates.map(str::to_owned).collect();
            render_tournament_json(&run_patch_tournament(
                a.source()?,
                a.need("fn_name")?,
                &candidates,
            )?)
        }
        "axiom_context_pack" if a.focus_only()? => {
            let focus = a.need("focus")?;
            match a.root(&["hops"])? {
                Some(root) => render_workspace_context_pack_json(&crate::oracle::workspace_pack(
                    root,
                    Some(focus),
                    a.size("hops", 1),
                    true,
                )?),
                None => render_context_pack_json(&crate::oracle::focused_context_pack(
                    &a.module()?,
                    focus,
                )?),
            }
        }
        "axiom_context_pack" => match a.root(&["focus", "hops"])? {
            Some(root) => render_workspace_context_pack_json(&build_workspace_context_pack(
                root,
                a.text("focus"),
                a.size("hops", 1),
            )?),
            None => render_context_pack_json(&build_context_pack(&a.module()?)),
        },
        "axiom_build_fast" => {
            let m = a.load()?.merged;
            let folder = Scratch::new()?;
            let r = compile_to_arm64_fast(&m, &folder.path().join("program"))?;
            format!(
                "{{\"ok\": true, \"compile_us\": {}, \"insn_count\": {}, \"macho_bytes\": {}, \"closed_form_loops\": {}, \"auto_memoized\": {}, \"inlined_calls\": {}, \"fn_cache_hits\": {}}}",
                r.compile_us,
                r.insn_count,
                r.macho_bytes,
                r.opt_stats.closed_form_loops_synthesized,
                r.opt_stats.auto_memoized_fns,
                r.inlined_calls,
                r.fn_cache_hits
            )
        }
        "axiom_test" => {
            let m = a.load()?.merged;
            let report = analyze_module(&m);
            if !report.allows_codegen() {
                return Err(render_check_human(&report));
            }
            let tests = run_tests(&m);
            format!(
                "{{\"passed\": {}, \"failed\": {}, \"failures\": {}, \"without_a_check\": {}}}",
                tests.passed.len(),
                tests.failures.len(),
                json::str_array(&tests.failures),
                json::str_array(&tests.empty)
            )
        }
        "axiom_slice" if a.focus_only()? => render_slice_json(&crate::oracle::focused_slice(
            &a.module()?,
            a.need("symbol")?,
            a.size("budget", 600),
        )?),
        "axiom_slice" => {
            let symbol = a.need("symbol")?;
            let csg = SemanticGraph::build(&a.module()?);
            let slice = csg.slice(symbol, a.size("budget", 600));
            render_slice_json(&slice.ok_or_else(|| format!("symbol not found: {symbol}"))?)
        }
        "axiom_patch" => {
            let code = a.need("code")?.to_owned();
            let fn_name = a.text("fn_name").unwrap_or_default().to_owned();
            let op = match a.need("op")? {
                "replace_body" => PatchOp::ReplaceBody {
                    fn_name,
                    body_src: code,
                },
                "add_fn" => PatchOp::AddFn { fn_src: code },
                "add_test" => PatchOp::AddTest { test_src: code },
                _ => PatchOp::FillHole {
                    fn_name,
                    hole_id: a.text("hole_id").unwrap_or("*").into(),
                    expr_src: code,
                },
            };
            render_patch_json(&match &a.1 {
                Some(loc) => crate::patch::apply_patch(&loc.program(), loc.source(), &op)?,
                None => apply_transactional_patch(a.source()?, &op)?,
            })
        }
        "axiom_sim" => render_sim_json(&crate::runtime::sim::simulate_with_replay(
            &checked(a.source()?)?,
            a.size("seeds", 200),
            a.text("seed"),
            a.flag("jit", false),
        )?),
        "axiom_cluster_sim" => {
            let defaults = ChaosConfig::default();
            let cfg = ChaosConfig {
                num_nodes: a.size("nodes", defaults.num_nodes),
                seeds: a.size("seeds", defaults.seeds),
                drop_pct: a.number("drop_pct", defaults.drop_pct),
                dup_pct: a.number("dup_pct", defaults.dup_pct),
                fixed_seed: None,
            };
            let cfg = cfg.with_replay(a.text("seed"))?;
            render_cluster_sim_json(&simulate_cluster(&checked(a.source()?)?, cfg)?)
        }
        "axiom_audit" => render_audit_manifest(a.source()?, true)?,
        "axiom_fuzz" => fuzzer::render_fuzz_json(&fuzzer::fuzz_module(
            &checked(a.source()?)?,
            a.text("fn_name"),
            a.number("iters", 100_000),
        )),
        "axiom_bindgen" => bindgen::render_bindgen_json(&bindgen::bindgen_c_header(
            a.need("header")?,
            a.text("module_name").unwrap_or("c_ffi"),
        )?),
        "axiom_verify_loop" => cert::render_verify_loop_json(&cert::run_verify_loop(
            a.source()?,
            a.number("iters", 50_000),
        )?),
        "axiom_verify_bin" => cert::render_cert_verify_json(&cert::verify_proof_binary(
            Path::new(a.need("binary_path")?),
        )?),
        "axiom_ship" => {
            let out = match a.text("out_path") {
                Some(path) => path.into(),
                None => own_folder()?.join(format!("axiom_mcp_shipped_{}", std::process::id())),
            };
            ship::render_ship_json(&ship::ship_project(
                a.source()?,
                &out,
                a.number("iters", 50_000),
                a.flag("fast", false),
            )?)
        }
        "axiom_impact" => {
            let symbol = a.need("symbol")?;
            ship::render_impact_json(&match a.root(&[])? {
                Some(root) => ship::analyze_workspace_impact(root, symbol)?,
                None if a.1.is_some() => ship::analyze_linked_impact(&a.load()?, symbol)?,
                None => ship::analyze_source_impact(a.source()?, symbol)?,
            })
        }
        "axiom_repo_map" => superopt::render_repo_spec_json(&match a.root(&[])? {
            Some(root) => superopt::build_repo_spec_index(root)?,
            None => superopt::build_source_spec_index(a.source()?)?,
        }),
        "axiom_superopt" => {
            superopt::render_superopt_json(&superopt::superoptimize_source(a.source()?)?)
        }
        "axiom_apply_patches" => {
            superopt::render_autopatch_json(&superopt::apply_diagnostic_patches(a.source()?)?)
        }
        "axiom_diff_fuzz" => {
            let suite = a.text("suite").map(diff_fuzz::Suite::parse).transpose()?;
            diff_fuzz::render_diff_fuzz_json(&diff_fuzz::run_suite(
                suite.unwrap_or_default(),
                a.size("seeds", 100),
                a.number("seed", 0x0310_0A10),
            ))
        }
        "axiom_audit_diff" => render_audit_diff_json(&audit_diff_with_strength(
            a.need("old_source")?,
            a.need("new_source")?,
            a.flag("check_mem", false),
            a.flag("check_perf", false),
            strength,
        )?),
        "axiom_fmt" => format!(
            "{{\"ok\": true, \"formatted\": {}}}",
            json::esc(&fmt::format_source(a.source()?).map_err(with_place)?)
        ),
        "axiom_symbols" => nav::handle_axiom_symbols(args, a.1.as_ref())?,
        "axiom_definition" => nav::handle_axiom_definition(args, a.1.as_ref())?,
        "axiom_references" => nav::handle_axiom_references(args, a.1.as_ref())?,
        "axiom_call_hierarchy" => nav::handle_axiom_call_hierarchy(args, a.1.as_ref())?,
        _ => return Err(format!("unknown tool '{tool}'")),
    })
}

fn parsed(source: &str) -> Result<Module, String> {
    parse_module(source).map_err(with_place)
}

fn with_place(e: ParseError) -> String {
    format!("{}:{}: {}", e.span.line, e.span.col, e.message)
}

fn autofix_and_bench(source: &str) -> Result<String, String> {
    let rep = auto_fix_source(source)?;
    let fixes: Vec<String> = rep.applied_fixes.iter().map(|s| json::esc(s)).collect();
    let tier1 = rep.final_check.tier1.iter();
    let proven = tier1.filter(|v| v.status == VerifyStatus::Proven).count();
    let jit = if rep.fully_clean && rep.fully_proven {
        match parsed(&rep.fixed_source).and_then(|m| checked_jit_run(&m)) {
            Ok(r) => format!(
                "{{\"ok\":true,\"value\":{},\"compile_us\":{},\"exec_ns\":{},\"insn_count\":{}}}",
                json::esc(&r.value.display()),
                r.compile_us,
                r.exec_ns,
                r.insn_count
            ),
            Err(e) => format!("{{\"ok\":false,\"error\":{}}}", json::esc(&e)),
        }
    } else {
        "null".into()
    };
    Ok(format!(
        "{{\"fully_clean\":{},\"fully_proven\":{},\"proven_fns\":{proven},\"applied_fixes\":[{}],\"fixed_source\":{},\"jit\":{jit}}}",
        rep.fully_clean,
        rep.fully_proven,
        fixes.join(","),
        json::esc(&rep.fixed_source),
    ))
}
