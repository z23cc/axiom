//! In-Process `--jit` Million-Exec/s Concolic Fuzzer (`axiom fuzz` / MCP `axiom_fuzz`).
//!
//! Combines three engines to hunt down hidden nonlinear/boundary bugs beyond static SMT:
//!   1. Concolic Literal Extraction: scans AST branches/contracts for magic constants (`c-1, c, c+1`)
//!      so hidden triggers like `if x == 1337` are discovered in microseconds.
//!   2. Native In-Process `--jit` Fuzz Loop (`MAP_JIT` on Apple Silicon, `mmap(RWX)` on Linux x86_64):
//!      compiles a zero-disk native xorshift64 loop checking `requires` -> `target(...)` -> `ensures`
//!      directly inside hardware registers at **millions of executions/second**!
//!   3. Automatic Delta Shrinking & Regression Test Generation: shrinks any discovered violation to
//!      minimal inputs and emits a ready-to-paste `test "fuzz_regression_<fn>" { ... }` block.

use crate::ast::*;
use crate::codegen_arm64::JitValue;
use crate::codegen_x86_64::jit_run_native;
use crate::fmt;
use crate::json;
use crate::parser::parse_module;
use crate::runtime::{Interpreter, Value};
use std::collections::BTreeSet;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct FuzzFinding {
    pub fn_name: String,
    pub failing_iter: u64,
    pub shrunk_inputs: Vec<(String, String)>,
    pub fault: String,
    pub regression_test: String,
}

#[derive(Debug, Clone)]
pub struct FnFuzzReport {
    pub fn_name: String,
    pub engine: String, // "jit_native" | "interpreter"
    pub iterations_run: u64,
    pub elapsed_us: u128,
    pub execs_per_sec: f64,
    pub finding: Option<FuzzFinding>,
}

#[derive(Debug, Clone)]
pub struct FuzzReport {
    pub module_name: String,
    pub total_iterations: u64,
    pub total_elapsed_us: u128,
    pub overall_execs_per_sec: f64,
    pub all_passed: bool,
    pub functions: Vec<FnFuzzReport>,
}

pub fn fuzz_source(
    src: &str,
    target_fn: Option<&str>,
    iterations: u64,
) -> Result<FuzzReport, String> {
    let m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    Ok(fuzz_module(&m, target_fn, iterations))
}

pub fn fuzz_module(m: &Module, target_fn: Option<&str>, iterations: u64) -> FuzzReport {
    let t_all = Instant::now();
    let iters = iterations.max(64);
    let mut reports = Vec::new();
    let mut total_iters = 0u64;

    for item in &m.items {
        let Item::Fn(f) = item else { continue };
        if let Some(tf) = target_fn {
            if f.name != tf {
                continue;
            }
        }
        if f.name == "main" || !f.type_params.is_empty() {
            continue;
        }
        // Only fuzz functions with contracts (ensures) or explicitly requested target_fn
        if target_fn.is_none() && f.ensures.is_empty() {
            continue;
        }
        let rep = fuzz_single_fn(m, f, iters);
        total_iters += rep.iterations_run;
        reports.push(rep);
    }

    let total_us = t_all.elapsed().as_micros().max(1);
    let overall_eps = (total_iters as f64) * 1_000_000.0 / (total_us as f64);
    let all_passed = reports.iter().all(|r| r.finding.is_none());

    FuzzReport {
        module_name: m.name.clone(),
        total_iterations: total_iters,
        total_elapsed_us: total_us,
        overall_execs_per_sec: overall_eps,
        all_passed,
        functions: reports,
    }
}

