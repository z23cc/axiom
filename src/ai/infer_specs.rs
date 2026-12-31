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
//!   4. **Inductive Loop Invariants (`invariant`)**: loop counter bounds (`i <= n`) and
//!      accumulator relations generalized from result equalities.
//!
//! Check candidate clauses with Tier 1. Discard scalar postconditions that
//! can be proved for an independent result under the same input constraints.

mod affine;
mod coupled;
mod ice;
mod nested;
mod partition;
mod polynomial;
mod scan;

use crate::ai::evidence;
use crate::ai::program::Program;
use crate::ast::*;
use crate::check::check_module;
use crate::fmt::{self, same_meaning};
use crate::json;
use crate::parser::parse_expr_str;
use crate::rewrite::{is_inside, rewrite, write_sources, SourceChange};
use crate::smt::{verify_module, verify_single_fn, with_concrete_types, VerifyStatus};
use crate::synth::strength;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct InferredClause {
    pub fn_name: String,
    pub kind: String, // "requires" | "ensures" | "decreases" | "invariant"
    pub clause: String,
    /// False for `requires`, which the function assumes and its callers are proven to meet.
    pub z3_proven: bool,
}

impl InferredClause {
    /// Why this clause may be written.
    pub fn basis(&self) -> &'static str {
        if self.z3_proven {
            "Z3 proven"
        } else {
            "assumed: every caller in these files meets it; only --write searches the project, and nothing searches other projects"
        }
    }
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
    pub root: PathBuf,
    /// The texts of the files when they were read.
    pub sources: BTreeMap<String, String>,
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
                        out.push(format!("{ln} <= U64.MAX - {rn}"));
                    }
                    (Expr::Var(ln, _), Expr::IntLit(k, _)) if is_u64(ln) && *k > 0 => {
                        out.push(format!("{ln} <= U64.MAX - {k}"));
                    }
                    _ => {}
                },
                BinOp::Mul => match (lhs.as_ref(), rhs.as_ref()) {
                    (Expr::Var(ln, _), Expr::Var(rn, _)) if is_u64(ln) && is_u64(rn) => {
                        out.push(format!("{rn} == 0 || {ln} <= U64.MAX / {rn}"));
                    }
                    (Expr::Var(ln, _), Expr::IntLit(k, _)) if is_u64(ln) && *k > 1 => {
                        out.push(format!("{ln} <= U64.MAX / {k}"));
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

const MAX_LOOP_RELATIONS: usize = 8;
// One bounds-only group, one joint group and at most one trial per relation.
const MAX_LOOP_GROUPS: usize = MAX_LOOP_RELATIONS + 2;

/// Generalize P(result, limit) to P(accumulator, counter) by simultaneous substitution.
/// An exit equality need not hold during the loop, so these are only candidates.
fn accumulator_relations(
    f: &FnDef,
    lhs: &Expr,
    rhs: &Expr,
    body: &Block,
    invariants: &[Expr],
    budget: usize,
) -> Vec<String> {
    let returned = match (f.body.tail.as_deref(), f.body.stmts.last()) {
        (Some(value), _)
        | (
            None,
            Some(Stmt::Return {
                value: Some(value), ..
            }),
        ) => value,
        _ => return vec![],
    };
    let (Some(result), Expr::Var(acc, _), Expr::Var(counter, _), Expr::Var(limit, _)) =
        (&f.ensures_bind, returned, lhs, rhs)
    else {
        return vec![];
    };
    let updated = |var: &str| {
        body.stmts.iter().any(
            |stmt| matches!(stmt, Stmt::Assign { target: LValue::Var(name, _), .. } if name == var),
        )
    };
    if acc == counter || !updated(acc) || !updated(counter) {
        return vec![];
    }
    let mut params: BTreeSet<_> = f.params.iter().map(|p| p.name.clone()).collect();
    if !params.contains(limit) || !params.insert(result.clone()) {
        return vec![];
    }
    let substitutions = BTreeMap::from([
        (result.clone(), returned.clone()),
        (limit.clone(), lhs.clone()),
    ]);
    let mut relations = Vec::new();
    for post in &f.ensures {
        if relations.len() == budget {
            break;
        }
        if !matches!(post, Expr::Binary { op: BinOp::Eq, .. })
            || !expr_uses_only_params_and_pure_ops(post, &params)
        {
            continue;
        }
        let mut used = BTreeSet::new();
        crate::opt::concurrent::collect_free_vars_expr(post, &BTreeSet::new(), &mut used);
        if !used.contains(result) || !used.contains(limit) {
            continue;
        }
        let relation = subst_expr_vars(post, &substitutions);
        if !invariants.iter().any(|old| same_meaning(old, &relation)) {
            let text = fmt::clause_source(&relation);
            if !relations.contains(&text) {
                relations.push(text);
            }
        }
    }
    relations
}

type LoopCandidate = (usize, Expr, String);

// A stationary counter and accumulator can preserve an equality forever.
// Check progress in a separate probe so the published contract stays unchanged.
fn proves_progress(mut probe: Module, fn_idx: usize, indices: impl Iterator<Item = usize>) -> bool {
    let Item::Fn(f) = &mut probe.items[fn_idx] else {
        unreachable!()
    };
    let mut added = false;
    for index in indices {
        let Stmt::While {
            cond: Expr::Binary { op, lhs, rhs, span },
            decreases,
            ..
        } = &mut f.body.stmts[index]
        else {
            unreachable!()
        };
        if decreases.is_none() {
            let (larger, smaller) = if *op == BinOp::Lt {
                (rhs, lhs)
            } else {
                (lhs, rhs)
            };
            *decreases = Some(Expr::Binary {
                op: BinOp::Sub,
                lhs: larger.clone(),
                rhs: smaller.clone(),
                span: *span,
            });
            added = true;
        }
    }
    let name = f.name.clone();
    !added || fn_status(&probe, &name) == VerifyStatus::Proven
}

fn refuted_relation(
    proof: &crate::smt::FnVerification,
    original: &Block,
    bounds: &[LoopCandidate],
    extra: &[LoopCandidate],
) -> Option<usize> {
    use crate::smt::{invariant_failure, InvariantFailure};
    let slot = match invariant_failure(proof)? {
        InvariantFailure::Entry(i) | InvariantFailure::Step(i) => i,
    };
    let Stmt::While { invariants, .. } = &original.stmts[extra.first()?.0] else {
        return None;
    };
    let index = slot.checked_sub(invariants.len() + bounds.len())?;
    let expected = fmt::format_expr(&extra.get(index)?.1);
    let label = &proof.counterexample.as_ref()?.violated_clause;
    (label.split_once(": ")?.1 == expected).then_some(index)
}

fn loop_bound(op: BinOp, lhs: &Expr, rhs: &Expr) -> Option<String> {
    let bound = match op {
        BinOp::Lt => "<=",
        BinOp::Gt => ">=",
        _ => return None,
    };
    Some(format!(
        "{} {bound} {}",
        fmt::format_expr(lhs),
        fmt::format_expr(rhs)
    ))
}

// Reuse the proposal phase only. Running the full inference pipeline during a check
// would recursively verify unrelated functions and invalidate incremental costs.
pub(crate) fn diagnostic_candidates(
    m: &Module,
    idx: usize,
    f: &FnDef,
    kind: &str,
) -> Vec<(String, String)> {
    let mut result = vec![];
    let mut add = |target: String, text: String, existing: &[Expr]| {
        if let Some(e) = clause(m, idx, &text) {
            if !existing.iter().any(|old| same_meaning(old, &e)) {
                result.push((target, text));
            }
        }
    };
    if kind == "requires" {
        let types: Vec<_> = f
            .params
            .iter()
            .map(|p| (p.name.clone(), p.ty.clone()))
            .collect();
        let contracts = m
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(g) if !g.requires.is_empty() => Some((
                    g.name.clone(),
                    (
                        g.params.iter().map(|p| p.name.clone()).collect(),
                        g.requires.clone(),
                    ),
                )),
                _ => None,
            })
            .collect();
        let mut proposed = vec![];
        collect_safety_requires_in_block(&f.body, &types, &contracts, &mut proposed);
        proposed.sort();
        proposed.dedup();
        for text in proposed {
            add(f.name.clone(), text, &f.requires);
        }
    } else {
        for (i, stmt) in f.body.stmts.iter().enumerate() {
            if let Stmt::While {
                cond: Expr::Binary { op, lhs, rhs, .. },
                invariants,
                body,
                ..
            } = stmt
            {
                let Some(bound) = loop_bound(*op, lhs, rhs) else {
                    continue;
                };
                let target = format!("{}.body.stmts[{i}]", f.name);
                add(target.clone(), bound, invariants);
                for text in accumulator_relations(f, lhs, rhs, body, invariants, MAX_LOOP_RELATIONS)
                {
                    add(target.clone(), text, invariants);
                }
            }
        }
    }
    result
}

