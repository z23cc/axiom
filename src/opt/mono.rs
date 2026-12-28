//! Compile-time Zero-Cost Specialization Pass:
//!   1. Static Monomorphization of Algebraic Effect Handlers (`handle expr with Eff { ... }`)
//!      — eliminates 100% of runtime handler dispatch overhead (`0 ns` vs Blood's runtime stack!).
//!   2. Static Monomorphization of Generic Functions (`fn name<T>(...)`)
//!      — stamps out concrete type-specialized functions with zero boxing or vtables.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default)]
pub struct MonoStats {
    pub effect_handlers_inlined: usize,
    pub generic_instances_created: usize,
    pub generic_types_monomorphized: usize,
    pub soa_vecs_lowered: usize,
    pub closures_inlined: usize,
    pub refinement_types_lowered: usize,
    pub comptime_exprs_folded: usize,
    pub trait_methods_monomorphized: usize,
    pub bounds_checks_elided: usize,
    pub auto_drops_inserted: usize,
    pub ownership_moves_tracked: usize,
    pub channel_structs_lowered: usize,
    pub spawns_outlined: usize,
}

pub fn specialize_module(m: &mut Module) -> MonoStats {
    crate::stdlib::link_referenced_stdlib(m);
    let mut stats = MonoStats::default();
    // 1. Monomorphize generic functions FIRST (handles `fn unwrap_or<T>(o: Option<T>)` & `fn f<T: Trait>(x: T)`)
    monomorphize_generics(m, &mut stats);
    // 2. Monomorphize generic ADTs (`Pair<A,B>`, `Option<T>`, `Result<T,E>`) & generic `impl<T>` blocks!
    stats.generic_types_monomorphized = crate::opt::generic_types::monomorphize_generic_types(m);
    // 3. Lower SoA `Vec<MyStruct>` (including nested structs, cross-fn params/returns, and concrete generic structs!)
    stats.soa_vecs_lowered = crate::opt::soa_vec::lower_soa_struct_vecs(m);
    lower_refinement_types(m, &mut stats);
    lower_ergonomics_and_bounds(m, &mut stats);
    monomorphize_traits_and_impls(m, &mut stats);
    specialize_effects(m, &mut stats);
    monomorphize_generics(m, &mut stats);
    defunctionalize_vec_closures(m, &mut stats);
    eval_comptime_exprs(m, &mut stats);
    stats.channel_structs_lowered = crate::opt::concurrent::lower_channel_structs(m);
    let (drops, moves) = crate::opt::drop_pass::insert_deterministic_drops(m);
    stats.auto_drops_inserted = drops;
    stats.ownership_moves_tracked = moves;
    stats.spawns_outlined = crate::opt::concurrent::outline_spawns(m);
    stats
}

#[derive(Debug, Clone)]
pub struct BoundCheckObligation {
    pub caller_fn: String,
    pub callee_fn: String,
    pub type_param: String,
    pub concrete_ty: TypeExpr,
    pub required_trait: String,
    pub span: Span,
}

/// Public helper for `check.rs` and `smt.rs`: monomorphizes generic functions (returning any
/// trait-bound obligations so `check.rs` can verify them AFTER generic `impl<T>` instantiation!).
pub fn monomorphize_generic_fns_with_bounds(m: &mut Module) -> Vec<BoundCheckObligation> {
    let mut stats = MonoStats::default();
    monomorphize_generics_inner(m, &mut stats)
}

// ============================================================================
// PART 0A: ERGONOMIC LOWERING (`[a,b,c]`, `for x in vec`, `v[i]`) + BOUNDS ELISION
// ============================================================================

fn lower_ergonomics_and_bounds(m: &mut Module, stats: &mut MonoStats) {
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
            let is_vec = vec_kinds
                .get(&tname)
                .is_some_and(|k| matches!(k.as_str(), "Vec" | "Vec<f64>" | "Vec<str>"));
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
        Expr::Binary { lhs, rhs, .. } => {
            lower_ergo_expr(
                lhs,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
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
                if let Some(g) = &mut a.guard {
                    lower_ergo_expr(
                        g,
                        table_names,
                        vec_kinds,
                        safe_bounds,
                        hoist,
                        counter,
                        stats,
                    );
                }
                lower_ergo_expr(
                    &mut a.body,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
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
                            "new_f64" => "Vec<f64>",
                            "new_str" => "Vec<str>",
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
                    let is_vec = vec_kinds
                        .get(&bname)
                        .is_some_and(|k| matches!(k.as_str(), "Vec" | "Vec<f64>" | "Vec<str>"));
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
                    Some("Vec<f64>") => TypeExpr::F64,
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
                lower_ergo_expr(
                    cond,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut sb, counter, stats);
                out.extend(hoist);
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
// ============================================================================

fn monomorphize_traits_and_impls(m: &mut Module, stats: &mut MonoStats) {
    let mut impl_methods: BTreeMap<(String, String), (String, bool)> = BTreeMap::new(); // (target_ty, method) -> (mangled fn, has_self)
    let mut generated_fns: Vec<FnDef> = Vec::new();
    for item in &m.items {
        if let Item::Impl(im) = item {
            for mf in &im.methods {
                let mangled = format!("{}__{}", im.target_ty, mf.name);
                let has_self = mf.params.first().is_some_and(|p| p.name == "self");
                impl_methods.insert(
                    (im.target_ty.clone(), mf.name.clone()),
                    (mangled.clone(), has_self),
                );
                let mut cloned = mf.clone();
                cloned.name = mangled;
                generated_fns.push(cloned);
                stats.trait_methods_monomorphized += 1;
            }
        }
    }
    if generated_fns.is_empty() {
        return;
    }
    let struct_fields: BTreeMap<String, BTreeMap<String, TypeExpr>> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Struct(sd) => Some((
                sd.name.clone(),
                sd.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect(),
            )),
            _ => None,
        })
        .collect();
    let mut fn_ret_types: BTreeMap<String, TypeExpr> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f.ret_ty.clone())),
            _ => None,
        })
        .collect();
    for gf in &generated_fns {
        fn_ret_types.insert(gf.name.clone(), gf.ret_ty.clone());
    }
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut var_tys = BTreeMap::new();
                for p in &f.params {
                    match &p.ty {
                        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => {
                            var_tys.insert(p.name.clone(), n.clone());
                        }
                        _ => {}
                    }
                }
                rewrite_trait_calls_block(
                    &mut f.body,
                    &mut var_tys,
                    &impl_methods,
                    &fn_ret_types,
                    &struct_fields,
                );
            }
            Item::Test(t) => {
                let mut var_tys = BTreeMap::new();
                rewrite_trait_calls_block(
                    &mut t.body,
                    &mut var_tys,
                    &impl_methods,
                    &fn_ret_types,
                    &struct_fields,
                );
            }
            _ => {}
        }
    }
    for mut gf in generated_fns {
        let mut var_tys = BTreeMap::new();
        for p in &gf.params {
            match &p.ty {
                TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => {
                    var_tys.insert(p.name.clone(), n.clone());
                }
                _ => {}
            }
        }
        rewrite_trait_calls_block(
            &mut gf.body,
            &mut var_tys,
            &impl_methods,
            &fn_ret_types,
            &struct_fields,
        );
        m.items.push(Item::Fn(gf));
    }
}

fn unwrap_named_ty(ty: &TypeExpr) -> Option<String> {
    match ty {
        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
        TypeExpr::Tainted(inner) | TypeExpr::Secret(_, inner) => unwrap_named_ty(inner),
        _ => None,
    }
}

