//! CLI subcommands for checking, building, full-stack splitting, serving, running, and simulating.

use super::{cert_error, flag_val, key_arg, parse_seed};
use crate::acp;
use crate::ai::recheck;
use crate::ast::{Expr, FnDef, Item, Module, TypeExpr};
use crate::backend::fast::FastModule;
use crate::backend::jit_rt::JitError;
use crate::cluster_sim::{
    ChaosConfig, render_cluster_sim_human, render_cluster_sim_json, simulate_cluster,
};
use crate::codegen_llvm::{DebugSources, compile_with_inputs};
use crate::codegen_wasm::{emit_wasi_module, emit_wasm_module, emit_wasm_module_with_str_abi};
use crate::codegen_x86_64::jit_run_native_input;
use crate::durable_sqlite::SqliteStore;
use crate::frontend::resolve::{Resolution, resolve};
use crate::runtime::{Interpreter, Outcome, Value};
use crate::server;
use crate::sim::simulate_with_replay;
use crate::smt::VerifyStatus;
use crate::tier_split::{split_fullstack, write_split_bundle};
use crate::workspace::{Origins, Sources, canonical};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

// Once names have been resolved, these commands only use the merged AST.
// Release the source texts and per-file ASTs before verification and codegen.
struct BuildInput {
    merged: Module,
    root_dir: PathBuf,
    file_count: usize,
    origins: Origins,
}

fn build_input(path: &Path, json: bool) -> BuildInput {
    input(Sources::disk().load(path), path, json)
}

fn input(
    loaded: Result<crate::workspace::LoadedWorkspace, crate::workspace::LoadError>,
    path: &Path,
    json: bool,
) -> BuildInput {
    let ws = loaded.unwrap_or_else(|e| {
        if json {
            let entry = canonical(path);
            let root = if path.is_dir() {
                &entry
            } else {
                entry.parent().unwrap_or(path)
            };
            let file = e
                .file
                .as_deref()
                .map(|p| p.strip_prefix(root).unwrap_or(p).to_string_lossy());
            println!("{}", acp::frontend_error(&e, file.as_deref()));
        } else {
            eprintln!("error: {}", e.message);
        }
        process::exit(1);
    });
    BuildInput {
        origins: ws.origins(),
        merged: ws.merged,
        root_dir: ws.root_dir,
        file_count: ws.files.len(),
    }
}

/// The CLI is a caller too. The entry's own proof assumes its preconditions, so
/// prove the zero-argument call separately before handing control to native code.
fn verify_jit_call(module: &Module, entry: &FnDef) -> Result<(), String> {
    if entry.requires.is_empty() {
        return Ok(());
    }

    let mut probe = crate::smt::with_concrete_types(module).into_owned();
    let mut caller = entry.clone();
    // '$' cannot occur in a source identifier. This probe is never emitted.
    const CALLER: &str = "$jit_entry";
    caller.name = CALLER.into();
    caller.requires.clear();
    caller.decreases = None;
    caller.ensures_bind = Some("result".into());
    caller.ensures = vec![Expr::BoolLit(true, entry.span)];
    caller.body.stmts.clear();
    caller.body.tail = Some(Box::new(Expr::Call {
        callee: entry.name.clone(),
        args: Vec::new(),
        span: entry.span,
    }));
    probe.items.push(Item::Fn(caller));
    let proof = crate::smt::verify_single_fn(&probe, CALLER)
        .ok_or_else(|| format!("unable to verify call to '{}'", entry.name))?;
    if proof.status == VerifyStatus::Proven && proof.obligations_proven > entry.requires.len() {
        return Ok(());
    }
    let reason = proof
        .counterexample
        .map(|c| c.violated_clause)
        .or(proof.note)
        .unwrap_or_else(|| proof.status.as_str().into());
    Err(format!(
        "cannot establish requires for JIT entry '{}': {reason}",
        entry.name
    ))
}

fn run_built_binary(path: &Path) {
    // A bare output name must run the file we wrote, even with an empty PATH.
    let binary = Path::new(".").join(path);
    match Command::new(&binary).status() {
        Ok(status) if status.success() => {}
        Ok(status) => process::exit(status.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("failed to run `{}`: {e}", binary.display());
            process::exit(1);
        }
    }
}

fn timed<T>(enabled: bool, stage: &str, f: impl FnOnce() -> T) -> T {
    if !enabled {
        return f();
    }
    let start = std::time::Instant::now();
    let result = f();
    eprintln!("axiom-build {stage}_us={}", start.elapsed().as_micros());
    result
}