fn infer_while_invariants(
    blk: &mut Block,
    fn_name: &str,
    m_base: &Module,
    fn_idx: usize,
) -> Vec<InferredClause> {
    let Item::Fn(function) = &m_base.items[fn_idx] else {
        unreachable!()
    };
    // A second pass must not add redundant facts to a completed proof.
    if blk
        .stmts
        .iter()
        .any(|s| matches!(s, Stmt::While { invariants, .. } if !invariants.is_empty()))
        && fn_status(m_base, fn_name) == VerifyStatus::Proven
    {
        return vec![];
    }
    let single_loop = blk
        .stmts
        .iter()
        .filter(|s| matches!(s, Stmt::While { .. }))
        .count()
        == 1;
    if single_loop {
        if let Some((verified, found)) = nested::infer(m_base, fn_idx, function) {
            *blk = verified;
            return found;
        }
    }
    if !single_loop {
        if let Some((verified, found)) = nested::indirect::infer(m_base, fn_idx, function) {
            *blk = verified;
            return found;
        }
    }
    let mut candidates = Vec::new();
    let mut relations = Vec::new();
    let mut threshold = None;
    for (index, stmt) in blk.stmts.iter().enumerate() {
        let Stmt::While {
            cond: Expr::Binary { op, lhs, rhs, .. },
            invariants,
            body,
            ..
        } = stmt
        else {
            continue;
        };
        let Some(text) = loop_bound(*op, lhs, rhs) else {
            continue;
        };
        if let Some(expr) = clause(m_base, fn_idx, &text) {
            if !invariants.iter().any(|old| same_meaning(old, &expr)) {
                candidates.push((index, expr, text));
            }
            for text in accumulator_relations(
                function,
                lhs,
                rhs,
                body,
                invariants,
                MAX_LOOP_RELATIONS - relations.len(),
            ) {
                if let Some(expr) = clause(m_base, fn_idx, &text) {
                    relations.push((index, expr, text));
                }
            }
            if single_loop && relations.len() < MAX_LOOP_RELATIONS {
                let mut proposals = affine::candidates(function, index);
                proposals.extend(coupled::candidates(function, index));
                proposals.extend(partition::candidates(stmt));
                proposals.extend(scan::candidates(function, index));
                // The verifier can already summarize some unannotated loops.
                // Do not replace that proof with unnecessary explicit facts.
                if invariants.is_empty()
                    && !proposals.is_empty()
                    && fn_status(m_base, fn_name) == VerifyStatus::Proven
                {
                    continue;
                }
                for text in proposals {
                    if relations.len() == MAX_LOOP_RELATIONS {
                        break;
                    }
                    let Some(expr) = clause(m_base, fn_idx, &text) else {
                        continue;
                    };
                    if !invariants
                        .iter()
                        .chain(relations.iter().map(|r| &r.1))
                        .any(|old| same_meaning(old, &expr))
                    {
                        let canonical = fmt::clause_source(&expr);
                        relations.push((index, expr, canonical));
                    }
                }
                if relations.len() < MAX_LOOP_RELATIONS {
                    threshold = Some(index);
                }
            }
        }
    }
    let try_group = |bounds: &[LoopCandidate], extra: &[LoopCandidate]| {
        let mut probe = m_base.clone();
        let Item::Fn(f) = &mut probe.items[fn_idx] else {
            unreachable!()
        };
        let group = bounds.iter().chain(extra);
        for (index, expr, _) in group.clone() {
            let Stmt::While { invariants, .. } = &mut f.body.stmts[*index] else {
                unreachable!()
            };
            invariants.push(expr.clone());
        }
        if check_module(&probe).has_errors() {
            return Err(None);
        }
        let proof = verify_single_fn(&with_concrete_types(&probe), fn_name).ok_or(None)?;
        if proof.status != VerifyStatus::Proven {
            // An entry or step witness refutes one conjunct. Never drop an
            // original annotation or treat a failed safety check as evidence.
            return Err(
                refuted_relation(&proof, &function.body, bounds, extra).filter(|_| single_loop)
            );
        }
        let Item::Fn(f) = &probe.items[fn_idx] else {
            unreachable!()
        };
        let verified = f.body.clone();
        if !proves_progress(probe, fn_idx, group.clone().map(|c| c.0)) {
            return Err(None);
        }
        let found = group
            .map(|(_, _, text)| InferredClause {
                fn_name: fn_name.to_string(),
                kind: "invariant".into(),
                clause: text.clone(),
                z3_proven: true,
            })
            .collect();
        Ok((verified, found))
    };
    // Conjunctive Houdini elimination. Removing a refuted relation weakens
    // the induction hypothesis, so check the entire remaining set again.
    let mut active = relations;
    let mut attempts = 0;
    let mut run = |bounds: &[LoopCandidate], extra: &[LoopCandidate]| {
        if attempts == MAX_LOOP_GROUPS {
            return Err(None);
        }
        attempts += 1;
        try_group(bounds, extra).map(|(verified, found)| {
            *blk = verified;
            found
        })
    };
    if !candidates.is_empty() {
        if let Ok(found) = run(&candidates, &[]) {
            return found;
        }
    }
    while !active.is_empty() {
        match run(&candidates, &active) {
            Ok(found) => return found,
            Err(Some(index)) => {
                active.remove(index);
            }
            Err(None) => break,
        }
    }
    // Unsupported arithmetic or missing provenance can prevent elimination.
    // Retain the bounded single-relation fallback in those cases.
    if active.len() > 1 {
        for one in active.chunks(1) {
            if let Ok(found) = run(&candidates, one) {
                return found;
            }
        }
    }
    if candidates.len() > 1 {
        for one in candidates.chunks(1).take(MAX_LOOP_GROUPS) {
            if let Ok(found) = run(one, &[]) {
                return found;
            }
        }
    }
    // Only spend the remaining group budget on a conditional hypothesis
    // after all cheaper affine attempts failed.
    if let Some(index) = threshold {
        if let Some(text) = ice::candidate(function, index) {
            if let Some(expr) = clause(m_base, fn_idx, &text) {
                let canonical = fmt::clause_source(&expr);
                if let Ok(found) = run(&candidates, &[(index, expr, canonical)]) {
                    return found;
                }
            }
        }
    }
    vec![]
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
    infer_file(&Program::alone(), src, check_strength)
}