fn infer_named_ty(
    e: &Expr,
    var_tys: &BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), (String, bool)>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
    struct_fields: &BTreeMap<String, BTreeMap<String, TypeExpr>>,
) -> Option<String> {
    match e {
        Expr::Var(n, _) => var_tys.get(n).cloned(),
        Expr::StructLit { name, .. } => Some(name.clone()),
        Expr::VariantLit { typestate, .. } => Some(typestate.clone()),
        Expr::FieldAccess { expr, field, .. } => {
            let base = infer_named_ty(expr, var_tys, impl_methods, fn_ret_types, struct_fields)?;
            struct_fields
                .get(&base)
                .and_then(|fs| fs.get(field))
                .and_then(unwrap_named_ty)
        }
        Expr::Call { callee, .. } => fn_ret_types.get(callee).and_then(unwrap_named_ty),
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if method == "new"
                && (receiver.starts_with("Channel<")
                    || receiver.starts_with("Map<")
                    || receiver.starts_with("Vec<")
                    || matches!(
                        receiver.as_str(),
                        "Vec" | "Map" | "StrMap" | "Channel" | "Tensor"
                    ))
            {
                return Some(receiver.clone());
            }
            if let Some(rty) = var_tys.get(receiver) {
                if method == "recv" {
                    if let Some(et) = crate::verify::check::parse_channel_elem_ty(rty) {
                        return unwrap_named_ty(&et);
                    }
                }
                if method == "get" {
                    if let Some((_, vt)) = crate::verify::check::parse_map_kv_tys(rty) {
                        return unwrap_named_ty(&vt);
                    }
                    if let Some(inner) = rty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>'))
                    {
                        return Some(inner.trim().to_string());
                    }
                }
                if let Some((mangled, _)) = impl_methods.get(&(rty.clone(), method.clone())) {
                    if let Some(rt) = fn_ret_types.get(mangled).and_then(unwrap_named_ty) {
                        return Some(rt);
                    }
                }
            }
            if let Some((mangled, false)) = impl_methods.get(&(receiver.clone(), method.clone())) {
                if let Some(rt) = fn_ret_types.get(mangled).and_then(unwrap_named_ty) {
                    return Some(rt);
                }
            }
            None
        }
        Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            infer_named_ty(expr, var_tys, impl_methods, fn_ret_types, struct_fields)
        }
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            for blk in [then_blk, else_blk] {
                let mut local_tys = var_tys.clone();
                for st in &blk.stmts {
                    if let Stmt::Let {
                        name, ty, value, ..
                    } = st
                    {
                        if let Some(n) = ty.as_ref().and_then(unwrap_named_ty).or_else(|| {
                            infer_named_ty(
                                value,
                                &local_tys,
                                impl_methods,
                                fn_ret_types,
                                struct_fields,
                            )
                        }) {
                            local_tys.insert(name.clone(), n);
                        } else {
                            local_tys.remove(name);
                        }
                    }
                }
                if let Some(tail) = blk.tail.as_deref() {
                    if let Some(n) =
                        infer_named_ty(tail, &local_tys, impl_methods, fn_ret_types, struct_fields)
                    {
                        return Some(n);
                    }
                }
            }
            None
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                if let Some(n) = infer_named_ty(
                    &arm.body,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                ) {
                    return Some(n);
                }
            }
            None
        }
        _ => None,
    }
}

