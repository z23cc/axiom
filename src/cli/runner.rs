//! CLI test runner (`axiom test`) and fixed-point self-hosting bootstrap (`axiom bootstrap`).

use crate::acp;
use crate::ast::Item;
use crate::codegen_llvm::{compile_to_native_with_opt_level, link_llvm_ir_with_runtime_level};
use crate::inc_jit::IncrementalJitEngine;
use crate::incremental::IncrementalDb;
use crate::runtime::Interpreter;
use crate::sha256::sha256_hex;
use crate::smt::VerifyStatus;
use crate::workspace::load_workspace;
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) fn run_fixed_point_bootstrap(self_path: &Path) -> Result<(), String> {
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

    let fast = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        crate::backend::codegen_arm64::compile_to_arm64_fast_linked(
            &ws.merged,
            &proven,
            &stage1_bin,
        )
        .map(|result| result.compile_us / 1000)
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        crate::backend::codegen_x86_64::compile_to_x86_64_fast_linked(
            &ws.merged,
            &proven,
            &stage1_bin,
        )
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
    let s1 = Command::new(&stage1_bin)
        .args([self_path.to_str().unwrap(), stage2_ll.to_str().unwrap()])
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
    println!("  [Stage-1 -> Stage-2 IR] {} ({} ms)", s1_summary, s1_ms);

    let t_link = Instant::now();
    link_llvm_ir_with_runtime_level(&stage2_ll, &stage2_bin, "-O0", false)?;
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

fn try_run_test_jit(
    engine: &mut IncrementalJitEngine,
    m: &crate::ast::Module,
    t: &crate::ast::TestDef,
) -> Option<bool> {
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
        fast_math: false,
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
    match engine.run_incremental(&test_mod) {
        Ok(res) => match res.value {
            crate::codegen_arm64::JitValue::U64(0) | crate::codegen_arm64::JitValue::I64(0) => {
                Some(true)
            }
            _ => Some(false),
        },
        Err(_) => None,
    }
}

pub(super) fn run_axiom_tests(
    path: &Path,
    jit_flag: bool,
    incremental: bool,
) -> Result<(), String> {
    use std::time::Instant;
    let t0 = Instant::now();
    let ws = load_workspace(path)?;
    let (rep, inc_note) = if incremental {
        let mut db = IncrementalDb::load_from_dir(&ws.root_dir);
        let (rep, hits, z3_calls, cutoffs) = acp::analyze_module_incremental(&mut db, &ws.merged);
        let _ = db.save_to_dir(&ws.root_dir);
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
        if jit_flag { " | JIT" } else { "" },
        inc_note
    );
    let mut jit_engine = IncrementalJitEngine::new();
    let mut passed = 0usize;
    let mut failed = 0usize;
    for item in &ws.merged.items {
        if let Item::Test(t) = item {
            let tt = Instant::now();
            if jit_flag {
                if let Some(true) = try_run_test_jit(&mut jit_engine, &ws.merged, t) {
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
