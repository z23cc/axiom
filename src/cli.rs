//! Axiom CLI entrypoint and subcommand router.

mod ai;
mod apidoc;
mod build;
mod devtools;
mod doc_packages;
mod doc_quality;
mod doc_query;
mod init;
mod microbench;
mod native;
mod options;
mod pkg;
mod primer;
mod proof;
mod runner;

use crate::acp;
use crate::bench;
use crate::compare_bench;
use crate::lsp;
use crate::runtime::sim::parse_sim_seed;
use crate::studio;
use devtools::TestOptions;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

const USAGE: &str = concat!(
    "Axiom ",
    env!("CARGO_PKG_VERSION"),
    r#"
USAGE: axiom <command> [arguments] [options]
Start a project
  axiom init demo
  axiom run demo
  axiom test demo

Build & Run
  axiom init         <dir> [--name <pkg>]
  axiom run          <file.ax|dir> [--jit] [--fn main] [--seed 0x1234]
                     [--db ./durable.db]
  axiom eval         <file.ax|dir> [<expr>] [--watch] [--no-cache] [--json]
  axiom build        <file.ax|dir>
                     [--fast|--target native|arm64-fast|x86_64-fast|wasm|wasi]
                     [--cert [--sign-key seed.bin]] [-o out]
                     [--emit shared|static|component --export NAME (repeatable) -o out]
                     [--emit-ssa] [--emit-llvm] [--debug] [--run]
      Freestanding   --target aarch64-unknown-none|x86_64-unknown-none|riscv64-unknown-none
                     [-o out] [--linker-script script.ld|--object|--emit-llvm]
      --debug emits DWARF 5 for native executables (plus .dSYM on macOS), AXDBG01 for --fast.
                     [--link-object file.o|file.a] [--link-lib name] (repeatable, native only)
                     [--locked] [--offline] [--no-native] [--trust-native NAME]...
  axiom doc          (<file.ax|dir>|--stdlib) [-o DIR] [--test]
                     [--public-only] [--deny-missing-docs]
      Write API docs to target/doc/index.html by default. --test checks and runs axiom fences.
      Use --json to export the versioned index to stdout. Add --verify for project proofs.
      doc search [TEXT] [--path FILE|DIR] [--json] [--module NAME] [--kind KIND]
        [--input TYPE] [--returns TYPE] [--pure] [--effect NAME] [--limit N]
      doc show|contracts|examples|related|context SYMBOL [--path FILE|DIR] [--json]
        context accepts --level summary|usage|detail|deep and --budget N.
      Queries default to the embedded standard library. Use --path with --verify for project proofs.
      doc coverage|check <file.ax|dir|--stdlib> [--json]
      doc drift <file.ax|dir|--stdlib> --baseline INDEX.json [--json]
      Report public API coverage. Check fails on lint findings, drift on changes.
      doc deps DIR [--json]                 Read dependency docs offline.
      doc publish DIR --registry DIR [--json]
      doc history NAME --registry DIR [--json]
      doc package NAME VERSION --registry DIR [--json]
      doc diff NAME OLD NEW --registry DIR [--json]
      Publish immutable public docs and inspect releases in a local directory only.
  axiom test         <file.ax|dir> [--jit] [--incremental] [--jobs N] [--sandbox]
                     [--filter TEXT] [--tag TAG]... [--json FILE] [--junit FILE] [--lcov FILE]
      Match a name substring and all [tag] markers. LCOV requires the interpreter.
  axiom fmt          <file.ax>
  axiom pkg          [check|audit|inspect|resolve] [dir] [--json] [--locked] [--offline]
  axiom pkg --help   [--json]
  axiom pkg native   [dir] [--trust-native NAME]... [--locked] [--offline] [--json]
  axiom bindgen      <header.h> [--module c_ffi] [-o out.ax] [--json]
                     [--pkg-config PKG] [-- CLANG_FLAGS...]
  axiom split        <file.ax|dir> [-o dist_dir]
  axiom serve        <file.ax|dir> [--port 8787] [--db ./axiom_durable.db]
  axiom studio       [--port 8080]
  axiom daemon       [--socket <path>] [--cache-dir <dir>]
  axiom bootstrap    [--asm|--obj] [bootstrap/axiomc_self.ax]
  axiom inspect-debug <binary> [--pc 0x...] [--json]

Verify & Proof
  axiom check        <file.ax|dir> [--strength] [--json] [--incremental]
      Prove contracts, and run each proven function on generated inputs.
      --strength warns about weak contracts in check and infer-specs.
  axiom captures     <file.ax|dir> [--json]
      Summarize effects, callbacks and how parameter memory escapes.
  axiom prove        <file.ax|dir> --fn NAME
                     [--noninterference] [--alethe NEW_DIR]
                     [--checker carcara|builtin|both] [--json]
      --noninterference checks public return independence from secrets.
      --alethe writes proof evidence to a new directory for replay.
  axiom replay-proof <dir> --digest MANIFEST_SHA256 [--source <file.ax|dir>]
                     [--checker builtin|carcara|both] [--json]
      Built-in replay is offline. --source regenerates all obligations
      with the local compiler and Z3 before checking stored proofs.
  axiom verify-bin   <binary> (--trusted-key public.bin | --integrity-only)
                     [--json]
  axiom audit        <file.ax|dir> [--json]
  axiom audit-diff   <old.ax|dir> <new.ax|dir> [--mem] [--perf] [--strength] [--json]
      --strength fails on contract warnings in the new module.
  axiom diff-verify  <old.ax> <new.ax> [--json]
  axiom fuzz         <file.ax> [--fn <name>] [--iters 100000] [--json]
      Eligible functions use the JIT automatically without --jit.
  axiom trace        <file.ax|dir> [--json]

AI Agent Tools
  axiom repo-map     <dir|file.ax> [--json]
  axiom primer
  axiom context-pack <file.ax|dir> [--focus <fn>] [--hops 1] [--bodies focus_only] [--json]
  axiom slice        <file.ax|dir> <symbol> [--budget 600] [--bodies focus_only] [--json]
  axiom impact       <file.ax|dir> <symbol> [--json]
  axiom holes        <file.ax|dir> [--live | --fn NAME --inputs '[{"x":8}]']
                     [--json]
      Use --live to observe holes while running test blocks.
  axiom patch        <file.ax|dir> --fn <name>
                     (--hole <id> --expr <e> | --body <blk>
                      | --guard <cond> --ret <e>) [--write] [--json]
                     [--export-patch <file> --new <file>]
                     [--apply-patch <file> [--verify-equiv]]
  axiom synth        <spec.ax> [--write] [--json]
  axiom fix          <file.ax> [--write] [--json]
  axiom fix          <file.ax|dir> --syntax [--write] [--json]
      --syntax only replaces old spellings by new ones, and proves nothing.
  axiom infer-specs  <file.ax|dir> [--write] [--strength] [--json]
  axiom heal         <file.ax|dir> [--write] [--mem] [--json]
  axiom verify-loop  <file.ax> [--iters 50000] [--write] [--json]
  axiom ship         <spec.ax> [-o out]
                     [--iters 50000] [--fast] [--write] [--json]
  axiom migrate      <file> [--from auto|python|go|rust] [--json]
  axiom lsp
  axiom mcp          [--profile core|full] [--allow-tests]
  axiom sessions     [--socket <path>] [--state-dir <dir>] [--allow-tests] [--require-tests] [--sandbox]
                     [--forbid-proof-regression] [--forbid-spec-weakening]
                     [--forbid-capability-escalation] [--forbid-test-deletion]

Bench & Sim
  axiom bench
  axiom bench        <file.ax|dir> --micro [--filter TEXT] [--warmup N]
                     [--samples N] [--iterations N] [--json]
      Measure [bench] tests after warmup.
  axiom compare      [--arena [--quick] [--json]]
  axiom profile      <file.ax|dir> [--mem] [--no-live] [--json]
  axiom explain      <file.ax|dir> [--json]
  axiom explain      [--diagnostic] ID [--json] | --list [--json]
  axiom superopt     <file.ax> [--json]
  axiom sim          <file.ax|dir> [--seeds 300]
                     [--seed 0x1234|sim://...] [--jit] [--json]
  axiom cluster-sim  <file.ax|dir> [--nodes 3] [--seeds 150]
                     [--drop-pct 15] [--dup-pct 20]
                     [--seed 0x...|sim://cluster:...] [--json]
  axiom diff-fuzz    [--suite stress|ownership] [--seeds 200]
                     [--seed 0x03100A10] [--json]"#
);

pub(super) fn parse_seed(s: &str) -> u64 {
    parse_sim_seed(s).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1)
    })
}

