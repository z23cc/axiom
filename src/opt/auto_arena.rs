//! Automatic Escape-Analysis → Implicit Scoped Arena Promotion (`auto_arena.rs`).
//!
//! Uses Axiom's static MVS ownership boundaries to identify helper functions whose local
//! `Vec` / `Map` / `StrBuf` allocations provably never escape the function scope (scalar return,
//! no `mut` params, no `take` escapes, no allocations inside loops, no recursion, no `Mem`/`Arena`
//! instrumentation, and nothing sent, spawned or stored in a table by the function or its
//! callees). Wraps qualifying functions automatically in an implicit `arena { ... }`
//! scope so repeated scratch allocations run in O(1) bump-pointer time with ZERO `malloc`/`free`
//! churn and ZERO user annotations.

use crate::ast::*;
use crate::verify::effects::{collect_block_calls, root_var, CallGraph};
use std::collections::{BTreeMap, BTreeSet};

/// Automatically promote provably non-escaping local container functions AND non-escaping loop
/// iterations (temporary `Str.concat`/`slice`/`trim`/`replace`/`FormatStr` or local scratch
/// containers) to scoped `arena { ... }`. Returns the number of scopes promoted.
pub fn promote_non_escaping_arenas(m: &mut Module) -> usize {
    // Preserve exact heap `malloc`/`free` observability when the module explicitly inspects
    // `Mem.live_allocs()` / `Mem.freed_allocs()`.
    if module_observes_mem_counters(m) {
        return 0;
    }

    let has_tables = m.items.iter().any(|it| matches!(it, Item::Table(_)));
    let mut called_in_loop = BTreeSet::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            collect_calls_in_loops(&f.body, false, &mut called_in_loop);
        }
    }

    let tables: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let sharing = CallGraph::build(m).calls_that_share_memory();
    let mut promoted = 0usize;
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            // `uses` names the tables of the called functions, too.
            if should_auto_arena(f, &called_in_loop)
                && !f.uses.iter().any(|u| tables.contains(u))
                && !shares_memory(&f.body, &sharing)
            {
                wrap_fn_in_auto_arena(f);
                promoted += 1;
            } else if f.tier != Tier::Gpu
                && f.type_params.is_empty()
                && !f.memo
                && f.fails.is_empty()
                && !has_tables
            {
                let mut outer_tys: BTreeMap<String, Option<TypeExpr>> = BTreeMap::new();
                for p in &f.params {
                    outer_tys.insert(p.name.clone(), Some(p.ty.clone()));
                }
                promoted += promote_loop_arenas_in_block(&mut f.body, &mut outer_tys, &sharing);
            }
        }
    }
    promoted
}

/// An arena also holds what the called functions allocate, so no part of it may give memory to a
/// message or a task.
fn shares_memory(blk: &Block, sharing: &BTreeSet<String>) -> bool {
    let mut calls = BTreeSet::new();
    collect_block_calls(blk, &mut calls);
    !calls.is_disjoint(sharing)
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

// ============================================================================
// PER-ITERATION LOOP AUTO-ARENA (O(1) Flat Memory for Temp Strings & Scratch)
// ============================================================================

fn is_scalar_type(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
    )
}

fn infer_quick_var_ty(ty_ann: Option<&TypeExpr>, val: &Expr) -> Option<TypeExpr> {
    if let Some(t) = ty_ann {
        return Some(t.clone());
    }
    match val {
        Expr::IntLit(_, _) => Some(TypeExpr::U64),
        Expr::FloatLit(_, _) => Some(TypeExpr::F64),
        Expr::BoolLit(_, _) => Some(TypeExpr::Bool),
        Expr::StrLit(_, _) | Expr::FormatStr { .. } => Some(TypeExpr::Str),
        Expr::Unary {
            op: UnaryOp::Neg, ..
        } => Some(TypeExpr::I64),
        Expr::Unary {
            op: UnaryOp::Not, ..
        } => Some(TypeExpr::Bool),
        Expr::MethodCall {
            receiver, method, ..
        } => match (receiver.as_str(), method.as_str()) {
            ("Str", "len" | "to_u64" | "byte_at" | "count_byte" | "parse_u64_at") => {
                Some(TypeExpr::U64)
            }
            ("Str", "find_byte") => Some(TypeExpr::I64),
            ("Str", "eq" | "contains" | "starts_with" | "ends_with") => Some(TypeExpr::Bool),
            ("Str", "concat" | "slice" | "trim" | "replace") => Some(TypeExpr::Str),
            ("Time", "now_ns" | "now_ms") | ("Clock", "elapsed_us") => Some(TypeExpr::U64),
            _ => None,
        },
        _ => None,
    }
}

