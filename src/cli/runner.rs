//! CLI test runner (`axiom test`) and fixed-point self-hosting bootstrap (`axiom bootstrap`).

use super::TestOptions;
use crate::acp;
use crate::ast::{Item, Module, TestDef};
use crate::backend::jit_rt::JitError;
use crate::codegen_llvm::{compile_to_native_with_opt_level, link_llvm_ir_with_runtime_level};
use crate::frontend::fn_key::{Digest, test_keys};
use crate::inc_jit::IncrementalJitEngine;
use crate::incremental::IncrementalDb;
use crate::runtime::{Coverage, Interpreter};
use crate::sha256::sha256_hex;
use crate::smt::VerifyStatus;
use crate::test_cache::{TestCache, is_deterministic_pure_test};
use crate::util::own_folder::Scratch;
use crate::workspace::load_workspace;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BootstrapMode {
    Llvm,
    Asm,
    Obj,
}

fn link_object_with_runtime(obj_path: &Path, out_bin: &Path) -> Result<(), String> {
    let mut cc = Command::new("cc");
    cc.arg(obj_path);
    axiom_rt::archive::link_archive(&mut cc, false, false)?;
    if cfg!(target_os = "macos") {
        cc.arg("-Wl,-dead_strip");
    } else if cfg!(target_os = "linux") {
        cc.args(["-Wl,--gc-sections", "-pthread", "-lm"]);
    }
    cc.arg("-o").arg(out_bin);
    let cc_out = cc
        .output()
        .map_err(|e| format!("failed running linker `cc`: {e}"))?;
    if !cc_out.status.success() {
        return Err(format!(
            "linker failed on {}:\n{}",
            obj_path.display(),
            String::from_utf8_lossy(&cc_out.stderr)
        ));
    }
    Ok(())
}

fn link_native_asm_with_runtime(asm_path: &Path, out_bin: &Path) -> Result<(), String> {
    let obj_path = asm_path.with_extension("o");
    let as_out = Command::new("as")
        .args([asm_path.as_os_str(), "-o".as_ref(), obj_path.as_os_str()])
        .output()
        .map_err(|e| format!("failed running assembler `as`: {e}"))?;
    if !as_out.status.success() {
        return Err(format!(
            "assembler failed on {}:\n{}",
            asm_path.display(),
            String::from_utf8_lossy(&as_out.stderr)
        ));
    }
    link_object_with_runtime(&obj_path, out_bin)
}