pub(super) fn flag_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

/// The word at `place`, unless the options start there.
fn argument(args: &[String], place: usize) -> Option<&str> {
    let word = args.get(place).map(String::as_str);
    word.filter(|word| !word.starts_with('-'))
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
    let mut args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("{USAGE}");
        process::exit(1);
    }

    let cmd = args[1].clone();
    let cmd = cmd.as_str();
    if matches!(cmd, "--help" | "-h" | "help") {
        println!("{USAGE}");
        return;
    }
    if cmd == "doc" && doc_packages::dispatch(&args[2..]) {
        return;
    }
    // Only the servers start the worker.
    if cmd != "worker" {
        let words = args.split_off(2);
        let pkg_json = cmd == "pkg" && words.iter().any(|s| s == "--json");
        match options::arrange(cmd, &words) {
            Ok(Some(options))
                if cmd == "pkg"
                    && options
                        .iter()
                        .any(|s| matches!(s.as_str(), "-h" | "--help")) =>
            {
                return pkg::help(pkg_json);
            }
            Ok(Some(words)) => args.extend(words),
            Ok(None) => {
                eprintln!("{USAGE}");
                process::exit(1);
            }
            Err(e) => {
                eprintln!("axiom {cmd}: {e}\nSee axiom --help");
                if pkg_json {
                    pkg::fail(true, "INVALID_ARGUMENT", &e);
                }
                process::exit(2);
            }
        }
    }
    let json_flag = args.iter().any(|a| a == "--json");
    if cmd == "primer" {
        match primer::generate() {
            Ok(card) => print!("{card}"),
            Err(err) => {
                eprintln!("primer: {err}");
                process::exit(1)
            }
        }
        return;
    }
    if cmd == "explain" {
        match doc_quality::explain(&args[2..], json_flag) {
            Ok(true) => return,
            Ok(false) => (),
            Err(error) => {
                eprintln!("{error}");
                process::exit(1);
            }
        }
    }

    if matches!(cmd, "mcp" | "lsp" | "sessions" | "worker") {
        let served = match (cmd, args.get(4).map(String::as_str)) {
            ("sessions", _) => serve_sessions(&args[2..]),
            #[cfg(unix)]
            ("worker", Some("semantic-test")) => crate::ai::semantic::runner::serve(false),
            #[cfg(unix)]
            ("worker", Some("semantic-sandbox")) => crate::ai::semantic::runner::serve(true),
            #[cfg(unix)]
            ("worker", Some("sandbox-test")) => runner::serve_sandbox(),
            ("mcp", _) => acp::run_mcp_stdio_server(
                args[2..].iter().any(|a| a == "--allow-tests"),
                args[2..]
                    .windows(2)
                    .any(|pair| pair == ["--profile", "full"]),
            ),
            ("lsp", _) => lsp::run_lsp_stdio_server(),
            (_, Some("mcp")) => {
                acp::run_mcp_worker(args.get(5).is_some_and(|a| a == "--allow-tests"))
            }
            (_, Some("audit-diff")) => acp::run_audit_diff_worker(),
            (_, Some("daemon")) => crate::daemon::run_worker(args.get(5).map(Path::new)),
            (_, Some("studio")) => studio::run_worker(),
            _ => Err(std::io::Error::other("only a server starts a worker")),
        };
        if let Err(e) = served {
            eprintln!("{cmd}: {e}");
            process::exit(1);
        }
        return;
    }
    if cmd == "init" {
        let dir = Path::new(argument(&args, 2).unwrap_or("."));
        let pkg_name = init::init_package(dir, flag_val(&args, "--name")).unwrap_or_else(|e| {
            eprintln!("axiom init: {e}");
            process::exit(1);
        });
        println!(
            "Initialized Axiom package `{pkg_name}` in {} (axiom.toml + src/main.ax + src/util.ax)",
            dir.display()
        );
        return;
    }

    if cmd == "daemon" {
        #[cfg(unix)]
        {
            let sock = match flag_val(&args, "--socket") {
                Some(sock) => Ok(PathBuf::from(sock)),
                None => crate::util::own_folder::own_folder()
                    .map(|dir| dir.join("axiomd.sock"))
                    .map_err(|e| format!("{e}; choose another place with --socket")),
            };
            let cache_dir = flag_val(&args, "--cache-dir").map(PathBuf::from);
            if let Err(e) = sock.and_then(|sock| crate::daemon::run_daemon(&sock, cache_dir)) {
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
        let suite = match args.iter().position(|a| a == "--suite") {
            Some(at) => args.get(at + 1).map_or("", String::as_str),
            None => "stress",
        };
        let suite = crate::ai::diff_fuzz::Suite::parse(suite).unwrap_or_else(|e| {
            eprintln!("diff-fuzz error: {e}");
            process::exit(1);
        });
        let rep = crate::ai::diff_fuzz::run_suite(suite, count, base_seed);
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

    if matches!(cmd, "test" | "doc" | "bench") && args.len() > 2 {
        if let Err(error) = devtools::dispatch(cmd, Path::new(&args[2]), &args[3..]) {
            eprintln!("{error}");
            process::exit(1);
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
        if args.len() > 2 {
            eprintln!("axiom compare: --quick and --json need --arena");
            process::exit(2);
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
        if let Err(e) = studio::serve_studio(port) {
            eprintln!("studio error: {}", e);
            process::exit(1);
        }
        return;
    }

    if cmd == "bootstrap" {
        let mode = if args[2..].iter().any(|a| a == "--obj") {
            runner::BootstrapMode::Obj
        } else if args[2..].iter().any(|a| a == "--asm") {
            runner::BootstrapMode::Asm
        } else {
            runner::BootstrapMode::Llvm
        };
        let self_path = args[2..]
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("bootstrap/axiomc_self.ax"));
        if let Err(e) = runner::run_fixed_point_bootstrap(&self_path, mode) {
            eprintln!("bootstrap error: {}", e);
            process::exit(1);
        }
        return;
    }

    if args.len() < 3 {
        eprintln!("{USAGE}");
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
    eprintln!("{USAGE}");
    process::exit(1);
}

fn serve_sessions(options: &[String]) -> std::io::Result<()> {
    use crate::ai::semantic::protocol::SessionHub;
    use std::io::{self, BufRead, Write};
    // Parse the arranged options in pairs so a path named --allow-tests
    // cannot accidentally grant execution permission.
    let mut words = options.iter();
    let (mut socket, mut state_dir, mut allow_tests) = (None, None, false);
    let mut require_tests = false;
    let mut policy = crate::ai::semantic::policy::CommitPolicy::default();
    let mut sandbox = false;
    while let Some(flag) = words.next() {
        match flag.as_str() {
            "--socket" => socket = words.next(),
            "--state-dir" => state_dir = words.next(),
            "--allow-tests" => allow_tests = true,
            "--require-tests" => require_tests = true,
            "--forbid-proof-regression" => policy.proof_regression = true,
            "--forbid-spec-weakening" => policy.spec_weakening = true,
            "--forbid-capability-escalation" => policy.capability_escalation = true,
            "--forbid-test-deletion" => policy.test_deletion = true,
            "--sandbox" => sandbox = true,
            _ => unreachable!("validated session option"),
        }
    }
    #[cfg(not(unix))]
    if allow_tests || require_tests {
        return Err(io::Error::other("session tests require Unix"));
    }
    let mut hub = match state_dir {
        None => SessionHub::default(),
        #[cfg(unix)]
        Some(dir) => SessionHub::persistent(Path::new(dir)).map_err(io::Error::other)?,
        #[cfg(not(unix))]
        Some(_) => return Err(io::Error::other("--state-dir requires Unix")),
    };
    hub.allow_tests = allow_tests || require_tests;
    hub.require_tests = require_tests;
    hub.policy = policy;
    if sandbox && !hub.allow_tests {
        return Err(io::Error::other(
            "--sandbox requires --allow-tests or --require-tests",
        ));
    }
    hub.sandbox = sandbox;
    if let Some(path) = socket {
        #[cfg(unix)]
        return crate::daemon::run_sessions_with_hub(Path::new(path), hub)
            .map_err(io::Error::other);
        #[cfg(not(unix))]
        return Err(io::Error::other(format!(
            "Unix sockets unavailable for {path}"
        )));
    }
    let mut sessions = hub.connect();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().split(b'\n') {
        let response = sessions.handle_line(&line?);
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}
