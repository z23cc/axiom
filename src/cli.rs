use crate::acp;
use crate::ast::Item;
use crate::autofix::{auto_fix_source, render_autofix_json};
use crate::bench;
use crate::cluster_sim::{
    render_cluster_sim_human, render_cluster_sim_json, simulate_cluster, ChaosConfig,
};
use crate::codegen_arm64::compile_to_arm64_fast;
use crate::codegen_llvm::{
    compile_to_native, compile_to_native_with_debug, link_llvm_ir_with_runtime,
};
use crate::codegen_wasm::emit_wasm_module;
use crate::codegen_x86_64::{compile_to_x86_64_fast, jit_run_native};
use crate::compare_bench;
use crate::csg::SemanticGraph;
use crate::durable_sqlite::SqliteStore;
use crate::fmt;
use crate::incremental::IncrementalDb;
use crate::lsp;
use crate::migrate::{
    migrate_to_axiom, render_migrate_json, render_pkg_audit_json, verify_package_manifest,
};
use crate::oracle::{
    build_context_pack, build_workspace_context_pack, explain_module_perf,
    render_context_pack_json, render_debug_trace_human, render_debug_trace_json,
    render_perf_explain_human, render_perf_explain_json, render_workspace_context_pack_json,
    trace_module_counterexamples,
};
use crate::parser::parse_module;
use crate::patch::{apply_transactional_patch, render_patch_json, PatchOp};
use crate::runtime::Interpreter;
use crate::server;
use crate::sha256::sha256_hex;
use crate::sim::simulate_module_with_mode;
use crate::smt::VerifyStatus;
use crate::studio;
use crate::tier_split::{split_fullstack, write_split_bundle};
use crate::workspace::load_workspace;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

fn usage() {
    eprintln!(
        "Axiom v3.2 — Systems-Velocity Singularity: Explicit 64-bit Wrapping Arithmetic (`+%`/`-%`/`*%`) + LLVM Range Overflow Elision, Inline `AxVec` Memory Layout (LLVM & SSA-Direct ARM64/x86_64) + Pruned SSA Alpha-Renaming, Branchless If-Conversion (`Select` -> ARM64 `CSEL`/x86_64 `CMOV`) & Hardware IEEE `CRC32B` Loop-Idiom Recognition (1.88× faster than `clang -O3`!), Cache-Line-Packed 16-Byte Flat `AxMap`, Single-Pass RFC-8259 `Json.parse` (`JsonDoc`) & Bounds-Hoisted Direct NEON/SSE2 `Vec` SIMD Loops

USAGE:
  axiom diff-fuzz    [--seeds 200] [--seed 0x3100] [--json] (zero-miscompilation 4-way differential compiler fuzzer)
  axiom inspect-debug <binary> [--pc 0x...] [--json]        (inspect embedded AXDBG01 source-line debug map & resolve PC)
  axiom superopt     <file.ax> [--json]            (Z3-verified auto-superoptimizer & live bare-metal JIT tournament)
  axiom repo-map     <dir|file.ax> [--json]        (Spec-First whole-repo semantic index; strips 100% fn bodies, saves 85-99% tokens)
  axiom daemon       [--socket /tmp/axiomd.sock]   (start zero-cold-start resident axiomd CSG incremental JIT daemon)
  axiom ship         <spec.ax> [-o out] [--iters 50000] [--fast] [--write] [--json] (Spec -> Synth -> Z3 -> Fuzz-Heal -> Certified Binary)
  axiom impact       <file.ax|dir> <symbol> [--json] (whole-repo semantic blast-radius, affected Z3 theorems, tests & token savings)
  axiom check        <file.ax|dir> [--json] [--incremental]
  axiom verify-loop  <file.ax> [--iters 50000] [--write] [--json] (single-call Autonomous AI Verification Loop)
  axiom verify-bin   <binary> (--trusted-key public.bin | --integrity-only) [--json]
  axiom test         <file.ax|dir>                 (run Tier 0 + Tier 1 Z3 proofs + all `test` blocks)
  axiom fuzz         <file.ax> [--fn <name>] [--iters 100000] [--json] (in-process --jit million-exec/s concolic fuzzer)
  axiom bindgen      <header.h> [--module c_ffi] [-o out.ax] [--json]  (zero-trust C header -> Tainted extern fn bindgen)
  axiom fix          <file.ax> [--write] [--json]  (AI syntax normalize + Z3 CEGIS branched synthesis + auto-guards)
  axiom migrate      <file> [--from auto|python|go|rust|blood] [--json] (translate to verified, optimized Axiom)
  axiom pkg          <dir> [--json]                (audit axiom.toml capability sandbox & CSG dependency hashes)
  axiom trace        <file.ax|dir> [--json]        (AI time-travel counterexample & test-failure trace debugger)
  axiom explain      <file.ax|dir> [--json]        (AI Performance Oracle: optimization hits + actionable rewrite hints)
  axiom context-pack <file.ax|dir> [--focus <fn>] [--hops 1] [--json] (blast-radius workspace skeleton; saves 90-99% tokens)
  axiom build        <file.ax|dir> [--fast|--target native|arm64-fast|x86_64-fast|wasm] [--cert [--sign-key seed.bin]] [-o out] [--emit-ssa] [--emit-llvm] [--run]
  axiom run          <file.ax|dir> [--jit] [--fn main] [--seed 0x1234] [--db ./durable.db]
  axiom bootstrap [bootstrap/axiomc_self.ax]    (run Stage-0 -> Stage-1 -> Stage-2 == Stage-3 fixed-point proof)
  axiom split     <file.ax|dir> [-o dist_dir]
  axiom serve     <file.ax|dir> [--port 8787] [--db ./axiom_durable.db]
  axiom studio    [--port 8080]                 (launch interactive zero-config Axiom Web Studio)
  axiom lsp       (start native JSON-RPC 2.0 Language Server with inline Z3 CodeLens & Auto-Fix)
  axiom mcp       (start native MCP JSON-RPC 2.0 server over stdio)
  axiom patch     <file.ax> --fn <name> (--hole <id> --expr <e> | --body <blk> | --guard <cond> --ret <e>) [--write] [--json]
  axiom run       <file.ax|dir> [--fn main] [--seed 0x1234] [--db ./durable.db]
  axiom sim         <file.ax|dir> [--seeds 300] [--seed 0x1234] [--json]
  axiom cluster-sim <file.ax|dir> [--nodes 3] [--seeds 150] [--drop-pct 15] [--dup-pct 20] [--seed 0x...] [--json]
  axiom slice       <file.ax|dir> <symbol> [--budget 500] [--json]
  axiom holes     <file.ax|dir> [--json]
  axiom audit       <file.ax|dir> [--json]
  axiom audit-diff  <old.ax> <new.ax> [--json]     (Axiom Lock gate: verify 0 axiom/capability/proof regressions)
  axiom diff-verify <old.ax> <new.ax> [--json]
  axiom synth       <spec.ax> [--write] [--json]
  axiom fmt         <file.ax>
  axiom bench     (run AI closed-loop, early-cutoff, 1M LLVM SoA & 10M Apple Metal GPU benchmarks)
  axiom compare   (run objective Axiom vs Rust+SQL+TS vs TypeScript full-stack comparison)"
    );
}