fn rewrite_trait_calls_block(
    blk: &mut Block,
    var_tys: &mut BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), (String, bool)>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
    struct_fields: &BTreeMap<String, BTreeMap<String, TypeExpr>>,
) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                rewrite_trait_calls_expr(value, var_tys, impl_methods, fn_ret_types, struct_fields);
                if let Some(n) = ty.as_ref().and_then(unwrap_named_ty).or_else(|| {
                    infer_named_ty(value, var_tys, impl_methods, fn_ret_types, struct_fields)
                }) {
                    var_tys.insert(name.clone(), n);
                } else {
                    var_tys.remove(name);
                }
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    rewrite_trait_calls_expr(
                        key,
                        var_tys,
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
                rewrite_trait_calls_expr(value, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                rewrite_trait_calls_expr(value, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                rewrite_trait_calls_expr(v, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                rewrite_trait_calls_expr(cond, var_tys, impl_methods, fn_ret_types, struct_fields);
                rewrite_trait_calls_block(
                    then_blk,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
                if let Some(eb) = else_blk {
                    rewrite_trait_calls_block(
                        eb,
                        &mut var_tys.clone(),
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
            }
            Stmt::While { cond, body, .. } => {
                rewrite_trait_calls_expr(cond, var_tys, impl_methods, fn_ret_types, struct_fields);
                rewrite_trait_calls_block(
                    body,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                rewrite_trait_calls_expr(iter, var_tys, impl_methods, fn_ret_types, struct_fields);
                let mut inner = var_tys.clone();
                if let Some(ity) =
                    infer_named_ty(iter, var_tys, impl_methods, fn_ret_types, struct_fields)
                {
                    if let Some(elem) = ity.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                        inner.insert(var.clone(), elem.trim().to_string());
                    } else {
                        inner.remove(var);
                    }
                } else {
                    inner.remove(var);
                }
                rewrite_trait_calls_block(
                    body,
                    &mut inner,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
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
                rewrite_trait_calls_expr(start, var_tys, impl_methods, fn_ret_types, struct_fields);
                rewrite_trait_calls_expr(end, var_tys, impl_methods, fn_ret_types, struct_fields);
                let mut inner = var_tys.clone();
                inner.remove(var);
                rewrite_trait_calls_block(
                    body,
                    &mut inner,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                rewrite_trait_calls_block(
                    body,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        rewrite_trait_calls_expr(t, var_tys, impl_methods, fn_ret_types, struct_fields);
    }
}

fn rewrite_trait_calls_expr(
    expr: &mut Expr,
    var_tys: &BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), (String, bool)>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
    struct_fields: &BTreeMap<String, BTreeMap<String, TypeExpr>>,
) {
    match expr {
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => {
            for a in args.iter_mut() {
                rewrite_trait_calls_expr(
                    &mut a.expr,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            if let Some(tname) = var_tys.get(receiver) {
                if let Some((mangled, has_self)) =
                    impl_methods.get(&(tname.clone(), method.clone()))
                {
                    let s = *span;
                    let mut new_args = Vec::with_capacity(args.len() + usize::from(*has_self));
                    if *has_self {
                        new_args.push(CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(receiver.clone(), s),
                            span: s,
                        });
                    }
                    new_args.extend(args.clone());
                    *expr = Expr::Call {
                        callee: mangled.clone(),
                        args: new_args,
                        span: s,
                    };
                    return;
                }
            }
            if let Some((mangled, false)) = impl_methods.get(&(receiver.clone(), method.clone())) {
                let s = *span;
                *expr = Expr::Call {
                    callee: mangled.clone(),
                    args: args.clone(),
                    span: s,
                };
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_trait_calls_expr(lhs, var_tys, impl_methods, fn_ret_types, struct_fields);
            rewrite_trait_calls_expr(rhs, var_tys, impl_methods, fn_ret_types, struct_fields);
        }
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::TableIndex { key: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => {
            rewrite_trait_calls_expr(inner, var_tys, impl_methods, fn_ret_types, struct_fields);
        }
        Expr::Call { args, .. } => {
            for a in args {
                rewrite_trait_calls_expr(
                    &mut a.expr,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                rewrite_trait_calls_expr(v, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                rewrite_trait_calls_expr(el, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    rewrite_trait_calls_expr(
                        ex,
                        var_tys,
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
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
            rewrite_trait_calls_expr(cond, var_tys, impl_methods, fn_ret_types, struct_fields);
            rewrite_trait_calls_block(
                then_blk,
                &mut var_tys.clone(),
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
            rewrite_trait_calls_block(
                else_blk,
                &mut var_tys.clone(),
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            rewrite_trait_calls_expr(
                scrutinee,
                var_tys,
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
            let sty = infer_named_ty(
                scrutinee,
                var_tys,
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
            for arm in arms {
                let mut arm_tys = var_tys.clone();
                match &arm.pattern {
                    Pattern::Bind(b) => {
                        if let Some(ref s) = sty {
                            arm_tys.insert(b.clone(), s.clone());
                        } else {
                            arm_tys.remove(b);
                        }
                    }
                    Pattern::Variant {
                        typestate,
                        bind: Some(b),
                        ..
                    } => {
                        arm_tys.insert(b.clone(), typestate.clone());
                    }
                    _ => {}
                }
                if let Some(g) = &mut arm.guard {
                    rewrite_trait_calls_expr(
                        g,
                        &arm_tys,
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
                rewrite_trait_calls_expr(
                    &mut arm.body,
                    &arm_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
        }
        Expr::Handle { body, arms, .. } => {
            rewrite_trait_calls_expr(body, var_tys, impl_methods, fn_ret_types, struct_fields);
            for arm in arms {
                let mut arm_tys = var_tys.clone();
                for p in &arm.params {
                    arm_tys.remove(p);
                }
                rewrite_trait_calls_expr(
                    &mut arm.body,
                    &arm_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut c_tys = var_tys.clone();
            for p in params {
                c_tys.remove(p);
            }
            rewrite_trait_calls_expr(body, &c_tys, impl_methods, fn_ret_types, struct_fields);
        }
        Expr::TierRpc { body, .. } => {
            rewrite_trait_calls_block(
                body,
                &mut var_tys.clone(),
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
        }
        _ => {}
    }
}

// ============================================================================
// PART 4: COMPILE-TIME PURE EVALUATION (`comptime(expr)` -> `0 ns` CONSTANT!)
// ============================================================================

#[derive(Clone)]
enum ComptimeCachedLit {
    Int(i128),
    Float(u64),
    Bool(bool),
    Str(String),
}

fn comptime_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<[u8; 32], ComptimeCachedLit>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<[u8; 32], ComptimeCachedLit>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn expr_has_comptime(e: &Expr) -> bool {
    match e {
        Expr::Comptime { .. } => true,
        Expr::Binary { lhs, rhs, .. } => expr_has_comptime(lhs) || expr_has_comptime(rhs),
        Expr::Unary { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => expr_has_comptime(inner),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().any(|a| expr_has_comptime(&a.expr))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_has_comptime(cond) || block_has_comptime(then_blk) || block_has_comptime(else_blk)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_has_comptime(scrutinee)
                || arms.iter().any(|a| {
                    expr_has_comptime(&a.body) || a.guard.as_ref().is_some_and(expr_has_comptime)
                })
        }
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => expr_has_comptime(ex),
            FormatPart::Lit(_) => false,
        }),
        Expr::VecLit { elems, .. } => elems.iter().any(expr_has_comptime),
        _ => false,
    }
}

fn block_has_comptime(blk: &Block) -> bool {
    for s in &blk.stmts {
        let found = match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => expr_has_comptime(value),
            Stmt::Return { value: Some(v), .. } => expr_has_comptime(v),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr_has_comptime(cond)
                    || block_has_comptime(then_blk)
                    || else_blk.as_ref().is_some_and(block_has_comptime)
            }
            Stmt::While { cond, body, .. } => expr_has_comptime(cond) || block_has_comptime(body),
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => expr_has_comptime(start) || expr_has_comptime(end) || block_has_comptime(body),
            Stmt::ForIn { iter, body, .. } => expr_has_comptime(iter) || block_has_comptime(body),
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                block_has_comptime(body)
            }
            _ => false,
        };
        if found {
            return true;
        }
    }
    blk.tail.as_deref().is_some_and(expr_has_comptime)
}

fn module_has_comptime(m: &Module) -> bool {
    m.items.iter().any(|it| match it {
        Item::Fn(f) => block_has_comptime(&f.body),
        Item::Test(t) => block_has_comptime(&t.body),
        _ => false,
    })
}

fn eval_comptime_exprs(m: &mut Module, stats: &mut MonoStats) {
    if !module_has_comptime(m) {
        return;
    }
    let mut snapshot = m.clone();
    // Auto-memoize pure single-param functions inside comptime snapshot so `comptime(fib(30))`
    // evaluates in microseconds instead of exponential steps!
    for item in &mut snapshot.items {
        if let Item::Fn(f) = item {
            if f.uses.is_empty()
                && f.fails.is_empty()
                && f.type_params.is_empty()
                && f.params.len() == 1
                && matches!(f.params[0].ty, TypeExpr::U64 | TypeExpr::I64)
            {
                f.memo = true;
            }
        }
    }
    let mod_sig = crate::fmt::format_module(&snapshot);
    for item in &mut m.items {
        match item {
            Item::Fn(f) => fold_comptime_block(&mut f.body, &snapshot, &mod_sig, stats),
            Item::Test(t) => fold_comptime_block(&mut t.body, &snapshot, &mod_sig, stats),
            _ => {}
        }
    }
}

fn fold_comptime_block(blk: &mut Block, snapshot: &Module, mod_sig: &str, stats: &mut MonoStats) {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                fold_comptime_expr(value, snapshot, mod_sig, stats)
            }
            Stmt::Return { value: Some(v), .. } => fold_comptime_expr(v, snapshot, mod_sig, stats),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                fold_comptime_expr(cond, snapshot, mod_sig, stats);
                fold_comptime_block(then_blk, snapshot, mod_sig, stats);
                if let Some(eb) = else_blk {
                    fold_comptime_block(eb, snapshot, mod_sig, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                fold_comptime_expr(cond, snapshot, mod_sig, stats);
                fold_comptime_block(body, snapshot, mod_sig, stats);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                fold_comptime_expr(start, snapshot, mod_sig, stats);
                fold_comptime_expr(end, snapshot, mod_sig, stats);
                fold_comptime_block(body, snapshot, mod_sig, stats);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                fold_comptime_block(body, snapshot, mod_sig, stats);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        fold_comptime_expr(t, snapshot, mod_sig, stats);
    }
}

fn fold_comptime_expr(expr: &mut Expr, snapshot: &Module, mod_sig: &str, stats: &mut MonoStats) {
    if let Expr::Comptime { expr: inner, span } = expr {
        let s = *span;
        let expr_str = crate::fmt::format_expr(inner);
        let key_in = format!("{}\n---EXPR---\n{}", mod_sig, expr_str);
        let cache_key = crate::sha256::sha256_bytes(key_in.as_bytes());
        if let Ok(guard) = comptime_cache().lock() {
            if let Some(hit) = guard.get(&cache_key) {
                *expr = match hit {
                    ComptimeCachedLit::Int(i) => Expr::IntLit(*i, s),
                    ComptimeCachedLit::Float(bits) => Expr::FloatLit(*bits, s),
                    ComptimeCachedLit::Bool(b) => Expr::BoolLit(*b, s),
                    ComptimeCachedLit::Str(st) => Expr::StrLit(st.clone(), s),
                };
                stats.comptime_exprs_folded += 1;
                return;
            }
        }
        // Build a synthetic 0-arg thunk in a cloned module and evaluate via deterministic Interpreter!
        let mut eval_mod = snapshot.clone();
        eval_mod.items.push(Item::Fn(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            is_priv: false,
            origin_module: None,
            name: "__ax_comptime_eval".into(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params: Vec::new(),
            ret_ty: TypeExpr::U64,
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts: Vec::new(),
                tail: Some(inner.clone()),
                span: s,
            },
            span: s,
        }));
        let mut interp = crate::runtime::Interpreter::new(&eval_mod, 0xC0DE_0001);
        if let Ok(val) = interp.call_fn("__ax_comptime_eval", &mut []) {
            let cached = match val {
                crate::runtime::Value::U64(u) => Some(ComptimeCachedLit::Int(u as i128)),
                crate::runtime::Value::I64(i) => Some(ComptimeCachedLit::Int(i as i128)),
                crate::runtime::Value::F64(f) => Some(ComptimeCachedLit::Float(f.to_bits())),
                crate::runtime::Value::Bool(b) => Some(ComptimeCachedLit::Bool(b)),
                crate::runtime::Value::Str(st) => Some(ComptimeCachedLit::Str(st)),
                _ => None,
            };
            if let Some(c) = cached {
                if let Ok(mut guard) = comptime_cache().lock() {
                    if guard.len() < 2048 {
                        guard.insert(cache_key, c.clone());
                    }
                }
                *expr = match c {
                    ComptimeCachedLit::Int(i) => Expr::IntLit(i, s),
                    ComptimeCachedLit::Float(bits) => Expr::FloatLit(bits, s),
                    ComptimeCachedLit::Bool(b) => Expr::BoolLit(b, s),
                    ComptimeCachedLit::Str(st) => Expr::StrLit(st, s),
                };
                stats.comptime_exprs_folded += 1;
                return;
            }
        }
        return;
    }
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            fold_comptime_expr(lhs, snapshot, mod_sig, stats);
            fold_comptime_expr(rhs, snapshot, mod_sig, stats);
        }
        Expr::Unary { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => fold_comptime_expr(inner, snapshot, mod_sig, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                fold_comptime_expr(&mut a.expr, snapshot, mod_sig, stats);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            fold_comptime_expr(cond, snapshot, mod_sig, stats);
            fold_comptime_block(then_blk, snapshot, mod_sig, stats);
            fold_comptime_block(else_blk, snapshot, mod_sig, stats);
        }
        _ => {}
    }
}

// ============================================================================
// PART 0: ZERO-COST Z3 REFINEMENT TYPE LOWERING (AFTER Z3 PROOF!)
// ============================================================================

fn lower_refinement_types(m: &mut Module, stats: &mut MonoStats) {
    let mut alias_map = BTreeMap::new();
    for item in &m.items {
        if let Item::TypeAlias(td) = item {
            alias_map.insert(td.name.clone(), td.base_ty.clone());
        }
    }
    if alias_map.is_empty() {
        return;
    }
    stats.refinement_types_lowered = alias_map.len();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                for p in &mut f.params {
                    p.ty = subst_ty(&p.ty, &alias_map);
                }
                f.ret_ty = subst_ty(&f.ret_ty, &alias_map);
                subst_block_types(&mut f.body, &alias_map);
            }
            Item::Struct(sd) => {
                for fl in &mut sd.fields {
                    fl.ty = subst_ty(&fl.ty, &alias_map);
                }
            }
            Item::Table(tb) => {
                for fl in &mut tb.fields {
                    fl.ty = subst_ty(&fl.ty, &alias_map);
                }
            }
            Item::Typestate(ts) => {
                for v in &mut ts.variants {
                    for fl in &mut v.fields {
                        fl.ty = subst_ty(&fl.ty, &alias_map);
                    }
                }
            }
            Item::ExternFn(ef) => {
                for p in &mut ef.params {
                    p.ty = subst_ty(&p.ty, &alias_map);
                }
                ef.ret_ty = subst_ty(&ef.ret_ty, &alias_map);
            }
            Item::Test(t) => subst_block_types(&mut t.body, &alias_map),
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    for p in &mut mf.params {
                        p.ty = subst_ty(&p.ty, &alias_map);
                    }
                    mf.ret_ty = subst_ty(&mf.ret_ty, &alias_map);
                    subst_block_types(&mut mf.body, &alias_map);
                }
            }
            _ => {}
        }
    }
}

// ============================================================================
// PART 1: ZERO-COST STATIC ALGEBRAIC EFFECT SPECIALIZATION
// ============================================================================

struct EffectSpecializer {
    effects: BTreeMap<String, EffectDef>,
    orig_fns: BTreeMap<String, FnDef>,
    generated_fns: Vec<FnDef>,
    counter: usize,
    inlined_ops: usize,
}

fn specialize_effects(m: &mut Module, stats: &mut MonoStats) {
    let mut effects = BTreeMap::new();
    let mut orig_fns = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Effect(e) => {
                effects.insert(e.name.clone(), e.clone());
            }
            Item::Fn(f) => {
                orig_fns.insert(f.name.clone(), f.clone());
            }
            _ => {}
        }
    }
    if effects.is_empty() {
        return;
    }

    let mut sp = EffectSpecializer {
        effects,
        orig_fns,
        generated_fns: Vec::new(),
        counter: 0,
        inlined_ops: 0,
    };

    let empty_handlers: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => sp.rewrite_block(&mut f.body, &empty_handlers),
            Item::Test(t) => sp.rewrite_block(&mut t.body, &empty_handlers),
            _ => {}
        }
    }

    let effect_names: BTreeSet<String> = sp.effects.keys().cloned().collect();
    // Drop unspecialized effectful templates (all call sites are now zero-cost direct clones!)
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if f.uses.iter().any(|u| effect_names.contains(u))));
    for gf in sp.generated_fns {
        m.items.push(Item::Fn(gf));
    }
    stats.effect_handlers_inlined = sp.inlined_ops;
}

impl EffectSpecializer {
    fn next_id(&mut self) -> usize {
        self.counter += 1;
        self.counter
    }

    fn rewrite_block(
        &mut self,
        blk: &mut Block,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        for stmt in &mut blk.stmts {
            self.rewrite_stmt(stmt, active);
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, active);
        }
    }

    fn rewrite_stmt(
        &mut self,
        stmt: &mut Stmt,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        match stmt {
            Stmt::Let { value, .. } => self.rewrite_expr(value, active),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } = target {
                    self.rewrite_expr(key, active);
                }
                self.rewrite_expr(value, active);
            }
            Stmt::Return { value: Some(v), .. } => self.rewrite_expr(v, active),
            Stmt::Fail {
                message: Some(m), ..
            } => self.rewrite_expr(m, active),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(then_blk, active);
                if let Some(eb) = else_blk {
                    self.rewrite_block(eb, active);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(body, active);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                self.rewrite_expr(start, active);
                self.rewrite_expr(end, active);
                self.rewrite_block(body, active);
            }
            Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr, active),
            _ => {}
        }
    }

    fn rewrite_expr(
        &mut self,
        expr: &mut Expr,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        // Handle `handle <body> with <Eff> { op(p) => arm_body, ... }`!
        if let Expr::Handle {
            body,
            effect,
            arms,
            span,
        } = expr
        {
            let eff_name = effect.clone();
            let span_copy = *span;
            let mut op_fn_map: BTreeMap<String, String> = BTreeMap::new();

            // Lower each handler arm into a zero-overhead specialized helper function!
            if let Some(eff_def) = self.effects.get(&eff_name).cloned() {
                for arm in arms.iter() {
                    if let Some(op_def) = eff_def.ops.iter().find(|o| o.name == arm.op_name) {
                        let hid = self.next_id();
                        let helper_name = format!("__eff_{}_{}_{}", eff_name, arm.op_name, hid);
                        let mut arm_body = arm.body.clone();
                        self.rewrite_expr(&mut arm_body, active);
                        let params: Vec<Param> = arm
                            .params
                            .iter()
                            .zip(op_def.params.iter())
                            .map(|(pname, op_p)| Param {
                                mode: ParamMode::Read,
                                name: pname.clone(),
                                ty: op_p.ty.clone(),
                                span: arm.span,
                            })
                            .collect();
                        let helper = FnDef {
                            tier: Tier::Shared,
                            reactive: false,
                            memo: false,
                            is_priv: false,
                            origin_module: None,
                            name: helper_name.clone(),
                            type_params: Vec::new(),
                            type_bounds: Vec::new(),
                            params,
                            ret_ty: op_def.ret_ty.clone(),
                            uses: Vec::new(),
                            fails: Vec::new(),
                            requires: Vec::new(),
                            ensures_bind: None,
                            ensures: Vec::new(),
                            decreases: None,
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(arm_body)),
                                span: arm.span,
                            },
                            span: span_copy,
                        };
                        self.generated_fns.push(helper);
                        op_fn_map.insert(arm.op_name.clone(), helper_name);
                    }
                }
            }

            let mut next_active = active.clone();
            next_active.insert(eff_name, op_fn_map);
            let mut specialized_body = (**body).clone();
            self.rewrite_expr(&mut specialized_body, &next_active);
            *expr = specialized_body;
            return;
        }

        // Direct effect op call `Eff.op(args...)` -> static direct call to `__eff_Eff_op_N(args...)`!
        if let Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } = expr
        {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, active);
            }
            if let Some(op_map) = active.get(receiver) {
                if let Some(helper_name) = op_map.get(method) {
                    self.inlined_ops += 1;
                    *expr = Expr::Call {
                        callee: helper_name.clone(),
                        args: args.clone(),
                        span: *span,
                    };
                }
            }
            return;
        }

        // Transitive function call `foo(args...)` where `foo` uses an active handled effect!
        if let Expr::Call { callee, args, .. } = expr {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, active);
            }
            if !active.is_empty() {
                if let Some(orig) = self.orig_fns.get(callee).cloned() {
                    let uses_handled = orig.uses.iter().any(|u| active.contains_key(u));
                    if uses_handled {
                        let hid = self.next_id();
                        let spec_name = format!("{}__eff{}", orig.name, hid);
                        let mut cloned = orig;
                        cloned.name = spec_name.clone();
                        cloned.uses.retain(|u| !active.contains_key(u));
                        self.rewrite_block(&mut cloned.body, active);
                        self.generated_fns.push(cloned);
                        *callee = spec_name;
                    }
                }
            }
            return;
        }

        // Recurse into all other expressions
        match expr {
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Old(inner, _) => self.rewrite_expr(inner, active),
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, active);
                self.rewrite_expr(rhs, active);
            }
            Expr::TableIndex { key, .. } => self.rewrite_expr(key, active),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    self.rewrite_expr(v, active);
                }
            }
            Expr::TierRpc { body, .. } => self.rewrite_block(body, active),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.rewrite_expr(scrutinee, active);
                for arm in arms {
                    self.rewrite_expr(&mut arm.body, active);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(then_blk, active);
                self.rewrite_block(else_blk, active);
            }
            _ => {}
        }
    }
}

