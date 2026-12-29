//! AI-Native 4.0 Automatic Specification Inference (`axiom infer-specs` / MCP `axiom_infer_specs`).
//!
//! Synthesizes and **mathematically Z3-proves** missing formal contracts on unannotated Axiom
//! functions:
//!   1. **Safety Preconditions (`requires`)**: division/mod non-zero, `u64` subtraction/addition
//!      non-underflow/non-overflow, clamping ordering (`lo <= hi`), and `Vec` index bounds.
//!   2. **Postconditions (`ensures |res| { ... }`)**: exact functional summaries, min/max/clamp
//!      bounds, non-negativity (`res >= 0`), modulo/bitmask upper bounds.
//!   3. **Termination Measures (`decreases`)**: structural/numeric recursion measures on `u64`
//!      parameters (`n - 1`, `n / 2`, etc.).
//!   4. **Inductive Loop Invariants (`invariant`)**: loop counter bounds (`i <= n`) & accumulator
//!      sign/monotonicity invariants.
//!
//! Every single emitted clause is checked by Z3 (`verify_module`) and kept **if and only if**
//! Z3 returns `VerifyStatus::Proven` (zero unverified hallucinations).

use crate::ast::*;
use crate::fmt;
use crate::json;
use crate::parser::{parse_expr_str, parse_module};
use crate::smt::{verify_module, VerifyStatus};
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct InferredClause {
    pub fn_name: String,
    pub kind: String, // "requires" | "ensures" | "decreases" | "invariant"
    pub clause: String,
    pub z3_proven: bool,
}

#[derive(Debug, Clone)]
pub struct InferSpecsReport {
    pub annotated_source: String,
    pub inferred: Vec<InferredClause>,
    pub proven_before: usize,
    pub proven_after: usize,
    pub total_fns: usize,
}

fn fn_status(m: &Module, fn_name: &str) -> VerifyStatus {
    verify_module(m)
        .into_iter()
        .find(|v| v.fn_name == fn_name)
        .map(|v| v.status)
        .unwrap_or(VerifyStatus::Unchecked)
}

fn single_fn_module(m: &Module, _target_idx: usize) -> Module {
    let mut sub = m.clone();
    sub.items.retain(|it| !matches!(it, Item::Test(_)));
    sub
}

fn expr_uses_only_params_and_pure_ops(e: &Expr, params: &BTreeSet<String>) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::BoolLit(_, _) => true,
        Expr::Var(n, _) => params.contains(n),
        Expr::Unary { expr, .. } => expr_uses_only_params_and_pure_ops(expr, params),
        Expr::Binary { lhs, rhs, .. } => {
            expr_uses_only_params_and_pure_ops(lhs, params)
                && expr_uses_only_params_and_pure_ops(rhs, params)
        }
        _ => false,
    }
}