pub(super) fn run_fixed_point_bootstrap(
    self_path: &Path,
    mode: BootstrapMode,
) -> Result<(), String> {
    let (flag, ext, banner, stage_kind): (Option<&str>, &str, &str, &str) = match mode {
        BootstrapMode::Llvm => (
            None,
            "ll",
            "=== Axiom Fixed-Point Self-Hosting Bootstrap ===",
            "IR",
        ),
        BootstrapMode::Asm => {
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                (
                    Some("--asm-arm64"),
                    "s",
                    "=== Axiom Fixed-Point Self-Hosting Bootstrap (Native ARM64 Assembly) ===",
                    "ARM64 ASM",
                )
            } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                (
                    Some("--asm-x86_64"),
                    "s",
                    "=== Axiom Fixed-Point Self-Hosting Bootstrap (Native x86_64 Assembly) ===",
                    "X86_64 ASM",
                )
            } else {
                return Err("`axiom bootstrap --asm` requires macOS arm64 or Linux x86_64".into());
            }
        }
        BootstrapMode::Obj => {
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                (
                    Some("--obj-arm64"),
                    "o",
                    "=== Axiom Fixed-Point Self-Hosting Bootstrap (Direct ARM64 Mach-O .o, Zero LLVM & Zero `as`) ===",
                    "ARM64 OBJ",
                )
            } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                (
                    Some("--obj-x86_64"),
                    "o",
                    "=== Axiom Fixed-Point Self-Hosting Bootstrap (Direct x86_64 ELF64 .o, Zero LLVM & Zero `as`) ===",
                    "X86_64 OBJ",
                )
            } else {
                return Err("`axiom bootstrap --obj` requires macOS arm64 or Linux x86_64".into());
            }
        }
    };
    let t_total = Instant::now();
    println!("{banner}");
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

    let scratch = Scratch::new()?;
    let stage1_bin = scratch.path().join("stage1");
    let stage2_out = scratch.path().join(format!("stage2.{ext}"));
    let stage2_bin = scratch.path().join("stage2");
    let stage3_out = scratch.path().join(format!("stage3.{ext}"));

    let fast = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        crate::backend::codegen_arm64::compile_to_arm64_fast_linked(&ws.merged, &stage1_bin)
            .map(|result| result.compile_us / 1000)
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        crate::backend::codegen_x86_64::compile_to_x86_64_fast_linked(&ws.merged, &stage1_bin)
            .map(|result| result.compile_us / 1000)
    } else {
        Err("no built-in linker for this host".into())
    };
    let (backend, compile_ms) = match fast {
        Ok(ms) => ("built-in linker", ms),
        Err(reason) => {
            eprintln!("  [Stage-0] Using LLVM for Stage-1: {reason}");
            let built =
                compile_to_native_with_opt_level(&ws.merged, &proven, &stage1_bin, false, "-O0")?;
            ("LLVM", built.compile_ms)
        }
    };
    let tables = ws
        .merged
        .items
        .iter()
        .filter(|item| matches!(item, Item::Table(_)))
        .count();
    println!(
        "  [Stage-0 -> Stage-1] Built native compiler ({tables} SoA tables, {backend}) in {compile_ms} ms"
    );

    let t1 = Instant::now();
    let mut s1_cmd = Command::new(&stage1_bin);
    if let Some(f) = flag {
        s1_cmd.arg(f);
    }
    let s1 = s1_cmd
        .args([self_path.to_str().unwrap(), stage2_out.to_str().unwrap()])
        .output()
        .map_err(|e| format!("failed running Stage-1: {}", e))?;
    if !s1.status.success() {
        return Err(format!(
            "Stage-1 failed:\n{}\n{}",
            String::from_utf8_lossy(&s1.stdout),
            String::from_utf8_lossy(&s1.stderr)
        ));
    }
    let s1_ms = t1.elapsed().as_millis();
    let s1_summary: String = String::from_utf8_lossy(&s1.stdout)
        .lines()
        .filter(|l| l.starts_with("[axiomc-self]"))
        .collect::<Vec<_>>()
        .join(" | ");
    println!(
        "  [Stage-1 -> Stage-2 {stage_kind}] {} ({} ms)",
        s1_summary, s1_ms
    );

    let t_link = Instant::now();
    match mode {
        BootstrapMode::Obj => {
            link_object_with_runtime(&stage2_out, &stage2_bin)?;
            println!(
                "  [Stage-2 Link] Linked native axiomc_stage2 (ZERO LLVM, ZERO `as`) in {} ms",
                t_link.elapsed().as_millis()
            );
        }
        BootstrapMode::Asm => {
            link_native_asm_with_runtime(&stage2_out, &stage2_bin)?;
            println!(
                "  [Stage-2 Assemble+Link] Built native axiomc_stage2 (ZERO LLVM) in {} ms",
                t_link.elapsed().as_millis()
            );
        }
        BootstrapMode::Llvm => {
            link_llvm_ir_with_runtime_level(&stage2_out, &stage2_bin, "-O0", false)?;
            println!(
                "  [Stage-2 Link] Linked native axiomc_stage2 in {} ms",
                t_link.elapsed().as_millis()
            );
        }
    }

    let t2 = Instant::now();
    let mut s2_cmd = Command::new(&stage2_bin);
    if let Some(f) = flag {
        s2_cmd.arg(f);
    }
    let s2 = s2_cmd
        .args([self_path.to_str().unwrap(), stage3_out.to_str().unwrap()])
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
    println!(
        "  [Stage-2 -> Stage-3 {stage_kind}] {} ({} ms)",
        s2_summary, s2_ms
    );

    let bytes2 = fs::read(&stage2_out).map_err(|e| format!("read stage2.{ext}: {}", e))?;
    let bytes3 = fs::read(&stage3_out).map_err(|e| format!("read stage3.{ext}: {}", e))?;
    let hash2 = sha256_hex(&bytes2);
    let hash3 = sha256_hex(&bytes3);

    println!(
        "  SHA-256(stage2.{ext}): {} ({} bytes)",
        hash2,
        bytes2.len()
    );
    println!(
        "  SHA-256(stage3.{ext}): {} ({} bytes)",
        hash3,
        bytes3.len()
    );

    if bytes2 != bytes3 || hash2 != hash3 {
        return Err(format!(
            "FIXED-POINT MISMATCH: stage2.{ext} != stage3.{ext}"
        ));
    }
    println!(
        "  ✓ FIXED-POINT CONVERGED (100% bit-for-bit identical in {} ms)",
        t_total.elapsed().as_millis()
    );
    Ok(())
}