/// `infer_specs_source` for the text `src` of the file of `program`. No other file gets clauses.
pub fn infer_file(
    program: &Program,
    src: &str,
    check_strength: bool,
) -> Result<InferSpecsReport, String> {
    let ws = program.load(src)?.ws;
    let mut after = ws.merged.clone();
    let own = BTreeSet::from([ws.entry_module.clone()]);
    let (mut report, _) = infer_module(&mut after, check_strength, Some(&own))?;
    let inferred = &mut report.inferred;
    let mut texts = project_inferred_specs_to_files(&ws.files, &ws.merged, &after, inferred)?;
    let new = texts.remove(&ws.entry().0.display().to_string());
    report.annotated_source = new.unwrap_or_else(|| src.to_owned());
    Ok(report)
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
    let before = ws.merged.clone();
    let own = own_modules(&ws.root_dir, &ws.files);
    let (mut report, topo_order) = infer_module(&mut ws.merged, check_strength, Some(&own))?;
    let inferred = &mut report.inferred;
    let updated_files = project_inferred_specs_to_files(&ws.files, &before, &ws.merged, inferred)?;
    Ok(WorkspaceInferSpecsReport {
        root: ws.root_dir,
        sources: ws
            .files
            .into_values()
            .map(|(path, src, _)| (path.display().to_string(), src))
            .collect(),
        files,
        topo_order,
        clause_files,
        updated_files,
        report,
    })
}