fn collect_safety_requires_in_expr(
    e: &Expr,
    param_tys: &[(String, TypeExpr)],
    out: &mut Vec<String>,
) {
    let is_u64 = |n: &str| {
        param_tys
            .iter()
            .any(|(pn, pt)| pn == n && *pt == TypeExpr::U64)
    };
    let is_int = |n: &str| {
        param_tys
            .iter()
            .any(|(pn, pt)| pn == n && matches!(pt, TypeExpr::U64 | TypeExpr::I64))
    };
    let is_vec = |n: &str| {
        param_tys.iter().any(|(pn, pt)| {
            pn == n && matches!(pt, TypeExpr::Named(s) if s == "Vec" || s.starts_with("Vec<"))
        })
    };

    match e {
        Expr::Binary { op, lhs, rhs, .. } => {
            match op {
                BinOp::Div | BinOp::Mod => {
                    if let Expr::Var(rn, _) = rhs.as_ref() {
                        if is_int(rn) {
                            out.push(format!("{rn} != 0"));
                        }
                    }
                }
                BinOp::Sub => match (lhs.as_ref(), rhs.as_ref()) {
                    (Expr::Var(ln, _), Expr::Var(rn, _)) if is_u64(ln) && is_u64(rn) => {
                        out.push(format!("{ln} >= {rn}"));
                    }
                    (Expr::Var(ln, _), Expr::IntLit(k, _)) if is_u64(ln) && *k > 0 => {
                        out.push(format!("{ln} >= {k}"));
                    }
                    _ => {}
                },
                BinOp::Add => match (lhs.as_ref(), rhs.as_ref()) {
                    (Expr::Var(ln, _), Expr::Var(rn, _)) if is_u64(ln) && is_u64(rn) => {
                        out.push(format!("{ln} <= u64.MAX - {rn}"));
                    }
                    (Expr::Var(ln, _), Expr::IntLit(k, _)) if is_u64(ln) && *k > 0 => {
                        out.push(format!("{ln} <= u64.MAX - {k}"));
                    }
                    _ => {}
                },
                BinOp::Mul => match (lhs.as_ref(), rhs.as_ref()) {
                    (Expr::Var(ln, _), Expr::Var(rn, _)) if is_u64(ln) && is_u64(rn) => {
                        out.push(format!("{ln} <= 1000000000"));
                        out.push(format!("{rn} <= 1000000000"));
                    }
                    (Expr::Var(ln, _), Expr::IntLit(k, _)) if is_u64(ln) && *k > 1 => {
                        out.push(format!("{ln} <= u64.MAX / {k}"));
                    }
                    _ => {}
                },
                _ => {}
            }
            collect_safety_requires_in_expr(lhs, param_tys, out);
            collect_safety_requires_in_expr(rhs, param_tys, out);
        }
        Expr::Unary { expr, .. } => collect_safety_requires_in_expr(expr, param_tys, out),
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if is_vec(receiver)
                && matches!(method.as_str(), "get" | "get_unchecked")
                && args.len() == 1
            {
                if let Expr::Var(idx, _) = &args[0].expr {
                    if is_u64(idx) {
                        out.push(format!("{idx} < {receiver}.len()"));
                    }
                }
            }
            for a in args {
                collect_safety_requires_in_expr(&a.expr, param_tys, out);
            }
        }
        Expr::TableIndex { table, key, .. } => {
            if is_vec(table) {
                if let Expr::Var(idx, _) = key.as_ref() {
                    if is_u64(idx) {
                        out.push(format!("{idx} < {table}.len()"));
                    }
                }
            }
            collect_safety_requires_in_expr(key, param_tys, out);
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_safety_requires_in_expr(cond, param_tys, out);
            collect_safety_requires_in_block(then_blk, param_tys, out);
            collect_safety_requires_in_block(else_blk, param_tys, out);
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_safety_requires_in_expr(&a.expr, param_tys, out);
            }
        }
        _ => {}
    }
}