// ============================================================================
// PART 2: ZERO-COST GENERIC FUNCTION MONOMORPHIZATION (`fn foo<T>(...)`)
// ============================================================================

struct GenericMonomorphizer {
    templates: BTreeMap<String, FnDef>,
    fn_ret_types: BTreeMap<String, TypeExpr>,
    instantiated: BTreeSet<String>,
    generated: Vec<FnDef>,
    bound_obligations: Vec<BoundCheckObligation>,
    cur_caller: String,
}

fn monomorphize_generics(m: &mut Module, stats: &mut MonoStats) {
    let _ = monomorphize_generics_inner(m, stats);
}

fn monomorphize_generics_inner(m: &mut Module, stats: &mut MonoStats) -> Vec<BoundCheckObligation> {
    let mut templates = BTreeMap::new();
    let mut fn_ret_types = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            fn_ret_types.insert(f.name.clone(), f.ret_ty.clone());
            if !f.type_params.is_empty() {
                templates.insert(f.name.clone(), f.clone());
            }
        }
    }
    if templates.is_empty() {
        return Vec::new();
    }

    let mut mono = GenericMonomorphizer {
        templates,
        fn_ret_types,
        instantiated: BTreeSet::new(),
        generated: Vec::new(),
        bound_obligations: Vec::new(),
        cur_caller: String::new(),
    };

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                mono.cur_caller = f.name.clone();
                let mut env: BTreeMap<String, TypeExpr> = f
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), p.ty.clone()))
                    .collect();
                mono.rewrite_block(&mut f.body, &mut env);
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    mono.cur_caller = format!("{}::{}", im.target_ty, mf.name);
                    let mut env: BTreeMap<String, TypeExpr> = mf
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect();
                    mono.rewrite_block(&mut mf.body, &mut env);
                }
            }
            Item::Test(t) => {
                mono.cur_caller = format!("test::{}", t.name);
                let mut env = BTreeMap::new();
                mono.rewrite_block(&mut t.body, &mut env);
            }
            _ => {}
        }
    }

    // Remove generic templates & append concrete specialized instances
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if !f.type_params.is_empty()));
    stats.generic_instances_created += mono.generated.len();
    for gf in mono.generated {
        m.items.push(Item::Fn(gf));
    }
    mono.bound_obligations
}

