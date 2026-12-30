//! Axiom v2.2 Concurrent Ownership & Multi-Threaded Lowering Pass (`concurrent.rs`).
//!
//! `outline_spawns`: Outlines every `spawn { ... }` block (AFTER `drop_pass` inserts atomic
//! `Channel.__retain()` and worker-side `__drop()`) into a real top-level pthread worker
//! `fn __ax_spawn_worker_K(__ctx: Ctx) -> u64` invoked via `Task.spawn(worker, ctx)` —
//! unlocking true concurrent OS pthreads across LLVM Native, Apple Silicon ARM64 `MAP_JIT`,
//! AND Linux x86_64 `mmap` JIT from a single shared lowering pass!

use crate::ast::*;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet};

/// The type of a heap block of words that goes to another thread or through a channel, and the
/// receiver of its methods. No program can have a type with this name.
pub(crate) const CTX: &str = "%Ctx";

fn ctx_get_method_for_ty(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::F64 => "get_f64",
        TypeExpr::I64 => "get_i64",
        TypeExpr::Bool => "get_bool",
        TypeExpr::Str => "get_ptr",
        TypeExpr::Named(_) | TypeExpr::Typestate(..) | TypeExpr::Union(_) => "get_ptr",
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => ctx_get_method_for_ty(inner),
        _ => "get_u64",
    }
}

fn infer_local_ty(
    e: &Expr,
    ty_ann: Option<&TypeExpr>,
    vars: &BTreeMap<String, TypeExpr>,
    types: &DeclaredTypes,
) -> TypeExpr {
    if let Some(t) = ty_ann {
        return t.clone();
    }
    if let Expr::MethodCall {
        receiver, method, ..
    } = e
    {
        if receiver == CTX {
            return match method.as_str() {
                "alloc" | "get_ptr" => TypeExpr::Named(CTX.into()),
                "get_f64" => TypeExpr::F64,
                "get_i64" => TypeExpr::I64,
                "get_bool" => TypeExpr::Bool,
                _ => TypeExpr::U64,
            };
        }
    }
    types
        .expr_ty(e, &|name| vars.get(name).cloned().map(Some))
        .unwrap_or(TypeExpr::U64)
}

/// Outlines every `Stmt::Spawn` into a real top-level pthread worker function
/// `fn __ax_spawn_worker_K(__ctx: Ctx) -> u64` + `Task.spawn(worker, ctx)`.
/// Returns the number of `spawn` workers outlined.
pub fn outline_spawns(m: &mut Module) -> usize {
    let types = DeclaredTypes::of(m);
    let mut struct_defs: BTreeMap<String, Vec<(String, TypeExpr)>> = BTreeMap::new();
    let mut table_names: BTreeSet<String> = BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Struct(sd) if sd.type_params.is_empty() => {
                struct_defs.insert(
                    sd.name.clone(),
                    sd.fields
                        .iter()
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect(),
                );
            }
            Item::Table(t) => {
                table_names.insert(t.name.clone());
            }
            _ => {}
        }
    }

    let mut workers: Vec<FnDef> = Vec::new();
    let mut counter = 0usize;

    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            let mut vars: BTreeMap<String, TypeExpr> = BTreeMap::new();
            for p in &f.params {
                vars.insert(p.name.clone(), p.ty.clone());
            }
            outline_spawns_in_block(
                &mut f.body,
                &mut vars,
                &types,
                &struct_defs,
                &table_names,
                &mut workers,
                &mut counter,
            );
        }
    }

    let count = workers.len();
    for w in workers {
        m.items.push(Item::Fn(w));
    }
    count
}