fn is_str_alloc_call(receiver: &str, method: &str) -> bool {
    receiver == "Str" && matches!(method, "concat" | "slice" | "trim" | "replace")
}

fn is_read_only_query(method: &str) -> bool {
    matches!(
        method,
        "len" | "get" | "get_unchecked" | "has" | "sum" | "is_empty" | "as_str"
    )
}

#[derive(Default)]
struct LoopIterScan {
    disqualified: bool,
    has_heap_alloc: bool,
}

fn scan_loop_iter_block(
    blk: &Block,
    outer_tys: &BTreeMap<String, Option<TypeExpr>>,
    locals: &mut BTreeSet<String>,
    scan: &mut LoopIterScan,
) {
    if scan.disqualified {
        return;
    }
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                scan_loop_iter_expr(value, outer_tys, locals, false, scan);
                locals.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        if !locals.contains(v) {
                            // Outer variable mutation is only escape-safe when its type is scalar!
                            if !outer_tys
                                .get(v)
                                .and_then(|t| t.as_ref())
                                .is_some_and(is_scalar_type)
                            {
                                scan.disqualified = true;
                                return;
                            }
                        }
                    }
                    LValue::Field { base, .. } | LValue::Index { base, .. } => {
                        if !locals.contains(base) {
                            scan.disqualified = true;
                            return;
                        }
                        if let LValue::Index { index, .. } = target {
                            scan_loop_iter_expr(index, outer_tys, locals, false, scan);
                        }
                    }
                    LValue::TableField { .. } => {
                        scan.disqualified = true;
                        return;
                    }
                }
                scan_loop_iter_expr(value, outer_tys, locals, false, scan);
            }
            Stmt::ExprStmt { expr, .. } => {
                scan_loop_iter_expr(expr, outer_tys, locals, false, scan);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_loop_iter_expr(cond, outer_tys, locals, false, scan);
                let mut tl = locals.clone();
                scan_loop_iter_block(then_blk, outer_tys, &mut tl, scan);
                if let Some(eb) = else_blk {
                    let mut el = locals.clone();
                    scan_loop_iter_block(eb, outer_tys, &mut el, scan);
                }
            }
            // Control flow that exits early or creates nested/concurrent scopes disqualifies
            // loop-body auto-arena wrapping so `arena_enter`/`arena_exit` always balance 1:1.
            Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::Arena { .. }
            | Stmt::Spawn { .. }
            | Stmt::Parallel { .. }
            | Stmt::ParFor { .. }
            | Stmt::While { .. }
            | Stmt::ForRange { .. }
            | Stmt::ForIn { .. } => {
                scan.disqualified = true;
                return;
            }
        }
        if scan.disqualified {
            return;
        }
    }
    if let Some(t) = &blk.tail {
        scan_loop_iter_expr(t, outer_tys, locals, false, scan);
    }
}