fn collect_concolic_literals(f: &FnDef) -> Vec<u64> {
    let mut set = BTreeSet::new();
    for base in [0u64, 1, 2, 3, 7, 15, 31, 63, 100, 255, 1024, 65535] {
        set.insert(base);
    }
    fn scan_expr(e: &Expr, set: &mut BTreeSet<u64>) {
        match e {
            Expr::IntLit(v, _) if *v >= 0 && *v <= u64::MAX as i128 => {
                let u = *v as u64;
                set.insert(u);
                if u > 0 {
                    set.insert(u - 1);
                }
                if u < u64::MAX {
                    set.insert(u + 1);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                scan_expr(lhs, set);
                scan_expr(rhs, set);
            }
            Expr::Unary { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. } => scan_expr(expr, set),
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                for a in args {
                    scan_expr(&a.expr, set);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_expr(cond, set);
                scan_block(then_blk, set);
                scan_block(else_blk, set);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                scan_expr(scrutinee, set);
                for a in arms {
                    if let Pattern::Int(v) = a.pattern {
                        if v >= 0 {
                            set.insert(v as u64);
                        }
                    }
                    scan_expr(&a.body, set);
                }
            }
            _ => {}
        }
    }
    fn scan_block(b: &Block, set: &mut BTreeSet<u64>) {
        for s in &b.stmts {
            match s {
                Stmt::Let { value, .. }
                | Stmt::Assign { value, .. }
                | Stmt::ExprStmt { expr: value, .. } => scan_expr(value, set),
                Stmt::Return { value: Some(v), .. } => scan_expr(v, set),
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    scan_expr(cond, set);
                    scan_block(then_blk, set);
                    if let Some(eb) = else_blk {
                        scan_block(eb, set);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    scan_expr(cond, set);
                    scan_block(body, set);
                }
                Stmt::ForRange {
                    start, end, body, ..
                }
                | Stmt::ParFor {
                    start, end, body, ..
                } => {
                    scan_expr(start, set);
                    scan_expr(end, set);
                    scan_block(body, set);
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => scan_block(body, set),
                _ => {}
            }
        }
        if let Some(t) = &b.tail {
            scan_expr(t, set);
        }
    }
    for r in &f.requires {
        scan_expr(r, &mut set);
    }
    for e in &f.ensures {
        scan_expr(e, &mut set);
    }
    scan_block(&f.body, &mut set);
    set.into_iter().take(48).collect()
}

fn is_jit_fuzz_eligible(m: &Module, f: &FnDef) -> bool {
    if !f.uses.is_empty() || f.params.is_empty() || f.params.len() > 4 {
        return false;
    }
    if m.items
        .iter()
        .any(|it| matches!(it, Item::Table(_) | Item::ExternFn(_)))
    {
        return false;
    }
    let params_int = f
        .params
        .iter()
        .all(|p| p.mode == ParamMode::Read && matches!(p.ty, TypeExpr::U64 | TypeExpr::I64));
    let ret_int = matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool);
    let no_old = f.ensures.iter().all(|e| !expr_contains_old(e));
    params_int && ret_int && no_old
}

fn expr_contains_old(e: &Expr) -> bool {
    match e {
        Expr::Old(_, _) => true,
        Expr::Binary { lhs, rhs, .. } => expr_contains_old(lhs) || expr_contains_old(rhs),
        Expr::Unary { expr, .. } => expr_contains_old(expr),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().any(|a| expr_contains_old(&a.expr))
        }
        _ => false,
    }
}

fn next_xorshift64(mut st: u64) -> u64 {
    st ^= st << 13;
    st ^= st >> 7;
    st ^= st << 17;
    st
}

fn gen_args_for_iter(st: &mut u64, iter: u64, n_params: usize) -> Vec<u64> {
    let mask = match iter & 3 {
        0 => 255u64,
        1 => 4095u64,
        2 => 65535u64,
        _ => 1_048_575u64,
    };
    let mut out = Vec::with_capacity(n_params);
    for _ in 0..n_params {
        *st = next_xorshift64(*st);
        out.push(*st & mask);
    }
    out
}