pub(crate) type SourceFiles = BTreeMap<String, (PathBuf, String, Module)>;

/// The modules with a file in the folder `root`. A tool must not change any other file.
pub(crate) fn own_modules(root: &Path, files: &SourceFiles) -> BTreeSet<String> {
    let own = files
        .iter()
        .filter(|(_, (path, _, _))| is_inside(root, path));
    own.map(|(name, _)| name.clone()).collect()
}

/// The new text of each file with a function that has more clauses in `after` than in `before`.
/// Both are the merged module of `files`. The clauses of `inferred` get the names of these files too.
pub(crate) fn project_inferred_specs_to_files(
    files: &SourceFiles,
    before: &Module,
    after: &Module,
    inferred: &mut [InferredClause],
) -> Result<BTreeMap<String, String>, String> {
    let mut updated_files = BTreeMap::new();
    for (mname, (path, src, module)) in files {
        let merged = before.items.iter().zip(&after.items);
        // The merge keeps the order of the functions of a file.
        let merged: Vec<(&FnDef, &FnDef)> = merged
            .filter_map(|pair| match pair {
                (Item::Fn(old), Item::Fn(new)) if old.origin_module.as_ref() == Some(mname) => {
                    Some((old, new))
                }
                _ => None,
            })
            .collect();
        let mut wanted = module.clone();
        let own = wanted.items.iter_mut().filter_map(|item| match item {
            Item::Fn(f) => Some(f),
            _ => None,
        });
        let pairs: Vec<_> = own.zip(&merged).collect();
        let functions: BTreeMap<String, String> = pairs
            .iter()
            .map(|(f, (old, _))| (old.name.clone(), f.name.clone()))
            .collect();
        for (f, (old, new)) in pairs {
            if same_meaning(*old, *new) {
                continue;
            }
            if f.ensures_bind.is_none() {
                f.ensures_bind.clone_from(&new.ensures_bind);
            }
            let joined = variables(new).cloned();
            let in_source: BTreeMap<_, _> = joined.zip(variables(f).cloned()).collect();
            for shown in inferred.iter_mut().filter(|c| c.fn_name == old.name) {
                let Ok(joined) = parse_expr_str(&shown.clause) else {
                    continue;
                };
                let own = in_own_module(joined.clone(), &functions, &in_source);
                if own != joined {
                    shown.clause = fmt::clause_source(&own);
                }
            }
            let added = |old: &[Expr], new: &[Expr]| -> Vec<Expr> {
                let added = new.iter().skip(old.len()).cloned();
                added
                    .map(|e| in_own_module(e, &functions, &in_source))
                    .collect()
            };
            f.requires.extend(added(&old.requires, &new.requires));
            f.ensures.extend(added(&old.ensures, &new.ensures));
            if old.decreases.is_none() {
                let measure = new.decreases.clone();
                f.decreases = measure.map(|e| in_own_module(e, &functions, &in_source));
            }
            project_loop_invariants(&mut f.body, &old.body, &new.body, &added);
        }
        if !same_meaning(module, &wanted) {
            updated_files.insert(path.display().to_string(), rewrite(src, &wanted)?);
        }
    }
    Ok(updated_files)
}

