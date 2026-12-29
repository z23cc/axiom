use super::*;
use crate::verify::expr_ty::{DeclaredTypes, TryKind, VarTy};

// PART 0A-0: REAL `?` (`Expr::Try`) PROPAGATION LOWERING FOR `Option<T>` / `Result<T, E>`
// ============================================================================
// Desugars `inner?` on any Option-like or Result-like enum into an explicit `match` with
// early-return `IfExpr` on `None` / `Err`, running AFTER `monomorphize_generic_types` and
// BEFORE `drop_pass` so every backend (Interpreter, ARM64/x86_64 JIT, LLVM, WASM) shares
// identical short-circuiting and 0-leak deterministic MVS cleanup.
// Non-Option/Result `?` (legacy `fails { ... }`) is preserved untouched.

pub(crate) fn lower_try_exprs(m: &mut Module) {
    let types = DeclaredTypes::of(m);
    let mut counter = 0usize;
    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                if let Some(ret_kind) = types.classify_try_ty(&f.ret_ty) {
                    let mut locals: BTreeMap<String, TypeExpr> = f
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect();
                    lower_try_block(&mut f.body, &ret_kind, &types, &mut locals, &mut counter);
                }
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    if !mf.type_params.is_empty() {
                        continue;
                    }
                    if let Some(ret_kind) = types.classify_try_ty(&mf.ret_ty) {
                        let mut locals: BTreeMap<String, TypeExpr> = mf
                            .params
                            .iter()
                            .map(|p| {
                                let ty = if p.name == "self" {
                                    TypeExpr::Named(im.target_ty.clone())
                                } else {
                                    p.ty.clone()
                                };
                                (p.name.clone(), ty)
                            })
                            .collect();
                        lower_try_block(&mut mf.body, &ret_kind, &types, &mut locals, &mut counter);
                    }
                }
            }
            _ => {}
        }
    }
}

fn try_var_lookup(locals: &BTreeMap<String, TypeExpr>) -> impl Fn(&str) -> VarTy + '_ {
    move |name: &str| locals.get(name).cloned().map(Some)
}

fn lower_try_block(
    blk: &mut Block,
    ret_kind: &TryKind,
    types: &DeclaredTypes,
    locals: &mut BTreeMap<String, TypeExpr>,
    counter: &mut usize,
) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                lower_try_expr(value, ret_kind, types, locals, counter);
                let inferred = ty
                    .clone()
                    .or_else(|| types.expr_ty(value, &try_var_lookup(locals)));
                if let Some(vty) = inferred {
                    locals.insert(name.clone(), vty);
                }
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => {
                        lower_try_expr(key, ret_kind, types, locals, counter);
                    }
                    LValue::Index { index, .. } => {
                        lower_try_expr(index, ret_kind, types, locals, counter);
                    }
                    _ => {}
                }
                lower_try_expr(value, ret_kind, types, locals, counter);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                lower_try_expr(v, ret_kind, types, locals, counter);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_try_expr(cond, ret_kind, types, locals, counter);
                let mut tloc = locals.clone();
                lower_try_block(then_blk, ret_kind, types, &mut tloc, counter);
                if let Some(eb) = else_blk {
                    let mut eloc = locals.clone();
                    lower_try_block(eb, ret_kind, types, &mut eloc, counter);
                }
            }
            Stmt::While { cond, body, .. } => {
                lower_try_expr(cond, ret_kind, types, locals, counter);
                let mut bloc = locals.clone();
                lower_try_block(body, ret_kind, types, &mut bloc, counter);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                lower_try_expr(start, ret_kind, types, locals, counter);
                lower_try_expr(end, ret_kind, types, locals, counter);
                let mut bloc = locals.clone();
                let ity = types
                    .expr_ty(start, &try_var_lookup(locals))
                    .unwrap_or(TypeExpr::U64);
                bloc.insert(var.clone(), ity);
                lower_try_block(body, ret_kind, types, &mut bloc, counter);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                lower_try_expr(iter, ret_kind, types, locals, counter);
                let mut bloc = locals.clone();
                if let Some(TypeExpr::Named(n)) = types.expr_ty(iter, &try_var_lookup(locals)) {
                    if let Some(elem) = crate::verify::expr_ty::vec_elem_ty(&n) {
                        bloc.insert(var.clone(), elem);
                    }
                }
                lower_try_block(body, ret_kind, types, &mut bloc, counter);
            }
            Stmt::Arena { body, .. } => {
                let mut bloc = locals.clone();
                lower_try_block(body, ret_kind, types, &mut bloc, counter);
            }
            _ => {}
        }
    }
    if let Some(tail) = &mut blk.tail {
        lower_try_expr(tail, ret_kind, types, locals, counter);
    }
}