fn build_jit_fuzz_module(m: &Module, f: &FnDef, iterations: u64) -> Option<Module> {
    // Strip any existing `main` and append a pure in-JIT fuzz driver `fn main() -> u64`
    let mut fm = m.clone();
    fm.items
        .retain(|it| !matches!(it, Item::Fn(fn_def) if fn_def.name == "main"));

    let mut body_src = String::new();
    body_src.push_str("module __ax_fuzz_driver\nfn main() -> u64 {\n");
    body_src.push_str("    let mut st: u64 = 11400714819323198485;\n");
    body_src.push_str("    let mut iter: u64 = 0;\n");
    body_src.push_str(&format!("    while iter < {} {{\n", iterations));
    body_src.push_str("        let lane: u64 = iter & 3;\n");
    body_src.push_str("        let mask: u64 = if lane == 0 { 255 } else { if lane == 1 { 4095 } else { if lane == 2 { 65535 } else { 1048575 } } };\n");
    for p in &f.params {
        body_src.push_str("        st = st ^ (st << 13);\n");
        body_src.push_str("        st = st ^ (st >> 7);\n");
        body_src.push_str("        st = st ^ (st << 17);\n");
        body_src.push_str(&format!("        let {}: u64 = st & mask;\n", p.name));
    }
    let req_cond = if f.requires.is_empty() {
        "true".to_string()
    } else {
        f.requires
            .iter()
            .map(|r| format!("({})", fmt::format_expr(r)))
            .collect::<Vec<_>>()
            .join(" && ")
    };
    let call_args = f
        .params
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let bind_name = f.ensures_bind.as_deref().unwrap_or("__ax_res");
    let ens_cond = if f.ensures.is_empty() {
        "true".to_string()
    } else {
        f.ensures
            .iter()
            .map(|e| format!("({})", fmt::format_expr(e)))
            .collect::<Vec<_>>()
            .join(" && ")
    };
    body_src.push_str(&format!("        if {} {{\n", req_cond));
    body_src.push_str(&format!(
        "            let {}: {} = {}({});\n",
        bind_name,
        f.ret_ty.display(),
        f.name,
        call_args
    ));
    body_src.push_str(&format!(
        "            if !({}) {{ return iter + 1; }}\n",
        ens_cond
    ));
    body_src.push_str("        }\n");
    body_src.push_str("        iter = iter + 1;\n");
    body_src.push_str("    }\n");
    body_src.push_str("    return 0;\n");
    body_src.push_str("}\n");

    let driver_mod = parse_module(&body_src).ok()?;
    for it in driver_mod.items {
        fm.items.push(it);
    }
    Some(fm)
}

fn eval_fn_case(m: &Module, f: &FnDef, vals: &[u64]) -> Option<String> {
    let mut interp = Interpreter::new(m, 0xF022_0001);
    let mut args: Vec<Value> = f
        .params
        .iter()
        .zip(vals.iter())
        .map(|(p, &v)| match p.ty {
            TypeExpr::I64 => Value::I64(v as i64),
            TypeExpr::Bool => Value::Bool((v & 1) != 0),
            _ => Value::U64(v),
        })
        .collect();
    match interp.call_fn(&f.name, &mut args) {
        Ok(_) => None,
        Err(crate::runtime::RuntimeFault::RequiresViolated(_)) => None,
        Err(fault) => Some(fault.display()),
    }
}

fn shrink_inputs(m: &Module, f: &FnDef, initial: &[u64]) -> (Vec<u64>, String) {
    let mut best = initial.to_vec();
    let mut best_fault =
        eval_fn_case(m, f, &best).unwrap_or_else(|| "ensures contract violated".into());
    for _round in 0..4 {
        let mut improved = false;
        for idx in 0..best.len() {
            let cur = best[idx];
            let mut candidates = vec![0u64, 1, 2, cur / 2];
            if cur > 0 {
                candidates.push(cur - 1);
            }
            for cand in candidates {
                if cand >= cur {
                    continue;
                }
                let mut trial = best.clone();
                trial[idx] = cand;
                if let Some(fault) = eval_fn_case(m, f, &trial) {
                    best = trial;
                    best_fault = fault;
                    improved = true;
                    break;
                }
            }
        }
        if !improved {
            break;
        }
    }
    (best, best_fault)
}

fn format_regression_test(f: &FnDef, inputs: &[u64]) -> String {
    let arg_list: Vec<String> = inputs.iter().map(|v| v.to_string()).collect();
    format!(
        "test \"fuzz_regression_{}\" {{\n    let _r = {}({});\n}}",
        f.name,
        f.name,
        arg_list.join(", ")
    )
}