fn project_loop_invariants(
    source: &mut Block,
    before: &Block,
    after: &Block,
    added: &impl Fn(&[Expr], &[Expr]) -> Vec<Expr>,
) {
    let merged = before.stmts.iter().zip(&after.stmts);
    for (stmt, (old, new)) in source.stmts.iter_mut().zip(merged) {
        if let (
            Stmt::While {
                invariants, body, ..
            },
            Stmt::While {
                invariants: prior,
                body: old_body,
                ..
            },
            Stmt::While {
                invariants: current,
                body: new_body,
                ..
            },
        ) = (stmt, old, new)
        {
            invariants.extend(added(prior, current));
            project_loop_invariants(body, old_body, new_body, added);
        }
    }
}

/// Match bindings in source order, including counters declared inside an enclosing loop.
fn variables(f: &FnDef) -> impl Iterator<Item = &String> {
    fn locals<'a>(block: &'a Block, names: &mut Vec<&'a String>) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { name, .. } => names.push(name),
                Stmt::While { body, .. } => locals(body, names),
                _ => {}
            }
        }
    }
    let params = f.params.iter().map(|p| &p.name);
    let mut names = Vec::new();
    locals(&f.body, &mut names);
    f.ensures_bind.iter().chain(params).chain(names)
}

#[test]
fn project_nested_invariants_preserves_source_names_and_comments() {
    use crate::workspace::Sources;

    // The entry function named j forces the imported loop's local j to be renamed.
    let entry = "module app\nimport rows;\nfn j() -> u64 { 0 }";
    let source = "module rows
pub fn count(n: u64) -> u64 {
    let mut i: u64 = 0;
    while i < n // outer
    {
        let mut j: u64 = 0;
        while j < i invariant { i <= n } // inner
        {
            j += 1;
        }
        i += 1;
    }
    i
}";
    let annotated = source
        .replace("// outer", "// outer\n        invariant { i <= n }")
        .replace("// inner", "// inner\n            invariant { j <= i }");
    let load = |rows: &str| {
        let files = BTreeMap::from([
            ("app.ax".into(), entry.to_owned()),
            ("rows.ax".into(), rows.to_owned()),
        ]);
        Sources::load_virtual("app.ax", &files).unwrap()
    };
    let ws = load(source);
    let after = load(&annotated).merged;
    let Item::Fn(f) = &after.items[0] else {
        unreachable!()
    };
    let inner = variables(f).last().unwrap();
    assert_ne!(inner, "j");
    let mut inferred = [InferredClause {
        fn_name: f.name.clone(),
        kind: "invariant".into(),
        clause: format!("{inner} <= i"),
        z3_proven: true,
    }];
    let updated =
        project_inferred_specs_to_files(&ws.files, &ws.merged, &after, &mut inferred).unwrap();
    assert_eq!(updated, BTreeMap::from([("rows.ax".to_owned(), annotated)]));
    assert_eq!(inferred[0].clause, "j <= i");
}