fn fast_build<T>(
    source: Module,
    path: &Path,
    timings: bool,
    inputs: &[std::ffi::OsString],
    direct: fn(&FastModule, &Path) -> Result<T, String>,
    linked: fn(&FastModule, &Path, &[std::ffi::OsString]) -> Result<T, String>,
) -> (Result<T, String>, bool) {
    if !inputs.is_empty() {
        return (
            timed(timings, "linked", || {
                linked(&FastModule::owned_object(source), path, inputs)
            }),
            true,
        );
    }
    let (prepared, fallback, result) = timed(timings, "direct", || {
        let (prepared, fallback) = FastModule::build(source);
        let result = direct(&prepared, path);
        (prepared, fallback, result)
    });
    match result {
        Ok(result) => (Ok(result), false),
        Err(_) => (
            timed(timings, "linked", || {
                linked(&prepared.into_object(fallback), path, inputs)
            }),
            true,
        ),
    }
}

pub(super) fn dispatch_build(cmd: &str, path: &Path, args: &[String], json_flag: bool) -> bool {
    if cmd != "build" {
        return dispatch_one(cmd, path, args, json_flag, None);
    }
    let resolution = resolve(path, args).unwrap_or_else(|e| {
        eprintln!("axiom build: {e}");
        process::exit(1);
    });
    let multiple = resolution.members.len() > 1;
    if multiple && args.iter().any(|s| matches!(s.as_str(), "-o" | "--run")) {
        eprintln!("axiom build: select one workspace member for -o or --run");
        process::exit(2);
    }
    for member in &resolution.members {
        let mut options = args.to_owned();
        if multiple {
            let output = if matches!(flag_val(args, "--target").as_deref(), Some("wasm" | "wasi")) {
                "app.wasm"
            } else {
                "app"
            };
            options.extend(["-o".into(), member.join(output).display().to_string()]);
        }
        dispatch_one(cmd, member, &options, json_flag, Some(&resolution));
    }
    true
}