fn fuzz_single_fn(m: &Module, f: &FnDef, iterations: u64) -> FnFuzzReport {
    let t0 = Instant::now();

    // Phase 1: Concolic boundary & magic-literal sweep (instant hit for `if x == 1337`!)
    let lits = collect_concolic_literals(f);
    let n_params = f.params.len();
    let mut concolic_iters = 0u64;
    if n_params == 1 {
        for &v in &lits {
            concolic_iters += 1;
            if eval_fn_case(m, f, &[v]).is_some() {
                let (shrunk, fault) = shrink_inputs(m, f, &[v]);
                let elapsed_us = t0.elapsed().as_micros().max(1);
                return FnFuzzReport {
                    fn_name: f.name.clone(),
                    engine: "concolic_seed".into(),
                    iterations_run: concolic_iters,
                    elapsed_us,
                    execs_per_sec: (concolic_iters as f64) * 1_000_000.0 / (elapsed_us as f64),
                    finding: Some(FuzzFinding {
                        fn_name: f.name.clone(),
                        failing_iter: concolic_iters,
                        shrunk_inputs: f
                            .params
                            .iter()
                            .zip(shrunk.iter())
                            .map(|(p, v)| (p.name.clone(), v.to_string()))
                            .collect(),
                        fault,
                        regression_test: format_regression_test(f, &shrunk),
                    }),
                };
            }
        }
    } else if n_params >= 2 {
        let cap = lits.len().min(12);
        for &a in &lits[..cap] {
            for &b in &lits[..cap] {
                let mut tuple = vec![0u64; n_params];
                tuple[0] = a;
                tuple[1] = b;
                concolic_iters += 1;
                if eval_fn_case(m, f, &tuple).is_some() {
                    let (shrunk, fault) = shrink_inputs(m, f, &tuple);
                    let elapsed_us = t0.elapsed().as_micros().max(1);
                    return FnFuzzReport {
                        fn_name: f.name.clone(),
                        engine: "concolic_seed".into(),
                        iterations_run: concolic_iters,
                        elapsed_us,
                        execs_per_sec: (concolic_iters as f64) * 1_000_000.0 / (elapsed_us as f64),
                        finding: Some(FuzzFinding {
                            fn_name: f.name.clone(),
                            failing_iter: concolic_iters,
                            shrunk_inputs: f
                                .params
                                .iter()
                                .zip(shrunk.iter())
                                .map(|(p, v)| (p.name.clone(), v.to_string()))
                                .collect(),
                            fault,
                            regression_test: format_regression_test(f, &shrunk),
                        }),
                    };
                }
            }
        }
    }

    // Phase 2: Native In-Process `--jit` Million-Exec/s Fuzz Loop!
    if is_jit_fuzz_eligible(m, f) {
        if let Some(fuzz_mod) = build_jit_fuzz_module(m, f, iterations) {
            if let Ok(jit_res) = jit_run_native(&fuzz_mod) {
                let fail_code = match jit_res.value {
                    JitValue::U64(v) => v,
                    JitValue::I64(v) => v as u64,
                    _ => 0,
                };
                let run_iters = if fail_code > 0 { fail_code } else { iterations };
                let total_run = concolic_iters + run_iters;
                let elapsed_us = t0.elapsed().as_micros().max(1);
                let eps = (total_run as f64) * 1_000_000.0 / (elapsed_us as f64);

                let finding = if fail_code > 0 {
                    // Deterministically recover exact failing input tuple for `fail_code - 1`
                    let target_iter = fail_code - 1;
                    let mut st = 11400714819323198485u64;
                    let mut failing_args = vec![0u64; n_params];
                    for i in 0..=target_iter {
                        failing_args = gen_args_for_iter(&mut st, i, n_params);
                    }
                    let (shrunk, fault) = shrink_inputs(m, f, &failing_args);
                    Some(FuzzFinding {
                        fn_name: f.name.clone(),
                        failing_iter: fail_code,
                        shrunk_inputs: f
                            .params
                            .iter()
                            .zip(shrunk.iter())
                            .map(|(p, v)| (p.name.clone(), v.to_string()))
                            .collect(),
                        fault,
                        regression_test: format_regression_test(f, &shrunk),
                    })
                } else {
                    None
                };

                return FnFuzzReport {
                    fn_name: f.name.clone(),
                    engine: "jit_native".into(),
                    iterations_run: total_run,
                    elapsed_us,
                    execs_per_sec: eps,
                    finding,
                };
            }
        }
    }

    // Phase 3: Deterministic Interpreter fallback for effectful/complex functions
    let fallback_iters = iterations.min(2000);
    let mut st = 11400714819323198485u64;
    for i in 0..fallback_iters {
        let args = gen_args_for_iter(&mut st, i, n_params);
        if eval_fn_case(m, f, &args).is_some() {
            let (shrunk, fault) = shrink_inputs(m, f, &args);
            let total_run = concolic_iters + i + 1;
            let elapsed_us = t0.elapsed().as_micros().max(1);
            return FnFuzzReport {
                fn_name: f.name.clone(),
                engine: "interpreter".into(),
                iterations_run: total_run,
                elapsed_us,
                execs_per_sec: (total_run as f64) * 1_000_000.0 / (elapsed_us as f64),
                finding: Some(FuzzFinding {
                    fn_name: f.name.clone(),
                    failing_iter: i + 1,
                    shrunk_inputs: f
                        .params
                        .iter()
                        .zip(shrunk.iter())
                        .map(|(p, v)| (p.name.clone(), v.to_string()))
                        .collect(),
                    fault,
                    regression_test: format_regression_test(f, &shrunk),
                }),
            };
        }
    }

    let total_run = concolic_iters + fallback_iters;
    let elapsed_us = t0.elapsed().as_micros().max(1);
    FnFuzzReport {
        fn_name: f.name.clone(),
        engine: "interpreter".into(),
        iterations_run: total_run,
        elapsed_us,
        execs_per_sec: (total_run as f64) * 1_000_000.0 / (elapsed_us as f64),
        finding: None,
    }
}