/// `e` with the names of the source. Both maps go from the names in the joined module to these.
fn in_own_module(
    mut e: Expr,
    functions: &BTreeMap<String, String>,
    variables: &BTreeMap<String, String>,
) -> Expr {
    let in_source = |name: &mut String| {
        if let Some(own) = variables.get(name) {
            name.clone_from(own);
        }
    };
    match &mut e {
        Expr::Var(name, _) => in_source(name),
        Expr::Call { callee, args, .. } => {
            if let Some(own) = functions.get(callee) {
                callee.clone_from(own);
            }
            for arg in args {
                arg.expr = in_own_module(arg.expr.clone(), functions, variables);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            in_source(receiver);
            for arg in args {
                arg.expr = in_own_module(arg.expr.clone(), functions, variables);
            }
        }
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            **expr = in_own_module((**expr).clone(), functions, variables);
        }
        Expr::Binary { lhs, rhs, .. } => {
            **lhs = in_own_module((**lhs).clone(), functions, variables);
            **rhs = in_own_module((**rhs).clone(), functions, variables);
        }
        _ => {}
    }
    e
}

/// Whether the file of `f` can write `clause`: it consists of values, operators, methods of values
/// and calls of functions of the same module.
fn is_writable(clause: &Expr, f: &FnDef, m: &Module) -> bool {
    let args = |args: &[CallArg]| args.iter().all(|a| is_writable(&a.expr, f, m));
    // The merged module puts the name of the module in front of a name that two modules have.
    let merged = |name: &str| {
        let modules = m.items.iter().filter_map(|it| match it {
            Item::Fn(g) => g.origin_module.as_deref(),
            _ => None,
        });
        let mut parts = modules.filter_map(|module| name.strip_prefix(module));
        parts.any(|rest| rest.starts_with("__"))
    };
    match clause {
        Expr::IntLit(..) | Expr::FloatLit(..) | Expr::BoolLit(..) | Expr::StrLit(..) => true,
        Expr::Var(name, _) => !merged(name),
        Expr::MethodCallExpr {
            receiver,
            method,
            args: list,
            ..
        } if method == "all"
            && matches!(&**receiver, Expr::MethodCall {receiver, method, ..} if receiver=="Range" && method=="new") =>
        {
            let [predicate] = list.as_slice() else {
                return false;
            };
            is_writable(receiver, f, m)
                && matches!(&predicate.expr, Expr::Closure {params, body, ..}
                    if params.len()==1 && !merged(&params[0]) && is_writable(body,f,m))
        }
        Expr::MethodCall { receiver, .. } if merged(receiver) => false,
        Expr::Old(expr, _) | Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            is_writable(expr, f, m)
        }
        Expr::Binary { lhs, rhs, .. } => is_writable(lhs, f, m) && is_writable(rhs, f, m),
        Expr::MethodCall { args: list, .. } => args(list),
        Expr::Call {
            callee, args: list, ..
        } => {
            let own = |it: &Item| matches!(it, Item::Fn(g) if g.name == *callee && g.origin_module == f.origin_module);
            m.items.iter().any(own) && args(list)
        }
        _ => false,
    }
}