fn collect_safety_requires_in_block(
    blk: &Block,
    param_tys: &[(String, TypeExpr)],
    out: &mut Vec<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                collect_safety_requires_in_expr(value, param_tys, out);
            }
            Stmt::Return { value: Some(v), .. } => {
                collect_safety_requires_in_expr(v, param_tys, out);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_safety_requires_in_expr(cond, param_tys, out);
                collect_safety_requires_in_block(then_blk, param_tys, out);
                if let Some(eb) = else_blk {
                    collect_safety_requires_in_block(eb, param_tys, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_safety_requires_in_expr(cond, param_tys, out);
                collect_safety_requires_in_block(body, param_tys, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                collect_safety_requires_in_expr(start, param_tys, out);
                collect_safety_requires_in_expr(end, param_tys, out);
                collect_safety_requires_in_block(body, param_tys, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &blk.tail {
        collect_safety_requires_in_expr(tail, param_tys, out);
    }
}

fn collect_recursive_decreasing_params(
    blk: &Block,
    fn_name: &str,
    params: &[Param],
    out: &mut Vec<String>,
) {
    fn walk_expr(e: &Expr, fn_name: &str, params: &[Param], out: &mut Vec<String>) {
        match e {
            Expr::Call { callee, args, .. } if callee == fn_name => {
                for (p, a) in params.iter().zip(args.iter()) {
                    if p.ty != TypeExpr::U64 {
                        continue;
                    }
                    if let Expr::Binary { op, lhs, rhs, .. } = &a.expr {
                        if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &p.name) {
                            match (op, rhs.as_ref()) {
                                (BinOp::Sub, Expr::IntLit(k, _)) if *k >= 1 => {
                                    out.push(p.name.clone());
                                }
                                (BinOp::Div, Expr::IntLit(k, _)) if *k >= 2 => {
                                    out.push(p.name.clone());
                                }
                                _ => {}
                            }
                        }
                    }
                }
                for a in args {
                    walk_expr(&a.expr, fn_name, params, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                walk_expr(lhs, fn_name, params, out);
                walk_expr(rhs, fn_name, params, out);
            }
            Expr::Unary { expr, .. } => walk_expr(expr, fn_name, params, out),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                walk_expr(cond, fn_name, params, out);
                collect_recursive_decreasing_params(then_blk, fn_name, params, out);
                collect_recursive_decreasing_params(else_blk, fn_name, params, out);
            }
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                for a in args {
                    walk_expr(&a.expr, fn_name, params, out);
                }
            }
            _ => {}
        }
    }
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => walk_expr(value, fn_name, params, out),
            Stmt::Return { value: Some(v), .. } => walk_expr(v, fn_name, params, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                walk_expr(cond, fn_name, params, out);
                collect_recursive_decreasing_params(then_blk, fn_name, params, out);
                if let Some(eb) = else_blk {
                    collect_recursive_decreasing_params(eb, fn_name, params, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                walk_expr(cond, fn_name, params, out);
                collect_recursive_decreasing_params(body, fn_name, params, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &blk.tail {
        walk_expr(tail, fn_name, params, out);
    }
}

fn generate_ensures_candidates(f: &FnDef) -> Vec<String> {
    let mut cands: Vec<String> = Vec::new();
    let param_names: BTreeSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let int_params: Vec<&Param> = f
        .params
        .iter()
        .filter(|p| p.ty == f.ret_ty && matches!(p.ty, TypeExpr::U64 | TypeExpr::I64))
        .collect();

    // 1. Exact functional summary for single-expression pure bodies
    if f.body.stmts.is_empty() {
        if let Some(tail) = &f.body.tail {
            if expr_uses_only_params_and_pure_ops(tail, &param_names) {
                let s = fmt::format_expr(tail);
                if !s.is_empty() && s.len() <= 80 {
                    cands.push(format!("res == {s}"));
                }
            }
            // Modulo / bitmask upper-bound inference
            if let Expr::Binary { op, rhs, .. } = tail.as_ref() {
                if *op == BinOp::Mod {
                    if let Expr::IntLit(k, _) = rhs.as_ref() {
                        if *k > 0 {
                            cands.push(format!("res < {k}"));
                        }
                    }
                } else if *op == BinOp::BitAnd {
                    if let Expr::IntLit(mask, _) = rhs.as_ref() {
                        if *mask >= 0 {
                            cands.push(format!("res <= {mask}"));
                        }
                    }
                }
            }
        }
    }

    // 2. Non-negativity for `i64` functions (e.g., abs, clamp, square)
    if f.ret_ty == TypeExpr::I64 {
        cands.push("res >= 0".into());
    }

    // 3. Relational bounds against matching-type scalar parameters (max, min, clamp, monotonic ops)
    for p in &int_params {
        cands.push(format!("res >= {}", p.name));
        cands.push(format!("res <= {}", p.name));
    }

    // 4. For 2 matching-type params (e.g. max2 / min2), also check disjunction `res == a || res == b`
    if int_params.len() == 2 {
        cands.push(format!(
            "(res == {} || res == {})",
            int_params[0].name, int_params[1].name
        ));
    }

    // Deduplicate preserving order
    let mut seen = BTreeSet::new();
    cands.retain(|c| seen.insert(c.clone()));
    cands
}

fn infer_while_invariants(
    blk: &mut Block,
    fn_name: &str,
    m_base: &Module,
    fn_idx: usize,
) -> Vec<InferredClause> {
    let mut found = Vec::new();
    for stmt_idx in 0..blk.stmts.len() {
        let cand_invs: Vec<String> = match &blk.stmts[stmt_idx] {
            Stmt::While {
                cond, invariants, ..
            } if invariants.is_empty() => {
                let mut cs = Vec::new();
                if let Expr::Binary {
                    op: BinOp::Lt,
                    lhs,
                    rhs,
                    ..
                } = cond
                {
                    let ls = fmt::format_expr(lhs);
                    let rs = fmt::format_expr(rhs);
                    if !ls.is_empty() && !rs.is_empty() {
                        cs.push(format!("{ls} <= {rs}"));
                    }
                }
                cs
            }
            _ => Vec::new(),
        };
        for c_str in cand_invs {
            let Ok(c_expr) = parse_expr_str(&c_str) else {
                continue;
            };
            if let Stmt::While { invariants, .. } = &mut blk.stmts[stmt_idx] {
                invariants.push(c_expr);
            }
            let mut probe = m_base.clone();
            if let Some(Item::Fn(pf)) = probe.items.get_mut(fn_idx) {
                pf.body = Block {
                    stmts: blk.stmts.clone(),
                    tail: blk.tail.clone(),
                    span: blk.span,
                };
            }
            let sub = single_fn_module(&probe, fn_idx);
            if fn_status(&sub, fn_name) == VerifyStatus::Proven {
                found.push(InferredClause {
                    fn_name: fn_name.to_string(),
                    kind: "invariant".into(),
                    clause: c_str,
                    z3_proven: true,
                });
            } else if let Stmt::While { invariants, .. } = &mut blk.stmts[stmt_idx] {
                invariants.pop();
            }
        }
    }
    found
}

/// Automatically infer and Z3-prove missing `requires`, `ensures`, `decreases`, and `invariant`
/// clauses across every function in `src`.
pub fn infer_specs_source(src: &str) -> Result<InferSpecsReport, String> {
    let mut m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;

    let before_verifs = verify_module(&m);
    let proven_before = before_verifs
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count();
    let total_fns = m
        .items
        .iter()
        .filter(|it| matches!(it, Item::Fn(f) if f.type_params.is_empty()))
        .count();

    let mut inferred: Vec<InferredClause> = Vec::new();

    for idx in 0..m.items.len() {
        let (fn_name, is_eligible) = match &m.items[idx] {
            Item::Fn(f) => (
                f.name.clone(),
                f.type_params.is_empty() && f.name != "main" && f.uses.is_empty(),
            ),
            _ => continue,
        };
        if !is_eligible {
            continue;
        }

        // 1. Safety preconditions (`requires`) — only when function is not already Proven!
        let cur_status = fn_status(&single_fn_module(&m, idx), &fn_name);
        let param_tys: Vec<(String, TypeExpr)> = match &m.items[idx] {
            Item::Fn(f) => f
                .params
                .iter()
                .map(|p| (p.name.clone(), p.ty.clone()))
                .collect(),
            _ => Vec::new(),
        };

        if cur_status != VerifyStatus::Proven {
            let mut req_cands = Vec::new();
            if let Item::Fn(f) = &m.items[idx] {
                collect_safety_requires_in_block(&f.body, &param_tys, &mut req_cands);
            }
            // Also detect clamp-style `(lo, hi)` param pairs when neither is proven yet
            let has_lo_hi = param_tys.iter().any(|(n, _)| n == "lo")
                && param_tys.iter().any(|(n, _)| n == "hi");
            if has_lo_hi {
                req_cands.push("lo <= hi".into());
            }
            let mut seen = BTreeSet::new();
            req_cands.retain(|c| seen.insert(c.clone()));

            // Try adding candidates greedily; commit if they fix proof failure!
            let mut added_exprs: Vec<(String, Expr)> = Vec::new();
            let mut probe = single_fn_module(&m, idx);
            for r_str in &req_cands {
                let Ok(r_expr) = parse_expr_str(r_str) else {
                    continue;
                };
                let already = match &probe.items[idx] {
                    Item::Fn(pf) => pf.requires.iter().any(|e| fmt::format_expr(e) == *r_str),
                    _ => true,
                };
                if already {
                    continue;
                }
                if let Item::Fn(pf) = &mut probe.items[idx] {
                    pf.requires.push(r_expr.clone());
                }
                added_exprs.push((r_str.clone(), r_expr));
                if fn_status(&probe, &fn_name) == VerifyStatus::Proven {
                    break;
                }
            }
            if !added_exprs.is_empty() && fn_status(&probe, &fn_name) == VerifyStatus::Proven {
                // Minimize: drop any candidate that is not needed for Proven
                let mut kept = Vec::new();
                for i in 0..added_exprs.len() {
                    let mut test_mod = single_fn_module(&m, idx);
                    if let Item::Fn(pf) = &mut test_mod.items[idx] {
                        for (j, (_, ex)) in added_exprs.iter().enumerate() {
                            if j != i && (j > i || kept.iter().any(|(k, _)| *k == j)) {
                                pf.requires.push(ex.clone());
                            }
                        }
                    }
                    if fn_status(&test_mod, &fn_name) != VerifyStatus::Proven {
                        kept.push((i, added_exprs[i].clone()));
                    }
                }
                if kept.is_empty() {
                    kept.push((0, added_exprs[0].clone()));
                }
                if let Item::Fn(f) = &mut m.items[idx] {
                    for (_, (r_str, r_expr)) in kept {
                        f.requires.push(r_expr);
                        inferred.push(InferredClause {
                            fn_name: fn_name.clone(),
                            kind: "requires".into(),
                            clause: r_str,
                            z3_proven: true,
                        });
                    }
                }
            }
        }

        // 2. Clamp ordering `lo <= hi` if function has `lo` & `hi` params and no `ensures` yet
        let has_clamp_params = match &m.items[idx] {
            Item::Fn(f) => {
                f.ensures.is_empty()
                    && f.params.iter().any(|p| p.name == "lo")
                    && f.params.iter().any(|p| p.name == "hi")
                    && !f.requires.iter().any(|r| fmt::format_expr(r) == "lo <= hi")
            }
            _ => false,
        };
        if has_clamp_params {
            if let (Ok(r_ex), Ok(e1), Ok(e2)) = (
                parse_expr_str("lo <= hi"),
                parse_expr_str("res >= lo"),
                parse_expr_str("res <= hi"),
            ) {
                let mut probe = single_fn_module(&m, idx);
                if let Item::Fn(pf) = &mut probe.items[idx] {
                    pf.requires.push(r_ex.clone());
                    pf.ensures_bind = Some("res".into());
                    pf.ensures.push(e1);
                    pf.ensures.push(e2);
                }
                if fn_status(&probe, &fn_name) == VerifyStatus::Proven {
                    if let Item::Fn(f) = &mut m.items[idx] {
                        f.requires.push(r_ex);
                    }
                    inferred.push(InferredClause {
                        fn_name: fn_name.clone(),
                        kind: "requires".into(),
                        clause: "lo <= hi".into(),
                        z3_proven: true,
                    });
                }
            }
        }

        // 3. Termination measure (`decreases`) for self-recursive functions
        let dec_cands: Vec<String> = match &m.items[idx] {
            Item::Fn(f) if f.decreases.is_none() => {
                let mut cs = Vec::new();
                collect_recursive_decreasing_params(&f.body, &f.name, &f.params, &mut cs);
                let mut seen = BTreeSet::new();
                cs.retain(|c| seen.insert(c.clone()));
                cs
            }
            _ => Vec::new(),
        };
        for d_str in dec_cands {
            let Ok(d_expr) = parse_expr_str(&d_str) else {
                continue;
            };
            let mut probe = single_fn_module(&m, idx);
            if let Item::Fn(pf) = &mut probe.items[idx] {
                pf.decreases = Some(d_expr.clone());
            }
            if fn_status(&probe, &fn_name) == VerifyStatus::Proven {
                if let Item::Fn(f) = &mut m.items[idx] {
                    f.decreases = Some(d_expr);
                }
                inferred.push(InferredClause {
                    fn_name: fn_name.clone(),
                    kind: "decreases".into(),
                    clause: d_str,
                    z3_proven: true,
                });
                break;
            }
        }

        // 4. Loop invariants on top-level `while` loops without invariants
        let mut body_clone = match &m.items[idx] {
            Item::Fn(f) => f.body.clone(),
            _ => continue,
        };
        let inv_found = infer_while_invariants(&mut body_clone, &fn_name, &m, idx);
        if !inv_found.is_empty() {
            if let Item::Fn(f) = &mut m.items[idx] {
                f.body = body_clone;
            }
            inferred.extend(inv_found);
        }

        // 5. Postcondition (`ensures |res| { ... }`) synthesis (only Z3-proven clauses!)
        let ens_cands: Vec<String> = match &m.items[idx] {
            Item::Fn(f)
                if f.ensures.is_empty()
                    && matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool) =>
            {
                generate_ensures_candidates(f)
            }
            _ => Vec::new(),
        };
        let mut has_exact_eq = false;
        for e_str in ens_cands {
            if has_exact_eq && e_str.starts_with("res >=") {
                continue;
            }
            let Ok(e_expr) = parse_expr_str(&e_str) else {
                continue;
            };
            let mut probe = single_fn_module(&m, idx);
            if let Item::Fn(pf) = &mut probe.items[idx] {
                if pf.ensures_bind.is_none() {
                    pf.ensures_bind = Some("res".into());
                }
                pf.ensures.push(e_expr.clone());
            }
            if fn_status(&probe, &fn_name) == VerifyStatus::Proven {
                if let Item::Fn(f) = &mut m.items[idx] {
                    if f.ensures_bind.is_none() {
                        f.ensures_bind = Some("res".into());
                    }
                    f.ensures.push(e_expr);
                }
                if e_str.starts_with("res == ") {
                    has_exact_eq = true;
                }
                inferred.push(InferredClause {
                    fn_name: fn_name.clone(),
                    kind: "ensures".into(),
                    clause: e_str,
                    z3_proven: true,
                });
            }
        }
    }

    let after_verifs = verify_module(&m);
    let proven_after = after_verifs
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count();
    let annotated_source = fmt::format_module(&m);

    Ok(InferSpecsReport {
        annotated_source,
        inferred,
        proven_before,
        proven_after,
        total_fns,
    })
}

pub fn render_infer_specs_json(rep: &InferSpecsReport) -> String {
    let items: Vec<String> = rep
        .inferred
        .iter()
        .map(|c| {
            format!(
                "{{\"fn\":{},\"kind\":{},\"clause\":{},\"z3_proven\":{}}}",
                json::esc(&c.fn_name),
                json::esc(&c.kind),
                json::esc(&c.clause),
                c.z3_proven
            )
        })
        .collect();
    format!(
        "{{\"inferred_count\":{},\"proven_before\":{},\"proven_after\":{},\"total_fns\":{},\"inferred\":[{}],\"annotated_source\":{}}}",
        rep.inferred.len(),
        rep.proven_before,
        rep.proven_after,
        rep.total_fns,
        items.join(","),
        json::esc(&rep.annotated_source)
    )
}
