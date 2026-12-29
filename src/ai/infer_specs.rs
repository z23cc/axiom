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
//! Check candidate clauses with Tier 1. Discard scalar postconditions that
//! can be proved for an independent result under the same input constraints.

use crate::ast::*;
use crate::fmt;
use crate::json;
use crate::parser::{parse_expr_str, parse_module};
use crate::smt::{verify_module, verify_single_fn, with_concrete_types, VerifyStatus};
use crate::synth::strength;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct InferredClause {
    pub fn_name: String,
    pub kind: String, // "requires" | "ensures" | "decreases" | "invariant"
    pub clause: String,
    pub z3_proven: bool,
}

#[derive(Debug, Clone)]
pub struct InferSpecsReport {
    pub contract_strength: Option<Vec<strength::Assessment>>,
    pub annotated_source: String,
    pub inferred: Vec<InferredClause>,
    pub proven_before: usize,
    pub proven_after: usize,
    pub total_fns: usize,
}

#[derive(Debug, Clone)]
pub struct WorkspaceInferSpecsReport {
    pub files: Vec<String>,
    pub topo_order: Vec<String>,
    pub clause_files: BTreeMap<String, String>,
    pub updated_files: BTreeMap<String, String>,
    pub report: InferSpecsReport,
}

fn fn_status(m: &Module, fn_name: &str) -> VerifyStatus {
    // Only this candidate changed. Keep the full item list so declarations
    // and original item indices survive interleaved tests. The same verifier
    // checks entry satisfiability before accepting any proof.
    verify_single_fn(&with_concrete_types(m), fn_name)
        .map(|v| v.status)
        .unwrap_or(VerifyStatus::Unchecked)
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

fn subst_expr_vars(e: &Expr, map: &BTreeMap<String, Expr>) -> Expr {
    match e {
        Expr::Var(n, _) => map.get(n).cloned().unwrap_or_else(|| e.clone()),
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_expr_vars(expr, map)),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr_vars(lhs, map)),
            rhs: Box::new(subst_expr_vars(rhs, map)),
            span: *span,
        },
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => {
            let new_recv = match map.get(receiver) {
                Some(Expr::Var(rn, _)) => rn.clone(),
                _ => receiver.clone(),
            };
            Expr::MethodCall {
                receiver: new_recv,
                method: method.clone(),
                args: args
                    .iter()
                    .map(|a| CallArg {
                        mode: a.mode,
                        expr: subst_expr_vars(&a.expr, map),
                        span: a.span,
                    })
                    .collect(),
                span: *span,
            }
        }
        Expr::Call { callee, args, span } => Expr::Call {
            callee: callee.clone(),
            args: args
                .iter()
                .map(|a| CallArg {
                    mode: a.mode,
                    expr: subst_expr_vars(&a.expr, map),
                    span: a.span,
                })
                .collect(),
            span: *span,
        },
        _ => e.clone(),
    }
}

