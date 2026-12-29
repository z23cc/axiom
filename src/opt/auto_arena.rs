//! Automatic Escape-Analysis → Implicit Scoped Arena Promotion (`auto_arena.rs`).
//!
//! Uses Axiom's static MVS ownership boundaries to identify helper functions whose local
//! `Vec` / `Map` / `StrBuf` allocations provably never escape the function scope (scalar return,
//! no `mut` params, no `take` escapes, no allocations inside loops, no recursion, no `Mem`/`Arena`
//! instrumentation). Wraps qualifying functions automatically in an implicit `arena { ... }`
//! scope so repeated scratch allocations run in O(1) bump-pointer time with ZERO `malloc`/`free`
//! churn and ZERO user annotations.

use crate::ast::*;
use std::collections::BTreeSet;

/// Automatically promote provably non-escaping local container functions to scoped `arena { ... }`.
/// Returns the number of functions promoted.
pub fn promote_non_escaping_arenas(m: &mut Module) -> usize {
    // Preserve exact heap `malloc`/`free` observability when the module explicitly inspects
    // `Mem.live_allocs()` / `Mem.freed_allocs()`.
    if module_observes_mem_counters(m) {
        return 0;
    }

    let mut called_in_loop = BTreeSet::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            collect_calls_in_loops(&f.body, false, &mut called_in_loop);
        }
    }

    let mut promoted = 0usize;
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if should_auto_arena(f, &called_in_loop) {
                wrap_fn_in_auto_arena(f);
                promoted += 1;
            }
        }
    }
    promoted
}

fn module_observes_mem_counters(m: &Module) -> bool {
    fn expr_obs(e: &Expr) -> bool {
        match e {
            Expr::MethodCall { receiver, args, .. } => {
                receiver == "Mem" || args.iter().any(|a| expr_obs(&a.expr))
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                expr_obs(receiver) || args.iter().any(|a| expr_obs(&a.expr))
            }
            Expr::Call { args, .. } => args.iter().any(|a| expr_obs(&a.expr)),
            Expr::Binary { lhs, rhs, .. } => expr_obs(lhs) || expr_obs(rhs),
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. } => expr_obs(expr),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => expr_obs(cond) || block_obs(then_blk) || block_obs(else_blk),
            Expr::Match {
                scrutinee, arms, ..
            } => expr_obs(scrutinee) || arms.iter().any(|a| expr_obs(&a.body)),
            _ => false,
        }
    }
    fn block_obs(blk: &Block) -> bool {
        blk.stmts.iter().any(|s| match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => expr_obs(value),
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => expr_obs(v),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => expr_obs(cond) || block_obs(then_blk) || else_blk.as_ref().is_some_and(block_obs),
            Stmt::While { cond, body, .. } => expr_obs(cond) || block_obs(body),
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => expr_obs(start) || expr_obs(end) || block_obs(body),
            Stmt::ForIn { iter, body, .. } => expr_obs(iter) || block_obs(body),
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                block_obs(body)
            }
            _ => false,
        }) || blk.tail.as_deref().is_some_and(expr_obs)
    }
    m.items.iter().any(|it| match it {
        Item::Fn(f) => block_obs(&f.body),
        Item::Test(t) => block_obs(&t.body),
        _ => false,
    })
}