impl GenericMonomorphizer {
    fn infer_expr_ty(&self, e: &Expr, env: &BTreeMap<String, TypeExpr>) -> TypeExpr {
        match e {
            Expr::IntLit(v, _) => {
                if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                }
            }
            Expr::FloatLit(_, _) => TypeExpr::F64,
            Expr::BoolLit(_, _) => TypeExpr::Bool,
            Expr::StrLit(_, _) => TypeExpr::Str,
            Expr::Var(n, _) => env.get(n).cloned().unwrap_or(TypeExpr::U64),
            Expr::Unary {
                op: UnaryOp::Not, ..
            } => TypeExpr::Bool,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
                ..
            } => {
                let inner = self.infer_expr_ty(expr, env);
                if inner == TypeExpr::F64 {
                    TypeExpr::F64
                } else {
                    TypeExpr::I64
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => TypeExpr::Bool,
                _ => {
                    let lt = self.infer_expr_ty(lhs, env);
                    let rt = self.infer_expr_ty(rhs, env);
                    if lt == TypeExpr::F64 || rt == TypeExpr::F64 {
                        TypeExpr::F64
                    } else if lt == TypeExpr::I64 || rt == TypeExpr::I64 {
                        TypeExpr::I64
                    } else {
                        TypeExpr::U64
                    }
                }
            },
            Expr::StructLit { name, .. } => TypeExpr::Named(name.clone()),
            Expr::VariantLit {
                typestate, variant, ..
            } => {
                if typestate.contains('<') {
                    TypeExpr::Named(typestate.clone())
                } else {
                    TypeExpr::Typestate(typestate.clone(), variant.clone())
                }
            }
            Expr::Call { callee, .. } => self
                .fn_ret_types
                .get(callee)
                .cloned()
                .unwrap_or(TypeExpr::U64),
            _ => TypeExpr::U64,
        }
    }

    fn rewrite_block(&mut self, blk: &mut Block, env: &mut BTreeMap<String, TypeExpr>) {
        for stmt in &mut blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    self.rewrite_expr(value, env);
                    let inferred = ty.clone().unwrap_or_else(|| self.infer_expr_ty(value, env));
                    env.insert(name.clone(), inferred);
                }
                Stmt::Assign { target, value, .. } => {
                    if let LValue::TableField { key, .. } = target {
                        self.rewrite_expr(key, env);
                    }
                    self.rewrite_expr(value, env);
                }
                Stmt::Return { value: Some(v), .. } => self.rewrite_expr(v, env),
                Stmt::Fail {
                    message: Some(m), ..
                } => self.rewrite_expr(m, env),
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.rewrite_expr(cond, env);
                    self.rewrite_block(then_blk, &mut env.clone());
                    if let Some(eb) = else_blk {
                        self.rewrite_block(eb, &mut env.clone());
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.rewrite_expr(cond, env);
                    self.rewrite_block(body, &mut env.clone());
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    self.rewrite_expr(start, env);
                    self.rewrite_expr(end, env);
                    let mut benv = env.clone();
                    benv.insert(var.clone(), TypeExpr::U64);
                    self.rewrite_block(body, &mut benv);
                }
                Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr, env),
                _ => {}
            }
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, env);
        }
    }

    fn rewrite_expr(&mut self, expr: &mut Expr, env: &BTreeMap<String, TypeExpr>) {
        if let Expr::Call { callee, args, span } = expr {
            let call_span = *span;
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, env);
            }
            if let Some(tmpl) = self.templates.get(callee).cloned() {
                let mut subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
                for (arg, param) in args.iter().zip(tmpl.params.iter()) {
                    let arg_ty = self.infer_expr_ty(&arg.expr, env);
                    crate::opt::generic_types::unify_type_params(
                        &param.ty,
                        &arg_ty,
                        &tmpl.type_params,
                        &mut subst,
                    );
                }
                for (tp, req_trait) in &tmpl.type_bounds {
                    if let Some(cty) = subst.get(tp) {
                        self.bound_obligations.push(BoundCheckObligation {
                            caller_fn: self.cur_caller.clone(),
                            callee_fn: tmpl.name.clone(),
                            type_param: tp.clone(),
                            concrete_ty: cty.clone(),
                            required_trait: req_trait.clone(),
                            span: call_span,
                        });
                    }
                }
                let suffix: Vec<String> = tmpl
                    .type_params
                    .iter()
                    .map(|tp| subst.get(tp).map(mangle_ty).unwrap_or_else(|| "u64".into()))
                    .collect();
                let mangled = format!("{}__{}", tmpl.name, suffix.join("_"));
                if self.instantiated.insert(mangled.clone()) {
                    let mut spec = tmpl.clone();
                    spec.name = mangled.clone();
                    spec.type_params.clear();
                    spec.type_bounds.clear();
                    crate::opt::generic_types::subst_fn_types(&mut spec, &subst);
                    self.fn_ret_types
                        .insert(mangled.clone(), spec.ret_ty.clone());
                    let prev_caller = std::mem::replace(&mut self.cur_caller, mangled.clone());
                    let mut spec_env: BTreeMap<String, TypeExpr> = spec
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect();
                    self.rewrite_block(&mut spec.body, &mut spec_env);
                    self.cur_caller = prev_caller;
                    self.generated.push(spec);
                }
                *callee = mangled;
            }
            return;
        }
        match expr {
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Old(inner, _) => self.rewrite_expr(inner, env),
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, env);
                self.rewrite_expr(rhs, env);
            }
            Expr::TableIndex { key, .. } => self.rewrite_expr(key, env),
            Expr::MethodCall { args, .. } => {
                for a in args {
                    self.rewrite_expr(&mut a.expr, env);
                }
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    self.rewrite_expr(v, env);
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.rewrite_expr(scrutinee, env);
                for arm in arms {
                    self.rewrite_expr(&mut arm.body, env);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, env);
                self.rewrite_block(then_blk, &mut env.clone());
                self.rewrite_block(else_blk, &mut env.clone());
            }
            _ => {}
        }
    }
}