fn scan_loop_iter_expr(
    e: &Expr,
    outer_tys: &BTreeMap<String, Option<TypeExpr>>,
    locals: &BTreeSet<String>,
    in_strbuf_push: bool,
    scan: &mut LoopIterScan,
) {
    if scan.disqualified {
        return;
    }
    match e {
        Expr::FormatStr { parts, .. } => {
            if !in_strbuf_push {
                scan.has_heap_alloc = true;
            }
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    scan_loop_iter_expr(ex, outer_tys, locals, false, scan);
                }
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
            let (is_ctor, _) = is_arena_ctor(receiver, method);
            if is_ctor || is_str_alloc_call(receiver, method) {
                scan.has_heap_alloc = true;
            }
            // If calling a method on an outer variable, only allow read-only queries so no
            // arena-allocated pointer can be stored inside an outer container!
            if outer_tys.contains_key(receiver)
                && !locals.contains(receiver)
                && !is_read_only_query(method)
            {
                scan.disqualified = true;
                return;
            }
            let sb_push = method == "push_str" && args.len() == 1;
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_loop_iter_expr(&a.expr, outer_tys, locals, sb_push, scan);
            }
        }
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                scan.disqualified = true;
                return;
            }
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_loop_iter_expr(&a.expr, outer_tys, locals, false, scan);
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            // The same for a part of an outer variable, like `p.names.push(..)`.
            let is_local = root_var(receiver).is_some_and(|v| locals.contains(v));
            if !is_local && !is_read_only_query(method) {
                scan.disqualified = true;
                return;
            }
            scan_loop_iter_expr(receiver, outer_tys, locals, false, scan);
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_loop_iter_expr(&a.expr, outer_tys, locals, false, scan);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            scan_loop_iter_expr(lhs, outer_tys, locals, false, scan);
            scan_loop_iter_expr(rhs, outer_tys, locals, false, scan);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => scan_loop_iter_expr(expr, outer_tys, locals, false, scan),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                scan_loop_iter_expr(v, outer_tys, locals, false, scan);
            }
        }
        Expr::VecLit { elems, .. } => {
            scan.has_heap_alloc = true;
            for el in elems {
                scan_loop_iter_expr(el, outer_tys, locals, false, scan);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scan_loop_iter_expr(cond, outer_tys, locals, false, scan);
            let mut tl = locals.clone();
            scan_loop_iter_block(then_blk, outer_tys, &mut tl, scan);
            let mut el = locals.clone();
            scan_loop_iter_block(else_blk, outer_tys, &mut el, scan);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_loop_iter_expr(scrutinee, outer_tys, locals, false, scan);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_loop_iter_expr(g, outer_tys, locals, false, scan);
                }
                scan_loop_iter_expr(&arm.body, outer_tys, locals, false, scan);
            }
        }
        Expr::TableIndex { .. } | Expr::TierRpc { .. } | Expr::Handle { .. } => {
            scan.disqualified = true;
        }
        _ => {}
    }
}

fn promote_loop_arenas_in_block(
    blk: &mut Block,
    outer_tys: &mut BTreeMap<String, Option<TypeExpr>>,
    sharing: &BTreeSet<String>,
) -> usize {
    let mut promoted = 0usize;
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let inferred = infer_quick_var_ty(ty.as_ref(), value);
                outer_tys.insert(name.clone(), inferred);
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                let mut t_tys = outer_tys.clone();
                promoted += promote_loop_arenas_in_block(then_blk, &mut t_tys, sharing);
                if let Some(eb) = else_blk {
                    let mut e_tys = outer_tys.clone();
                    promoted += promote_loop_arenas_in_block(eb, &mut e_tys, sharing);
                }
            }
            Stmt::ForRange {
                var, body, span, ..
            } => {
                let mut inner_tys = outer_tys.clone();
                inner_tys.insert(var.clone(), Some(TypeExpr::U64));
                promoted += promote_loop_arenas_in_block(body, &mut inner_tys, sharing);
                let mut locals = BTreeSet::new();
                locals.insert(var.clone());
                let mut scan = LoopIterScan::default();
                scan_loop_iter_block(body, &inner_tys, &mut locals, &mut scan);
                if !scan.disqualified
                    && scan.has_heap_alloc
                    && body.tail.is_none()
                    && !shares_memory(body, sharing)
                {
                    let orig = std::mem::take(&mut body.stmts);
                    let sp = *span;
                    body.stmts.push(Stmt::Arena {
                        body: Block {
                            stmts: orig,
                            tail: None,
                            span: sp,
                        },
                        span: sp,
                    });
                    promoted += 1;
                }
            }
            Stmt::While { body, span, .. } => {
                let mut inner_tys = outer_tys.clone();
                promoted += promote_loop_arenas_in_block(body, &mut inner_tys, sharing);
                let mut locals = BTreeSet::new();
                let mut scan = LoopIterScan::default();
                scan_loop_iter_block(body, &inner_tys, &mut locals, &mut scan);
                if !scan.disqualified
                    && scan.has_heap_alloc
                    && body.tail.is_none()
                    && !shares_memory(body, sharing)
                {
                    let orig = std::mem::take(&mut body.stmts);
                    let sp = *span;
                    body.stmts.push(Stmt::Arena {
                        body: Block {
                            stmts: orig,
                            tail: None,
                            span: sp,
                        },
                        span: sp,
                    });
                    promoted += 1;
                }
            }
            Stmt::Arena { .. } => {}
            _ => {}
        }
    }
    promoted
}
