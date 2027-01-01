//! CLI subcommands for AI tooling, formal audits, synthesis, auto-fix, patching, and diagnostics.

use super::{cert_error, flag_val, key_arg, parse_seed};
use crate::acp;
use crate::ai::program::Program;
use crate::autofix::{auto_fix, render_autofix_json};
use crate::csg::SemanticGraph;
use crate::fmt;
use crate::migrate::{migrate_to_axiom, render_migrate_json};
use crate::oracle::{
    build_context_pack, explain_module_perf, render_context_pack_json, render_debug_trace_human,
    render_debug_trace_json, render_perf_explain_human, render_perf_explain_json,
    render_workspace_context_pack_json, trace_module_counterexamples, workspace_pack,
};
use crate::patch::{PatchOp, apply_patch, render_patch_json};
use crate::rewrite::{SourceChange, write_output, write_sources};
use crate::superopt::read_module;
use crate::workspace::load_workspace;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

/// Give the file at `path` the text that a tool made from `old`.
fn write_source(path: &Path, old: &str, new: &str) {
    if let Err(e) = write_sources(None, &[SourceChange { path, old, new }], &[]) {
        eprintln!("{e}");
        process::exit(1);
    }
}

/// What is known about a clause that is not proven.
fn basis(clause: &crate::infer_specs::InferredClause) -> String {
    if clause.z3_proven {
        String::new()
    } else {
        format!(" ({})", clause.basis())
    }
}