fn mangle_ty(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::U64 => "u64".into(),
        TypeExpr::I64 => "i64".into(),
        TypeExpr::F64 => "f64".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::Str => "str".into(),
        TypeExpr::Unit => "unit".into(),
        TypeExpr::Named(n) => {
            let mut s = String::with_capacity(n.len());
            for ch in n.chars() {
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    s.push(ch);
                } else if !s.ends_with('_') {
                    s.push('_');
                }
            }
            s.trim_end_matches('_').to_string()
        }
        TypeExpr::Key(t) => format!("Key_{}", t),
        TypeExpr::Typestate(ts, v) => format!("{}_{}", ts, v),
        _ => "any".into(),
    }
}

fn subst_ty(ty: &TypeExpr, subst: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Named(n) => subst.get(n).cloned().unwrap_or_else(|| ty.clone()),
        TypeExpr::Secret(o, i) => TypeExpr::Secret(o.clone(), Box::new(subst_ty(i, subst))),
        TypeExpr::Tainted(i) => TypeExpr::Tainted(Box::new(subst_ty(i, subst))),
        TypeExpr::Union(v) => TypeExpr::Union(v.iter().map(|t| subst_ty(t, subst)).collect()),
        other => other.clone(),
    }
}

fn subst_block_types(blk: &mut Block, subst: &BTreeMap<String, TypeExpr>) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { ty: Some(t), .. } => *t = subst_ty(t, subst),
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                subst_block_types(then_blk, subst);
                if let Some(eb) = else_blk {
                    subst_block_types(eb, subst);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. } => {
                subst_block_types(body, subst);
            }
            _ => {}
        }
    }
}

// ============================================================================
// PART 3: ZERO-COST STATIC CLOSURE DEFUNCTIONALIZATION (`Vec.map/filter/fold`)
// ============================================================================

struct ClosureDefunc {
    counter: usize,
    generated: Vec<FnDef>,
    inlined: usize,
}

type LocalClosureMap = BTreeMap<String, (String, Vec<String>, usize)>;

fn infer_closure_expr_ty(e: &Expr, var_tys: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match e {
        Expr::FloatLit(_, _) => TypeExpr::F64,
        Expr::BoolLit(_, _) => TypeExpr::Bool,
        Expr::StrLit(_, _) => TypeExpr::Str,
        Expr::Var(n, _) => var_tys.get(n).cloned().unwrap_or(TypeExpr::U64),
        Expr::Unary { op, expr, .. } => match op {
            UnaryOp::Not => TypeExpr::Bool,
            UnaryOp::Neg => {
                let t = infer_closure_expr_ty(expr, var_tys);
                if t == TypeExpr::F64 {
                    TypeExpr::F64
                } else {
                    TypeExpr::I64
                }
            }
        },
        Expr::Binary { op, lhs, rhs, .. } => {
            if matches!(
                op,
                BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or
            ) {
                return TypeExpr::Bool;
            }
            let lt = infer_closure_expr_ty(lhs, var_tys);
            let rt = infer_closure_expr_ty(rhs, var_tys);
            if lt == TypeExpr::F64 || rt == TypeExpr::F64 {
                TypeExpr::F64
            } else if lt == TypeExpr::I64 || rt == TypeExpr::I64 {
                TypeExpr::I64
            } else {
                TypeExpr::U64
            }
        }
        Expr::IfExpr { then_blk, .. } => then_blk
            .tail
            .as_deref()
            .map(|t| infer_closure_expr_ty(t, var_tys))
            .unwrap_or(TypeExpr::U64),
        _ => TypeExpr::U64,
    }
}

fn collect_free_vars_expr(e: &Expr, bound: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(n, _) => {
            if !bound.contains(n) {
                out.insert(n.clone());
            }
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Old(expr, _) => collect_free_vars_expr(expr, bound, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_free_vars_expr(lhs, bound, out);
            collect_free_vars_expr(rhs, bound, out);
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                collect_free_vars_expr(&a.expr, bound, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, out);
            if let Some(t) = &then_blk.tail {
                collect_free_vars_expr(t, bound, out);
            }
            if let Some(t) = &else_blk.tail {
                collect_free_vars_expr(t, bound, out);
            }
        }
        _ => {}
    }
}

fn defunctionalize_vec_closures(m: &mut Module, stats: &mut MonoStats) {
    let mut df = ClosureDefunc {
        counter: 0,
        generated: Vec::new(),
        inlined: 0,
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut locals = BTreeSet::new();
                let mut var_tys = BTreeMap::new();
                for p in &f.params {
                    locals.insert(p.name.clone());
                    var_tys.insert(p.name.clone(), p.ty.clone());
                }
                let mut local_closures = LocalClosureMap::new();
                df.rewrite_block(&mut f.body, &mut locals, &mut var_tys, &mut local_closures);
            }
            Item::Test(t) => {
                let mut locals = BTreeSet::new();
                let mut var_tys = BTreeMap::new();
                let mut local_closures = LocalClosureMap::new();
                df.rewrite_block(&mut t.body, &mut locals, &mut var_tys, &mut local_closures);
            }
            _ => {}
        }
    }
    stats.closures_inlined = df.inlined;
    for gf in df.generated {
        m.items.push(Item::Fn(gf));
    }
}