fn lower_try_expr(
    e: &mut Expr,
    ret_kind: &TryKind,
    types: &DeclaredTypes,
    locals: &BTreeMap<String, TypeExpr>,
    counter: &mut usize,
) {
    match e {
        Expr::Try { expr: inner, span } => {
            lower_try_expr(inner, ret_kind, types, locals, counter);
            let Some(inner_ty) = types.expr_ty(inner, &try_var_lookup(locals)) else {
                return;
            };
            let Some(inner_kind) = types.classify_try_ty(&inner_ty) else {
                return;
            };
            let sp = *span;
            match (inner_kind, ret_kind) {
                (
                    TryKind::Option {
                        enum_name,
                        some_field,
                        ..
                    },
                    TryKind::Option {
                        enum_name: ret_enum,
                        ..
                    },
                ) => {
                    *counter += 1;
                    let bind_v = format!("__try_v_{}", *counter);
                    let ret_stmt = Stmt::Return {
                        value: Some(Expr::VariantLit {
                            typestate: ret_enum.clone(),
                            variant: "None".into(),
                            fields: Vec::new(),
                            span: sp,
                        }),
                        span: sp,
                    };
                    *e = Expr::Match {
                        scrutinee: Box::new((**inner).clone()),
                        arms: vec![
                            MatchArm {
                                pattern: Pattern::Variant {
                                    typestate: enum_name.clone(),
                                    variant: "Some".into(),
                                    bind: Some(bind_v.clone()),
                                },
                                guard: None,
                                body: Expr::FieldAccess {
                                    expr: Box::new(Expr::Var(bind_v, sp)),
                                    field: some_field,
                                    span: sp,
                                },
                                span: sp,
                            },
                            MatchArm {
                                pattern: Pattern::Variant {
                                    typestate: enum_name,
                                    variant: "None".into(),
                                    bind: None,
                                },
                                guard: None,
                                body: Expr::IfExpr {
                                    cond: Box::new(Expr::BoolLit(true, sp)),
                                    then_blk: Block {
                                        stmts: vec![ret_stmt.clone()],
                                        tail: None,
                                        span: sp,
                                    },
                                    else_blk: Block {
                                        stmts: vec![ret_stmt],
                                        tail: None,
                                        span: sp,
                                    },
                                    span: sp,
                                },
                                span: sp,
                            },
                        ],
                        span: sp,
                    };
                }
                (
                    TryKind::Result {
                        enum_name,
                        ok_field,
                        err_field,
                        ..
                    },
                    TryKind::Result {
                        enum_name: ret_enum,
                        err_field: ret_err_field,
                        ..
                    },
                ) => {
                    *counter += 1;
                    let bind_v = format!("__try_v_{}", *counter);
                    let bind_e = format!("__try_e_{}", *counter);
                    let ret_stmt = Stmt::Return {
                        value: Some(Expr::VariantLit {
                            typestate: ret_enum.clone(),
                            variant: "Err".into(),
                            fields: vec![(
                                ret_err_field.clone(),
                                Expr::FieldAccess {
                                    expr: Box::new(Expr::Var(bind_e.clone(), sp)),
                                    field: err_field,
                                    span: sp,
                                },
                            )],
                            span: sp,
                        }),
                        span: sp,
                    };
                    *e = Expr::Match {
                        scrutinee: Box::new((**inner).clone()),
                        arms: vec![
                            MatchArm {
                                pattern: Pattern::Variant {
                                    typestate: enum_name.clone(),
                                    variant: "Ok".into(),
                                    bind: Some(bind_v.clone()),
                                },
                                guard: None,
                                body: Expr::FieldAccess {
                                    expr: Box::new(Expr::Var(bind_v, sp)),
                                    field: ok_field,
                                    span: sp,
                                },
                                span: sp,
                            },
                            MatchArm {
                                pattern: Pattern::Variant {
                                    typestate: enum_name,
                                    variant: "Err".into(),
                                    bind: Some(bind_e),
                                },
                                guard: None,
                                body: Expr::IfExpr {
                                    cond: Box::new(Expr::BoolLit(true, sp)),
                                    then_blk: Block {
                                        stmts: vec![ret_stmt.clone()],
                                        tail: None,
                                        span: sp,
                                    },
                                    else_blk: Block {
                                        stmts: vec![ret_stmt],
                                        tail: None,
                                        span: sp,
                                    },
                                    span: sp,
                                },
                                span: sp,
                            },
                        ],
                        span: sp,
                    };
                }
                _ => {}
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            lower_try_expr(lhs, ret_kind, types, locals, counter);
            lower_try_expr(rhs, ret_kind, types, locals, counter);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Old(x, _) => lower_try_expr(x, ret_kind, types, locals, counter),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                lower_try_expr(&mut a.expr, ret_kind, types, locals, counter);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            lower_try_expr(receiver, ret_kind, types, locals, counter);
            for a in args {
                lower_try_expr(&mut a.expr, ret_kind, types, locals, counter);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                lower_try_expr(v, ret_kind, types, locals, counter);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                lower_try_expr(el, ret_kind, types, locals, counter);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_try_expr(ex, ret_kind, types, locals, counter);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_try_expr(cond, ret_kind, types, locals, counter);
            let mut tloc = locals.clone();
            lower_try_block(then_blk, ret_kind, types, &mut tloc, counter);
            let mut eloc = locals.clone();
            lower_try_block(else_blk, ret_kind, types, &mut eloc, counter);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_try_expr(scrutinee, ret_kind, types, locals, counter);
            let sty = types.expr_ty(scrutinee, &try_var_lookup(locals));
            for arm in arms {
                let mut aloc = locals.clone();
                match &arm.pattern {
                    Pattern::Bind(b) => {
                        if let Some(ref t) = sty {
                            aloc.insert(b.clone(), t.clone());
                        }
                    }
                    Pattern::Variant {
                        typestate,
                        variant,
                        bind: Some(b),
                    } => {
                        aloc.insert(
                            b.clone(),
                            TypeExpr::Typestate(typestate.clone(), variant.clone()),
                        );
                    }
                    _ => {}
                }
                if let Some(g) = &mut arm.guard {
                    lower_try_expr(g, ret_kind, types, &aloc, counter);
                }
                lower_try_expr(&mut arm.body, ret_kind, types, &aloc, counter);
            }
        }
        Expr::Handle { body, .. } => {
            lower_try_expr(body, ret_kind, types, locals, counter);
        }
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. }
        | Expr::Closure { .. }
        | Expr::TierRpc { .. } => {}
    }
}

// PART 0A: ERGONOMIC LOWERING (`[a,b,c]`, `for x in vec`, `v[i]`) + BOUNDS ELISION
// ============================================================================

pub(super) fn lower_ergonomics_and_bounds(m: &mut Module, stats: &mut MonoStats) {
    lower_try_exprs(m);
    let table_names: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let mut counter = 0usize;
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut vec_kinds = BTreeMap::new();
                for p in &f.params {
                    if let TypeExpr::Named(n) = &p.ty {
                        vec_kinds.insert(p.name.clone(), n.clone());
                    }
                }
                let mut safe_bounds = BTreeMap::new();
                lower_ergo_block(
                    &mut f.body,
                    &table_names,
                    &mut vec_kinds,
                    &mut safe_bounds,
                    &mut counter,
                    stats,
                );
            }
            Item::Test(t) => {
                let mut vec_kinds = BTreeMap::new();
                let mut safe_bounds = BTreeMap::new();
                lower_ergo_block(
                    &mut t.body,
                    &table_names,
                    &mut vec_kinds,
                    &mut safe_bounds,
                    &mut counter,
                    stats,
                );
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    let mut vec_kinds = BTreeMap::new();
                    for p in &mf.params {
                        if let TypeExpr::Named(n) = &p.ty {
                            vec_kinds.insert(p.name.clone(), n.clone());
                        }
                    }
                    let mut safe_bounds = BTreeMap::new();
                    lower_ergo_block(
                        &mut mf.body,
                        &table_names,
                        &mut vec_kinds,
                        &mut safe_bounds,
                        &mut counter,
                        stats,
                    );
                }
            }
            _ => {}
        }
    }
}