pub fn render_fuzz_human(rep: &FuzzReport) -> String {
    let mut out = format!(
        "=== Axiom In-Process JIT Concolic Fuzzer: module `{}` ===\n  Total: {} iterations in {:.2} ms ({:.0} execs/sec) | all_passed={}\n",
        rep.module_name,
        rep.total_iterations,
        rep.total_elapsed_us as f64 / 1000.0,
        rep.overall_execs_per_sec,
        rep.all_passed
    );
    for f in &rep.functions {
        if let Some(ref find) = f.finding {
            let kvs: Vec<String> = find
                .shrunk_inputs
                .iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect();
            out.push_str(&format!(
                "  ✗ FUZZ_FAIL {} [{}] at iter #{} ({:.0} execs/s): {} | shrunk: [{}]\n    regression:\n      {}\n",
                f.fn_name,
                f.engine,
                find.failing_iter,
                f.execs_per_sec,
                find.fault,
                kvs.join(", "),
                find.regression_test.replace('\n', "\n      ")
            ));
        } else {
            out.push_str(&format!(
                "  ✓ FUZZ_PASS {} [{}]: {} iters in {:.2} ms ({:.0} execs/sec, 0 violations)\n",
                f.fn_name,
                f.engine,
                f.iterations_run,
                f.elapsed_us as f64 / 1000.0,
                f.execs_per_sec
            ));
        }
    }
    out
}

pub fn render_fuzz_json(rep: &FuzzReport) -> String {
    let fns_json: Vec<String> = rep
        .functions
        .iter()
        .map(|f| {
            let finding_json = match &f.finding {
                Some(find) => {
                    let inputs: Vec<String> = find
                        .shrunk_inputs
                        .iter()
                        .map(|(k, v)| format!("{}: {}", json::esc(k), json::esc(v)))
                        .collect();
                    format!(
                        "{{\"failing_iter\": {}, \"fault\": {}, \"shrunk_inputs\": {{{}}}, \"regression_test\": {}}}",
                        find.failing_iter,
                        json::esc(&find.fault),
                        inputs.join(", "),
                        json::esc(&find.regression_test)
                    )
                }
                None => "null".into(),
            };
            format!(
                "{{\"fn\": {}, \"engine\": {}, \"iterations_run\": {}, \"elapsed_us\": {}, \"execs_per_sec\": {:.1}, \"finding\": {}}}",
                json::esc(&f.fn_name),
                json::esc(&f.engine),
                f.iterations_run,
                f.elapsed_us,
                f.execs_per_sec,
                finding_json
            )
        })
        .collect();
    format!(
        "{{\n  \"module\": {},\n  \"total_iterations\": {},\n  \"total_elapsed_us\": {},\n  \"overall_execs_per_sec\": {:.1},\n  \"all_passed\": {},\n  \"functions\": {}\n}}",
        json::esc(&rep.module_name),
        rep.total_iterations,
        rep.total_elapsed_us,
        rep.overall_execs_per_sec,
        rep.all_passed,
        json::raw_array(&fns_json)
    )
}