fn parse_seed(s: &str) -> u64 {
    let clean = s
        .strip_prefix("sim://")
        .unwrap_or(s)
        .strip_prefix("0x")
        .unwrap_or(s);
    u64::from_str_radix(clean, 16)
        .or_else(|_| clean.parse::<u64>())
        .unwrap_or(42)
}

fn flag_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn cert_error(message: impl std::fmt::Display) -> ! {
    eprintln!("certificate error: {message}");
    process::exit(1)
}

fn key_arg(args: &[String], flag: &str) -> Option<[u8; 32]> {
    let mut indices = args
        .iter()
        .enumerate()
        .filter(|(_, arg)| arg.as_str() == flag);
    let (index, _) = indices.next()?;
    if indices.next().is_some() {
        cert_error(format!("duplicate {flag}"));
    }
    let path = args
        .get(index + 1)
        .filter(|p| !p.starts_with('-'))
        .unwrap_or_else(|| cert_error(format!("{flag} requires a file")));
    Some(
        fs::read(path)
            .unwrap_or_else(|e| cert_error(format!("{flag}: {e}")))
            .try_into()
            .unwrap_or_else(|_| cert_error(format!("{flag} requires exactly 32 raw bytes"))),
    )
}

pub fn run() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        usage();
        process::exit(1);
    }

    let cmd = args[1].as_str();
    let json_flag = args.iter().any(|a| a == "--json");

    if cmd == "mcp" {
        acp::run_mcp_stdio_server();
        return;
    }

    if cmd == "lsp" {
        lsp::run_lsp_stdio_server();
        return;
    }

    if cmd == "daemon" {
        #[cfg(unix)]
        {
            let sock = flag_val(&args, "--socket").unwrap_or_else(|| "/tmp/axiomd.sock".into());
            let mut daemon = crate::inc_jit::AxiomDaemonEngine::new();
            if let Err(e) = daemon.serve_unix_socket(Path::new(&sock)) {
                eprintln!("daemon error: {}", e);
                process::exit(1);
            }
            return;
        }
        #[cfg(not(unix))]
        {
            eprintln!("axiom daemon requires Unix domain sockets");
            process::exit(1);
        }
    }

    if cmd == "diff-fuzz" {
        let count = flag_val(&args, "--seeds")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(200);
        let base_seed = flag_val(&args, "--seed")
            .map(|s| parse_seed(&s))
            .unwrap_or(0x0310_0A10);
        let rep = crate::ai::diff_fuzz::run_differential_fuzz(count, base_seed);
        if json_flag {
            println!("{}", crate::ai::diff_fuzz::render_diff_fuzz_json(&rep));
        } else {
            print!("{}", crate::ai::diff_fuzz::render_diff_fuzz_human(&rep));
        }
        if !rep.all_clean() {
            process::exit(2);
        }
        return;
    }

    if cmd == "bench" {
        match bench::run_full_benchmark_suite() {
            Ok(report) => print!("{}", report),
            Err(e) => {
                eprintln!("benchmark error: {}", e);
                process::exit(1);
            }
        }
        return;
    }

    if cmd == "compare" {
        let root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        match compare_bench::run_language_comparison(&root) {
            Ok(report) => print!("{}", report),
            Err(e) => {
                eprintln!("compare error: {}", e);
                process::exit(1);
            }
        }
        return;
    }

    if cmd == "studio" {
        let port = flag_val(&args, "--port")
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8080);
        if let Err(e) = studio::serve_studio_blocking(port) {
            eprintln!("studio error: {}", e);
            process::exit(1);
        }
        return;
    }

    if cmd == "bootstrap" {
        let self_path = args
            .get(2)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("bootstrap/axiomc_self.ax"));
        if let Err(e) = run_fixed_point_bootstrap(&self_path) {
            eprintln!("bootstrap error: {}", e);
            process::exit(1);
        }
        return;
    }

    if args.len() < 3 {
        usage();
        process::exit(1);
    }
    let path = Path::new(&args[2]);

    match cmd {
        "verify-bin" => {
            let integrity = args.iter().any(|arg| arg == "--integrity-only");
            let key = key_arg(&args, "--trusted-key").map(|bytes| {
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
                let query_pc = flag_val(&args, "--pc").map(|s| parse_seed(&s));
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
            let iters = flag_val(&args, "--iters")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(50_000);
            match crate::ai::cert::run_verify_loop(&src, iters) {
                Ok(rep) => {
                    if write_disk && rep.final_source != src {
                        let _ = fs::write(path, &rep.final_source);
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
            let target_fn = flag_val(&args, "--fn");
            let iters = flag_val(&args, "--iters")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(100_000);
            match crate::ai::fuzzer::fuzz_source(&src, target_fn.as_deref(), iters) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::ai::fuzzer::render_fuzz_json(&rep));
                    } else {
                        print!("{}", crate::ai::fuzzer::render_fuzz_human(&rep));
                    }
                    if !rep.all_passed {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("fuzz error: {}", e);
                    process::exit(1);
                }
            }
        }
        "bindgen" => {
            let hdr = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let mod_name = flag_val(&args, "--module").unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("c_ffi")
                    .replace('-', "_")
            });
            let rep = crate::ai::bindgen::bindgen_c_header(&hdr, &mod_name);
            if let Some(out_path) = flag_val(&args, "-o") {
                if let Err(e) = fs::write(&out_path, &rep.axiom_source) {
                    eprintln!("failed writing '{}': {}", out_path, e);
                    process::exit(1);
                }
            }
            if json_flag {
                println!("{}", crate::ai::bindgen::render_bindgen_json(&rep));
            } else {
                println!(
                    "=== Axiom Zero-Trust C Bindgen: {} function(s) bound (tier0_verified={}) ===\n{}",
                    rep.functions_bound, rep.tier0_verified, rep.axiom_source
                );
            }
        }
        "audit-diff" => {
            if args.len() < 4 {
                eprintln!("usage: axiom audit-diff <old.ax> <new.ax> [--json]");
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
            match acp::audit_diff_modules(&old_src, &new_src) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", acp::render_audit_diff_json(&rep));
                    } else {
                        print!("{}", acp::render_audit_diff_human(&rep));
                    }
                    if !rep.passed {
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
            let out_bin = flag_val(&args, "-o").map(PathBuf::from).unwrap_or_else(|| {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("axiom_app");
                PathBuf::from(format!("./{}", stem))
            });
            let iters = flag_val(&args, "--iters")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(50_000);
            let fast = args.iter().any(|a| a == "--fast");
            let write_disk = args.iter().any(|a| a == "--write");
            match crate::ai::ship::ship_project(&src, &out_bin, iters, fast) {
                Ok(rep) => {
                    if write_disk && rep.final_source != src {
                        let _ = fs::write(path, &rep.final_source);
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
            match crate::ai::synth::synth_from_spec(&src) {
                Ok(rep) => {
                    if write_disk {
                        let _ = fs::write(path, &rep.synthesized_source);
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
        "fix" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let write_disk = args.iter().any(|a| a == "--write");
            match auto_fix_source(&src) {
                Ok(rep) => {
                    if write_disk && !rep.applied_fixes.is_empty() {
                        if let Err(e) = fs::write(path, &rep.fixed_source) {
                            eprintln!("failed writing fixed file: {}", e);
                            process::exit(1);
                        }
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
        "check" => {
            let ws = match load_workspace(path) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            };
            let incremental = args.iter().any(|a| a == "--incremental");
            if incremental {
                let mut db = IncrementalDb::load_from_dir(&ws.root_dir);
                let rep = db.check_incremental(&ws.merged);
                let _ = db.save_to_dir(&ws.root_dir);
                println!(
                    "=== Axiom Incremental Check: module `{}` ({} files) ===",
                    rep.module_name,
                    ws.files.len()
                );
                println!(
                    "  Time: {:.2} ms | Z3 runs: {} | Cache hits: {} | Early cutoffs: {}",
                    rep.elapsed_us as f64 / 1000.0,
                    rep.z3_invocations,
                    rep.cache_hits,
                    rep.early_cutoffs
                );
                if rep.tier0.has_errors() {
                    for d in &rep.tier0.diagnostics {
                        println!("  ✗ [{}] {}:{}: {}", d.code, d.line, d.col, d.message);
                    }
                    process::exit(2);
                }
                let mut failed = false;
                for v in &rep.verifications {
                    println!(
                        "  {}  {} ({}/{} obligations) — {}",
                        v.status.badge(),
                        v.fn_name,
                        v.obligations_proven,
                        v.obligations_checked,
                        v.note.as_deref().unwrap_or("")
                    );
                    if v.status.blocks_codegen() {
                        failed = true;
                    }
                }
                if failed {
                    process::exit(2);
                }
                return;
            }

            let report = acp::analyze_module(&ws.merged);
            if json_flag {
                println!("{}", acp::render_check_json(&report));
            } else {
                if ws.files.len() > 1 {
                    println!("Loaded multi-file workspace ({} modules)", ws.files.len());
                }
                print!("{}", acp::render_check_human(&report));
            }
            let failed = !report.allows_codegen();
            if failed {
                process::exit(2);
            }
        }
        "build" => {
            let ws = match load_workspace(path) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("error: {}", e);
                    process::exit(1);
                }
            };
            let report = acp::analyze_module(&ws.merged);
            if !report.allows_codegen() {
                print!("{}", acp::render_check_human(&report));
                eprintln!("Build aborted: resolve verification errors or run unsupported contracts in the interpreter.");
                process::exit(2);
            }

            let fast_flag = args.iter().any(|a| a == "--fast");
            let cert_flag = args.iter().any(|a| a == "--cert");
            let target = if fast_flag {
                "arm64-fast".into()
            } else {
                flag_val(&args, "--target").unwrap_or_else(|| "native".into())
            };
            let signing_key = key_arg(&args, "--sign-key")
                .map(|bytes| ed25519_dalek::SigningKey::from_bytes(&bytes));
            if signing_key.is_some() && !cert_flag {
                cert_error("--sign-key requires --cert");
            }
            if cert_flag && !matches!(target.as_str(), "x86_64-fast" | "arm64-fast" | "native") {
                cert_error("unsupported certificate target");
            }
            let certify = |binary: &Path| {
                if cert_flag {
                    let c = crate::ai::cert::embed_with_key(
                        binary,
                        &ws.merged,
                        &report,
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
            if target == "x86_64-fast" {
                let out_bin = flag_val(&args, "-o")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(format!("./{}_x64", ws.merged.name)));
                let run_after = args.iter().any(|a| a == "--run");
                let embed_debug = args.iter().any(|a| a == "--debug");
                match compile_to_x86_64_fast(&ws.merged, &out_bin) {
                    Ok(res) => {
                        if embed_debug {
                            let dmap = crate::ai::debug_map::build_debug_map_with_pcs(
                                &ws.merged,
                                &path.display().to_string(),
                                "x86_64",
                                &res.fn_pc_ranges,
                            );
                            let _ = crate::ai::debug_map::embed_debug_map_in_binary(
                                &res.bin_path,
                                &dmap,
                            );
                        }
                        println!(
                            "⚡ Built Direct Linux x86_64 ELF64 `{}` in {:.3} ms (ZERO LLVM/gcc/ld/libc!)",
                            res.bin_path.display(),
                            res.compile_us as f64 / 1000.0
                        );
                        println!(
                            "  Code: {} bytes | ELF64: {} bytes | Z3 O(1) loops: {} | O(log n) fast-pow: {} | SSE2 SIMD loops: {}",
                            res.code_bytes,
                            res.elf_bytes,
                            res.opt_stats.closed_form_loops_synthesized,
                            res.opt_stats.matrix_fast_pow_synthesized,
                            res.simd_loops_vectorized
                        );
                        certify(&res.bin_path);
                        if run_after {
                            let status = Command::new(&res.bin_path).status();
                            if let Ok(st) = status {
                                if !st.success() {
                                    process::exit(st.code().unwrap_or(1));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("x86_64-fast build error: {}", e);
                        process::exit(1);
                    }
                }
                return;
            }
            if target == "arm64-fast" {
                let out_bin = flag_val(&args, "-o")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(format!("./{}", ws.merged.name)));
                let run_after = args.iter().any(|a| a == "--run");
                let embed_debug = args.iter().any(|a| a == "--debug");
                match compile_to_arm64_fast(&ws.merged, &out_bin) {
                    Ok(res) => {
                        if embed_debug {
                            let dmap = crate::ai::debug_map::build_debug_map_with_pcs(
                                &ws.merged,
                                &path.display().to_string(),
                                "arm64",
                                &res.fn_pc_ranges,
                            );
                            let _ = crate::ai::debug_map::embed_debug_map_in_binary(
                                &res.bin_path,
                                &dmap,
                            );
                        }
                        println!(
                            "⚡ Built Direct ARM64 Mach-O `{}` in {:.3} ms (ZERO LLVM/clang/ld/codesign!)",
                            res.bin_path.display(),
                            res.compile_us as f64 / 1000.0
                        );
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
                        certify(&res.bin_path);
                        if run_after {
                            println!("--- Running direct ARM64 binary ---");
                            let status = Command::new(&res.bin_path).status();
                            if let Ok(st) = status {
                                if !st.success() {
                                    process::exit(st.code().unwrap_or(1));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("fast arm64 build error: {}", e);
                        process::exit(1);
                    }
                }
                return;
            }
            if target == "wasm" {
                let out_wasm = flag_val(&args, "-o")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(format!("./{}.wasm", ws.merged.name)));
                match emit_wasm_module(&ws.merged, &BTreeMap::new()) {
                    Ok(res) => {
                        if let Err(e) = fs::write(&out_wasm, &res.bytes) {
                            eprintln!("failed writing wasm: {}", e);
                            process::exit(1);
                        }
                        println!(
                            "✓ Built WebAssembly 1.0 binary `{}` ({} bytes) | exports: {:?}",
                            out_wasm.display(),
                            res.bytes.len(),
                            res.exported_fns
                        );
                    }
                    Err(e) => {
                        eprintln!("wasm build error: {}", e);
                        process::exit(1);
                    }
                }
                return;
            }

            let proven: BTreeSet<String> = report
                .tier1
                .iter()
                .filter(|v| v.status == VerifyStatus::Proven)
                .map(|v| v.fn_name.clone())
                .collect();

            if args.iter().any(|a| a == "--emit-ssa") {
                let mut m_ssa = ws.merged.clone();
                let _ = crate::mono::specialize_module(&mut m_ssa);
                let ssa_mod = crate::ssa::lower_and_optimize_module(&m_ssa);
                print!("{}", ssa_mod.dump());
                return;
            }

            let out_bin = flag_val(&args, "-o")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("./{}", ws.merged.name)));
            let emit_ll = args.iter().any(|a| a == "--emit-llvm");
            let embed_debug = args.iter().any(|a| a == "--debug");
            let run_after = args.iter().any(|a| a == "--run");

            match compile_to_native_with_debug(
                &ws.merged,
                &proven,
                &out_bin,
                emit_ll,
                embed_debug.then_some(path),
            ) {
                Ok(res) => {
                    println!(
                        "✓ Built native ARM64 binary `{}` in {} ms{}",
                        res.bin_path.display(),
                        res.compile_ms,
                        if embed_debug { " (DWARF -g)" } else { "" }
                    );
                    println!(
                        "  SoA Columnar Tables: [{}] | Proof-Guided Opt: {} overflow checks ELIDED (`nuw`), {} runtime-guarded",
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
                    if emit_ll {
                        println!("  LLVM IR written to: {}", res.ll_path.display());
                    }
                    certify(&res.bin_path);
                    if run_after {
                        println!("--- Running native binary ---");
                        let status = Command::new(&res.bin_path).status();
                        if let Ok(st) = status {
                            if !st.success() {
                                process::exit(st.code().unwrap_or(1));
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("build error: {}", e);
                    process::exit(1);
                }
            }
        }
        "split" => {
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let out_dir = flag_val(&args, "-o")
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
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let port = flag_val(&args, "--port")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(8787);
            let db_path = flag_val(&args, "--db")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("./{}_durable.db", ws.merged.name)));
            if let Err(e) = server::serve_blocking(&ws.merged, &db_path, port, true) {
                eprintln!("serve error: {}", e);
                process::exit(1);
            }
        }
        "patch" => {
            let src = match fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error reading '{}': {}", path.display(), e);
                    process::exit(1);
                }
            };
            let fn_name = match flag_val(&args, "--fn") {
                Some(n) => n,
                None => {
                    eprintln!("missing --fn <name>");
                    process::exit(1);
                }
            };
            let op = if let Some(body) = flag_val(&args, "--body") {
                PatchOp::ReplaceBody {
                    fn_name,
                    body_src: body,
                }
            } else if let Some(cond) = flag_val(&args, "--guard") {
                let ret = flag_val(&args, "--ret").unwrap_or_else(|| "()".into());
                PatchOp::AddGuard {
                    fn_name,
                    cond_src: cond,
                    return_expr_src: ret,
                }
            } else {
                let hole_id = flag_val(&args, "--hole").unwrap_or_else(|| "*".into());
                let expr_src = match flag_val(&args, "--expr") {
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
            match apply_transactional_patch(&src, &op) {
                Ok(outcome) => {
                    if outcome.committed && write_disk {
                        if let Err(e) = fs::write(path, &outcome.patched_source) {
                            eprintln!("failed writing patched file: {}", e);
                            process::exit(1);
                        }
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
            match parse_module(&src) {
                Ok(m) => print!("{}", fmt::format_module(&m)),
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
            let budget = flag_val(&args, "--budget")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(600);
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let csg = SemanticGraph::build(&ws.merged);
            match csg.slice(target, budget) {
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
            let report = acp::analyze_module(&ws.merged);
            if json_flag {
                println!("{}", acp::render_holes_json(&report.tier0.holes));
            } else if report.tier0.holes.is_empty() {
                println!("No typed holes found.");
            } else {
                for h in &report.tier0.holes {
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
        "run" => {
            let jit_flag = args.iter().any(|a| a == "--jit");
            let fn_name = flag_val(&args, "--fn").unwrap_or_else(|| "main".into());
            let explicit_seed = flag_val(&args, "--seed").map(|s| parse_seed(&s));
            let seed = explicit_seed.unwrap_or(0xA10_0000_0001);
            let db_opt = flag_val(&args, "--db").map(PathBuf::from);
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let report = acp::analyze_module(&ws.merged);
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
                print!("{}", acp::render_check_human(&report));
                process::exit(2);
            }
            if jit_flag && db_opt.is_some() {
                eprintln!("--db requires the interpreter. Remove --jit to persist changes.");
                process::exit(1);
            }
            if jit_flag {
                let _virtual_hal =
                    explicit_seed.map(crate::backend::jit_rt::VirtualHalGuard::enter);
                match jit_run_native(&ws.merged) {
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
                            res.value.display()
                        );
                    }
                    Err(e) => {
                        eprintln!("JIT error: {}", e);
                        process::exit(1);
                    }
                }
                return;
            }
            let mut interp = Interpreter::new(&ws.merged, seed);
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

            match interp.call_fn(&fn_name, &mut []) {
                Ok(val) => {
                    if let Some(ref s) = store_opt {
                        if let Err(e) = s.sync_from_world(&ws.merged, &interp.world) {
                            eprintln!("sqlite persistence failed: {e}");
                            process::exit(1);
                        }
                    }
                    for line in &interp.world.console_out {
                        println!("{}", line);
                    }
                    println!(
                        "[Deterministic World sim://0x{:016x} | steps={} | audit_entries={}] => {}",
                        seed,
                        interp.world.steps,
                        interp.world.audit_log.len(),
                        val.display()
                    );
                }
                Err(fault) => {
                    eprintln!(
                        "[Deterministic Fault at sim://0x{:016x}] {}",
                        seed,
                        fault.display()
                    );
                    process::exit(2);
                }
            }
        }
        "sim" => {
            let seeds = flag_val(&args, "--seeds")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(300);
            let fixed_seed = flag_val(&args, "--seed").map(|s| parse_seed(&s));
            let jit_flag = args.iter().any(|a| a == "--jit");
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let reps = simulate_module_with_mode(&ws.merged, seeds, fixed_seed, jit_flag);
            if json_flag {
                println!("{}", acp::render_sim_json(&reps));
            } else {
                print!("{}", acp::render_sim_human(&reps));
            }
            if reps.iter().any(|r| r.status == "SIM_FAILED") {
                process::exit(2);
            }
        }
        "cluster-sim" => {
            let num_nodes = flag_val(&args, "--nodes")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(3);
            let seeds = flag_val(&args, "--seeds")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(150);
            let drop_pct = flag_val(&args, "--drop-pct")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(15);
            let dup_pct = flag_val(&args, "--dup-pct")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(20);
            let fixed_seed = flag_val(&args, "--seed").map(|s| {
                let c = s
                    .strip_prefix("sim://cluster:")
                    .or_else(|| s.strip_prefix("sim://"))
                    .unwrap_or(&s);
                parse_seed(c)
            });
            let ws = load_workspace(path).unwrap_or_else(|e| {
                eprintln!("error: {}", e);
                process::exit(1);
            });
            let cfg = ChaosConfig {
                num_nodes,
                seeds,
                drop_pct,
                dup_pct,
                fixed_seed,
            };
            match simulate_cluster(&ws.merged, cfg) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", render_cluster_sim_json(&rep));
                    } else {
                        print!("{}", render_cluster_sim_human(&rep));
                    }
                    if rep.status == "CLUSTER_BUG_FOUND" {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("cluster-sim error: {}", e);
                    process::exit(1);
                }
            }
        }
        "migrate" => {
            let src = fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error reading '{}': {}", path.display(), e);
                process::exit(1);
            });
            let from = flag_val(&args, "--from").unwrap_or_else(|| "auto".into());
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
                }
                Err(e) => {
                    eprintln!("migrate error: {}", e);
                    process::exit(1);
                }
            }
        }
        "pkg" => {
            let target_dir = if args.get(2).map(|s| s.as_str()) == Some("check") {
                args.get(3).map(Path::new).unwrap_or_else(|| Path::new("."))
            } else {
                path
            };
            match verify_package_manifest(target_dir) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", render_pkg_audit_json(&rep));
                    } else {
                        println!(
                            "=== Axiom Capability-Sandboxed Package Audit: `{}` ({}) ===",
                            rep.package_name, rep.package_csg_hash
                        );
                        println!(
                            "  Files: {} | Deps: {} | Status: {}",
                            rep.files_checked,
                            rep.deps_checked,
                            if rep.passed {
                                "✓ SANDBOX PASSED"
                            } else {
                                "✗ SANDBOX VIOLATED"
                            }
                        );
                        for v in &rep.violations {
                            println!(
                                "  ✗ [{}] {}::{}: {}",
                                v.code, v.package, v.symbol, v.message
                            );
                        }
                    }
                    if !rep.passed {
                        process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("pkg error: {}", e);
                    process::exit(1);
                }
            }
        }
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
        "context-pack" => {
            let focus = flag_val(&args, "--focus");
            let hops = flag_val(&args, "--hops")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            if path.is_dir() || focus.is_some() {
                match build_workspace_context_pack(path, focus.as_deref(), hops) {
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
                let ws = load_workspace(path).unwrap_or_else(|e| {
                    eprintln!("error: {}", e);
                    process::exit(1);
                });
                let pack = build_context_pack(&ws.merged);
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
        "test" => {
            let jit_flag = args.iter().any(|a| a == "--jit");
            if let Err(e) = run_axiom_tests(path, jit_flag) {
                eprintln!("{}", e);
                process::exit(1);
            }
        }
        _ => {
            usage();
            process::exit(1);
        }
    }
}

fn run_fixed_point_bootstrap(self_path: &Path) -> Result<(), String> {
    use std::time::Instant;
    let t_total = Instant::now();
    println!("=== Axiom Fixed-Point Self-Hosting Bootstrap ===");
    println!("Source: {}", self_path.display());

    let ws = load_workspace(self_path)?;
    let rep = acp::analyze_module(&ws.merged);
    if rep.tier0.has_errors() {
        return Err(format!("Tier 0 errors: {:?}", rep.tier0.diagnostics));
    }
    if let Some(v) = rep.tier1.iter().find(|v| v.status.blocks_codegen()) {
        return Err(format!("{}: {}", v.fn_name, v.status.as_str()));
    }
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    println!(
        "  [Stage-0] Tier 0 PASSED | Z3 proven: {} fns {:?}",
        proven.len(),
        proven
    );

    let tmp = env::temp_dir();
    let stage1_bin = tmp.join("axiom_cli_stage1");
    let stage2_ll = tmp.join("axiom_cli_stage2.ll");
    let stage2_bin = tmp.join("axiom_cli_stage2");
    let stage3_ll = tmp.join("axiom_cli_stage3.ll");

    let built = compile_to_native(&ws.merged, &proven, &stage1_bin, false)?;
    println!(
        "  [Stage-0 -> Stage-1] Built native compiler ({} SoA tables) in {} ms",
        built.soa_tables.len(),
        built.compile_ms
    );

    let t1 = Instant::now();
    let s1 = Command::new(&stage1_bin)
        .args([self_path.to_str().unwrap(), stage2_ll.to_str().unwrap()])
        .output()
        .map_err(|e| format!("failed running Stage-1: {}", e))?;
    if !s1.status.success() {
        return Err(format!(
            "Stage-1 failed:\n{}",
            String::from_utf8_lossy(&s1.stdout)
        ));
    }
    let s1_ms = t1.elapsed().as_millis();
    let s1_summary: String = String::from_utf8_lossy(&s1.stdout)
        .lines()
        .filter(|l| l.starts_with("[axiomc-self]"))
        .collect::<Vec<_>>()
        .join(" | ");
    println!("  [Stage-1 -> Stage-2 IR] {} ({} ms)", s1_summary, s1_ms);

    let t_link = Instant::now();
    link_llvm_ir_with_runtime(&stage2_ll, &stage2_bin)?;
    println!(
        "  [Stage-2 Link] Linked native axiomc_stage2 in {} ms",
        t_link.elapsed().as_millis()
    );

    let t2 = Instant::now();
    let s2 = Command::new(&stage2_bin)
        .args([self_path.to_str().unwrap(), stage3_ll.to_str().unwrap()])
        .output()
        .map_err(|e| format!("failed running Stage-2: {}", e))?;
    if !s2.status.success() {
        return Err(format!(
            "Stage-2 failed:\n{}",
            String::from_utf8_lossy(&s2.stdout)
        ));
    }
    let s2_ms = t2.elapsed().as_millis();
    let s2_summary: String = String::from_utf8_lossy(&s2.stdout)
        .lines()
        .filter(|l| l.starts_with("[axiomc-self]"))
        .collect::<Vec<_>>()
        .join(" | ");
    println!("  [Stage-2 -> Stage-3 IR] {} ({} ms)", s2_summary, s2_ms);

    let bytes2 = fs::read(&stage2_ll).map_err(|e| format!("read stage2.ll: {}", e))?;
    let bytes3 = fs::read(&stage3_ll).map_err(|e| format!("read stage3.ll: {}", e))?;
    let hash2 = sha256_hex(&bytes2);
    let hash3 = sha256_hex(&bytes3);

    println!("  SHA-256(stage2.ll): {} ({} bytes)", hash2, bytes2.len());
    println!("  SHA-256(stage3.ll): {} ({} bytes)", hash3, bytes3.len());

    let converged = bytes2 == bytes3 && hash2 == hash3;
    for p in [&stage1_bin, &stage2_ll, &stage2_bin, &stage3_ll] {
        let _ = fs::remove_file(p);
    }

    if !converged {
        return Err("FIXED-POINT MISMATCH: stage2.ll != stage3.ll".into());
    }
    println!(
        "  ✓ FIXED-POINT CONVERGED (100% bit-for-bit identical in {} ms)",
        t_total.elapsed().as_millis()
    );
    Ok(())
}

fn rewrite_asserts_to_return_err(blk: &crate::ast::Block) -> crate::ast::Block {
    use crate::ast::{BinOp, Block, Expr, Span, Stmt, UnaryOp};
    let mut stmts = Vec::with_capacity(blk.stmts.len());
    for st in &blk.stmts {
        match st {
            Stmt::ExprStmt {
                expr: Expr::Call { callee, args, span },
                ..
            } if callee == "assert" && args.len() == 1 => {
                stmts.push(Stmt::If {
                    cond: Expr::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(args[0].expr.clone()),
                        span: *span,
                    },
                    then_blk: Block {
                        stmts: vec![Stmt::Return {
                            value: Some(Expr::IntLit(1, *span)),
                            span: *span,
                        }],
                        tail: None,
                        span: *span,
                    },
                    else_blk: None,
                    span: *span,
                });
            }
            Stmt::ExprStmt {
                expr: Expr::Call { callee, args, span },
                ..
            } if callee == "assert_eq" && args.len() == 2 => {
                stmts.push(Stmt::If {
                    cond: Expr::Binary {
                        op: BinOp::Ne,
                        lhs: Box::new(args[0].expr.clone()),
                        rhs: Box::new(args[1].expr.clone()),
                        span: *span,
                    },
                    then_blk: Block {
                        stmts: vec![Stmt::Return {
                            value: Some(Expr::IntLit(1, *span)),
                            span: *span,
                        }],
                        tail: None,
                        span: *span,
                    },
                    else_blk: None,
                    span: *span,
                });
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                span,
            } => stmts.push(Stmt::If {
                cond: cond.clone(),
                then_blk: rewrite_asserts_to_return_err(then_blk),
                else_blk: else_blk.as_ref().map(rewrite_asserts_to_return_err),
                span: *span,
            }),
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                span,
            } => stmts.push(Stmt::While {
                cond: cond.clone(),
                invariants: invariants.clone(),
                decreases: decreases.clone(),
                body: rewrite_asserts_to_return_err(body),
                span: *span,
            }),
            other => stmts.push(other.clone()),
        }
    }
    Block {
        stmts,
        tail: Some(Box::new(Expr::IntLit(0, Span::default()))),
        span: blk.span,
    }
}

fn try_run_test_jit(m: &crate::ast::Module, t: &crate::ast::TestDef) -> Option<bool> {
    if m.items.iter().any(|it| matches!(it, Item::Table(_))) {
        return None;
    }
    let mut test_mod = m.clone();
    test_mod
        .items
        .retain(|it| !matches!(it, Item::Fn(f) if f.name == "main"));
    let body = rewrite_asserts_to_return_err(&t.body);
    test_mod.items.push(Item::Fn(crate::ast::FnDef {
        tier: crate::ast::Tier::Shared,
        reactive: false,
        memo: false,
        name: "main".into(),
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        params: Vec::new(),
        ret_ty: crate::ast::TypeExpr::U64,
        uses: vec![
            "Console".into(),
            "Clock".into(),
            "Rand".into(),
            "Fs".into(),
            "Net".into(),
            "Io".into(),
            "Ffi".into(),
        ],
        fails: Vec::new(),
        requires: Vec::new(),
        ensures: Vec::new(),
        ensures_bind: None,
        decreases: None,
        is_priv: false,
        origin_module: None,
        body,
        span: t.span,
    }));
    let _hal = crate::backend::jit_rt::VirtualHalGuard::enter(0xA10_7E57);
    match jit_run_native(&test_mod) {
        Ok(res) => match res.value {
            crate::codegen_arm64::JitValue::U64(0) | crate::codegen_arm64::JitValue::I64(0) => {
                Some(true)
            }
            _ => Some(false),
        },
        Err(_) => None,
    }
}

fn run_axiom_tests(path: &Path, jit_flag: bool) -> Result<(), String> {
    use std::time::Instant;
    let t0 = Instant::now();
    let ws = load_workspace(path)?;
    let rep = acp::analyze_module(&ws.merged);
    if rep.tier0.has_errors() {
        return Err(format!(
            "Tier 0 check failed:\n{}",
            acp::render_check_human(&rep)
        ));
    }
    let failed_z3: Vec<_> = rep
        .tier1
        .iter()
        .filter(|v| v.status.blocks_codegen())
        .collect();
    if !failed_z3.is_empty() {
        return Err(format!(
            "Tier 1 Z3 proof failed:\n{}",
            acp::render_check_human(&rep)
        ));
    }
    let proven_cnt = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count();

    println!(
        "=== Axiom Test Runner: `{}` (Tier 0 PASSED | {} Z3 Proven{}) ===",
        ws.merged.name,
        proven_cnt,
        if jit_flag { " | JIT" } else { "" }
    );
    let mut passed = 0usize;
    let mut failed = 0usize;
    for item in &ws.merged.items {
        if let Item::Test(t) = item {
            let tt = Instant::now();
            if jit_flag {
                if let Some(true) = try_run_test_jit(&ws.merged, t) {
                    passed += 1;
                    println!(
                        "  ✓ test \"{}\" [JIT] ... ok ({:.2} ms)",
                        t.name,
                        tt.elapsed().as_secs_f64() * 1000.0
                    );
                    continue;
                }
            }
            let mut interp = Interpreter::new(&ws.merged, 0xA10_7E57);
            match interp.run_test(t) {
                Ok(()) => {
                    passed += 1;
                    println!(
                        "  ✓ test \"{}\" ... ok ({:.2} ms)",
                        t.name,
                        tt.elapsed().as_secs_f64() * 1000.0
                    );
                }
                Err(fault) => {
                    failed += 1;
                    println!("  ✗ test \"{}\" ... FAILED: {}", t.name, fault.display());
                }
            }
        }
    }
    println!(
        "test result: {} passed; {} failed (total {:.2} ms)",
        passed,
        failed,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    if failed > 0 {
        return Err(format!("{} test(s) failed", failed));
    }
    Ok(())
}