fn dispatch_one(
    cmd: &str,
    path: &Path,
    args: &[String],
    json_flag: bool,
    resolution: Option<&Resolution>,
) -> bool {
    match cmd {
        "check" => {
            use crate::ai::syntax_fix;
            use crate::synth::strength;
            let check_strength = args.iter().any(|a| a == "--strength");
            // The daemon only speaks the ordinary proof protocol.
            #[cfg(unix)]
            if let Some(sock) = flag_val(args, "--daemon").filter(|_| !check_strength) {
                let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                let req = format!(
                    "{{\"cmd\":\"check\",\"path\":{}}}",
                    crate::util::json::esc(&abs.to_string_lossy())
                );
                if let Some(reply) = crate::daemon::try_query_daemon(Path::new(&sock), &req) {
                    print!("{reply}");
                    if reply.contains("\"ok\":false") {
                        process::exit(2);
                    }
                    return true;
                }
            }
            let loaded = Sources::disk().load(path);
            let spellings = loaded.as_ref().map(|ws| {
                let root = canonical(&ws.root_dir.join("."));
                let found = ws.old_spellings().into_iter().map(|(file, s)| {
                    let file = file.strip_prefix(&root).unwrap_or(&file);
                    (file.display().to_string(), s)
                });
                found.collect::<Vec<_>>()
            });
            let spellings = spellings.unwrap_or_default();
            let ws = input(loaded, path, json_flag);
            let incremental = args.iter().any(|a| a == "--incremental");
            if incremental {
                let (mut rep, stats) = crate::incremental::check_at(&ws.merged, &ws.root_dir);
                let rechecks = recheck::recheck(&ws.merged, &mut rep.verifications);
                let proven = rep
                    .verifications
                    .iter()
                    .filter(|v| v.status == VerifyStatus::Proven)
                    .count();
                let failed_cnt = rep
                    .verifications
                    .iter()
                    .filter(|v| v.status.blocks_codegen())
                    .count();
                let failed = rep.tier0.has_errors() || failed_cnt > 0;
                let rows = check_strength.then(|| strength::assess(&ws.merged, &rep.verifications));
                if json_flag {
                    let base = format!(
                        "{{\"ok\":{},\"module\":{},\"files\":{},\"tier0_errors\":{},\"proven\":{},\"failed\":{},\"proof_coverage\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{},\"proof_rechecks\":{}}}",
                        !failed,
                        crate::util::json::esc(&ws.merged.name),
                        ws.file_count,
                        rep.tier0.diagnostics.len(),
                        proven,
                        failed_cnt,
                        acp::proof_coverage(&rep.verifications),
                        rep.cache_hits,
                        rep.z3_invocations,
                        rep.early_cutoffs,
                        stats.elapsed_us,
                        recheck::render_json(&rechecks)
                    );
                    println!("{}", strength::append_json(base, rows.as_deref()));
                    if failed {
                        process::exit(2);
                    }
                    return true;
                }
                println!(
                    "=== Axiom Incremental Check: module `{}` ({} files) ===",
                    ws.merged.name, ws.file_count
                );
                println!(
                    "  Time: {:.2} ms | Z3 runs: {} | Cache hits: {} | Early cutoffs: {}",
                    stats.elapsed_us as f64 / 1000.0,
                    rep.z3_invocations,
                    rep.cache_hits,
                    rep.early_cutoffs
                );
                if rep.tier0.has_errors() {
                    for d in &rep.tier0.diagnostics {
                        let place = ws.origins.at(&d.symbol, d.line, d.col);
                        println!("  ✗ [{}] {place}: {}", d.code, d.message);
                    }
                    process::exit(2);
                }
                for v in &rep.verifications {
                    println!(
                        "  {}  {} ({}/{} obligations) — {}",
                        v.status.badge(),
                        v.fn_name,
                        v.obligations_proven,
                        v.obligations_checked,
                        v.note.as_deref().unwrap_or("")
                    );
                    if let Some(runs) = rechecks.iter().find(|r| r.fn_name == v.fn_name) {
                        println!("      recheck: {}", runs.human());
                    }
                    if let Some(ce) = &v.counterexample {
                        println!("      violated: {}", ce.violated_clause);
                    }
                }
                if let Some(rows) = rows {
                    print!("{}", strength::human(&rows));
                }
                if failed {
                    process::exit(2);
                }
                return true;
            }

            let no_cache = args.iter().any(|a| a == "--no-cache");
            let mut report = if no_cache {
                acp::analyze_module(&ws.merged)
            } else {
                acp::analyze_module_with_disk_cache(&ws.merged, &ws.root_dir).0
            };
            report.origins = ws.origins;
            report.recheck(&ws.merged);
            let rows = check_strength.then(|| strength::assess(&ws.merged, &report.tier1));
            if json_flag {
                let json = strength::append_json(acp::render_check_json(&report), rows.as_deref());
                println!("{}", syntax_fix::append_warnings(json, &spellings));
            } else {
                if ws.file_count > 1 {
                    println!("Loaded multi-file workspace ({} modules)", ws.file_count);
                }
                print!("{}", acp::render_check_human(&report));
                if let Some(rows) = rows {
                    print!("{}", strength::human(&rows));
                }
                print!("{}", syntax_fix::warnings(&spellings));
            }
            let failed = !report.allows_codegen();
            if failed {
                process::exit(2);
            }
        }
        "build" => {
            let fast_flag = args.iter().any(|a| a == "--fast");
            let target = flag_val(args, "--target");
            if fast_flag && target.is_some() {
                eprintln!("axiom build: --fast and --target exclude each other");
                process::exit(2);
            }
            let timings = std::env::var_os("AXIOM_BUILD_TIMINGS").as_deref()
                == Some(std::ffi::OsStr::new("1"));
            let embed_debug = args.iter().any(|a| a == "--debug");
            let (ws, debug_sources) = timed(timings, "workspace", || {
                let loaded = Sources::disk().load_resolved(path, resolution);
                let debug = loaded
                    .as_ref()
                    .ok()
                    .filter(|_| embed_debug)
                    .map(|ws| DebugSources {
                        entry: ws.entry().0.clone(),
                        modules: ws
                            .files
                            .iter()
                            .map(|(name, (file, _, _))| (name.clone(), file.clone()))
                            .collect(),
                    });
                (input(loaded, path, false), debug)
            });
            let no_cache = args.iter().any(|a| a == "--no-cache");
            let checks = timed(timings, "verify", || {
                if no_cache {
                    acp::Verification::check(&ws.merged)
                } else {
                    let (tier0, tier1, _) =
                        crate::incremental::verify_module_with_disk_cache(&ws.merged, &ws.root_dir);
                    acp::Verification { tier0, tier1 }
                }
            });
            if !checks.allows_codegen() {
                let mut report = checks.into_report(&ws.merged);
                report.origins = ws.origins;
                print!("{}", acp::render_check_human(&report));
                eprintln!(
                    "Build aborted: resolve verification errors or run unsupported contracts in the interpreter."
                );
                process::exit(2);
            }

            let cert_flag = args.iter().any(|a| a == "--cert");
            let target = if fast_flag && cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                "x86_64-fast".into()
            } else if fast_flag {
                "arm64-fast".into()
            } else {
                target.unwrap_or_else(|| "native".into())
            };
            if target.ends_with("-unknown-none") {
                let object = args.iter().any(|s| s == "--object");
                let llvm = args.iter().any(|s| s == "--emit-llvm");
                let default = if llvm {
                    "app.ll"
                } else if object {
                    "app.o"
                } else {
                    "app.elf"
                };
                let output = PathBuf::from(flag_val(args, "-o").unwrap_or_else(|| default.into()));
                let script = flag_val(args, "--linker-script").map(PathBuf::from);
                if let Err(err) = crate::backend::bare::build(
                    &ws.merged,
                    &target,
                    &output,
                    script.as_deref(),
                    object,
                    llvm,
                ) {
                    eprintln!("axiom build: {err}");
                    process::exit(2);
                }
                return true;
            }
            let mut inputs = Vec::new();
            for pair in args.windows(2).filter(|p| p[0] == "--link-object") {
                let path = Path::new(&pair[1]);
                if !matches!(path.extension().and_then(|s| s.to_str()), Some("o" | "a"))
                    || !path.is_file()
                {
                    eprintln!("--link-object requires an existing .o or .a file");
                    process::exit(2);
                }
                // Absolute paths cannot be interpreted as Clang options or response files.
                inputs.push(
                    std::path::absolute(path)
                        .unwrap_or_else(|e| {
                            eprintln!("--link-object: {e}");
                            process::exit(2);
                        })
                        .into_os_string(),
                );
            }
            for pair in args.windows(2).filter(|p| p[0] == "--link-lib") {
                let lib = &pair[1];
                if lib.is_empty()
                    || !lib
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-+.".contains(&b))
                {
                    eprintln!("--link-lib requires a library name");
                    process::exit(2);
                }
                inputs.push(format!("-l{lib}").into());
            }
            let host_fast = match target.as_str() {
                "arm64-fast" => cfg!(all(target_os = "macos", target_arch = "aarch64")),
                "x86_64-fast" => cfg!(all(target_os = "linux", target_arch = "x86_64")),
                _ => false,
            };
            let adapters = if (target == "native" || host_fast)
                && !matches!(
                    flag_val(args, "--emit").as_deref(),
                    Some("component" | "static")
                )
                && !args.iter().any(|a| a == "--emit-ssa")
            {
                let graph = resolution
                    .expect("build resolved the workspace")
                    .for_member(path);
                super::native::Plan::load(graph, args).unwrap_or_else(|e| {
                    eprintln!("axiom build: {e}");
                    process::exit(2);
                })
            } else {
                super::native::Plan::default()
            };
            if let Some(kind) = flag_val(args, "--emit") {
                let output = PathBuf::from(flag_val(args, "-o").expect("validated --emit output"));
                let exports: Vec<_> = args
                    .windows(2)
                    .filter(|pair| pair[0] == "--export")
                    .map(|pair| pair[1].clone())
                    .collect();
                let _objects = adapters.compile(false, &mut inputs).unwrap_or_else(|e| {
                    eprintln!("axiom build: {e}");
                    process::exit(2);
                });
                build_library(&ws.merged, &kind, &exports, &output, &inputs).unwrap_or_else(
                    |error| {
                        eprintln!("axiom build: {error}");
                        process::exit(2);
                    },
                );
                println!("Built {kind} `{}`", output.display());
                return true;
            }
            if (!inputs.is_empty() || !adapters.is_empty())
                && ((target != "native" && !host_fast)
                    || cert_flag
                    || args.iter().any(|a| a == "--emit-ssa"))
            {
                eprintln!(
                    "extra linker inputs require a native or host --fast build without --cert or --emit-ssa"
                );
                process::exit(2);
            }
            let signing_key = key_arg(args, "--sign-key")
                .map(|bytes| ed25519_dalek::SigningKey::from_bytes(&bytes));
            if signing_key.is_some() && !cert_flag {
                cert_error("--sign-key requires --cert");
            }
            if cert_flag && !matches!(target.as_str(), "x86_64-fast" | "arm64-fast" | "native") {
                cert_error("unsupported certificate target");
            }
            let proven: BTreeSet<String> = checks
                .tier1
                .iter()
                .filter(|v| v.status == VerifyStatus::Proven)
                .map(|v| v.fn_name.clone())
                .collect();
            let certificate = cert_flag.then(|| checks.into_report(&ws.merged));
            let certify = |binary: &Path, source: Option<&Module>| {
                if let Some(report) = &certificate {
                    let c = crate::ai::cert::embed_with_key(
                        binary,
                        source.expect("certificate requires the original module"),
                        report,
                        &target,
                        signing_key.as_ref(),
                    )
                    .unwrap_or_else(|e| cert_error(e));
                    println!(
                        "  Embedded {} certificate (Z3 proven={} | caps=[{}])",
                        if signing_key.is_some() {
                            "Ed25519 signed"
                        } else {
                            "unsigned integrity-only"
                        },
                        c.z3_proven_fns.len(),
                        c.capabilities_allowed.join(", ")
                    );
                }
            };
            let metadata = (matches!(target.as_str(), "x86_64-fast" | "arm64-fast")
                && (embed_debug || cert_flag))
                .then(|| ws.merged.clone());
            let objects = adapters
                .compile(embed_debug, &mut inputs)
                .unwrap_or_else(|e| {
                    eprintln!("axiom build: {e}");
                    process::exit(1);
                });
            let linker = if inputs.is_empty() {
                "built-in linker"
            } else {
                "system linker"
            };
            if target == "x86_64-fast" {
                let out_bin = flag_val(args, "-o")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(format!("./{}_x64", ws.merged.name)));
                let run_after = args.iter().any(|a| a == "--run");
                let (built_res, used_obj_link) = fast_build(
                    ws.merged,
                    &out_bin,
                    timings,
                    &inputs,
                    crate::codegen_x86_64::emit_direct,
                    crate::codegen_x86_64::emit_linked,
                );
                drop(objects);
                match built_res {
                    Ok(res) => {
                        if embed_debug {
                            let dmap = crate::ai::debug_map::build_debug_map_with_pcs(
                                metadata.as_ref().expect("debug map requires source"),
                                &path.display().to_string(),
                                "x86_64",
                                &res.fn_pc_ranges,
                            );
                            let _ = crate::ai::debug_map::embed_debug_map_in_binary(
                                &res.bin_path,
                                &dmap,
                            );
                        }
                        if used_obj_link {
                            println!(
                                "⚡ Built Direct Linux x86_64 ELF64 ({linker}) `{}` in {:.3} ms (ZERO LLVM codegen!)",
                                res.bin_path.display(),
                                res.compile_us as f64 / 1000.0
                            );
                        } else {
                            println!(
                                "⚡ Built Direct Linux x86_64 ELF64 `{}` in {:.3} ms (ZERO LLVM/gcc/ld/libc!)",
                                res.bin_path.display(),
                                res.compile_us as f64 / 1000.0
                            );
                        }
                        println!(
                            "  Code: {} bytes | ELF64: {} bytes | Z3 O(1) loops: {} | O(log n) fast-pow: {} | SSE2 SIMD loops: {}",
                            res.code_bytes,
                            res.elf_bytes,
                            res.opt_stats.closed_form_loops_synthesized,
                            res.opt_stats.matrix_fast_pow_synthesized,
                            res.simd_loops_vectorized
                        );
                        certify(&res.bin_path, metadata.as_ref());
                        if run_after {
                            println!("--- Running direct x86_64 binary ---");
                            run_built_binary(&res.bin_path);
                        }
                    }
                    Err(e) => {
                        eprintln!("x86_64-fast build error: {}", e);
                        process::exit(1);
                    }
                }
                return true;
            }
            if target == "arm64-fast" {
                let out_bin = flag_val(args, "-o")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(format!("./{}", ws.merged.name)));
                let run_after = args.iter().any(|a| a == "--run");
                let (built_res, used_obj_link) = fast_build(
                    ws.merged,
                    &out_bin,
                    timings,
                    &inputs,
                    crate::codegen_arm64::emit_direct,
                    crate::codegen_arm64::emit_linked,
                );
                drop(objects);
                match built_res {
                    Ok(res) => {
                        if embed_debug {
                            let dmap = crate::ai::debug_map::build_debug_map_with_pcs(
                                metadata.as_ref().expect("debug map requires source"),
                                &path.display().to_string(),
                                "arm64",
                                &res.fn_pc_ranges,
                            );
                            let _ = crate::ai::debug_map::embed_debug_map_in_binary(
                                &res.bin_path,
                                &dmap,
                            );
                        }
                        if used_obj_link {
                            println!(
                                "⚡ Built Direct ARM64 Mach-O ({linker}) `{}` in {:.3} ms (ZERO LLVM codegen!)",
                                res.bin_path.display(),
                                res.compile_us as f64 / 1000.0
                            );
                        } else {
                            println!(
                                "⚡ Built Direct ARM64 Mach-O `{}` in {:.3} ms (ZERO LLVM/clang/ld/codesign!)",
                                res.bin_path.display(),
                                res.compile_us as f64 / 1000.0
                            );
                        }
                        println!(
                            "  Instructions: {} | Mach-O: {} bytes | Z3 O(1) loops: {} | O(log n) fast-pow: {} | auto-@memo: {} | inlined: {} | NEON SIMD loops: {} | fn-cache hits: {}",
                            res.insn_count,
                            res.macho_bytes,
                            res.opt_stats.closed_form_loops_synthesized,
                            res.opt_stats.matrix_fast_pow_synthesized,
                            res.opt_stats.auto_memoized_fns,
                            res.inlined_calls,
                            res.simd_loops_vectorized,
                            res.fn_cache_hits
                        );
                        certify(&res.bin_path, metadata.as_ref());
                        if run_after {
                            println!("--- Running direct ARM64 binary ---");
                            run_built_binary(&res.bin_path);
                        }
                    }
                    Err(e) => {
                        eprintln!("fast arm64 build error: {}", e);
                        process::exit(1);
                    }
                }
                return true;
            }
            if target == "wasm" || target == "wasi" {
                let str_abi = args.iter().any(|a| a == "--str-abi");
                let out_wasm = flag_val(args, "-o")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(format!("./{}.wasm", ws.merged.name)));
                let wasm_res = if target == "wasi" {
                    emit_wasi_module(&ws.merged)
                } else if str_abi {
                    emit_wasm_module_with_str_abi(&ws.merged, &BTreeMap::new())
                } else {
                    emit_wasm_module(&ws.merged, &BTreeMap::new())
                };
                match wasm_res {
                    Ok(res) => {
                        if let Err(e) = fs::write(&out_wasm, &res.bytes) {
                            eprintln!("failed writing wasm: {}", e);
                            process::exit(1);
                        }
                        let label = if target == "wasi" {
                            "WASI preview1"
                        } else {
                            "WebAssembly 1.0"
                        };
                        println!(
                            "✓ Built {} binary `{}` ({} bytes) | exports: {:?} | simd-loops: {}",
                            label,
                            out_wasm.display(),
                            res.bytes.len(),
                            res.exported_fns,
                            res.simd_loops_vectorized
                        );
                    }
                    Err(e) => {
                        eprintln!("{} build error: {}", target, e);
                        process::exit(1);
                    }
                }
                return true;
            }

            if args.iter().any(|a| a == "--emit-ssa") {
                let mut m_ssa = ws.merged.clone();
                let _ = crate::mono::specialize_module(&mut m_ssa);
                let ssa_mod = crate::ssa::lower_and_optimize_module(&m_ssa);
                print!("{}", ssa_mod.dump());
                return true;
            }

            let out_bin = flag_val(args, "-o")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("./{}", ws.merged.name)));
            let emit_ll = args.iter().any(|a| a == "--emit-llvm");
            let run_after = args.iter().any(|a| a == "--run");

            let result = compile_with_inputs(
                &ws.merged,
                &proven,
                &out_bin,
                emit_ll,
                debug_sources.as_ref(),
                &inputs,
            );
            drop(objects);
            match result {
                Ok(res) => {
                    println!(
                        "✓ Built native {} binary `{}` in {} ms{}",
                        std::env::consts::ARCH,
                        res.bin_path.display(),
                        res.compile_ms,
                        if embed_debug { " (DWARF -g)" } else { "" }
                    );
                    println!(
                        "  SoA Columnar Tables: [{}] | Range analysis: {} overflow checks elided, {} runtime-guarded",
                        res.soa_tables.join(", "),
                        res.elided_overflow_checks,
                        res.guarded_overflow_checks
                    );
                    println!(
                        "  E-Graph Optimizer: {} exprs | {} O(1) loops | {} O(log n) fast-pow | {} auto-@memo | {} auto-GPU loops | {} GPU fusions | {} map-reduce | {} Z3 proofs | Metal: [{}]",
                        res.opt_stats.exprs_optimized,
                        res.opt_stats.closed_form_loops_synthesized,
                        res.opt_stats.matrix_fast_pow_synthesized,
                        res.opt_stats.auto_memoized_fns,
                        res.opt_stats.auto_gpu_loops_offloaded,
                        res.opt_stats.gpu_kernels_fused,
                        res.opt_stats.map_reduce_fusions,
                        res.opt_stats.translation_validations_proven,
                        res.metal_kernels.join(", ")
                    );
                    if embed_debug && cfg!(target_os = "macos") {
                        println!("  DWARF 5 symbols: {}.dSYM", res.bin_path.display());
                    }
                    if emit_ll {
                        println!("  LLVM IR written to: {}", res.ll_path.display());
                    }
                    certify(&res.bin_path, Some(&ws.merged));
                    if run_after {
                        println!("--- Running native binary ---");
                        run_built_binary(&res.bin_path);
                    }
                }
                Err(e) => {
                    eprintln!("build error: {}", e);
                    process::exit(1);
                }
            }
        }
        "split" => {
            let ws = build_input(path, false);
            let out_dir = flag_val(args, "-o")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("./dist_{}", ws.merged.name)));
            match split_fullstack(&ws.merged) {
                Ok(bundle) => {
                    if let Err(e) = write_split_bundle(&bundle, &out_dir) {
                        eprintln!("split write error: {}", e);
                        process::exit(1);
                    }
                    println!(
                        "✓ Multi-Tier Full-Stack Split complete -> `{}/`",
                        out_dir.display()
                    );
                    println!(
                        "  - server.ax         ({} RPC endpoints auto-extracted, secret_leak_checked=true)",
                        bundle.rpc_endpoints.len()
                    );
                    println!(
                        "  - client.wasm       ({} bytes, exports: {:?})",
                        bundle.client_wasm.len(),
                        bundle.client_exports
                    );
                    println!("  - schema.sql        (SQLite durable DDL)");
                    println!("  - rpc_manifest.json + client_bridge.mjs");
                }
                Err(e) => {
                    eprintln!("split error: {}", e);
                    process::exit(2);
                }
            }
        }
        "serve" => {
            let ws = build_input(path, false);
            let port = flag_val(args, "--port")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(8787);
            let db_path = flag_val(args, "--db")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("./{}_durable.db", ws.merged.name)));
            if let Err(e) = server::serve_blocking(&ws.merged, &db_path, port, true) {
                eprintln!("serve error: {}", e);
                process::exit(1);
            }
        }
        "run" => {
            let jit_flag = args.iter().any(|a| a == "--jit");
            let mut names = args.iter().enumerate().skip(3).filter_map(|(i, arg)| {
                if arg == "--fn" {
                    Some(args.get(i + 1).map_or("", String::as_str))
                } else {
                    arg.strip_prefix("--fn=")
                }
            });
            let fn_name = names.next().unwrap_or("main").to_owned();
            if fn_name.is_empty() || fn_name.starts_with('-') || names.next().is_some() {
                eprintln!("--fn requires a function name and may only be given once");
                process::exit(1);
            }
            let explicit_seed = flag_val(args, "--seed").map(|s| parse_seed(&s));
            let seed = explicit_seed.unwrap_or(0xA10_0000_0001);
            let db_opt = flag_val(args, "--db").map(PathBuf::from);
            let ws = build_input(path, false);
            let report = acp::Verification::check(&ws.merged);
            let rejected = if jit_flag {
                !report.allows_codegen()
            } else {
                report.tier0.has_errors()
                    || report
                        .tier1
                        .iter()
                        .any(|v| v.status == VerifyStatus::ProofFailed)
            };
            if rejected {
                print!(
                    "{}",
                    acp::render_check_human(&report.into_report(&ws.merged))
                );
                process::exit(2);
            }
            if jit_flag && db_opt.is_some() {
                eprintln!("--db requires the interpreter. Remove --jit to persist changes.");
                process::exit(1);
            }
            if jit_flag {
                let entry = crate::backend::jit_entry(&ws.merged, &fn_name).unwrap_or_else(|e| {
                    eprintln!("JIT error: {e}");
                    process::exit(1);
                });
                if let Err(e) = verify_jit_call(&ws.merged, entry) {
                    eprintln!("JIT error: {e}");
                    process::exit(2);
                }
                let _virtual_hal =
                    explicit_seed.map(crate::backend::jit_rt::VirtualHalGuard::enter);
                let unit = matches!(entry.ret_ty, TypeExpr::Unit)
                    || matches!(entry.ret_ty, TypeExpr::Named(_))
                        && crate::verify::expr_ty::DeclaredTypes::of(&ws.merged)
                            .resolve(&entry.ret_ty)
                            == &TypeExpr::Unit;
                drop(report);
                match jit_run_native_input(Cow::Owned(ws.merged), &fn_name) {
                    Ok(res) => {
                        let seed_tag = explicit_seed
                            .map(|s| format!(" | virtual-hal=0x{s:016x}"))
                            .unwrap_or_default();
                        println!(
                            "⚡ [Axiom Native Zero-Disk JIT | compile={:.3} ms | exec={:.3} µs | total={:.3} ms | insns={} | simd-loops={} | fn-cache hits={}{}] => {}",
                            res.compile_us as f64 / 1000.0,
                            res.exec_ns as f64 / 1000.0,
                            res.total_us as f64 / 1000.0,
                            res.insn_count,
                            res.simd_loops_vectorized,
                            res.fn_cache_hits,
                            seed_tag,
                            if unit {
                                "()".into()
                            } else {
                                res.value.display()
                            }
                        );
                    }
                    Err(JitError::Exit(status)) => process::exit(status),
                    Err(e) => {
                        eprintln!("JIT error: {}", e);
                        process::exit(1);
                    }
                }
                return true;
            }
            let mut interp = Interpreter::new(&ws.merged, seed);
            if explicit_seed.is_none() {
                interp.world.use_real_outside();
            }
            let store_opt = if let Some(ref db_p) = db_opt {
                let s = SqliteStore::open(db_p).unwrap_or_else(|e| {
                    eprintln!("sqlite open error: {}", e);
                    process::exit(1);
                });
                s.ensure_schema(&ws.merged)
                    .and_then(|_| s.load_into_world(&ws.merged, &mut interp.world))
                    .unwrap_or_else(|e| {
                        eprintln!("sqlite initialization failed: {e}");
                        process::exit(1);
                    });
                Some(s)
            } else {
                None
            };

            interp.world.live_console = true;
            let outcome = interp.run_entry(&fn_name, &mut []);
            if let (Outcome::Value(_) | Outcome::Exit(_), Some(s)) = (&outcome, &store_opt)
                && let Err(e) = s.sync_from_world(&ws.merged, &interp.world)
            {
                eprintln!("sqlite persistence failed: {e}");
                process::exit(1);
            }
            match outcome {
                Outcome::Value(val) => {
                    println!(
                        "[Deterministic World sim://0x{:016x} | steps={} | audit_entries={}] => {}",
                        seed,
                        interp.world.steps,
                        interp.world.audit_log.len(),
                        match val {
                            Value::Key(_, id) => id.to_string(),
                            _ => val.display(),
                        }
                    );
                }
                Outcome::Exit(status) => process::exit(status as i32),
                Outcome::Fault(fault) | Outcome::Rejected(fault) => {
                    eprintln!(
                        "[Deterministic Fault at sim://0x{:016x}] {}",
                        seed,
                        fault.display()
                    );
                    process::exit(1);
                }
                Outcome::Inconclusive(fault) => {
                    eprintln!(
                        "[Inconclusive at sim://0x{seed:016x}] {} after {} steps; `--jit` has no limit",
                        fault.display(),
                        interp.world.max_steps
                    );
                    process::exit(3);
                }
            }
        }
        "sim" => {
            let seeds = flag_val(args, "--seeds")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(300);
            let replay = flag_val(args, "--seed");
            let jit_flag = args.iter().any(|a| a == "--jit");
            let ws = build_input(path, false);
            let reps = acp::accept(&ws.merged)
                .and_then(|()| simulate_with_replay(&ws.merged, seeds, replay.as_deref(), jit_flag))
                .unwrap_or_else(|e| {
                    eprintln!("sim error: {e}");
                    process::exit(1)
                });
            if json_flag {
                println!("{}", acp::render_sim_json(&reps));
            } else {
                print!("{}", acp::render_sim_human(&reps));
            }
            if reps.iter().any(|r| r.status == "SIM_FAILED") {
                process::exit(2);
            }
            if reps.iter().any(|r| r.status == "SIM_INCONCLUSIVE") {
                process::exit(3);
            }
        }
        "cluster-sim" => {
            let num_nodes = flag_val(args, "--nodes")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(3);
            let seeds = flag_val(args, "--seeds")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(150);
            let drop_pct = flag_val(args, "--drop-pct")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(15);
            let dup_pct = flag_val(args, "--dup-pct")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(20);
            let replay = flag_val(args, "--seed");
            let ws = build_input(path, false);
            let cfg = ChaosConfig {
                num_nodes,
                seeds,
                drop_pct,
                dup_pct,
                fixed_seed: None,
            };
            match acp::accept(&ws.merged)
                .and_then(|()| cfg.with_replay(replay.as_deref()))
                .and_then(|cfg| simulate_cluster(&ws.merged, cfg))
            {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", render_cluster_sim_json(&rep));
                    } else {
                        print!("{}", render_cluster_sim_human(&rep));
                    }
                    match rep.status.as_str() {
                        "CLUSTER_VERIFIED" => {}
                        "CLUSTER_BUG_FOUND" => process::exit(2),
                        _ => process::exit(3),
                    }
                }
                Err(e) => {
                    eprintln!("cluster-sim error: {}", e);
                    process::exit(1);
                }
            }
        }
        _ => return false,
    }
    true
}