fn infer_veclit_ctor(elems: &[Expr], ty_hint: Option<&TypeExpr>) -> (&'static str, &'static str) {
    if let Some(TypeExpr::Named(n)) = ty_hint {
        if n == "Vec<f64>" {
            return ("new_f64", "Vec<f64>");
        }
        if n == "Vec<str>" {
            return ("new_str", "Vec<str>");
        }
        if n == "Vec<u8>" {
            return ("new_u8", "Vec<u8>");
        }
        if n == "Vec<f32>" {
            return ("new_f32", "Vec<f32>");
        }
    }
    if let Some(first) = elems.first() {
        match first {
            Expr::FloatLit(_, _) => return ("new_f64", "Vec<f64>"),
            Expr::StrLit(_, _) | Expr::FormatStr { .. } => return ("new_str", "Vec<str>"),
            _ => {}
        }
    }
    ("new", "Vec")
}

fn block_resizes_vec(blk: &Block, vname: &str) -> bool {
    for s in &blk.stmts {
        match s {
            Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver, method, ..
                },
                ..
            } if receiver == vname && matches!(method.as_str(), "push" | "pop") => return true,
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                if block_resizes_vec(then_blk, vname)
                    || else_blk
                        .as_ref()
                        .is_some_and(|e| block_resizes_vec(e, vname))
                {
                    return true;
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. }
                if block_resizes_vec(body, vname) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// `lower_ergo_expr` for an `e` that runs several times, or not at all, while the statement around
/// it runs once. So the literals in `e` are made in `e`, and not before the statement.
fn lower_ergo_in_place(
    e: &mut Expr,
    table_names: &BTreeSet<String>,
    vec_kinds: &mut BTreeMap<String, String>,
    safe_bounds: &BTreeMap<String, String>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let mut literals = Vec::new();
    lower_ergo_expr(
        e,
        table_names,
        vec_kinds,
        safe_bounds,
        &mut literals,
        counter,
        stats,
    );
    if !literals.is_empty() {
        let unit = Expr::UnitLit(e.span());
        *e = std::mem::replace(e, unit).in_block(literals);
    }
}

fn lower_ergo_expr(
    e: &mut Expr,
    table_names: &BTreeSet<String>,
    vec_kinds: &mut BTreeMap<String, String>,
    safe_bounds: &BTreeMap<String, String>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    match e {
        Expr::VecLit { elems, span } => {
            let s = *span;
            for el in elems.iter_mut() {
                lower_ergo_expr(
                    el,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
            let (ctor, vty) = infer_veclit_ctor(elems, None);
            *counter += 1;
            let tmp = format!("__veclit_{}", *counter);
            vec_kinds.insert(tmp.clone(), vty.to_string());
            hoist.push(Stmt::Let {
                mutable: true,
                name: tmp.clone(),
                ty: Some(TypeExpr::Named(vty.to_string())),
                value: Expr::MethodCall {
                    receiver: "Vec".into(),
                    method: ctor.into(),
                    args: Vec::new(),
                    span: s,
                },
                span: s,
            });
            for el in elems.iter() {
                hoist.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: tmp.clone(),
                        method: "push".into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: el.clone(),
                            span: s,
                        }],
                        span: s,
                    },
                    span: s,
                });
            }
            *e = Expr::Var(tmp, s);
        }
        Expr::TableIndex { table, key, span } if !table_names.contains(table) => {
            let tname = table.clone();
            let s = *span;
            lower_ergo_expr(
                key,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            let is_vec = vec_kinds.get(&tname).is_some_and(|k| {
                matches!(
                    k.as_str(),
                    "Vec" | "Vec<f64>" | "Vec<str>" | "Vec<u8>" | "Vec<f32>"
                )
            });
            let is_safe = is_vec
                && matches!(key.as_ref(), Expr::Var(kv, _) if safe_bounds.get(kv) == Some(&tname));
            let method = if is_safe {
                stats.bounds_checks_elided += 1;
                "get_unchecked"
            } else {
                "get"
            };
            *e = Expr::MethodCall {
                receiver: tname,
                method: method.into(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: (**key).clone(),
                    span: s,
                }],
                span: s,
            };
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            lower_ergo_expr(
                lhs,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            if matches!(op, BinOp::And | BinOp::Or) {
                lower_ergo_in_place(rhs, table_names, vec_kinds, safe_bounds, counter, stats);
                return;
            }
            lower_ergo_expr(
                rhs,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
        }
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. } => {
            lower_ergo_expr(
                inner,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                lower_ergo_expr(
                    &mut a.expr,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                lower_ergo_expr(
                    v,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_ergo_expr(
                        ex,
                        table_names,
                        vec_kinds,
                        safe_bounds,
                        hoist,
                        counter,
                        stats,
                    );
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_ergo_expr(
                cond,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            let mut sb1 = safe_bounds.clone();
            lower_ergo_block(then_blk, table_names, vec_kinds, &mut sb1, counter, stats);
            let mut sb2 = safe_bounds.clone();
            lower_ergo_block(else_blk, table_names, vec_kinds, &mut sb2, counter, stats);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_ergo_expr(
                scrutinee,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            for a in arms {
                for e in a.guard.iter_mut().chain([&mut a.body]) {
                    lower_ergo_in_place(e, table_names, vec_kinds, safe_bounds, counter, stats);
                }
            }
        }
        _ => {}
    }
}

fn lower_ergo_block(
    blk: &mut Block,
    table_names: &BTreeSet<String>,
    vec_kinds: &mut BTreeMap<String, String>,
    safe_bounds: &mut BTreeMap<String, String>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut stmt in orig {
        let mut hoist = Vec::new();
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                if let Expr::VecLit { elems, .. } = value {
                    let s = *span;
                    for el in elems.iter_mut() {
                        lower_ergo_expr(
                            el,
                            table_names,
                            vec_kinds,
                            safe_bounds,
                            &mut hoist,
                            counter,
                            stats,
                        );
                    }
                    let (ctor, vty) = infer_veclit_ctor(elems, ty.as_ref());
                    let vname = name.clone();
                    let pushes: Vec<Stmt> = elems
                        .iter()
                        .map(|el| Stmt::ExprStmt {
                            expr: Expr::MethodCall {
                                receiver: vname.clone(),
                                method: "push".into(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: el.clone(),
                                    span: s,
                                }],
                                span: s,
                            },
                            span: s,
                        })
                        .collect();
                    vec_kinds.insert(vname, vty.to_string());
                    if ty.is_none() {
                        *ty = Some(TypeExpr::Named(vty.to_string()));
                    }
                    *value = Expr::MethodCall {
                        receiver: "Vec".into(),
                        method: ctor.into(),
                        args: Vec::new(),
                        span: s,
                    };
                    out.extend(hoist);
                    out.push(stmt);
                    out.extend(pushes);
                    continue;
                }
                lower_ergo_expr(
                    value,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                if let Some(TypeExpr::Named(n)) = ty {
                    vec_kinds.insert(name.clone(), n.clone());
                } else if let Expr::MethodCall {
                    receiver, method, ..
                } = value
                {
                    if receiver == "Vec" {
                        let k = match method.as_str() {
                            "new_f64" | "with_capacity_f64" => "Vec<f64>",
                            "new_str" | "with_capacity_str" => "Vec<str>",
                            "new_u8" | "with_capacity_u8" => "Vec<u8>",
                            "new_f32" | "with_capacity_f32" => "Vec<f32>",
                            _ => "Vec",
                        };
                        vec_kinds.insert(name.clone(), k.into());
                    }
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                lower_ergo_expr(
                    value,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                if let LValue::Index { base, index, .. } = target {
                    let s = *span;
                    lower_ergo_expr(
                        index,
                        table_names,
                        vec_kinds,
                        safe_bounds,
                        &mut hoist,
                        counter,
                        stats,
                    );
                    let bname = base.clone();
                    let idx_expr = (**index).clone();
                    let is_vec = vec_kinds.get(&bname).is_some_and(|k| {
                        matches!(
                            k.as_str(),
                            "Vec" | "Vec<f64>" | "Vec<str>" | "Vec<u8>" | "Vec<f32>"
                        )
                    });
                    let is_safe = is_vec
                        && matches!(&idx_expr, Expr::Var(kv, _) if safe_bounds.get(kv) == Some(&bname));
                    let new_val = match op {
                        AssignOp::Assign => value.clone(),
                        AssignOp::AddAssign | AssignOp::SubAssign => Expr::Binary {
                            op: if *op == AssignOp::AddAssign {
                                BinOp::Add
                            } else {
                                BinOp::Sub
                            },
                            lhs: Box::new(Expr::MethodCall {
                                receiver: bname.clone(),
                                method: if is_safe { "get_unchecked" } else { "get" }.into(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: idx_expr.clone(),
                                    span: s,
                                }],
                                span: s,
                            }),
                            rhs: Box::new(value.clone()),
                            span: s,
                        },
                    };
                    let set_m = if is_safe {
                        stats.bounds_checks_elided += 1;
                        "set_unchecked"
                    } else {
                        "set"
                    };
                    out.extend(hoist);
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: bname,
                            method: set_m.into(),
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: idx_expr,
                                    span: s,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: new_val,
                                    span: s,
                                },
                            ],
                            span: s,
                        },
                        span: s,
                    });
                    continue;
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
            } => {
                let s = *span;
                lower_ergo_expr(
                    iter,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                *counter += 1;
                let idx_name = format!("__forin_i_{}", *counter);
                let len_name = format!("__forin_n_{}", *counter);
                let recv_name = if let Expr::Var(vn, _) = iter {
                    vn.clone()
                } else {
                    let vn = format!("__forin_v_{}", *counter);
                    hoist.push(Stmt::Let {
                        mutable: false,
                        name: vn.clone(),
                        ty: None,
                        value: iter.clone(),
                        span: s,
                    });
                    vn
                };
                let elem_ty = match vec_kinds.get(&recv_name).map(|x| x.as_str()) {
                    Some("Vec<f64>" | "Vec<f32>") => TypeExpr::F64,
                    Some("Vec<str>") => TypeExpr::Str,
                    _ => TypeExpr::U64,
                };
                let mut child_sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut child_sb, counter, stats);
                let use_unchecked = !block_resizes_vec(body, &recv_name);
                if use_unchecked {
                    stats.bounds_checks_elided += 1;
                }
                let mut loop_stmts = Vec::with_capacity(1 + body.stmts.len());
                loop_stmts.push(Stmt::Let {
                    mutable: false,
                    name: var.clone(),
                    ty: Some(elem_ty),
                    value: Expr::MethodCall {
                        receiver: recv_name.clone(),
                        method: if use_unchecked {
                            "get_unchecked"
                        } else {
                            "get"
                        }
                        .into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(idx_name.clone(), s),
                            span: s,
                        }],
                        span: s,
                    },
                    span: s,
                });
                loop_stmts.extend(std::mem::take(&mut body.stmts));
                out.extend(hoist);
                out.push(Stmt::Let {
                    mutable: false,
                    name: len_name.clone(),
                    ty: Some(TypeExpr::U64),
                    value: Expr::MethodCall {
                        receiver: recv_name,
                        method: "len".into(),
                        args: Vec::new(),
                        span: s,
                    },
                    span: s,
                });
                out.push(Stmt::ForRange {
                    var: idx_name,
                    start: Expr::IntLit(0, s),
                    end: Expr::Var(len_name, s),
                    body: Block {
                        stmts: loop_stmts,
                        tail: body.tail.take(),
                        span: body.span,
                    },
                    span: s,
                });
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                lower_ergo_expr(
                    start,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                lower_ergo_expr(
                    end,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut child_sb = safe_bounds.clone();
                if matches!(start, Expr::IntLit(0, _)) {
                    if let Expr::MethodCall {
                        receiver, method, ..
                    } = end
                    {
                        if method == "len" && !block_resizes_vec(body, receiver) {
                            child_sb.insert(var.clone(), receiver.clone());
                        }
                    }
                }
                lower_ergo_block(body, table_names, vec_kinds, &mut child_sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ParFor {
                start, end, body, ..
            } => {
                lower_ergo_expr(
                    start,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                lower_ergo_expr(
                    end,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut child_sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut child_sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_ergo_expr(
                    cond,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut sb1 = safe_bounds.clone();
                lower_ergo_block(then_blk, table_names, vec_kinds, &mut sb1, counter, stats);
                if let Some(eb) = else_blk {
                    let mut sb2 = safe_bounds.clone();
                    lower_ergo_block(eb, table_names, vec_kinds, &mut sb2, counter, stats);
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::While { cond, body, .. } => {
                lower_ergo_in_place(cond, table_names, vec_kinds, safe_bounds, counter, stats);
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut sb, counter, stats);
                out.push(stmt);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value: Some(v), .. } => {
                lower_ergo_expr(
                    v,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ExprStmt { expr, .. } => {
                lower_ergo_expr(
                    expr,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            _ => {
                out.extend(hoist);
                out.push(stmt);
            }
        }
    }
    if let Some(tail) = &mut blk.tail {
        let mut hoist = Vec::new();
        lower_ergo_expr(
            tail,
            table_names,
            vec_kinds,
            safe_bounds,
            &mut hoist,
            counter,
            stats,
        );
        out.extend(hoist);
    }
    blk.stmts = out;
}

// ============================================================================
// PART 0B: ZERO-COST STATIC `trait` / `impl` MONOMORPHIZATION (`0 ns`, NO VTABLES!)