#[allow(clippy::too_many_arguments)]
fn outline_spawns_in_block(
    blk: &mut Block,
    vars: &mut BTreeMap<String, TypeExpr>,
    types: &DeclaredTypes,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    table_names: &BTreeSet<String>,
    workers: &mut Vec<FnDef>,
    counter: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());

    for mut stmt in orig {
        match &mut stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let vty = infer_local_ty(value, ty.as_ref(), vars, types);
                vars.insert(name.clone(), vty);
                out.push(stmt);
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                let mut v1 = vars.clone();
                outline_spawns_in_block(
                    then_blk,
                    &mut v1,
                    types,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );
                if let Some(eb) = else_blk {
                    let mut v2 = vars.clone();
                    outline_spawns_in_block(
                        eb,
                        &mut v2,
                        types,
                        struct_defs,
                        table_names,
                        workers,
                        counter,
                    );
                }
                out.push(stmt);
            }
            Stmt::While { body, .. } | Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                let mut vb = vars.clone();
                outline_spawns_in_block(
                    body,
                    &mut vb,
                    types,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );
                out.push(stmt);
            }
            Stmt::ForRange { var, body, .. } | Stmt::ParFor { var, body, .. } => {
                let mut vb = vars.clone();
                vb.insert(var.clone(), TypeExpr::U64);
                outline_spawns_in_block(
                    body,
                    &mut vb,
                    types,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );
                out.push(stmt);
            }
            Stmt::Spawn { body, span } => {
                let sp = *span;
                // Recursively outline any nested spawns first
                let mut vb = vars.clone();
                outline_spawns_in_block(
                    body,
                    &mut vb,
                    types,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );

                // Collect outer variables actually referenced inside `body`
                let mut free_vars = BTreeSet::new();
                collect_free_vars_block(body, &BTreeSet::new(), &mut free_vars);

                let mut captured: Vec<(String, TypeExpr)> = Vec::new();
                for vn in free_vars {
                    if table_names.contains(&vn) {
                        continue;
                    }
                    if let Some(vty) = vars.get(&vn) {
                        captured.push((vn, vty.clone()));
                    }
                }

                // Count total 64-bit capture words (flattening any captured struct fields!)
                let mut total_words = 0usize;
                for (_, ty) in &captured {
                    if let TypeExpr::Named(sn) = ty {
                        if let Some(flds) = struct_defs.get(sn) {
                            total_words += flds.len();
                            continue;
                        }
                    }
                    total_words += 1;
                }

                *counter += 1;
                let wname = format!("__ax_spawn_worker_{}", *counter);
                let ctx_var = format!("__ax_sp_ctx_{}", *counter);

                // Build worker function body: unpack ctx slots -> Ctx.free(__ctx) -> body -> 0
                let mut w_stmts: Vec<Stmt> = Vec::new();
                let mut slot_idx = 0usize;
                for (vn, ty) in &captured {
                    if let TypeExpr::Named(sn) = ty {
                        if let Some(flds) = struct_defs.get(sn) {
                            let mut slit = Vec::with_capacity(flds.len());
                            for (fname, fty) in flds {
                                let getter = ctx_get_method_for_ty(fty);
                                slit.push((
                                    fname.clone(),
                                    Expr::MethodCall {
                                        receiver: CTX.into(),
                                        method: getter.into(),
                                        args: vec![
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::Var("__ctx".into(), sp),
                                                span: sp,
                                            },
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::IntLit(slot_idx as i128, sp),
                                                span: sp,
                                            },
                                        ],
                                        span: sp,
                                    },
                                ));
                                slot_idx += 1;
                            }
                            w_stmts.push(Stmt::Let {
                                mutable: true,
                                name: vn.clone(),
                                ty: Some(ty.clone()),
                                value: Expr::StructLit {
                                    name: sn.clone(),
                                    fields: slit,
                                    span: sp,
                                },
                                span: sp,
                            });
                            continue;
                        }
                    }
                    let getter = ctx_get_method_for_ty(ty);
                    w_stmts.push(Stmt::Let {
                        mutable: true,
                        name: vn.clone(),
                        ty: Some(ty.clone()),
                        value: Expr::MethodCall {
                            receiver: CTX.into(),
                            method: getter.into(),
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var("__ctx".into(), sp),
                                    span: sp,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::IntLit(slot_idx as i128, sp),
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        span: sp,
                    });
                    slot_idx += 1;
                }
                let inline_eligible = total_words <= 4;
                if !inline_eligible {
                    w_stmts.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: CTX.into(),
                            method: "free".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var("__ctx".into(), sp),
                                span: sp,
                            }],
                            span: sp,
                        },
                        span: sp,
                    });
                }
                w_stmts.extend(body.stmts.clone());
                if let Some(t) = &body.tail {
                    w_stmts.push(Stmt::ExprStmt {
                        expr: (**t).clone(),
                        span: sp,
                    });
                }

                workers.push(FnDef {
                    name: wname.clone(),
                    type_params: Vec::new(),
                    type_bounds: Vec::new(),
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    fast_math: false,
                    is_priv: false,
                    origin_module: None,
                    params: vec![Param {
                        mode: ParamMode::Read,
                        name: "__ctx".into(),
                        ty: TypeExpr::Named(CTX.into()),
                        span: sp,
                    }],
                    ret_ty: TypeExpr::U64,
                    uses: Vec::new(),
                    fails: Vec::new(),
                    requires: Vec::new(),
                    ensures_bind: None,
                    ensures: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: w_stmts,
                        tail: Some(Box::new(Expr::IntLit(0, sp))),
                        span: sp,
                    },
                    span: sp,
                });

                if inline_eligible {
                    // Wave 10 zero-malloc fast path: pass up to 4 capture words inline inside
                    // `AxWsTask.inline_ctx[4]` via `Task.spawn_inline(wname, w0, w1, w2, w3)` —
                    // zero `Ctx.alloc` / `calloc` and zero `Ctx.free`!
                    let mut inline_args = Vec::with_capacity(5);
                    inline_args.push(CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var(wname, sp),
                        span: sp,
                    });
                    for (vn, ty) in &captured {
                        if let TypeExpr::Named(sn) = ty {
                            if let Some(flds) = struct_defs.get(sn) {
                                for (fname, _) in flds {
                                    inline_args.push(CallArg {
                                        mode: ParamMode::Read,
                                        expr: Expr::FieldAccess {
                                            expr: Box::new(Expr::Var(vn.clone(), sp)),
                                            field: fname.clone(),
                                            span: sp,
                                        },
                                        span: sp,
                                    });
                                }
                                continue;
                            }
                        }
                        inline_args.push(CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(vn.clone(), sp),
                            span: sp,
                        });
                    }
                    while inline_args.len() < 5 {
                        inline_args.push(CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::IntLit(0, sp),
                            span: sp,
                        });
                    }
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: "Task".into(),
                            method: "spawn_inline".into(),
                            args: inline_args,
                            span: sp,
                        },
                        span: sp,
                    });
                } else {
                    // Emit parent-side heap context pack & `Task.spawn(wname, ctx)` (> 4 words).
                    out.push(Stmt::Let {
                        mutable: false,
                        name: ctx_var.clone(),
                        ty: Some(TypeExpr::Named(CTX.into())),
                        value: Expr::MethodCall {
                            receiver: CTX.into(),
                            method: "alloc".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::IntLit(total_words.max(1) as i128, sp),
                                span: sp,
                            }],
                            span: sp,
                        },
                        span: sp,
                    });
                    let mut p_idx = 0usize;
                    for (vn, ty) in &captured {
                        if let TypeExpr::Named(sn) = ty {
                            if let Some(flds) = struct_defs.get(sn) {
                                for (fname, _) in flds {
                                    out.push(Stmt::ExprStmt {
                                        expr: Expr::MethodCall {
                                            receiver: CTX.into(),
                                            method: "set".into(),
                                            args: vec![
                                                CallArg {
                                                    mode: ParamMode::Read,
                                                    expr: Expr::Var(ctx_var.clone(), sp),
                                                    span: sp,
                                                },
                                                CallArg {
                                                    mode: ParamMode::Read,
                                                    expr: Expr::IntLit(p_idx as i128, sp),
                                                    span: sp,
                                                },
                                                CallArg {
                                                    mode: ParamMode::Read,
                                                    expr: Expr::FieldAccess {
                                                        expr: Box::new(Expr::Var(vn.clone(), sp)),
                                                        field: fname.clone(),
                                                        span: sp,
                                                    },
                                                    span: sp,
                                                },
                                            ],
                                            span: sp,
                                        },
                                        span: sp,
                                    });
                                    p_idx += 1;
                                }
                                continue;
                            }
                        }
                        out.push(Stmt::ExprStmt {
                            expr: Expr::MethodCall {
                                receiver: CTX.into(),
                                method: "set".into(),
                                args: vec![
                                    CallArg {
                                        mode: ParamMode::Read,
                                        expr: Expr::Var(ctx_var.clone(), sp),
                                        span: sp,
                                    },
                                    CallArg {
                                        mode: ParamMode::Read,
                                        expr: Expr::IntLit(p_idx as i128, sp),
                                        span: sp,
                                    },
                                    CallArg {
                                        mode: ParamMode::Read,
                                        expr: Expr::Var(vn.clone(), sp),
                                        span: sp,
                                    },
                                ],
                                span: sp,
                            },
                            span: sp,
                        });
                        p_idx += 1;
                    }
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: "Task".into(),
                            method: "spawn".into(),
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(wname, sp),
                                    span: sp,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(ctx_var, sp),
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        span: sp,
                    });
                }
            }
            _ => out.push(stmt),
        }
    }

    blk.stmts = out;
}