/// Run the unchanged body of a test natively.
fn run_with_jit(
    engine: &mut IncrementalJitEngine,
    m: &crate::ast::Module,
    t: &crate::ast::TestDef,
) -> Result<(), JitError> {
    // Source code cannot name this function, so the test can still call its module's `main`.
    const ENTRY: &str = "$test";
    if m.items.iter().any(|it| matches!(it, Item::Table(_))) {
        return Err("tests with tables run in the interpreter".into());
    }
    let mut body = t.body.clone();
    if let Some(last) = body.tail.take() {
        let span = last.span();
        body.stmts
            .push(crate::ast::Stmt::ExprStmt { expr: *last, span });
    }
    let mut test_mod = m.clone();
    test_mod.items.push(Item::Fn(crate::ast::FnDef {
        tier: crate::ast::Tier::Shared,
        reactive: false,
        memo: false,
        fast_math: false,
        is_drop_glue: false,
        name: ENTRY.into(),
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        effect_params: Vec::new(),
        params: Vec::new(),
        ret_ty: crate::ast::TypeExpr::Unit,
        // Handler specialization removes functions that still declare a user effect.
        uses: crate::verify::builtins::builtin_effects()
            .into_iter()
            .map(String::from)
            .collect(),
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
    engine.run_incremental_entry(&test_mod, ENTRY).map(|_| ())
}

#[derive(serde::Serialize)]
#[serde(tag = "status", content = "reason", rename_all = "lowercase")]
enum Verdict {
    Passed,
    Failed(String),
    Inconclusive(String),
}

#[derive(serde::Serialize)]
struct TestResult<'a> {
    name: &'a str,
    #[serde(flatten)]
    verdict: Verdict,
    console: Vec<String>,
    jit: bool,
    cached: bool,
    duration_ms: f64,
}

struct SelectedTest<'a> {
    def: &'a TestDef,
    key: Digest,
}

fn run_batch<'a>(
    module: &Module,
    tests: &[(usize, &'a TestDef)],
    jit: bool,
    sandbox: bool,
    coverage: Option<&Coverage>,
) -> Vec<(usize, TestResult<'a>)> {
    let mut engine = jit.then(IncrementalJitEngine::new);
    let mut results = Vec::with_capacity(tests.len());
    for &(slot, test) in tests {
        let start = Instant::now();
        let native = engine
            .as_mut()
            .map(|engine| run_with_jit(engine, module, test));
        let mut console = Vec::new();
        let native_passed = matches!(native, Some(Ok(())));
        let verdict = if sandbox {
            let mut interp = Interpreter::new(module, 0xA10_7E57);
            if let Some(c) = coverage {
                interp.set_coverage(c);
            }
            let result = interp.run_sandbox_test(test);
            console = std::mem::take(&mut interp.world.console_out);
            result.map_or_else(Verdict::Failed, |_| Verdict::Passed)
        } else if native_passed {
            Verdict::Passed
        } else {
            let mut interp = Interpreter::new(module, 0xA10_7E57);
            if let Some(c) = coverage {
                interp.set_coverage(c);
            }
            let seen = interp.run_test(test);
            console = std::mem::take(&mut interp.world.console_out);
            // Replay can explain a native fault but cannot turn one into a pass.
            match (native, seen) {
                (_, Err(fault)) if !fault.is_inconclusive() => Verdict::Failed(fault.display()),
                (Some(Err(e @ (JitError::Fault(_) | JitError::Exit(_)))), _) => {
                    Verdict::Failed(format!("only in JIT code: {e}"))
                }
                (_, Err(fault)) => Verdict::Inconclusive(fault.display()),
                (_, Ok(())) => Verdict::Passed,
            }
        };
        results.push((
            slot,
            TestResult {
                name: &test.name,
                verdict,
                console,
                jit: native_passed,
                cached: false,
                duration_ms: if sandbox {
                    0.0
                } else {
                    start.elapsed().as_secs_f64() * 1000.0
                },
            },
        ));
    }
    results
}

// Native Console.print writes directly to process stdout, including from called helpers.
fn prints_to_console(module: &Module) -> bool {
    use crate::ast::{Block, Expr};
    use crate::smt::index::{Node, walk_block};
    let prints = |block: &Block| {
        let mut found = false;
        walk_block(block, &mut |node| {
            found |= matches!(node, Node::Expr(Expr::MethodCall { receiver, method, .. })
                if receiver == "Console" && method == "print");
        });
        found
    };
    module.items.iter().any(|item| match item {
        Item::Test(t) => prints(&t.body),
        Item::Fn(f) => prints(&f.body),
        Item::Impl(i) => i.methods.iter().any(|f| prints(&f.body)),
        _ => false,
    })
}

fn run_selected<'a>(
    module: &'a Module,
    options: &TestOptions,
    coverage: Option<&Coverage>,
    test_cache: Option<&TestCache>,
) -> Result<(Vec<TestResult<'a>>, Vec<SelectedTest<'a>>, String), String> {
    let tags: Vec<_> = options.tags.iter().map(|tag| format!("[{tag}]")).collect();
    let all_keys = if test_cache.is_some() {
        test_keys(module)
    } else {
        Vec::new()
    };
    let mut key_iter = all_keys.into_iter();
    let selected: Vec<SelectedTest<'a>> = module
        .items
        .iter()
        .filter_map(|item| {
            let Item::Test(test) = item else { return None };
            let key = key_iter.next().map_or([0u8; 32], |k| k.key);
            (options
                .filter
                .as_ref()
                .is_none_or(|s| test.name.contains(s))
                && tags.iter().all(|tag| test.name.contains(tag)))
            .then_some(SelectedTest { def: test, key })
        })
        .collect();
    let capture = options.jobs > 1 || options.json.is_some() || options.junit.is_some();
    let jit = options.jit && !(capture && prints_to_console(module));
    if options.jit && !jit {
        eprintln!("using the interpreter to capture Console.print per test");
    }
    let engine_tag = if jit {
        format!("jit:{}", axiom_direct::build_id())
    } else {
        "interp".to_owned()
    };

    let mut slots: Vec<Option<TestResult<'a>>> = (0..selected.len()).map(|_| None).collect();
    let mut to_run: Vec<(usize, &'a TestDef)> = Vec::new();
    for (idx, item) in selected.iter().enumerate() {
        if test_cache.is_some_and(|c| c.is_passed(&engine_tag, &item.key)) {
            slots[idx] = Some(TestResult {
                name: &item.def.name,
                verdict: Verdict::Passed,
                console: Vec::new(),
                jit,
                cached: true,
                duration_ms: 0.0,
            });
        } else {
            to_run.push((idx, item.def));
        }
    }

    let workers = options
        .jobs
        .min(to_run.len())
        .min(std::thread::available_parallelism().map_or(1, usize::from));
    if !to_run.is_empty() {
        if workers <= 1 {
            for (slot, res) in run_batch(module, &to_run, jit, options.sandbox, coverage) {
                slots[slot] = Some(res);
            }
        } else {
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in to_run.chunks(to_run.len().div_ceil(workers)) {
                    handles.push(
                        crate::parser::pass_thread()
                            .spawn_scoped(scope, move || {
                                run_batch(module, chunk, jit, options.sandbox, coverage)
                            })
                            .map_err(|e| format!("cannot start test worker: {e}"))?,
                    );
                }
                for handle in handles {
                    for (slot, res) in handle.join().map_err(|_| "test worker panicked")? {
                        slots[slot] = Some(res);
                    }
                }
                Ok::<(), String>(())
            })?;
        }
    }
    let results = slots.into_iter().map(|s| s.unwrap()).collect();
    Ok((results, selected, engine_tag))
}