/// Write every updated `.ax` file from `WorkspaceInferSpecsReport` to disk, or none of them.
pub fn write_workspace_infer_specs(rep: &WorkspaceInferSpecsReport) -> Result<Vec<String>, String> {
    let changes: Vec<SourceChange> = rep
        .updated_files
        .iter()
        .map(|(path, new)| SourceChange {
            path: Path::new(path),
            old: &rep.sources[path],
            new,
        })
        .collect();
    let checked: Vec<&Path> = rep.files.iter().map(Path::new).collect();
    let written = write_sources(Some(&rep.root), &changes, &checked)?;
    Ok(written.iter().map(|p| p.display().to_string()).collect())
}

/// Core bottom-up topological Z3 specification inference engine operating on a parsed/merged `Module`.
/// Returns `(InferSpecsReport, topo_order_fn_names)`.
pub fn infer_specs_module(m: &mut Module) -> Result<(InferSpecsReport, Vec<String>), String> {
    infer_module(m, false, None)
}

/// With `own`, only functions of these modules get clauses. A program with an error has no proofs.
pub(crate) fn infer_module(
    m: &mut Module,
    check_strength: bool,
    own: Option<&BTreeSet<String>>,
) -> Result<(InferSpecsReport, Vec<String>), String> {
    let checked = check_module(m);
    if let Some(d) = checked.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err(format!(
            "`axiom check` finds an error at {}:{}: [{}] {}",
            d.line, d.col, d.code, d.message
        ));
    }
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

    let original = m.clone();
    // Functions that must keep their preconditions, since a caller does not meet a stronger one.
    let mut settled = BTreeSet::new();
    let (inferred, topo_order) = loop {
        let found = infer_clauses(m, own, &settled);
        let stronger = evidence::strengthened(&original, m);
        let unmet = evidence::unmet_preconditions(m, &stronger);
        if unmet.is_empty() {
            break found;
        }
        m.clone_from(&original);
        let known = settled.len();
        settled.extend(unmet);
        if settled.len() == known {
            break Default::default();
        }
    };

    let after_verifs = verify_module(m);
    let proven_after = after_verifs
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .count();
    Ok((
        InferSpecsReport {
            contract_strength: check_strength.then(|| strength::assess(m, &after_verifs)),
            annotated_source: fmt::format_module(m),
            inferred,
            proven_before,
            proven_after,
            total_fns,
        },
        topo_order,
    ))
}