fn collect_free_vars_block(blk: &Block, bound: &BTreeSet<String>, free: &mut BTreeSet<String>) {
    let mut local_bound = bound.clone();
    for s in &blk.stmts {
        collect_free_vars_stmt(s, &mut local_bound, free);
    }
    if let Some(t) = &blk.tail {
        collect_free_vars_expr(t, &local_bound, free);
    }
}

/// `collect_free_vars_expr` for `s`. The statements after it see `bound` with what it binds.
pub(crate) fn collect_free_vars_stmt(
    s: &Stmt,
    bound: &mut BTreeSet<String>,
    free: &mut BTreeSet<String>,
) {
    match s {
        Stmt::Let { name, value, .. } => {
            collect_free_vars_expr(value, bound, free);
            bound.insert(name.clone());
        }
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::Var(v, _) | LValue::Field { base: v, .. } => {
                    if !bound.contains(v) {
                        free.insert(v.clone());
                    }
                }
                LValue::Index { base, index, .. } => {
                    if !bound.contains(base) {
                        free.insert(base.clone());
                    }
                    collect_free_vars_expr(index, bound, free);
                }
                LValue::TableField { key, .. } => collect_free_vars_expr(key, bound, free),
            }
            collect_free_vars_expr(value, bound, free);
        }
        Stmt::ExprStmt { expr, .. } => collect_free_vars_expr(expr, bound, free),
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => collect_free_vars_expr(v, bound, free),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(then_blk, bound, free);
            if let Some(eb) = else_blk {
                collect_free_vars_block(eb, bound, free);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(body, bound, free);
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        }
        | Stmt::ParFor {
            var,
            start,
            end,
            body,
            ..
        } => {
            collect_free_vars_expr(start, bound, free);
            collect_free_vars_expr(end, bound, free);
            let mut lb = bound.clone();
            lb.insert(var.clone());
            collect_free_vars_block(body, &lb, free);
        }
        Stmt::ForIn {
            var, iter, body, ..
        } => {
            collect_free_vars_expr(iter, bound, free);
            let mut lb = bound.clone();
            lb.insert(var.clone());
            collect_free_vars_block(body, &lb, free);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            collect_free_vars_block(body, bound, free);
        }
        _ => {}
    }
}