pub(super) fn run_axiom_tests(path: &Path, options: &TestOptions) -> Result<(), String> {
    let t0 = Instant::now();
    let ws = load_workspace(path)?;
    let mut destinations = BTreeSet::new();
    for file in [&options.json, &options.junit, &options.lcov]
        .into_iter()
        .flatten()
    {
        let target = super::devtools::destination(file)?;
        if ws.files.values().any(|(source, _, _)| *source == target) || !destinations.insert(target)
        {
            return Err(format!(
                "use a separate output file for each report: {}",
                file.display()
            ));
        }
    }
    let (rep, inc_note) = if options.incremental {
        let mut db = IncrementalDb::load_from_dir(&ws.root_dir);
        let (rep, hits, z3_calls, cutoffs) = acp::analyze_module_incremental(&mut db, &ws.merged);
        db.persist_changes(&ws.root_dir);
        (
            rep,
            format!(" | Z3 cache hits: {hits}, runs: {z3_calls}, cutoffs: {cutoffs}"),
        )
    } else {
        (acp::analyze_module(&ws.merged), String::new())
    };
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
        "=== Axiom Test Runner: `{}` (Tier 0 PASSED | {} Z3 Proven{}{}) ===",
        ws.merged.name,
        proven_cnt,
        if options.jit { " | JIT" } else { "" },
        inc_note
    );
    let coverage = options.lcov.as_ref().map(|_| Coverage::new(&ws));
    let use_test_cache = options.incremental && !options.sandbox && options.lcov.is_none();
    let mut test_cache = use_test_cache.then(|| TestCache::load_from_dir(&ws.root_dir));
    #[cfg(unix)]
    let _running = if options.sandbox {
        crate::backend::worker::sandbox_limits()?;
        Some(crate::backend::worker::Running::start())
    } else {
        None
    };
    let (tests, selected, engine_tag) =
        run_selected(&ws.merged, options, coverage.as_ref(), test_cache.as_ref())?;
    if let Some(cache) = test_cache.as_mut() {
        for (res, sel) in tests.iter().zip(&selected) {
            if !res.cached
                && matches!(res.verdict, Verdict::Passed)
                && is_deterministic_pure_test(&ws.merged, sel.def)
            {
                cache.record_passed(&engine_tag, &sel.key, sel.def.name.as_str());
            }
        }
        cache.persist_changes(&ws.root_dir);
    }
    let mut passed = 0;
    let mut cached_hits = 0;
    let mut failed = 0;
    let mut inconclusive = 0;
    for test in &tests {
        let name = test.name;
        match &test.verdict {
            Verdict::Passed => {
                passed += 1;
                if test.cached {
                    cached_hits += 1;
                }
                let tag = if test.cached {
                    " [CACHED]"
                } else if test.jit {
                    " [JIT]"
                } else {
                    ""
                };
                println!(
                    "  ✓ test \"{name}\"{tag} ... ok ({:.2} ms)",
                    test.duration_ms
                );
                continue;
            }
            Verdict::Failed(reason) => {
                failed += 1;
                println!("  ✗ test \"{name}\" ... FAILED: {reason}");
            }
            Verdict::Inconclusive(reason) => {
                inconclusive += 1;
                println!("  ? test \"{name}\" ... INCONCLUSIVE: {reason}");
            }
        }
        for line in &test.console {
            println!("      {line}");
        }
    }
    let undecided = match inconclusive {
        0 => String::new(),
        n => format!("; {n} inconclusive"),
    };
    let duration_ms = if options.sandbox {
        0.0
    } else {
        t0.elapsed().as_secs_f64() * 1000.0
    };
    let cached_note = if cached_hits > 0 {
        format!(", {cached_hits} cached")
    } else {
        String::new()
    };
    println!(
        "test result: {passed} passed; {failed} failed{undecided} (total {duration_ms:.2} ms{cached_note})"
    );
    let module = &ws.merged.name;
    if let Some(path) = &options.json {
        let report = serde_json::json!({ "module": module, "passed": passed, "cached": cached_hits,
            "failed": failed, "inconclusive": inconclusive, "duration_ms": duration_ms, "tests": tests });
        super::devtools::publish(path, &report.to_string())?;
    }
    if let Some(path) = &options.junit {
        let xml = junit(module, &tests, failed, inconclusive, duration_ms);
        super::devtools::publish(path, &xml)?;
    }
    if let (Some(c), Some(path)) = (&coverage, &options.lcov) {
        super::devtools::publish(path, &c.lcov())?;
    }
    match (failed, inconclusive) {
        (0, 0) => Ok(()),
        (0, n) => Err(format!("{n} test(s) inconclusive")),
        (n, _) => Err(format!("{n} test(s) failed")),
    }
}