pub(super) fn dispatch_ai(cmd: &str, path: &Path, args: &[String], json_flag: bool) -> bool {
    match cmd {
        "eval" => {
            let watch = args.iter().any(|a| a == "--watch");
            let no_cache = args.iter().any(|a| a == "--no-cache");
            let expr_arg = args.get(3).filter(|a| !a.starts_with('-')).cloned();
            if !watch && expr_arg.is_none() {
                eprintln!("axiom eval requires <expr> or --watch");
                process::exit(1);
            }
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("eval load error: {e}");
                process::exit(1);
            });
            let mut cache = (!no_cache)
                .then(|| crate::verify::test_cache::EvalCache::load_from_dir(&ws.root_dir));
            let mut jit = crate::inc_jit::IncrementalJitEngine::new();
            if watch {
                let entry_src = &ws.entry().1;
                let probes = crate::eval_probe::eval_watch_probes(
                    &ws.merged,
                    entry_src,
                    cache.as_mut(),
                    Some(&mut jit),
                );
                if let Some(mut c) = cache {
                    c.persist_changes(&ws.root_dir);
                }
                let all_ok = probes.iter().all(|p| p.ok);
                if json_flag {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": all_ok,
                            "probes": probes,
                        }))
                        .unwrap()
                    );
                } else {
                    for p in &probes {
                        if p.ok {
                            let tag = if p.cached { " [CACHED]" } else { "" };
                            println!(
                                "line {}: //> {} => {} : {}{}",
                                p.line,
                                p.expr,
                                p.value.as_deref().unwrap_or(""),
                                p.ty.as_deref().unwrap_or(""),
                                tag
                            );
                        } else {
                            println!(
                                "line {}: //> {} => ERROR: {}",
                                p.line,
                                p.expr,
                                p.error.as_deref().unwrap_or("unknown")
                            );
                        }
                    }
                }
                if !all_ok {
                    process::exit(2);
                }
            } else {
                let expr = expr_arg.unwrap();
                match crate::eval_probe::eval_pure_expr(
                    &ws.merged,
                    &expr,
                    cache.as_mut(),
                    Some(&mut jit),
                ) {
                    Ok(res) => {
                        if let Some(mut c) = cache {
                            c.persist_changes(&ws.root_dir);
                        }
                        if json_flag {
                            println!("{}", serde_json::to_string_pretty(&res).unwrap());
                        } else {
                            let tag = if res.cached { " [CACHED]" } else { "" };
                            println!("{} : {}{}", res.value, res.ty, tag);
                        }
                    }
                    Err(e) => {
                        if json_flag {
                            println!(
                                "{}",
                                serde_json::json!({ "ok": false, "expr": expr, "error": e })
                            );
                        } else {
                            eprintln!("eval error: {e}");
                        }
                        process::exit(2);
                    }
                }
            }
        }
        "verify-bin" => {
            let integrity = args.iter().any(|arg| arg == "--integrity-only");
            let key = key_arg(args, "--trusted-key").map(|bytes| {
                ed25519_dalek::VerifyingKey::from_bytes(&bytes).unwrap_or_else(|e| cert_error(e))
            });
            if integrity && key.is_some() {
                cert_error("choose --trusted-key or --integrity-only");
            }
            match crate::ai::cert::verify_with_key(path, key.as_ref()) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::ai::cert::render_cert_verify_json(&rep));
                    } else {
                        print!("{}", crate::ai::cert::render_cert_verify_human(&rep));
                    }
                    if !(rep.valid || integrity && rep.status == "INTEGRITY_ONLY") {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("verify-bin error: {}", e);
                    process::exit(1);
                }
            }
        }
        "inspect-debug" => match crate::ai::debug_map::inspect_debug_binary(path) {
            Ok(dmap) => {
                let query_pc = flag_val(args, "--pc").map(|s| parse_seed(&s));
                if json_flag {
                    println!("{}", crate::ai::debug_map::render_debug_map_json(&dmap));
                } else {
                    print!(
                        "{}",
                        crate::ai::debug_map::render_debug_map_human(&dmap, query_pc)
                    );
                }
            }
            Err(e) => {
                eprintln!("inspect-debug error: {}", e);
                process::exit(1);
            }
        },
        "verify-loop" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let write_disk = args.iter().any(|a| a == "--write");
            let iters = flag_val(args, "--iters")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(50_000);
            match crate::ai::cert::verify_loop(&Program::at(path), &src, iters) {
                Ok(rep) => {
                    if write_disk {
                        write_source(path, &src, &rep.final_source);
                    }
                    if json_flag {
                        println!("{}", crate::ai::cert::render_verify_loop_json(&rep));
                    } else {
                        print!("{}", crate::ai::cert::render_verify_loop_human(&rep));
                    }
                    if !rep.passed {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("verify-loop error: {}", e);
                    process::exit(1);
                }
            }
        }
        "fuzz" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let target_fn = flag_val(args, "--fn");
            let iters = flag_val(args, "--iters")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(100_000);
            let accepted = load_workspace(path)
                .map_err(|e| e.to_string())
                .and_then(|ws| acp::accept(&ws.merged));
            match accepted
                .and_then(|()| crate::ai::fuzzer::fuzz_source(&src, target_fn.as_deref(), iters))
            {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::ai::fuzzer::render_fuzz_json(&rep));
                    } else {
                        print!("{}", crate::ai::fuzzer::render_fuzz_human(&rep));
                    }
                    if rep.found_bug() {
                        process::exit(2);
                    }
                    if !rep.all_passed {
                        process::exit(3);
                    }
                }
                Err(e) => {
                    eprintln!("fuzz error: {}", e);
                    process::exit(1);
                }
            }
        }
        "bindgen" => {
            let mut parts = args.splitn(2, |arg| arg == "--");
            let args = parts.next().unwrap_or_default();
            let clang_flags = parts.next().unwrap_or_default();
            let json_flag = args.iter().any(|arg| arg == "--json");
            let hdr = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let mod_name = flag_val(args, "--module").unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("c_ffi")
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            });
            let pkg = flag_val(args, "--pkg-config");
            let rep = crate::ai::bindgen::bindgen_with_clang_flags(
                &hdr,
                &mod_name,
                pkg.as_deref(),
                path.parent(),
                clang_flags,
            )
            .unwrap_or_else(|e| {
                eprintln!("bindgen error: {}: {e}", path.display());
                process::exit(1);
            });
            if let Some(out_path) = flag_val(args, "-o").filter(|_| rep.tier0_verified)
                && let Err(e) = write_output(Path::new(&out_path), &rep.axiom_source)
            {
                eprintln!("{e}");
                process::exit(1);
            }
            if json_flag {
                println!("{}", crate::ai::bindgen::render_bindgen_json(&rep));
            } else {
                println!(
                    "=== Axiom Zero-Trust C Bindgen: {} fn(s), {} const(s), {} struct(s), {} RAII wrapper(s) (tier0_verified={}) ===\n{}",
                    rep.functions_bound,
                    rep.constants_bound,
                    rep.structs_bound,
                    rep.raii_wrappers_generated,
                    rep.tier0_verified,
                    rep.axiom_source
                );
            }
            if !rep.tier0_verified {
                eprintln!("bindgen error: the module does not pass Tier 0, so no file is written");
                process::exit(2);
            }
        }
        "audit-diff" => {
            if args.len() < 4 {
                eprintln!(
                    "usage: axiom audit-diff <old.ax|dir> <new.ax|dir> [--mem] [--perf] [--strength] [--json]"
                );
                process::exit(1);
            }
            match acp::audit_diff_command(&args[2..]) {
                Ok((passed, printed)) => {
                    print!("{printed}");
                    if !passed {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("audit-diff error: {}", e);
                    process::exit(1);
                }
            }
        }
        "diff-verify" => {
            if args.len() < 4 {
                eprintln!("usage: axiom diff-verify <old.ax> <new.ax> [--json]");
                process::exit(1);
            }
            let old_src = fs::read_to_string(&args[2]).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", args[2], e);
                process::exit(1);
            });
            let new_src = fs::read_to_string(&args[3]).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", args[3], e);
                process::exit(1);
            });
            match crate::ai::synth::diff_verify_modules(&old_src, &new_src) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::ai::synth::render_diff_verify_json(&rep));
                    } else {
                        print!("{}", crate::ai::synth::render_diff_verify_human(&rep));
                    }
                    if !rep.all_equivalent {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("diff-verify error: {}", e);
                    process::exit(1);
                }
            }
        }
        "repo-map" => match crate::ai::superopt::build_repo_spec_index(path) {
            Ok(idx) => {
                if json_flag {
                    println!("{}", crate::ai::superopt::render_repo_spec_json(&idx));
                } else {
                    print!("{}", crate::ai::superopt::render_repo_spec_human(&idx));
                }
            }
            Err(e) => {
                eprintln!("repo-map error: {}", e);
                process::exit(1);
            }
        },
        "superopt" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            match crate::ai::superopt::superoptimize_source(&src) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::ai::superopt::render_superopt_json(&rep));
                    } else {
                        print!("{}", crate::ai::superopt::render_superopt_human(&rep));
                    }
                }
                Err(e) => {
                    eprintln!("superopt error: {}", e);
                    process::exit(1);
                }
            }
        }
        "ship" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let out_bin = flag_val(args, "-o").map(PathBuf::from).unwrap_or_else(|| {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("axiom_app");
                PathBuf::from(format!("./{}", stem))
            });
            let iters = flag_val(args, "--iters")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(50_000);
            let fast = args.iter().any(|a| a == "--fast");
            let write_disk = args.iter().any(|a| a == "--write");
            match crate::ai::ship::ship(&Program::at(path), &src, &out_bin, iters, fast) {
                Ok(rep) => {
                    if write_disk {
                        write_source(path, &src, &rep.final_source);
                    }
                    if json_flag {
                        println!("{}", crate::ai::ship::render_ship_json(&rep));
                    } else {
                        print!("{}", crate::ai::ship::render_ship_human(&rep));
                    }
                    if !rep.shipped {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("ship error: {}", e);
                    process::exit(1);
                }
            }
        }
        "impact" => {
            if args.len() < 4 {
                eprintln!("usage: axiom impact <file.ax|dir> <symbol> [--json]");
                process::exit(1);
            }
            let sym = &args[3];
            match crate::ai::ship::analyze_workspace_impact(path, sym) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::ai::ship::render_impact_json(&rep));
                    } else {
                        print!("{}", crate::ai::ship::render_impact_human(&rep));
                    }
                    if !rep.found {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("impact error: {}", e);
                    process::exit(1);
                }
            }
        }
        "synth" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let write_disk = args.iter().any(|a| a == "--write");
            match crate::ai::synth::synth(&Program::at(path), &src) {
                Ok(rep) => {
                    if write_disk {
                        write_source(path, &src, &rep.synthesized_source);
                    }
                    if json_flag {
                        println!("{}", crate::ai::synth::render_synth_json(&rep));
                    } else {
                        println!(
                            "=== Axiom Spec-Driven Synth: {} fn(s) synthesized | tests={}/{} | fully_proven={} ===",
                            rep.synthesized_fns.len(),
                            rep.tests_passed,
                            rep.tests_total,
                            rep.fully_proven
                        );
                        for n in &rep.notes {
                            println!("  ✨ {}", n);
                        }
                        println!("\n{}", rep.synthesized_source);
                    }
                    if !rep.fully_proven {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("synth error: {}", e);
                    process::exit(1);
                }
            }
        }
        "fix" if args.iter().any(|a| a == "--syntax") => {
            let write_disk = args.iter().any(|a| a == "--write");
            match crate::ai::syntax_fix::run(path, write_disk, json_flag) {
                Ok((report, done)) => {
                    print!("{report}");
                    if !done {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("fix error: {e}");
                    process::exit(1);
                }
            }
        }
        "fix" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let write_disk = args.iter().any(|a| a == "--write");
            match auto_fix(&Program::at(path), &src) {
                Ok(rep) => {
                    if write_disk {
                        write_source(path, &src, &rep.fixed_source);
                    }
                    if json_flag {
                        println!("{}", render_autofix_json(&rep));
                    } else {
                        println!(
                            "=== Axiom Auto-Fix: {} fix(es) applied | fully_proven={} ===",
                            rep.applied_fixes.len(),
                            rep.fully_proven
                        );
                        for fix in &rep.applied_fixes {
                            println!("  ✨ {}", fix);
                        }
                        for why in &rep.refused {
                            println!("  ✗ not applied: {}", why);
                        }
                        println!();
                        print!("{}", acp::render_check_human(&rep.final_check));
                        if !write_disk && !rep.applied_fixes.is_empty() {
                            println!(
                                "(pass `--write` to apply fixes directly to {})",
                                path.display()
                            );
                        }
                    }
                    if !rep.fully_proven {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("fix error: {}", e);
                    process::exit(1);
                }
            }
        }
        "heal" => {
            let write_disk = args.iter().any(|a| a == "--write");
            let check_mem = args.iter().any(|a| a == "--mem");
            match crate::heal::heal_workspace(path, write_disk, check_mem) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::heal::render_heal_json(&rep));
                    } else {
                        print!("{}", crate::heal::render_heal_human(&rep));
                    }
                    if !rep.audit_gate_passed {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("heal error: {}", e);
                    process::exit(1);
                }
            }
        }
        "infer-specs" => {
            let check_strength = args.iter().any(|a| a == "--strength");
            let write_disk = args.iter().any(|a| a == "--write");
            if path.is_dir() {
                match crate::infer_specs::infer_workspace_with_strength(path, check_strength) {
                    Ok(wrep) => {
                        let mut written = Vec::new();
                        if write_disk && !wrep.updated_files.is_empty() {
                            match crate::infer_specs::write_workspace_infer_specs(&wrep) {
                                Ok(w) => written = w,
                                Err(e) => {
                                    eprintln!("failed writing workspace specs: {}", e);
                                    process::exit(1);
                                }
                            }
                        }
                        if json_flag {
                            println!(
                                "{}",
                                crate::infer_specs::render_workspace_infer_specs_json(&wrep)
                            );
                        } else {
                            println!(
                                "=== Axiom Workspace Infer-Specs ({} files): {} clause(s) | proven {}/{} -> {}/{} ===",
                                wrep.files.len(),
                                wrep.report.inferred.len(),
                                wrep.report.proven_before,
                                wrep.report.total_fns,
                                wrep.report.proven_after,
                                wrep.report.total_fns
                            );
                            if !wrep.topo_order.is_empty() {
                                println!(
                                    "  Bottom-up call order: {}",
                                    wrep.topo_order.join(" -> ")
                                );
                            }
                            if let Some(rows) = &wrep.report.contract_strength {
                                print!("{}", crate::synth::strength::human(rows));
                            }
                            for c in &wrep.report.inferred {
                                let loc = wrep
                                    .clause_files
                                    .get(&c.fn_name)
                                    .map(|f| format!(" ({})", f))
                                    .unwrap_or_default();
                                println!(
                                    "  ✓ [fn {}{}] {} {{ {} }}{}",
                                    c.fn_name,
                                    loc,
                                    c.kind,
                                    c.clause,
                                    basis(c)
                                );
                            }
                            if !written.is_empty() {
                                println!("  ✓ Written updated specs to: {}", written.join(", "));
                            } else if !write_disk && !wrep.updated_files.is_empty() {
                                println!(
                                    "  (pass `--write` to update {} workspace file(s) on disk)",
                                    wrep.updated_files.len()
                                );
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("infer-specs error: {}", e);
                        process::exit(1);
                    }
                }
            } else {
                let src = fs::read_to_string(path).unwrap_or_else(|e| {
                    eprintln!("error reading '{}': {}", path.display(), e);
                    process::exit(1);
                });
                match crate::infer_specs::infer_file(&Program::at(path), &src, check_strength) {
                    Ok(rep) => {
                        if write_disk {
                            write_source(path, &src, &rep.annotated_source);
                        }
                        if json_flag {
                            println!("{}", crate::infer_specs::render_infer_specs_json(&rep));
                        } else {
                            println!(
                                "=== Axiom Infer-Specs: {} clause(s) inferred | proven {}/{} -> {}/{} ===",
                                rep.inferred.len(),
                                rep.proven_before,
                                rep.total_fns,
                                rep.proven_after,
                                rep.total_fns
                            );
                            if let Some(rows) = &rep.contract_strength {
                                print!("{}", crate::synth::strength::human(rows));
                            }
                            for c in &rep.inferred {
                                println!(
                                    "  ✓ [fn {}] {} {{ {} }}{}",
                                    c.fn_name,
                                    c.kind,
                                    c.clause,
                                    basis(c)
                                );
                            }
                            if !write_disk && !rep.inferred.is_empty() {
                                println!("\n{}", rep.annotated_source);
                                println!(
                                    "(pass `--write` to apply specs directly to {})",
                                    path.display()
                                );
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("infer-specs error: {}", e);
                        process::exit(1);
                    }
                }
            }
        }
        "patch" => {
            if let Some(export_out) = flag_val(args, "--export-patch") {
                let new_path = match flag_val(args, "--new") {
                    Some(p) => PathBuf::from(p),
                    None => {
                        eprintln!("--export-patch requires --new <new.ax>");
                        process::exit(1);
                    }
                };
                let old_src = fs::read_to_string(path).unwrap_or_else(|e| {
                    eprintln!("error reading '{}': {}", path.display(), e);
                    process::exit(1);
                });
                let new_src = fs::read_to_string(&new_path).unwrap_or_else(|e| {
                    eprintln!("error reading '{}': {}", new_path.display(), e);
                    process::exit(1);
                });
                match crate::migration_patch::export_migration_patch(&old_src, &new_src) {
                    Ok(patch) => {
                        let rendered = crate::migration_patch::render_migration_patch_json(&patch)
                            .unwrap_or_else(|e| {
                                eprintln!("patch serialization error: {e}");
                                process::exit(1);
                            });
                        if let Err(e) = write_output(Path::new(&export_out), &rendered) {
                            eprintln!("error writing '{}': {e}", export_out);
                            process::exit(1);
                        }
                        if json_flag {
                            println!("{rendered}");
                        } else {
                            println!(
                                "Exported {} ({} rule(s)) -> {}",
                                patch.schema,
                                patch.entries.len(),
                                export_out
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("patch export error: {e}");
                        process::exit(1);
                    }
                }
                return true;
            }
            if let Some(patch_path) = flag_val(args, "--apply-patch") {
                let patch_raw = fs::read_to_string(&patch_path).unwrap_or_else(|e| {
                    eprintln!("error reading patch '{}': {e}", patch_path);
                    process::exit(1);
                });
                let patch: crate::migration_patch::MigrationPatch =
                    serde_json::from_str(&patch_raw).unwrap_or_else(|e| {
                        eprintln!("invalid migration patch JSON '{}': {e}", patch_path);
                        process::exit(1);
                    });
                let verify_equiv = args.iter().any(|a| a == "--verify-equiv");
                let write_disk = args.iter().any(|a| a == "--write");
                match crate::migration_patch::apply_migration_patch_path(path, &patch, verify_equiv)
                {
                    Ok(rep) => {
                        if rep.committed && write_disk {
                            for (file_path, new_src) in &rep.changed_files {
                                let old_src = fs::read_to_string(file_path).unwrap_or_default();
                                write_source(Path::new(file_path), &old_src, new_src);
                            }
                        }
                        if json_flag {
                            println!(
                                "{}",
                                crate::migration_patch::render_migration_report_json(&rep).unwrap()
                            );
                        } else {
                            println!("{}", rep.summary);
                            if rep.committed && !write_disk {
                                println!("(dry-run passed; pass `--write` to persist to disk)");
                            }
                        }
                        if !rep.committed {
                            process::exit(2);
                        }
                    }
                    Err(e) => {
                        eprintln!("patch apply error: {e}");
                        process::exit(1);
                    }
                }
                return true;
            }
            let src = match fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error reading '{}': {}", path.display(), e);
                    process::exit(1);
                }
            };
            let fn_name = match flag_val(args, "--fn") {
                Some(n) => n,
                None => {
                    eprintln!("missing --fn <name>");
                    process::exit(1);
                }
            };
            let op = if let Some(body) = flag_val(args, "--body") {
                PatchOp::ReplaceBody {
                    fn_name,
                    body_src: body,
                }
            } else if let Some(cond) = flag_val(args, "--guard") {
                let ret = flag_val(args, "--ret").unwrap_or_else(|| "()".into());
                PatchOp::AddGuard {
                    fn_name,
                    cond_src: cond,
                    return_expr_src: ret,
                }
            } else {
                let hole_id = flag_val(args, "--hole").unwrap_or_else(|| "*".into());
                let expr_src = match flag_val(args, "--expr") {
                    Some(e) => e,
                    None => {
                        eprintln!("missing --expr <expr> (or --body / --guard)");
                        process::exit(1);
                    }
                };
                PatchOp::FillHole {
                    fn_name,
                    hole_id,
                    expr_src,
                }
            };
            let write_disk = args.iter().any(|a| a == "--write");
            match apply_patch(&Program::at(path), &src, &op) {
                Ok(outcome) => {
                    if outcome.committed && write_disk {
                        write_source(path, &src, &outcome.patched_source);
                    }
                    if json_flag {
                        println!("{}", render_patch_json(&outcome));
                    } else {
                        println!("{}", outcome.summary);
                        if outcome.committed && !write_disk {
                            println!("(dry-run passed; pass `--write` to persist to disk)");
                        }
                    }
                    if !outcome.committed {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("patch error: {}", e);
                    process::exit(1);
                }
            }
        }
        "fmt" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            match fmt::format_source(&src) {
                Ok(text) => print!("{text}"),
                Err(e) => {
                    eprintln!(
                        "parse error at {}:{}: {}",
                        e.span.line, e.span.col, e.message
                    );
                    process::exit(1);
                }
            }
        }
        "slice" => {
            if args.len() < 4 {
                eprintln!("usage: axiom slice <file.ax|dir> <symbol> [--budget N] [--json]");
                process::exit(1);
            }
            let target = &args[3];
            let budget = flag_val(args, "--budget")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(600);
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let slice = if flag_val(args, "--bodies").is_some() {
                Some(
                    crate::oracle::focused_slice(&ws.merged, target, budget).unwrap_or_else(
                        |err| {
                            eprintln!("slice error: {err}");
                            process::exit(1)
                        },
                    ),
                )
            } else {
                SemanticGraph::build(&ws.merged).slice(target, budget)
            };
            match slice {
                Some(slice) => {
                    if json_flag {
                        println!("{}", acp::render_slice_json(&slice));
                    } else {
                        println!(
                            "=== Axiom Context Slice: {} {} (~{}/{} tokens) ===",
                            slice.target,
                            slice.target_hash,
                            slice.estimated_tokens,
                            slice.budget_tokens
                        );
                        print!("{}", slice.slice_source);
                    }
                }
                None => {
                    eprintln!(
                        "symbol '{}' not found in module '{}'",
                        target, ws.merged.name
                    );
                    process::exit(1);
                }
            }
        }
        "holes" => {
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let check = crate::check::check_module(&ws.merged);
            if check.stopped {
                eprintln!("error: typed holes are not known until these errors are fixed:");
                for d in &check.diagnostics {
                    eprintln!(
                        "  [{}] {}:{}: {} — {}",
                        d.code, d.line, d.col, d.symbol, d.message
                    );
                }
                process::exit(2);
            }
            let live = args.iter().any(|a| a == "--live");
            let name = flag_val(args, "--fn");
            let inputs = args.iter().any(|a| a == "--inputs").then(|| {
                flag_val(args, "--inputs")
                    .and_then(|s| crate::json::parse(&s))
                    .unwrap_or_else(|| {
                        eprintln!("error: --inputs expects a JSON array of named argument objects");
                        process::exit(2);
                    })
            });
            if name.is_none() && args.iter().any(|a| a == "--fn") {
                eprintln!("error: --fn expects a function name");
                process::exit(2);
            }
            let runs =
                acp::holes::samples(&ws.merged, &check, live, name.as_deref(), inputs.as_ref())
                    .unwrap_or_else(|e| {
                        eprintln!("error: {e}");
                        process::exit(2);
                    });
            if json_flag {
                println!("{}", acp::holes::render(&check.holes, runs.as_deref()));
            } else if check.holes.is_empty() {
                println!("No typed holes found.");
            } else {
                for h in &check.holes {
                    println!(
                        "?{} in `{}` ({}:{}) expects `{}` | uses: [{}]",
                        h.id,
                        h.fn_name,
                        h.line,
                        h.col,
                        h.expected_type,
                        h.available_effects.join(", ")
                    );
                    for (n, m, t) in &h.in_scope {
                        println!("  in_scope: ({}) {}: {}", m, n, t);
                    }
                    for c in &h.ensures_clauses {
                        println!("  must satisfy: {}", c);
                    }
                }
            }
            if !json_flag && let Some(runs) = runs {
                acp::holes::print_samples(&runs);
            }
        }
        "audit" => {
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let canon = fmt::format_module(&ws.merged);
            match acp::render_audit_manifest(&canon, json_flag) {
                Ok(out) => print!("{}", out),
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            }
        }
        "migrate" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let mut from = flag_val(args, "--from").unwrap_or_else(|| "auto".into());
            let extension = path.extension().and_then(|e| e.to_str());
            if from == "auto" {
                match extension {
                    Some("py") => from = "python".into(),
                    Some("go") => from = "go".into(),
                    Some("rs") => from = "rust".into(),
                    _ => {}
                }
            }
            match migrate_to_axiom(&src, &from) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", render_migrate_json(&rep));
                    } else {
                        println!(
                            "=== Axiom Migrator: {} -> Axiom (clean={} | proven={}) ===",
                            rep.detected_lang, rep.fully_clean, rep.fully_proven
                        );
                        for n in &rep.migration_notes {
                            println!("  ✨ {}", n);
                        }
                        println!("\n{}", rep.axiom_source);
                    }
                    if !rep.fully_clean {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("migrate error: {}", e);
                    process::exit(1);
                }
            }
        }
        "pkg" => super::pkg::dispatch(path, args, json_flag),
        "trace" => {
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let rep = trace_module_counterexamples(&ws.merged);
            if json_flag {
                println!("{}", render_debug_trace_json(&rep));
            } else {
                print!("{}", render_debug_trace_human(&rep));
            }
        }
        "explain" => {
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let rep = explain_module_perf(&ws.merged);
            if json_flag {
                println!("{}", render_perf_explain_json(&rep));
            } else {
                print!("{}", render_perf_explain_human(&rep));
            }
        }
        "profile" => {
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let measure_live = !args.iter().any(|a| a == "--no-live");
            match crate::mem_profile::profile_memory_module(&ws.merged, measure_live) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::mem_profile::render_mem_profile_json(&rep));
                    } else {
                        print!("{}", crate::mem_profile::render_mem_profile_human(&rep));
                    }
                }
                Err(e) => {
                    eprintln!("profile error: {}", e);
                    process::exit(1);
                }
            }
        }
        "context-pack" => {
            let focus = flag_val(args, "--focus");
            let hops = flag_val(args, "--hops")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            let focus_only = flag_val(args, "--bodies").is_some();
            if path.is_dir() || focus.is_some() || focus_only {
                match workspace_pack(path, focus.as_deref(), hops, focus_only) {
                    Ok(pack) => {
                        if json_flag {
                            println!("{}", render_workspace_context_pack_json(&pack));
                        } else {
                            println!(
                                "=== Axiom Workspace Context Pack: `{}` (focus={:?}, hops={} | {}/{} files | {}/{} symbols | ~{} -> ~{} tokens, {:.1}x compression) ===",
                                pack.root,
                                pack.focus,
                                pack.hops,
                                pack.files_included,
                                pack.files_scanned,
                                pack.symbols_included,
                                pack.symbols_total,
                                pack.raw_tokens,
                                pack.pack_tokens,
                                pack.compression_ratio
                            );
                            print!("{}", pack.skeleton);
                        }
                    }
                    Err(e) => {
                        eprintln!("context-pack error: {}", e);
                        process::exit(1);
                    }
                }
            } else {
                let (_, module) = read_module(path).unwrap_or_else(|e| {
                    eprintln!("error: {}", e);
                    process::exit(1);
                });
                let pack = build_context_pack(&module);
                if json_flag {
                    println!("{}", render_context_pack_json(&pack));
                } else {
                    println!(
                        "=== Axiom Context Pack: `{}` ({} symbols | ~{} -> ~{} tokens, {:.1}x compression) ===",
                        pack.module_name,
                        pack.symbol_count,
                        pack.raw_tokens,
                        pack.pack_tokens,
                        pack.compression_ratio
                    );
                    print!("{}", pack.skeleton);
                }
            }
        }
        _ => return false,
    }
    true
}