/// Adds the names in `e` that it does not bind itself to `free`, and `fn:name` for what it calls.
pub(crate) fn collect_free_vars_expr(
    e: &Expr,
    bound: &BTreeSet<String>,
    free: &mut BTreeSet<String>,
) {
    match e {
        Expr::Var(v, _) => {
            if !bound.contains(v) {
                free.insert(v.clone());
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            let is_builtin = matches!(
                receiver.as_str(),
                "Vec"
                    | "Map"
                    | "StrMap"
                    | "Channel"
                    | "Tensor"
                    | "StrBuf"
                    | "Str"
                    | "Fs"
                    | "Net"
                    | "Gpu"
                    | "Arena"
                    | "Mem"
                    | "Console"
                    | CTX
                    | "Task"
            ) || receiver.starts_with("Vec<")
                || receiver.starts_with("Map<")
                || receiver.starts_with("Channel<");
            if !is_builtin && !bound.contains(receiver) {
                free.insert(receiver.clone());
            }
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_free_vars_expr(receiver, bound, free);
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::Call { callee, args, .. } => {
            if !bound.contains(callee) {
                free.insert(format!("fn:{callee}"));
            }
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut inner = bound.clone();
            inner.extend(params.iter().cloned());
            collect_free_vars_expr(body, &inner, free);
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_free_vars_expr(lhs, bound, free);
            collect_free_vars_expr(rhs, bound, free);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::Old(x, _) => collect_free_vars_expr(x, bound, free),
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_free_vars_expr(el, bound, free);
            }
        }
        Expr::TableIndex { table, key, .. } => {
            if !bound.contains(table) {
                free.insert(table.clone());
            }
            collect_free_vars_expr(key, bound, free);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_free_vars_expr(v, bound, free);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_free_vars_expr(ex, bound, free);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(then_blk, bound, free);
            collect_free_vars_block(else_blk, bound, free);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_free_vars_expr(scrutinee, bound, free);
            for a in arms {
                let mut ab = bound.clone();
                fn add_pat_binds(pat: &Pattern, ab: &mut BTreeSet<String>) {
                    match pat {
                        Pattern::Bind(n) | Pattern::Variant { bind: Some(n), .. } => {
                            ab.insert(n.clone());
                        }
                        Pattern::Tuple(ps) | Pattern::Or(ps) => {
                            for p in ps {
                                add_pat_binds(p, ab);
                            }
                        }
                        _ => {}
                    }
                }
                add_pat_binds(&a.pattern, &mut ab);
                if let Some(g) = &a.guard {
                    collect_free_vars_expr(g, &ab, free);
                }
                collect_free_vars_expr(&a.body, &ab, free);
            }
        }
        _ => {}
    }
}