fn xml_escape(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            '\0'..='\x1f' | '\u{fffe}' | '\u{ffff}' => out.push('�'),
            _ => out.push(c),
        }
    }
    out
}

fn junit(
    module: &str,
    tests: &[TestResult<'_>],
    failed: usize,
    skipped: usize,
    duration_ms: f64,
) -> String {
    use std::fmt::Write;
    let module = xml_escape(module);
    let mut out = format!(
        "<testsuite name=\"{module}\" tests=\"{}\" failures=\"{failed}\" errors=\"0\" skipped=\"{skipped}\" time=\"{:.9}\">\n",
        tests.len(),
        duration_ms / 1000.0
    );
    for test in tests {
        writeln!(
            out,
            "  <testcase classname=\"{module}\" name=\"{}\" time=\"{:.9}\">",
            xml_escape(test.name),
            test.duration_ms / 1000.0
        )
        .unwrap();
        match &test.verdict {
            Verdict::Passed => (),
            Verdict::Failed(reason) => {
                writeln!(out, "    <failure message=\"{}\"/>", xml_escape(reason)).unwrap()
            }
            Verdict::Inconclusive(reason) => {
                writeln!(out, "    <skipped message=\"{}\"/>", xml_escape(reason)).unwrap()
            }
        }
        if !test.console.is_empty() {
            writeln!(
                out,
                "    <system-out>{}</system-out>",
                xml_escape(&test.console.join("\n"))
            )
            .unwrap();
        }
        out.push_str("  </testcase>\n");
    }
    out.push_str("</testsuite>\n");
    out
}

#[cfg(not(unix))]
pub(super) fn sandbox_tests(_: &Path, _: &TestOptions) -> Result<(), String> {
    Err("--sandbox requires Unix workers".into())
}

#[cfg(unix)]
pub(super) fn sandbox_tests(path: &Path, options: &TestOptions) -> Result<(), String> {
    use crate::backend::worker::{REQUEST, Worker};
    if options.jit || options.incremental || options.jobs != 1 {
        return Err(
            "--sandbox requires the serial interpreter without --jit or --incremental".into(),
        );
    }
    let request = serde_json::to_string(&(path, options)).map_err(|e| e.to_string())?;
    let outcome = Worker::new(vec!["sandbox-test".into()]).ask(&request, Some(REQUEST));
    print!("{}", outcome.output);
    let reply = outcome
        .result
        .map_err(|e| format!("sandbox trace: worker stopped: {e}"))?;
    serde_json::from_str(&reply).map_err(|e| format!("invalid sandbox report: {e}"))?
}

#[cfg(unix)]
pub(super) fn serve_sandbox() -> std::io::Result<()> {
    crate::backend::worker::serve(|request| {
        let result = serde_json::from_str::<(std::path::PathBuf, TestOptions)>(request)
            .map_err(|e| e.to_string())
            .and_then(|(path, opts)| {
                if !opts.sandbox || opts.jit || opts.incremental || opts.jobs != 1 {
                    return Err("invalid sandbox options".into());
                }
                run_axiom_tests(&path, &opts)
            });
        serde_json::to_string(&result).expect("JSON test result")
    })
}