fn collect_calls_in_loops(blk: &Block, in_loop: bool, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                collect_expr_calls_in_loops(value, in_loop, out);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => collect_expr_calls_in_loops(v, in_loop, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_expr_calls_in_loops(cond, in_loop, out);
                collect_calls_in_loops(then_blk, in_loop, out);
                if let Some(eb) = else_blk {
                    collect_calls_in_loops(eb, in_loop, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_expr_calls_in_loops(cond, true, out);
                collect_calls_in_loops(body, true, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_expr_calls_in_loops(start, in_loop, out);
                collect_expr_calls_in_loops(end, in_loop, out);
                collect_calls_in_loops(body, true, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_expr_calls_in_loops(iter, in_loop, out);
                collect_calls_in_loops(body, true, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_calls_in_loops(body, in_loop, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_expr_calls_in_loops(t, in_loop, out);
    }
}

fn collect_expr_calls_in_loops(e: &Expr, in_loop: bool, out: &mut BTreeSet<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            if in_loop {
                out.insert(callee.clone());
            }
            for a in args {
                collect_expr_calls_in_loops(&a.expr, in_loop, out);
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args {
                collect_expr_calls_in_loops(&a.expr, in_loop, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_expr_calls_in_loops(receiver, in_loop, out);
            for a in args {
                collect_expr_calls_in_loops(&a.expr, in_loop, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_calls_in_loops(lhs, in_loop, out);
            collect_expr_calls_in_loops(rhs, in_loop, out);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => collect_expr_calls_in_loops(expr, in_loop, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_calls_in_loops(cond, in_loop, out);
            collect_calls_in_loops(then_blk, in_loop, out);
            collect_calls_in_loops(else_blk, in_loop, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_calls_in_loops(scrutinee, in_loop, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_calls_in_loops(g, in_loop, out);
                }
                collect_expr_calls_in_loops(&arm.body, in_loop, out);
            }
        }
        _ => {}
    }
}

#[derive(Default)]
struct EscapeScan {
    disqualified: bool,
    top_level_allocs: usize,
    has_map_or_strbuf: bool,
}

fn is_arena_ctor(receiver: &str, method: &str) -> (bool, bool) {
    match (receiver, method) {
        (
            "Vec",
            "new" | "new_f64" | "new_str" | "new_u8" | "new_f32" | "with_capacity"
            | "with_capacity_f64" | "with_capacity_str" | "with_capacity_u8" | "with_capacity_f32",
        ) => (true, false),
        (
            "Map" | "StrMap" | "StrBuf",
            "new" | "with_capacity" | "new_str" | "with_capacity_str",
        ) => (true, true),
        (r, m)
            if (r.starts_with("Vec<") || r.starts_with("Map<"))
                && matches!(m, "new" | "with_capacity") =>
        {
            (true, r.starts_with("Map<"))
        }
        _ => (false, false),
    }
}

fn scan_block_escape(blk: &Block, fn_name: &str, in_loop: bool, scan: &mut EscapeScan) {
    if scan.disqualified {
        return;
    }
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } => {
                scan_expr_escape(value, fn_name, in_loop, scan);
            }
            Stmt::Assign { target, value, .. } => {
                if matches!(target, LValue::TableField { .. }) {
                    scan.disqualified = true;
                    return;
                }
                if let LValue::Index { index, .. } = target {
                    scan_expr_escape(index, fn_name, in_loop, scan);
                }
                scan_expr_escape(value, fn_name, in_loop, scan);
            }
            Stmt::ExprStmt { expr, .. } => scan_expr_escape(expr, fn_name, in_loop, scan),
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    scan_expr_escape(v, fn_name, in_loop, scan);
                }
            }
            Stmt::Fail { .. }
            | Stmt::Arena { .. }
            | Stmt::Spawn { .. }
            | Stmt::Parallel { .. }
            | Stmt::ParFor { .. } => {
                scan.disqualified = true;
                return;
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_expr_escape(cond, fn_name, in_loop, scan);
                scan_block_escape(then_blk, fn_name, in_loop, scan);
                if let Some(eb) = else_blk {
                    scan_block_escape(eb, fn_name, in_loop, scan);
                }
            }
            Stmt::While { cond, body, .. } => {
                scan_expr_escape(cond, fn_name, true, scan);
                scan_block_escape(body, fn_name, true, scan);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                scan_expr_escape(start, fn_name, in_loop, scan);
                scan_expr_escape(end, fn_name, in_loop, scan);
                scan_block_escape(body, fn_name, true, scan);
            }
            Stmt::ForIn { iter, body, .. } => {
                scan_expr_escape(iter, fn_name, in_loop, scan);
                scan_block_escape(body, fn_name, true, scan);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
        if scan.disqualified {
            return;
        }
    }
    if let Some(t) = &blk.tail {
        scan_expr_escape(t, fn_name, in_loop, scan);
    }
}

fn scan_expr_escape(e: &Expr, fn_name: &str, in_loop: bool, scan: &mut EscapeScan) {
    if scan.disqualified {
        return;
    }
    match e {
        Expr::Call { callee, args, .. } => {
            if callee == fn_name
                || callee.ends_with("__drop")
                || callee.starts_with("__ax_drop_glue_")
            {
                scan.disqualified = true;
                return;
            }
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_expr_escape(&a.expr, fn_name, in_loop, scan);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                receiver.as_str(),
                "Mem" | "Arena" | "Channel" | "Task" | "Tensor" | "Net" | "Fs" | "Gpu" | "Http"
            ) {
                scan.disqualified = true;
                return;
            }
            let (is_ctor, is_map_or_sb) = is_arena_ctor(receiver, method);
            if is_ctor {
                if in_loop {
                    // Never allocate unboundedly inside a loop into a function-scoped arena.
                    scan.disqualified = true;
                    return;
                }
                scan.top_level_allocs += 1;
                if is_map_or_sb {
                    scan.has_map_or_strbuf = true;
                }
            }
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_expr_escape(&a.expr, fn_name, in_loop, scan);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            scan_expr_escape(receiver, fn_name, in_loop, scan);
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_expr_escape(&a.expr, fn_name, in_loop, scan);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            scan_expr_escape(lhs, fn_name, in_loop, scan);
            scan_expr_escape(rhs, fn_name, in_loop, scan);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => scan_expr_escape(expr, fn_name, in_loop, scan),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                scan_expr_escape(v, fn_name, in_loop, scan);
            }
        }
        Expr::VecLit { elems, .. } => {
            if in_loop {
                scan.disqualified = true;
                return;
            }
            scan.top_level_allocs += 1;
            for el in elems {
                scan_expr_escape(el, fn_name, in_loop, scan);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scan_expr_escape(cond, fn_name, in_loop, scan);
            scan_block_escape(then_blk, fn_name, in_loop, scan);
            scan_block_escape(else_blk, fn_name, in_loop, scan);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_expr_escape(scrutinee, fn_name, in_loop, scan);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr_escape(g, fn_name, in_loop, scan);
                }
                scan_expr_escape(&arm.body, fn_name, in_loop, scan);
            }
        }
        Expr::TableIndex { .. } | Expr::TierRpc { .. } | Expr::Handle { .. } => {
            scan.disqualified = true;
        }
        _ => {}
    }
}

fn should_auto_arena(f: &FnDef, called_in_loop: &BTreeSet<String>) -> bool {
    if f.name == "main"
        || f.name.starts_with("__")
        || f.tier == Tier::Gpu
        || !f.type_params.is_empty()
        || f.memo
        || !f.fails.is_empty()
    {
        return false;
    }
    if !matches!(
        f.ret_ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
    ) {
        return false;
    }
    if f.params.iter().any(|p| p.mode != ParamMode::Read) {
        return false;
    }
    let mut scan = EscapeScan::default();
    scan_block_escape(&f.body, &f.name, false, &mut scan);
    if scan.disqualified || scan.top_level_allocs == 0 {
        return false;
    }
    // Promote when called repeatedly in a loop (massive malloc/free elimination via cached slab)
    // OR when allocating multiple scratch containers including Map/StrBuf.
    called_in_loop.contains(&f.name) || (scan.top_level_allocs >= 2 && scan.has_map_or_strbuf)
}

fn zero_expr_for_scalar(ty: &TypeExpr, span: Span) -> Expr {
    match ty {
        TypeExpr::F64 => Expr::FloatLit(0.0f64.to_bits(), span),
        TypeExpr::Bool => Expr::BoolLit(false, span),
        TypeExpr::I64 => Expr::i64_const(0, span),
        _ => Expr::IntLit(0, span),
    }
}

fn wrap_fn_in_auto_arena(f: &mut FnDef) {
    let span = f.body.span;
    let orig_stmts = std::mem::take(&mut f.body.stmts);
    let orig_tail = f.body.tail.take();

    if f.ret_ty == TypeExpr::Unit {
        let mut inner_stmts = orig_stmts;
        if let Some(t) = orig_tail {
            inner_stmts.push(Stmt::ExprStmt { expr: *t, span });
        }
        f.body.stmts.push(Stmt::Arena {
            body: Block {
                stmts: inner_stmts,
                tail: None,
                span,
            },
            span,
        });
        return;
    }

    let ret_var = "__auto_arena_ret".to_string();
    let mut inner_stmts = orig_stmts;
    if let Some(t) = orig_tail {
        inner_stmts.push(Stmt::Assign {
            target: LValue::Var(ret_var.clone(), span),
            op: AssignOp::Assign,
            value: *t,
            span,
        });
    }
    f.body.stmts.push(Stmt::Let {
        mutable: true,
        name: ret_var.clone(),
        ty: Some(f.ret_ty.clone()),
        value: zero_expr_for_scalar(&f.ret_ty, span),
        span,
    });
    f.body.stmts.push(Stmt::Arena {
        body: Block {
            stmts: inner_stmts,
            tail: None,
            span,
        },
        span,
    });
    f.body.tail = Some(Box::new(Expr::Var(ret_var, span)));
}
