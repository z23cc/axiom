//! Axiom CLI entrypoint and subcommand router.

mod ai;
mod build;
mod proof;
mod runner;

use crate::acp;
use crate::bench;
use crate::compare_bench;
use crate::lsp;
use crate::studio;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

fn usage() {
    eprintln!(
        "Axiom v3.2 — Systems-Velocity Singularity: Explicit 64-bit Wrapping Arithmetic (`+%`/`-%`/`*%`) + LLVM Range Overflow Elision, Inline `AxVec` Memory Layout (LLVM & SSA-Direct ARM64/x86_64) + Pruned SSA Alpha-Renaming, Branchless If-Conversion (`Select` -> ARM64 `CSEL`/x86_64 `CMOV`) & Hardware IEEE `CRC32B` Loop-Idiom Recognition (1.88× faster than `clang -O3`!), Cache-Line-Packed 16-Byte Flat `AxMap`, Single-Pass RFC-8259 `Json.parse` (`JsonDoc`) & Bounds-Hoisted Direct NEON/SSE2 `Vec` SIMD Loops

USAGE:
  axiom diff-fuzz    [--seeds 200] [--seed 0x03100A10] [--json] (12 program families, host JIT execution and both native emitters)
  axiom inspect-debug <binary> [--pc 0x...] [--json]        (inspect embedded AXDBG01 source-line debug map & resolve PC)
  axiom superopt     <file.ax> [--json]            (Z3-verified auto-superoptimizer & live bare-metal JIT tournament)
  axiom repo-map     <dir|file.ax> [--json]        (Spec-First whole-repo semantic index; strips 100% fn bodies, saves 85-99% tokens)
  axiom daemon       [--socket /tmp/axiomd.sock]   (start zero-cold-start resident axiomd CSG incremental JIT daemon)
  axiom ship         <spec.ax> [-o out] [--iters 50000] [--fast] [--write] [--json] (Spec -> Synth -> Z3 -> Fuzz-Heal -> Certified Binary)
  axiom impact       <file.ax|dir> <symbol> [--json] (whole-repo semantic blast-radius, affected Z3 theorems, tests & token savings)
  axiom check        <file.ax|dir> [--strength] [--json] [--incremental]
  axiom captures     <file.ax|dir> [--json]
  axiom prove        <file.ax|dir> --fn NAME [--noninterference] [--alethe NEW_DIR] [--json]
  axiom replay-proof <dir> --digest MANIFEST_SHA256 [--json]
  axiom verify-loop  <file.ax> [--iters 50000] [--write] [--json] (single-call Autonomous AI Verification Loop)
  axiom verify-bin   <binary> (--trusted-key public.bin | --integrity-only) [--json]
  axiom test         <file.ax|dir>                 (run Tier 0 + Tier 1 Z3 proofs + all `test` blocks)
  axiom fuzz         <file.ax> [--fn <name>] [--iters 100000] [--json] (in-process --jit million-exec/s concolic fuzzer)
  axiom bindgen      <header.h> [--module c_ffi] [-o out.ax] [--json]  (zero-trust C header -> Tainted extern fn bindgen)
  axiom fix          <file.ax> [--write] [--json]  (AI syntax normalize + Z3 CEGIS branched synthesis + auto-guards)
  axiom heal         <file.ax|dir> [--write] [--mem] [--json] (AI-Native 6.0 autonomous workspace heal: AutoFix + Z3 infer-specs + mem gate)
  axiom infer-specs  <file.ax|dir> [--write] [--strength] [--json] (AI-Native 6.0 bottom-up Z3-proven workspace contract inference + multi-file writeback)
  axiom migrate      <file> [--from auto|python|go|rust|blood] [--json] (translate to verified, optimized Axiom)
  axiom pkg          <dir> [--json]                (audit axiom.toml capability sandbox & CSG dependency hashes)
  axiom init         <dir> [--name <pkg>]          (scaffold an axiom.toml multi-file package with src/main.ax + tests)
  axiom trace        <file.ax|dir> [--json]        (AI time-travel counterexample & test-failure trace debugger)
  axiom explain      <file.ax|dir> [--json]        (AI Performance Oracle: optimization hits + actionable rewrite hints)
  axiom profile      <file.ax|dir> [--mem] [--no-live] [--json] (Static + Live OS Memory Profiler: RSS, footprint, Auto-SoA DCE, Auto-Arena & leak delta)
  axiom context-pack <file.ax|dir> [--focus <fn>] [--hops 1] [--json] (blast-radius workspace skeleton; saves 90-99% tokens)
  axiom build        <file.ax|dir> [--fast|--target native|arm64-fast|x86_64-fast|wasm|wasi] [--cert [--sign-key seed.bin]] [-o out] [--emit-ssa] [--emit-llvm] [--run]
  axiom run          <file.ax|dir> [--jit] [--fn main] [--seed 0x1234] [--db ./durable.db]
  axiom bootstrap [bootstrap/axiomc_self.ax]    (run Stage-0 -> Stage-1 -> Stage-2 == Stage-3 fixed-point proof)
  axiom split     <file.ax|dir> [-o dist_dir]
  axiom serve     <file.ax|dir> [--port 8787] [--db ./axiom_durable.db]
  axiom studio    [--port 8080]                 (launch interactive zero-config Axiom Web Studio)
  axiom lsp       (start native JSON-RPC 2.0 Language Server with inline Z3 CodeLens & Auto-Fix)
  axiom mcp       (start native MCP JSON-RPC 2.0 server over stdio)
  axiom patch     <file.ax> --fn <name> (--hole <id> --expr <e> | --body <blk> | --guard <cond> --ret <e>) [--write] [--json]
  axiom sim         <file.ax|dir> [--seeds 300] [--seed 0x1234|sim://...] [--jit] [--json]
  axiom cluster-sim <file.ax|dir> [--nodes 3] [--seeds 150] [--drop-pct 15] [--dup-pct 20] [--seed 0x...|sim://cluster:...] [--json]
  axiom slice       <file.ax|dir> <symbol> [--budget 500] [--json]
  axiom holes     <file.ax|dir> [--live | --fn NAME --inputs '[{{\"x\":8}}]'] [--json]
  axiom audit       <file.ax|dir> [--json]
  axiom audit-diff  <old.ax> <new.ax> [--mem] [--perf] [--strength] [--json] (Axiom Lock + memory/perf regression gate)
  axiom diff-verify <old.ax> <new.ax> [--json]
  axiom synth       <spec.ax> [--write] [--json]
  axiom fmt         <file.ax>
  axiom bench     (run AI closed-loop, early-cutoff, 1M LLVM SoA & 10M Apple Metal GPU benchmarks)
  axiom compare   [--arena [--quick] [--json]] (run objective Axiom vs C/Rust/Go/Python/TS comparison)"
    );
}

pub(super) fn parse_seed(s: &str) -> u64 {
    let clean = s
        .strip_prefix("sim://")
        .unwrap_or(s)
        .strip_prefix("0x")
        .unwrap_or(s);
    u64::from_str_radix(clean, 16)
        .or_else(|_| clean.parse::<u64>())
        .unwrap_or(42)
}

pub(super) fn flag_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

pub(super) fn cert_error(message: impl std::fmt::Display) -> ! {
    eprintln!("certificate error: {message}");
    process::exit(1)
}

pub(super) fn key_arg(args: &[String], flag: &str) -> Option<[u8; 32]> {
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
    if cmd == "init" {
        let dir = Path::new(args.get(2).map(String::as_str).unwrap_or("."));
        let pkg_name = flag_val(&args, "--name").unwrap_or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty() && *s != ".")
                .unwrap_or("axiom_app")
                .replace('-', "_")
        });
        let src_dir = dir.join("src");
        if let Err(e) = fs::create_dir_all(&src_dir) {
            eprintln!("failed creating {}: {e}", src_dir.display());
            process::exit(1);
        }
        let manifest = format!(
            "[package]\nname = \"{pkg_name}\"\nversion = \"0.1.0\"\nentry = \"src/main.ax\"\n\n[capabilities]\nallowed = [\"Console\"]\n\n[dependencies]\n"
        );
        let util_src = "module util\n\npub fn add_safe(a: u64, b: u64) -> u64\n    requires { a <= 1000000, b <= 1000000 }\n    ensures |r| { r == a + b }\n{\n    a + b\n}\n";
        let main_src = format!(
            "module {pkg_name}\n\nimport util as u;\n\nfn main() -> u64\n    ensures |r| {{ r == 42 }}\n{{\n    u::add_safe(19, 23)\n}}\n\ntest smoke_add {{\n    assert_eq(main(), 42);\n}}\n"
        );
        for (p, content) in [
            (dir.join("axiom.toml"), manifest),
            (src_dir.join("util.ax"), util_src.to_string()),
            (src_dir.join("main.ax"), main_src),
        ] {
            if !p.exists() {
                if let Err(e) = fs::write(&p, content) {
                    eprintln!("failed writing {}: {e}", p.display());
                    process::exit(1);
                }
            }
        }
        println!(
            "Initialized Axiom package `{pkg_name}` in {} (axiom.toml + src/main.ax + src/util.ax)",
            dir.display()
        );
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
            let cache_dir = flag_val(&args, "--cache-dir").map(PathBuf::from);
            let mut daemon = crate::inc_jit::AxiomDaemonEngine::new();
            if let Some(ref dir) = cache_dir {
                daemon.load_cache_from_dir(dir);
            }
            let res = daemon.serve_unix_socket(Path::new(&sock));
            if let Some(ref dir) = cache_dir {
                let _ = daemon.save_cache_to_dir(dir);
            }
            if let Err(e) = res {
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
        if args.iter().any(|a| a == "--arena") {
            let cfg = if args.iter().any(|a| a == "--quick") {
                crate::bench::ArenaConfig::quick()
            } else {
                crate::bench::ArenaConfig::full()
            };
            match crate::bench::run_cross_language_arena(cfg) {
                Ok(rep) => {
                    if json_flag {
                        println!("{}", crate::bench::render_arena_json(&rep));
                    } else {
                        print!("{}", crate::bench::render_arena_human(&rep));
                    }
                }
                Err(e) => {
                    eprintln!("arena benchmark error: {}", e);
                    process::exit(1);
                }
            }
            return;
        }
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
        if let Err(e) = runner::run_fixed_point_bootstrap(&self_path) {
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

    if matches!(cmd, "captures" | "prove" | "replay-proof") {
        match proof::run(cmd, path, &args) {
            Ok(report) if json_flag => println!("{report}"),
            Ok(report) => println!("{report:#}"),
            Err(error) => {
                if json_flag {
                    println!("{}", serde_json::json!({"status":"ERROR","error":error}));
                } else {
                    eprintln!("{cmd}: {error}");
                }
                process::exit(2);
            }
        }
        return;
    }
    if build::dispatch_build(cmd, path, &args, json_flag) {
        return;
    }
    if ai::dispatch_ai(cmd, path, &args, json_flag) {
        return;
    }
    if cmd == "test" {
        let jit_flag = args.iter().any(|a| a == "--jit");
        let incremental_flag = args.iter().any(|a| a == "--incremental");
        if let Err(e) = runner::run_axiom_tests(path, jit_flag, incremental_flag) {
            eprintln!("{}", e);
            process::exit(1);
        }
        return;
    }
    usage();
    process::exit(1);
}