/// `text` as a clause of the function at `idx`, if its file can write it.
fn clause(m: &Module, idx: usize, text: &str) -> Option<Expr> {
    let e = parse_expr_str(text).ok()?;
    match &m.items[idx] {
        Item::Fn(f) if is_writable(&e, f, m) => Some(e),
        _ => None,
    }
}

fn infer_clauses(
    m: &mut Module,
    own: Option<&BTreeSet<String>>,
    settled: &BTreeSet<String>,
) -> (Vec<InferredClause>, Vec<String>) {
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
                    && own.is_none_or(|own| {
                        f.origin_module.as_ref().is_some_and(|o| own.contains(o))
                    })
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

        // 1. Safety preconditions (`requires`), only for an operation that the prover has refuted.
        let may_require = !settled.contains(&fn_name);
        let refuted =
            may_require && evidence::check_function(m, &fn_name) == VerifyStatus::ProofFailed;
        let param_tys: Vec<(String, TypeExpr)> = match &m.items[idx] {
            Item::Fn(f) => f
                .params
                .iter()
                .map(|p| (p.name.clone(), p.ty.clone()))
                .collect(),
            _ => Vec::new(),
        };

        if refuted {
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
                let Some(r_expr) = clause(m, idx, r_str) else {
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
                if let Item::Fn(f) = &mut m.items[idx] {
                    for (_, (r_str, r_expr)) in kept {
                        f.requires.push(r_expr);
                        inferred.push(InferredClause {
                            fn_name: fn_name.clone(),
                            kind: "requires".into(),
                            clause: r_str,
                            z3_proven: false,
                        });
                    }
                }
            }
        }

        // 2. Clamp ordering `lo <= hi` if function has `lo` & `hi` params and no `ensures` yet
        let has_clamp_params = match &m.items[idx] {
            Item::Fn(f) => {
                may_require
                    && f.ensures.is_empty()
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
                        z3_proven: false,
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
            let Some(d_expr) = clause(m, idx, &d_str) else {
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

        // 4. Complete top-level loop invariants without replacing existing clauses.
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
                    && f.params.iter().all(|p| p.name != "res")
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
            let Some(e_expr) = clause(m, idx, &e_str) else {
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

    (inferred, topo_order)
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
                "{{\"fn\":{},\"file\":{},\"kind\":{},\"clause\":{},\"z3_proven\":{},\"basis\":{}}}",
                json::esc(&c.fn_name),
                fpath,
                json::esc(&c.kind),
                json::esc(&c.clause),
                c.z3_proven,
                json::esc(c.basis())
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
                "{{\"fn\":{},\"kind\":{},\"clause\":{},\"z3_proven\":{},\"basis\":{}}}",
                json::esc(&c.fn_name),
                json::esc(&c.kind),
                json::esc(&c.clause),
                c.z3_proven,
                json::esc(c.basis())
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