fn build_library(
    module: &Module,
    kind: &str,
    exports: &[String],
    output: &Path,
    inputs: &[std::ffi::OsString],
) -> Result<(), String> {
    use crate::backend::{embed_component, embed_native};

    if kind != "shared" && !inputs.is_empty() {
        return Err(format!("--emit {kind} does not accept extra linker inputs"));
    }
    let sidecar = if kind == "component" { "wit" } else { "h" };
    if output
        .extension()
        .is_some_and(|ext| ext == sidecar || ext == "ax")
    {
        return Err(format!(
            "choose an output distinct from the .ax source and .{sidecar} interface"
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for name in exports {
        if !seen.insert(name) {
            return Err(format!("duplicate --export '{name}'"));
        }
        let function = module
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == *name => Some(f),
                _ => None,
            })
            .ok_or_else(|| format!("unknown export '{name}': expected a defined function"))?;
        if name == "main" || function.is_priv || !function.type_params.is_empty() {
            return Err(format!(
                "cannot export '{name}': expected a non-private, non-generic function other than main"
            ));
        }
        // Foreign callers cannot discharge the assumptions used to verify this body.
        if !function.requires.is_empty() {
            return Err(format!(
                "cannot export '{name}' with requires clauses: validate inputs inside a wrapper"
            ));
        }
    }
    match kind {
        "component" => embed_component::build(module, exports, output),
        "shared" | "static" => {
            embed_native::build(module, exports, output, kind == "static", inputs)
        }
        _ => unreachable!("validated --emit kind"),
    }
}