impl ClosureDefunc {
    fn rewrite_block(
        &mut self,
        blk: &mut Block,
        locals: &mut BTreeSet<String>,
        var_tys: &mut BTreeMap<String, TypeExpr>,
        local_closures: &mut LocalClosureMap,
    ) {
        let mut kept_stmts = Vec::with_capacity(blk.stmts.len());
        for mut stmt in std::mem::take(&mut blk.stmts) {
            match &mut stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    // First-class local capturing closure: `let f = |x, y| x * scale + y + bias;`
                    if let Expr::Closure {
                        params,
                        body,
                        span: cspan,
                    } = value
                    {
                        let s = *cspan;
                        // Rewrite any nested calls to earlier local closures inside `body` FIRST,
                        // so transitive outer captures (e.g. `bias`/`scale`) are discovered!
                        let mut inner_locals = locals.clone();
                        for p in params.iter() {
                            inner_locals.insert(p.clone());
                        }
                        self.rewrite_expr(body, &inner_locals, var_tys, local_closures);

                        let bound: BTreeSet<String> = params.iter().cloned().collect();
                        let mut free = BTreeSet::new();
                        collect_free_vars_expr(body, &bound, &mut free);
                        let captures: Vec<String> = free
                            .into_iter()
                            .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                            .collect();

                        self.counter += 1;
                        self.inlined += 1;
                        let fn_name = format!("__ax_closure_{}", self.counter);
                        let mut c_var_tys = var_tys.clone();
                        let mut fn_params = Vec::new();
                        for c in &captures {
                            let cty = var_tys.get(c).cloned().unwrap_or(TypeExpr::U64);
                            fn_params.push(Param {
                                mode: ParamMode::Read,
                                name: c.clone(),
                                ty: cty,
                                span: s,
                            });
                        }
                        let inferred_param_ty = if captures
                            .iter()
                            .any(|c| var_tys.get(c) == Some(&TypeExpr::F64))
                            || infer_closure_expr_ty(body, &c_var_tys) == TypeExpr::F64
                        {
                            TypeExpr::F64
                        } else if captures
                            .iter()
                            .any(|c| var_tys.get(c) == Some(&TypeExpr::I64))
                        {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        };
                        for p in params.iter() {
                            c_var_tys.insert(p.clone(), inferred_param_ty.clone());
                            fn_params.push(Param {
                                mode: ParamMode::Read,
                                name: p.clone(),
                                ty: inferred_param_ty.clone(),
                                span: s,
                            });
                        }
                        let ret_ty = infer_closure_expr_ty(body, &c_var_tys);
                        let helper = FnDef {
                            tier: Tier::Shared,
                            reactive: false,
                            memo: false,
                            is_priv: false,
                            origin_module: None,
                            name: fn_name.clone(),
                            type_params: Vec::new(),
                            type_bounds: Vec::new(),
                            params: fn_params,
                            ret_ty,
                            uses: Vec::new(),
                            fails: Vec::new(),
                            requires: Vec::new(),
                            ensures_bind: None,
                            ensures: Vec::new(),
                            decreases: None,
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(body.clone()),
                                span: s,
                            },
                            span: *span,
                        };
                        self.generated.push(helper);
                        local_closures.insert(name.clone(), (fn_name, captures, params.len()));
                        continue; // Erase zero-cost closure binding!
                    }

                    let produced_vec = self.rewrite_expr(value, locals, var_tys, local_closures);
                    if produced_vec && ty.is_none() {
                        *ty = Some(TypeExpr::Named("Vec".into()));
                    }
                    let inferred = ty
                        .clone()
                        .unwrap_or_else(|| infer_closure_expr_ty(value, var_tys));
                    var_tys.insert(name.clone(), inferred);
                    locals.insert(name.clone());
                }
                Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                    let _ = self.rewrite_expr(value, locals, var_tys, local_closures);
                }
                Stmt::Return { value: Some(v), .. } => {
                    let _ = self.rewrite_expr(v, locals, var_tys, local_closures);
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let _ = self.rewrite_expr(cond, locals, var_tys, local_closures);
                    self.rewrite_block(
                        then_blk,
                        &mut locals.clone(),
                        &mut var_tys.clone(),
                        &mut local_closures.clone(),
                    );
                    if let Some(eb) = else_blk {
                        self.rewrite_block(
                            eb,
                            &mut locals.clone(),
                            &mut var_tys.clone(),
                            &mut local_closures.clone(),
                        );
                    }
                }
                Stmt::While { cond, body, .. } => {
                    let _ = self.rewrite_expr(cond, locals, var_tys, local_closures);
                    self.rewrite_block(
                        body,
                        &mut locals.clone(),
                        &mut var_tys.clone(),
                        &mut local_closures.clone(),
                    );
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
                    let _ = self.rewrite_expr(start, locals, var_tys, local_closures);
                    let _ = self.rewrite_expr(end, locals, var_tys, local_closures);
                    let mut inner = locals.clone();
                    inner.insert(var.clone());
                    let mut ivt = var_tys.clone();
                    ivt.insert(var.clone(), TypeExpr::U64);
                    self.rewrite_block(body, &mut inner, &mut ivt, &mut local_closures.clone());
                }
                Stmt::Parallel { body, .. } => {
                    self.rewrite_block(
                        body,
                        &mut locals.clone(),
                        &mut var_tys.clone(),
                        &mut local_closures.clone(),
                    );
                }
                _ => {}
            }
            kept_stmts.push(stmt);
        }
        blk.stmts = kept_stmts;
        if let Some(t) = &mut blk.tail {
            let _ = self.rewrite_expr(t, locals, var_tys, local_closures);
        }
    }

    /// Rewrites `v.map/filter/fold(|x| ...)` AND local capturing closure calls `f(arg0, ...)`.
    /// Returns `true` if the resulting expression returns a `Vec`.
    fn rewrite_expr(
        &mut self,
        expr: &mut Expr,
        locals: &BTreeSet<String>,
        var_tys: &BTreeMap<String, TypeExpr>,
        local_closures: &LocalClosureMap,
    ) -> bool {
        match expr {
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } if matches!(method.as_str(), "map" | "filter" | "fold") => {
                let s = *span;
                if method == "map" && args.len() == 1 {
                    if let Expr::Closure { params, body, .. } = &args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> =
                                free.into_iter().filter(|v| locals.contains(v)).collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_map_{}", self.counter);
                            let mut fn_params = vec![Param {
                                mode: ParamMode::Read,
                                name: "__src".into(),
                                ty: TypeExpr::Named("Vec".into()),
                                span: s,
                            }];
                            for c in &captures {
                                fn_params.push(Param {
                                    mode: ParamMode::Read,
                                    name: c.clone(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                is_priv: false,
                                origin_module: None,
                                name: fn_name.clone(),
                                type_params: Vec::new(),
                                type_bounds: Vec::new(),
                                params: fn_params,
                                ret_ty: TypeExpr::Named("Vec".into()),
                                uses: Vec::new(),
                                fails: Vec::new(),
                                requires: Vec::new(),
                                ensures_bind: None,
                                ensures: Vec::new(),
                                decreases: None,
                                body: Block {
                                    stmts: vec![
                                        Stmt::Let {
                                            mutable: true,
                                            name: "__out".into(),
                                            ty: Some(TypeExpr::Named("Vec".into())),
                                            value: Expr::MethodCall {
                                                receiver: "Vec".into(),
                                                method: "new".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::Let {
                                            mutable: false,
                                            name: "__n".into(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::MethodCall {
                                                receiver: "__src".into(),
                                                method: "len".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::ForRange {
                                            var: "__i".into(),
                                            start: Expr::IntLit(0, s),
                                            end: Expr::Var("__n".into(), s),
                                            body: Block {
                                                stmts: vec![
                                                    Stmt::Let {
                                                        mutable: false,
                                                        name: elem_var,
                                                        ty: Some(TypeExpr::U64),
                                                        value: Expr::MethodCall {
                                                            receiver: "__src".into(),
                                                            method: "get".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: Expr::Var("__i".into(), s),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                    Stmt::ExprStmt {
                                                        expr: Expr::MethodCall {
                                                            receiver: "__out".into(),
                                                            method: "push".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: (**body).clone(),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                ],
                                                tail: None,
                                                span: s,
                                            },
                                            span: s,
                                        },
                                    ],
                                    tail: Some(Box::new(Expr::Var("__out".into(), s))),
                                    span: s,
                                },
                                span: s,
                            };
                            self.generated.push(helper);

                            let mut call_args = vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(receiver.clone(), s),
                                span: s,
                            }];
                            for c in captures {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c, s),
                                    span: s,
                                });
                            }
                            *expr = Expr::Call {
                                callee: fn_name,
                                args: call_args,
                                span: s,
                            };
                            return true;
                        }
                    }
                } else if method == "filter" && args.len() == 1 {
                    if let Expr::Closure { params, body, .. } = &args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> =
                                free.into_iter().filter(|v| locals.contains(v)).collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_filter_{}", self.counter);
                            let mut fn_params = vec![Param {
                                mode: ParamMode::Read,
                                name: "__src".into(),
                                ty: TypeExpr::Named("Vec".into()),
                                span: s,
                            }];
                            for c in &captures {
                                fn_params.push(Param {
                                    mode: ParamMode::Read,
                                    name: c.clone(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                is_priv: false,
                                origin_module: None,
                                name: fn_name.clone(),
                                type_params: Vec::new(),
                                type_bounds: Vec::new(),
                                params: fn_params,
                                ret_ty: TypeExpr::Named("Vec".into()),
                                uses: Vec::new(),
                                fails: Vec::new(),
                                requires: Vec::new(),
                                ensures_bind: None,
                                ensures: Vec::new(),
                                decreases: None,
                                body: Block {
                                    stmts: vec![
                                        Stmt::Let {
                                            mutable: true,
                                            name: "__out".into(),
                                            ty: Some(TypeExpr::Named("Vec".into())),
                                            value: Expr::MethodCall {
                                                receiver: "Vec".into(),
                                                method: "new".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::Let {
                                            mutable: false,
                                            name: "__n".into(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::MethodCall {
                                                receiver: "__src".into(),
                                                method: "len".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::ForRange {
                                            var: "__i".into(),
                                            start: Expr::IntLit(0, s),
                                            end: Expr::Var("__n".into(), s),
                                            body: Block {
                                                stmts: vec![
                                                    Stmt::Let {
                                                        mutable: false,
                                                        name: elem_var.clone(),
                                                        ty: Some(TypeExpr::U64),
                                                        value: Expr::MethodCall {
                                                            receiver: "__src".into(),
                                                            method: "get".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: Expr::Var("__i".into(), s),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                    Stmt::If {
                                                        cond: (**body).clone(),
                                                        then_blk: Block {
                                                            stmts: vec![Stmt::ExprStmt {
                                                                expr: Expr::MethodCall {
                                                                    receiver: "__out".into(),
                                                                    method: "push".into(),
                                                                    args: vec![CallArg {
                                                                        mode: ParamMode::Read,
                                                                        expr: Expr::Var(
                                                                            elem_var, s,
                                                                        ),
                                                                        span: s,
                                                                    }],
                                                                    span: s,
                                                                },
                                                                span: s,
                                                            }],
                                                            tail: None,
                                                            span: s,
                                                        },
                                                        else_blk: None,
                                                        span: s,
                                                    },
                                                ],
                                                tail: None,
                                                span: s,
                                            },
                                            span: s,
                                        },
                                    ],
                                    tail: Some(Box::new(Expr::Var("__out".into(), s))),
                                    span: s,
                                },
                                span: s,
                            };
                            self.generated.push(helper);

                            let mut call_args = vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(receiver.clone(), s),
                                span: s,
                            }];
                            for c in captures {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c, s),
                                    span: s,
                                });
                            }
                            *expr = Expr::Call {
                                callee: fn_name,
                                args: call_args,
                                span: s,
                            };
                            return true;
                        }
                    }
                } else if method == "fold" && args.len() == 2 {
                    let init_expr = args[0].expr.clone();
                    if let Expr::Closure { params, body, .. } = &args[1].expr {
                        if params.len() == 2 {
                            let acc_var = params[0].clone();
                            let elem_var = params[1].clone();
                            let bound: BTreeSet<String> =
                                [acc_var.clone(), elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> =
                                free.into_iter().filter(|v| locals.contains(v)).collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_fold_{}", self.counter);
                            let mut fn_params = vec![
                                Param {
                                    mode: ParamMode::Read,
                                    name: "__src".into(),
                                    ty: TypeExpr::Named("Vec".into()),
                                    span: s,
                                },
                                Param {
                                    mode: ParamMode::Read,
                                    name: "__init".into(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                },
                            ];
                            for c in &captures {
                                fn_params.push(Param {
                                    mode: ParamMode::Read,
                                    name: c.clone(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                is_priv: false,
                                origin_module: None,
                                name: fn_name.clone(),
                                type_params: Vec::new(),
                                type_bounds: Vec::new(),
                                params: fn_params,
                                ret_ty: TypeExpr::U64,
                                uses: Vec::new(),
                                fails: Vec::new(),
                                requires: Vec::new(),
                                ensures_bind: None,
                                ensures: Vec::new(),
                                decreases: None,
                                body: Block {
                                    stmts: vec![
                                        Stmt::Let {
                                            mutable: true,
                                            name: acc_var.clone(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::Var("__init".into(), s),
                                            span: s,
                                        },
                                        Stmt::Let {
                                            mutable: false,
                                            name: "__n".into(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::MethodCall {
                                                receiver: "__src".into(),
                                                method: "len".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::ForRange {
                                            var: "__i".into(),
                                            start: Expr::IntLit(0, s),
                                            end: Expr::Var("__n".into(), s),
                                            body: Block {
                                                stmts: vec![
                                                    Stmt::Let {
                                                        mutable: false,
                                                        name: elem_var,
                                                        ty: Some(TypeExpr::U64),
                                                        value: Expr::MethodCall {
                                                            receiver: "__src".into(),
                                                            method: "get".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: Expr::Var("__i".into(), s),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                    Stmt::Assign {
                                                        target: LValue::Var(acc_var.clone(), s),
                                                        op: AssignOp::Assign,
                                                        value: (**body).clone(),
                                                        span: s,
                                                    },
                                                ],
                                                tail: None,
                                                span: s,
                                            },
                                            span: s,
                                        },
                                    ],
                                    tail: Some(Box::new(Expr::Var(acc_var, s))),
                                    span: s,
                                },
                                span: s,
                            };
                            self.generated.push(helper);

                            let mut call_args = vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(receiver.clone(), s),
                                    span: s,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: init_expr,
                                    span: s,
                                },
                            ];
                            for c in captures {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c, s),
                                    span: s,
                                });
                            }
                            *expr = Expr::Call {
                                callee: fn_name,
                                args: call_args,
                                span: s,
                            };
                            return false;
                        }
                    }
                }
                false
            }
            Expr::Binary { lhs, rhs, .. } => {
                let _ = self.rewrite_expr(lhs, locals, var_tys, local_closures);
                let _ = self.rewrite_expr(rhs, locals, var_tys, local_closures);
                false
            }
            Expr::Unary { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. } => {
                let _ = self.rewrite_expr(inner, locals, var_tys, local_closures);
                false
            }
            Expr::Call { callee, args, span } => {
                for a in args.iter_mut() {
                    let _ = self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                }
                if let Some((synth_fn, captures, arity)) = local_closures.get(callee) {
                    if args.len() == *arity {
                        let s = *span;
                        let mut new_args: Vec<CallArg> = captures
                            .iter()
                            .map(|c| CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(c.clone(), s),
                                span: s,
                            })
                            .collect();
                        new_args.extend(std::mem::take(args));
                        *callee = synth_fn.clone();
                        *args = new_args;
                    }
                }
                false
            }
            Expr::MethodCall { args, .. } => {
                for a in args {
                    let _ = self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                }
                false
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let _ = self.rewrite_expr(cond, locals, var_tys, local_closures);
                self.rewrite_block(
                    then_blk,
                    &mut locals.clone(),
                    &mut var_tys.clone(),
                    &mut local_closures.clone(),
                );
                self.rewrite_block(
                    else_blk,
                    &mut locals.clone(),
                    &mut var_tys.clone(),
                    &mut local_closures.clone(),
                );
                false
            }
            _ => false,
        }
    }
}