fn collect_direct_callees_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            out.insert(callee.clone());
            for a in args {
                collect_direct_callees_expr(&a.expr, out);
            }
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Closure { body: expr, .. } => collect_direct_callees_expr(expr, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_direct_callees_expr(lhs, out);
            collect_direct_callees_expr(rhs, out);
        }
        Expr::MethodCall { args, .. } => {
            for a in args {
                collect_direct_callees_expr(&a.expr, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_direct_callees_expr(receiver, out);
            for a in args {
                collect_direct_callees_expr(&a.expr, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_direct_callees_expr(cond, out);
            collect_direct_callees_block(then_blk, out);
            collect_direct_callees_block(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_direct_callees_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_direct_callees_expr(g, out);
                }
                collect_direct_callees_expr(&a.body, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_direct_callees_expr(v, out);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_direct_callees_expr(el, out);
            }
        }
        _ => {}
    }
}

fn collect_direct_callees_block(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => collect_direct_callees_expr(value, out),
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                collect_direct_callees_expr(v, out);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_direct_callees_expr(cond, out);
                collect_direct_callees_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_direct_callees_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_direct_callees_expr(cond, out);
                collect_direct_callees_block(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_direct_callees_expr(start, out);
                collect_direct_callees_expr(end, out);
                collect_direct_callees_block(body, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_direct_callees_expr(iter, out);
                collect_direct_callees_block(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_direct_callees_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &blk.tail {
        collect_direct_callees_expr(tail, out);
    }
}

/// Bottom-up topological order of `Item::Fn` indices (callees/leaves before callers).
fn topo_sort_fn_indices(m: &Module) -> Vec<usize> {
    let mut name_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut fn_indices: Vec<usize> = Vec::new();
    for (idx, it) in m.items.iter().enumerate() {
        if let Item::Fn(f) = it {
            name_to_idx.insert(f.name.clone(), idx);
            fn_indices.push(idx);
        }
    }
    let mut adj: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &idx in &fn_indices {
        if let Item::Fn(f) = &m.items[idx] {
            let mut callees = BTreeSet::new();
            collect_direct_callees_block(&f.body, &mut callees);
            let mut edges = Vec::new();
            for c in callees {
                if let Some(&cidx) = name_to_idx.get(&c) {
                    if cidx != idx {
                        edges.push(cidx);
                    }
                }
            }
            edges.sort_unstable();
            adj.insert(idx, edges);
        }
    }
    fn dfs(
        u: usize,
        adj: &BTreeMap<usize, Vec<usize>>,
        visited: &mut BTreeSet<usize>,
        order: &mut Vec<usize>,
    ) {
        if !visited.insert(u) {
            return;
        }
        if let Some(nbrs) = adj.get(&u) {
            for &v in nbrs {
                dfs(v, adj, visited, order);
            }
        }
        order.push(u);
    }
    let mut visited = BTreeSet::new();
    let mut order = Vec::with_capacity(fn_indices.len());
    for &idx in &fn_indices {
        dfs(idx, &adj, &mut visited, &mut order);
    }
    order
}

fn strip_outer_parens(s: &str) -> String {
    let mut t = s.trim();
    while t.starts_with('(') && t.ends_with(')') {
        let mut depth = 0i32;
        let mut encloses_all = true;
        for (i, ch) in t.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i + ch.len_utf8() < t.len() {
                        encloses_all = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if encloses_all {
            t = &t[1..t.len() - 1];
            t = t.trim();
        } else {
            break;
        }
    }
    t.to_string()
}

fn collect_safety_requires_in_expr(
    e: &Expr,
    param_tys: &[(String, TypeExpr)],
    fn_contracts: &BTreeMap<String, (Vec<String>, Vec<Expr>)>,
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
            collect_safety_requires_in_expr(lhs, param_tys, fn_contracts, out);
            collect_safety_requires_in_expr(rhs, param_tys, fn_contracts, out);
        }
        Expr::Unary { expr, .. } => {
            collect_safety_requires_in_expr(expr, param_tys, fn_contracts, out)
        }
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
                collect_safety_requires_in_expr(&a.expr, param_tys, fn_contracts, out);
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
            collect_safety_requires_in_expr(key, param_tys, fn_contracts, out);
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_safety_requires_in_expr(cond, param_tys, fn_contracts, out);
            collect_safety_requires_in_block(then_blk, param_tys, fn_contracts, out);
            collect_safety_requires_in_block(else_blk, param_tys, fn_contracts, out);
        }
        Expr::Call { callee, args, .. } => {
            // Propagate callee's already-proven preconditions by instantiating formal -> actual!
            if let Some((cparams, creqs)) = fn_contracts.get(callee) {
                if cparams.len() == args.len() {
                    let caller_params: BTreeSet<String> =
                        param_tys.iter().map(|(n, _)| n.clone()).collect();
                    let mut subst: BTreeMap<String, Expr> = BTreeMap::new();
                    let mut ok = true;
                    for (cp, a) in cparams.iter().zip(args.iter()) {
                        if expr_uses_only_params_and_pure_ops(&a.expr, &caller_params) {
                            subst.insert(cp.clone(), a.expr.clone());
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        for req in creqs {
                            let inst = subst_expr_vars(req, &subst);
                            let s = strip_outer_parens(&fmt::format_expr(&inst));
                            if !s.is_empty() && s.len() <= 100 {
                                out.push(s);
                            }
                        }
                    }
                }
            }
            for a in args {
                collect_safety_requires_in_expr(&a.expr, param_tys, fn_contracts, out);
            }
        }
        _ => {}
    }
}

fn collect_safety_requires_in_block(
    blk: &Block,
    param_tys: &[(String, TypeExpr)],
    fn_contracts: &BTreeMap<String, (Vec<String>, Vec<Expr>)>,
    out: &mut Vec<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                collect_safety_requires_in_expr(value, param_tys, fn_contracts, out);
            }
            Stmt::Return { value: Some(v), .. } => {
                collect_safety_requires_in_expr(v, param_tys, fn_contracts, out);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_safety_requires_in_expr(cond, param_tys, fn_contracts, out);
                collect_safety_requires_in_block(then_blk, param_tys, fn_contracts, out);
                if let Some(eb) = else_blk {
                    collect_safety_requires_in_block(eb, param_tys, fn_contracts, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_safety_requires_in_expr(cond, param_tys, fn_contracts, out);
                collect_safety_requires_in_block(body, param_tys, fn_contracts, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                collect_safety_requires_in_expr(start, param_tys, fn_contracts, out);
                collect_safety_requires_in_expr(end, param_tys, fn_contracts, out);
                collect_safety_requires_in_block(body, param_tys, fn_contracts, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &blk.tail {
        collect_safety_requires_in_expr(tail, param_tys, fn_contracts, out);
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

type CalleeRequiresMap = BTreeMap<String, (Vec<String>, Vec<Expr>)>;
type CalleeEnsuresMap = BTreeMap<String, (Vec<String>, Option<String>, Vec<Expr>)>;

fn generate_ensures_candidates(f: &FnDef, callee_ensures: &CalleeEnsuresMap) -> Vec<String> {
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
            // Bottom-up callee postcondition propagation: when tail directly returns `callee(args...)`,
            // instantiate callee's Z3-proven `ensures` clauses at the call site!
            if let Expr::Call { callee, args, .. } = tail.as_ref() {
                if let Some((cparams, bind_name, cens)) = callee_ensures.get(callee) {
                    if cparams.len() == args.len() {
                        let mut subst: BTreeMap<String, Expr> = BTreeMap::new();
                        if let Some(bn) = bind_name {
                            subst.insert(bn.clone(), Expr::Var("res".into(), Span::default()));
                        }
                        let mut ok = true;
                        for (cp, a) in cparams.iter().zip(args.iter()) {
                            if expr_uses_only_params_and_pure_ops(&a.expr, &param_names) {
                                subst.insert(cp.clone(), a.expr.clone());
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            for ce in cens {
                                let inst = subst_expr_vars(ce, &subst);
                                let s = strip_outer_parens(&fmt::format_expr(&inst));
                                if !s.is_empty() && s.len() <= 100 && s.contains("res") {
                                    cands.push(s);
                                }
                            }
                        }
                    }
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
            if fn_status(&probe, fn_name) == VerifyStatus::Proven {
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
/// clauses across every function in `src` in bottom-up topological call order (leaves first).
pub fn infer_specs_source(src: &str) -> Result<InferSpecsReport, String> {
    infer_source_with_strength(src, false)
}

pub fn infer_source_with_strength(
    src: &str,
    check_strength: bool,
) -> Result<InferSpecsReport, String> {
    let mut m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    Ok(infer_module(&mut m, check_strength).0)
}

/// Infer and Z3-prove missing contracts across a multi-file workspace (single file or directory)
/// in bottom-up topological call order so leaf contracts propagate cleanly to cross-file callers.
pub fn infer_specs_workspace(root: &Path) -> Result<WorkspaceInferSpecsReport, String> {
    infer_workspace_with_strength(root, false)
}

pub fn infer_workspace_with_strength(
    root: &Path,
    check_strength: bool,
) -> Result<WorkspaceInferSpecsReport, String> {
    let mut ws = crate::workspace::load_workspace(root)?;
    let files: Vec<String> = ws
        .files
        .values()
        .map(|(p, _, _)| p.display().to_string())
        .collect();
    let mut clause_files: BTreeMap<String, String> = BTreeMap::new();
    for it in &ws.merged.items {
        if let Item::Fn(f) = it {
            if let Some(om) = &f.origin_module {
                if let Some((path, _, _)) = ws.files.get(om) {
                    clause_files.insert(f.name.clone(), path.display().to_string());
                } else {
                    clause_files.insert(f.name.clone(), om.clone());
                }
            }
        }
    }
    let (report, topo_order) = infer_module(&mut ws.merged, check_strength);
    let updated_files = project_inferred_specs_to_files(&ws.files, &ws.merged, &report.inferred);
    Ok(WorkspaceInferSpecsReport {
        files,
        topo_order,
        clause_files,
        updated_files,
        report,
    })
}

/// Project newly inferred Z3-proven clauses from a merged workspace module back onto each
/// constituent `.ax` file's AST and format valid updated file sources.
pub(crate) fn project_inferred_specs_to_files(
    files: &BTreeMap<String, (std::path::PathBuf, String, Module)>,
    merged: &Module,
    inferred: &[InferredClause],
) -> BTreeMap<String, String> {
    let mut updated_files = BTreeMap::new();
    if inferred.is_empty() {
        return updated_files;
    }
    let changed_fns: BTreeSet<&str> = inferred.iter().map(|c| c.fn_name.as_str()).collect();
    let inv_fns: BTreeSet<&str> = inferred
        .iter()
        .filter(|c| c.kind == "invariant")
        .map(|c| c.fn_name.as_str())
        .collect();

    let mut merged_fns: BTreeMap<(&str, &str), &FnDef> = BTreeMap::new();
    for it in &merged.items {
        if let Item::Fn(mf) = it {
            if let Some(om) = mf.origin_module.as_deref() {
                merged_fns.insert((om, mf.name.as_str()), mf);
            }
        }
    }

    for (mname, (fpath, orig_src, orig_mod)) in files {
        if mname.starts_with("<stdlib>/") || !fpath.is_file() {
            continue;
        }
        let mut file_mod = orig_mod.clone();
        let mut file_changed = false;
        let mangled_prefix = format!("{mname}__");
        for it in &mut file_mod.items {
            let Item::Fn(ff) = it else { continue };
            let mangled_name = format!("{mangled_prefix}{}", ff.name);
            let mf_opt = merged_fns
                .get(&(mname.as_str(), ff.name.as_str()))
                .or_else(|| merged_fns.get(&(mname.as_str(), mangled_name.as_str())))
                .copied();
            let Some(mf) = mf_opt else { continue };
            if !changed_fns.contains(mf.name.as_str()) {
                continue;
            }
            for req in &mf.requires {
                let rs = fmt::format_expr(req);
                if !ff.requires.iter().any(|e| fmt::format_expr(e) == rs) {
                    ff.requires.push(req.clone());
                    file_changed = true;
                }
            }
            if !mf.ensures.is_empty() {
                if ff.ensures_bind.is_none() {
                    ff.ensures_bind = mf.ensures_bind.clone();
                }
                for ens in &mf.ensures {
                    let es = fmt::format_expr(ens);
                    if !ff.ensures.iter().any(|e| fmt::format_expr(e) == es) {
                        ff.ensures.push(ens.clone());
                        file_changed = true;
                    }
                }
            }
            if ff.decreases.is_none() && mf.decreases.is_some() {
                ff.decreases = mf.decreases.clone();
                file_changed = true;
            }
            if inv_fns.contains(mf.name.as_str()) {
                sync_while_invariants(&mut ff.body, &mf.body);
                file_changed = true;
            }
        }
        if file_changed {
            let new_src = fmt::format_module(&file_mod);
            if new_src != *orig_src && parse_module(&new_src).is_ok() {
                updated_files.insert(fpath.display().to_string(), new_src);
            }
        }
    }
    updated_files
}

fn sync_while_invariants(dst: &mut Block, src: &Block) {
    for (ds, ss) in dst.stmts.iter_mut().zip(src.stmts.iter()) {
        match (ds, ss) {
            (
                Stmt::While {
                    invariants: di,
                    body: db,
                    ..
                },
                Stmt::While {
                    invariants: si,
                    body: sb,
                    ..
                },
            ) => {
                for inv in si {
                    let is = fmt::format_expr(inv);
                    if !di.iter().any(|e| fmt::format_expr(e) == is) {
                        di.push(inv.clone());
                    }
                }
                sync_while_invariants(db, sb);
            }
            (
                Stmt::If {
                    then_blk: dt,
                    else_blk: de,
                    ..
                },
                Stmt::If {
                    then_blk: st,
                    else_blk: se,
                    ..
                },
            ) => {
                sync_while_invariants(dt, st);
                if let (Some(deb), Some(seb)) = (de, se) {
                    sync_while_invariants(deb, seb);
                }
            }
            _ => {}
        }
    }
}

/// Write every updated `.ax` file from `WorkspaceInferSpecsReport` cleanly to disk.
pub fn write_workspace_infer_specs(rep: &WorkspaceInferSpecsReport) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    for (path, content) in &rep.updated_files {
        std::fs::write(path, content).map_err(|e| format!("failed writing '{}': {}", path, e))?;
        written.push(path.clone());
    }
    Ok(written)
}

/// Core bottom-up topological Z3 specification inference engine operating on a parsed/merged `Module`.
/// Returns `(InferSpecsReport, topo_order_fn_names)`.
pub fn infer_specs_module(m: &mut Module) -> (InferSpecsReport, Vec<String>) {
    infer_module(m, false)
}

fn infer_module(m: &mut Module, check_strength: bool) -> (InferSpecsReport, Vec<String>) {
    let before_verifs = verify_module(m);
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
    let topo_indices = topo_sort_fn_indices(m);
    let mut topo_order: Vec<String> = Vec::new();

    for idx in topo_indices {
        let (fn_name, is_eligible) = match &m.items[idx] {
            Item::Fn(f) => (
                f.name.clone(),
                f.type_params.is_empty()
                    && f.name != "main"
                    && f.uses.is_empty()
                    && !f
                        .origin_module
                        .as_deref()
                        .is_some_and(|o| o.starts_with("<stdlib>/")),
            ),
            _ => continue,
        };
        if !is_eligible {
            continue;
        }
        topo_order.push(fn_name.clone());

        // Snapshot already-proven/declared contracts of all functions (leaves already enriched!)
        let mut fn_req_contracts: CalleeRequiresMap = BTreeMap::new();
        let mut fn_ens_contracts: CalleeEnsuresMap = BTreeMap::new();
        for it in &m.items {
            if let Item::Fn(f) = it {
                let pnames: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
                if !f.requires.is_empty() {
                    fn_req_contracts.insert(f.name.clone(), (pnames.clone(), f.requires.clone()));
                }
                if !f.ensures.is_empty() {
                    fn_ens_contracts.insert(
                        f.name.clone(),
                        (pnames, f.ensures_bind.clone(), f.ensures.clone()),
                    );
                }
            }
        }

        // 1. Safety preconditions (`requires`) — only when function is not already Proven!
        let cur_status = fn_status(m, &fn_name);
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
                collect_safety_requires_in_block(
                    &f.body,
                    &param_tys,
                    &fn_req_contracts,
                    &mut req_cands,
                );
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
            let mut probe = m.clone();
            let mut proven = false;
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
                    proven = true;
                    break;
                }
            }
            if proven {
                // Minimize: drop any candidate that is not needed for Proven
                let mut kept = Vec::new();
                for i in 0..added_exprs.len() {
                    let mut test_mod = m.clone();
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
                let mut probe = m.clone();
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
            let mut probe = m.clone();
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
        let inv_found = infer_while_invariants(&mut body_clone, &fn_name, m, idx);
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
                generate_ensures_candidates(f, &fn_ens_contracts)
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
            let mut probe = m.clone();
            if let Item::Fn(pf) = &mut probe.items[idx] {
                if pf.ensures_bind.is_none() {
                    pf.ensures_bind = Some("res".into());
                }
                pf.ensures.push(e_expr.clone());
            }
            if fn_status(&probe, &fn_name) == VerifyStatus::Proven {
                if let Item::Fn(pf) = &probe.items[idx] {
                    if strength::vacuous(pf, std::slice::from_ref(&e_expr)) == Some(true) {
                        continue;
                    }
                }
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

    let after_verifs = verify_module(m);
    let proven_after = after_verifs
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count();
    let annotated_source = fmt::format_module(m);

    (
        InferSpecsReport {
            contract_strength: check_strength.then(|| strength::assess(m, &after_verifs)),
            annotated_source,
            inferred,
            proven_before,
            proven_after,
            total_fns,
        },
        topo_order,
    )
}

pub fn render_workspace_infer_specs_json(rep: &WorkspaceInferSpecsReport) -> String {
    let items: Vec<String> = rep
        .report
        .inferred
        .iter()
        .map(|c| {
            let fpath = rep
                .clause_files
                .get(&c.fn_name)
                .map(|s| json::esc(s))
                .unwrap_or_else(|| "null".into());
            format!(
                "{{\"fn\":{},\"file\":{},\"kind\":{},\"clause\":{},\"z3_proven\":{}}}",
                json::esc(&c.fn_name),
                fpath,
                json::esc(&c.kind),
                json::esc(&c.clause),
                c.z3_proven
            )
        })
        .collect();
    let updated_paths: Vec<String> = rep.updated_files.keys().cloned().collect();
    let report = format!(
        "{{\"files\":{},\"updated_files\":{},\"topo_order\":{},\"inferred_count\":{},\"proven_before\":{},\"proven_after\":{},\"total_fns\":{},\"inferred\":[{}],\"annotated_source\":{}}}",
        json::str_array(&rep.files),
        json::str_array(&updated_paths),
        json::str_array(&rep.topo_order),
        rep.report.inferred.len(),
        rep.report.proven_before,
        rep.report.proven_after,
        rep.report.total_fns,
        items.join(","),
        json::esc(&rep.report.annotated_source)
    );
    strength::append_json(report, rep.report.contract_strength.as_deref())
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
    let report = format!(
        "{{\"inferred_count\":{},\"proven_before\":{},\"proven_after\":{},\"total_fns\":{},\"inferred\":[{}],\"annotated_source\":{}}}",
        rep.inferred.len(),
        rep.proven_before,
        rep.proven_after,
        rep.total_fns,
        items.join(","),
        json::esc(&rep.annotated_source)
    );
    strength::append_json(report, rep.contract_strength.as_deref())
}
