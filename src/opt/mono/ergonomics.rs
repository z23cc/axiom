use super::loop_vectors::{gives_new_value, LoopBody, Names};
use super::pipelines::{typed_pipeline, Pipeline};
use super::*;
use crate::opt::concurrent::collect_free_vars_expr;
use crate::opt::drop_pass::{group, run_before, Group, Known};
use crate::opt::generic_fns::{lookup, Env};
use crate::opt::operands::{
    cannot_fail, is_constant, move_out, only_reads, operands, InOrder, Role,
};
use crate::verify::expr_ty::{pipeline_elem_ty, vec_elem_ty, DeclaredTypes, TryKind, VarTy};
use std::collections::VecDeque;

// PART 0A-0: REAL `?` (`Expr::Try`) PROPAGATION LOWERING FOR `Option<T>` / `Result<T, E>`
// ============================================================================
// Desugars `inner?` on any Option-like or Result-like enum into an explicit `match` with
// early-return `IfExpr` on `None` / `Err`, running AFTER `monomorphize_generic_types` and
// BEFORE `drop_pass` so every backend (Interpreter, ARM64/x86_64 JIT, LLVM, WASM) shares
// identical short-circuiting and 0-leak deterministic MVS cleanup.
// A legacy `fails` call already propagates faults. Remove its transparent wrapper before drops.
//
// The same walk turns each range over `i64` into a loop that counts in `i64`, because every pass
// and engine after this one counts a range in `u64`. Pipelines have the same problem, and
// `pipelines.rs` turns them into such loops first.

// Observe allocation counters during the existing traversal instead of
// allocating a whole-module set of call names on the JIT path.
#[derive(Default)]
pub(crate) struct RangeLowering {
    counter: usize,
    pipelines: usize,
    has_push: bool,
    observes_allocations: bool,
}

impl RangeLowering {
    fn observe(&mut self, method: &str) {
        match method {
            "push" => self.has_push = true,
            "live_allocs" | "freed_allocs" | "freed_bytes" => self.observes_allocations = true,
            _ => {}
        }
    }
}

pub(crate) fn lower_tries_and_ranges(m: &mut Module) -> RangeLowering {
    let types = DeclaredTypes::of(m);
    let mut pass = RangeLowering::default();
    for item in &mut m.items {
        let (fns, target) = match item {
            Item::Fn(f) => (std::slice::from_mut(f), None),
            Item::Impl(im) if im.type_params.is_empty() => {
                let target = TypeExpr::Named(im.target_ty.clone());
                (im.methods.as_mut_slice(), Some(target))
            }
            // Only unspecialized impls are skipped by this lowering.
            Item::Impl(im) => {
                let mut calls = BTreeSet::new();
                for f in &im.methods {
                    crate::verify::effects::collect_block_calls(&f.body, &mut calls);
                }
                for name in calls.iter().filter_map(|s| s.strip_prefix("method:")) {
                    pass.observe(name);
                }
                continue;
            }
            Item::Test(t) => {
                lower_try_block(&mut t.body, None, &types, &mut Env::new(), &mut pass);
                continue;
            }
            _ => continue,
        };
        for f in fns {
            let mut locals = Env::new();
            for p in &f.params {
                let ty = target.as_ref().filter(|_| p.name == "self");
                locals.insert(p.name.clone(), Some(ty.unwrap_or(&p.ty).clone()));
            }
            // The interpreter runs the contracts.
            for clause in &mut f.requires {
                lower_try_expr(clause, None, &types, &mut locals, &mut pass);
            }
            let result = f.ensures_bind.clone();
            let hidden = bind(&mut locals, result.map(|r| (r, Some(f.ret_ty.clone()))));
            for clause in &mut f.ensures {
                lower_try_expr(clause, None, &types, &mut locals, &mut pass);
            }
            unbind(&mut locals, hidden);
            // The generic functions that are left have no code of their own.
            let ret = f.type_params.is_empty().then_some(&f.ret_ty);
            if let (Some(tail), Some(ret)) = (&mut f.body.tail, ret) {
                type_literals(tail, ret, &types);
            }
            lower_try_block(&mut f.body, ret, &types, &mut locals, &mut pass);
        }
    }
    pass
}

/// Replaces a range over `i64` by a loop that every engine counts right.
fn push_signed_range(range: Stmt, known: Known, counter: &mut usize, out: &mut Vec<Stmt>) {
    *counter += 1;
    let local = |name: &str| format!("$range_{name}_{counter}");
    let bind = |mutable, name: &str, ty, value: Expr| Stmt::Let {
        mutable,
        name: name.to_string(),
        ty: Some(ty),
        span: value.span(),
        value,
    };
    let binary = |op, lhs: &str, rhs: Expr| {
        let span = rhs.span();
        Expr::Binary {
            op,
            lhs: Box::new(Expr::Var(lhs.to_string(), span)),
            rhs: Box::new(rhs),
            span,
        }
    };
    match range {
        Stmt::ForRange {
            var,
            start,
            end,
            mut body,
            span,
        } => {
            let (next, stop) = (local("next"), local("stop"));
            let from = out.len();
            out.push(bind(true, &next, TypeExpr::I64, start));
            out.push(bind(false, &stop, TypeExpr::I64, end));
            group(out, from, Group::Statement, span, known);
            let step = Stmt::Assign {
                target: LValue::Var(next.clone(), span),
                op: AssignOp::Assign,
                value: binary(BinOp::Add, &next, Expr::IntLit(1, span)),
                span,
            };
            let this = Expr::Var(next.clone(), span);
            body.stmts
                .splice(0..0, [bind(false, &var, TypeExpr::I64, this), step]);
            out.push(Stmt::While {
                cond: binary(BinOp::Lt, &next, Expr::Var(stop, span)),
                invariants: Vec::new(),
                decreases: None,
                body,
                span,
            });
        }
        Stmt::ParFor {
            var,
            start,
            end,
            mut body,
            reduce,
            span,
        } => {
            let (first, stop) = (local("first"), local("stop"));
            let (count, nth) = (local("count"), local("nth"));
            let from = out.len();
            out.push(bind(false, &first, TypeExpr::I64, start));
            out.push(bind(false, &stop, TypeExpr::I64, end));
            group(out, from, Group::Statement, span, known);
            let block = |tail| Block {
                stmts: Vec::new(),
                tail: Some(Box::new(tail)),
                span,
            };
            let len = Expr::IfExpr {
                cond: Box::new(binary(BinOp::Lt, &first, Expr::Var(stop.clone(), span))),
                then_blk: block(binary(BinOp::Sub, &stop, Expr::Var(first.clone(), span))),
                else_blk: block(Expr::IntLit(0, span)),
                span,
            };
            out.push(bind(false, &count, TypeExpr::U64, len));
            let this = binary(BinOp::Add, &first, Expr::Var(nth.clone(), span));
            body.stmts.insert(0, bind(false, &var, TypeExpr::I64, this));
            out.push(Stmt::ParFor {
                var: nth,
                start: Expr::IntLit(0, span),
                end: Expr::Var(count, span),
                body,
                reduce,
                span,
            });
        }
        other => out.push(other),
    }
}

/// Gives the vector literals that `e` can stand for the type of the place that takes the value.
/// The first element decides the type of the others.
fn type_literals(e: &mut Expr, place: &TypeExpr, types: &DeclaredTypes) {
    match e {
        Expr::VecLit { elems, ty, .. } => {
            let Some(elem) = types.type_vector_literal(ty, types.resolve(place)) else {
                return;
            };
            for value in elems {
                type_literals(value, &elem, types);
            }
        }
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            for tail in [&mut then_blk.tail, &mut else_blk.tail]
                .into_iter()
                .flatten()
            {
                type_literals(tail, place, types);
            }
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                type_literals(&mut arm.body, place, types);
            }
        }
        Expr::TierRpc { body, .. } => {
            if let Some(tail) = &mut body.tail {
                type_literals(tail, place, types);
            }
        }
        Expr::Handle { body, .. } => type_literals(body, place, types),
        _ => {}
    }
}

/// `type_literals` for the arguments that `method` of `receiver` takes.
fn type_method_args(
    receiver: Option<&TypeExpr>,
    method: &str,
    args: &mut [CallArg],
    types: &DeclaredTypes,
) {
    for (nth, arg) in args.iter_mut().enumerate() {
        if let Some(place) = receiver.and_then(|ty| types.method_param(ty, method, nth)) {
            type_literals(&mut arg.expr, &place, types);
        }
    }
}

/// What some names stood for before a scope gave them another meaning.
type Hidden = Vec<(String, Option<Option<TypeExpr>>)>;

fn bind(locals: &mut Env, vars: impl IntoIterator<Item = (String, Option<TypeExpr>)>) -> Hidden {
    vars.into_iter()
        .map(|(name, ty)| (name.clone(), locals.insert(name, ty)))
        .collect()
}

fn unbind(locals: &mut Env, hidden: Hidden) {
    for (name, before) in hidden.into_iter().rev() {
        match before {
            Some(ty) => locals.insert(name, ty),
            None => locals.remove(&name),
        };
    }
}

fn lower_try_block(
    blk: &mut Block,
    ret: Option<&TypeExpr>,
    types: &DeclaredTypes,
    locals: &mut Env,
    pass: &mut RangeLowering,
) {
    let mut hidden = Hidden::new();
    let mut stmts = Vec::with_capacity(blk.stmts.len());
    let mut rest: VecDeque<_> = std::mem::take(&mut blk.stmts).into();
    while let Some(mut stmt) = rest.pop_front() {
        let mut signed_range = false;
        if let Stmt::ForIn {
            var,
            iter,
            body,
            span,
        } = &mut stmt
        {
            let mut first = Vec::new();
            let vars = lookup(locals);
            let pipeline =
                Pipeline::of_loop(iter, body, types, &vars, &mut pass.counter, &mut first);
            if let Some(iter) = pipeline {
                first.push(iter.into_loop(|value, ty| {
                    let mut stmts = vec![Stmt::Let {
                        mutable: false,
                        name: std::mem::take(var),
                        ty: Some(ty.clone()),
                        span: value.span(),
                        value,
                    }];
                    stmts.append(&mut body.stmts);
                    Block {
                        stmts,
                        tail: body.tail.take(),
                        span: body.span,
                    }
                }));
                pass.pipelines += 1;
                let known = Known { types, vars: &vars };
                group(&mut first, 0, Group::For, *span, known);
                for stmt in first.into_iter().rev() {
                    rest.push_front(stmt);
                }
                continue;
            }
        }
        match &mut stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(ty) = ty {
                    type_literals(value, ty, types);
                }
                lower_try_expr(value, ret, types, locals, pass);
                let ty = ty.clone().or_else(|| types.expr_ty(value, &lookup(locals)));
                hidden.extend(bind(locals, [(name.clone(), ty)]));
            }
            Stmt::Assign { target, value, .. } => {
                if let Some(place) = types.target_ty(target, &lookup(locals)) {
                    type_literals(value, &place, types);
                }
                match target {
                    LValue::TableField { key, .. } => {
                        lower_try_expr(key, ret, types, locals, pass);
                    }
                    LValue::Index { index, .. } => {
                        lower_try_expr(index, ret, types, locals, pass);
                    }
                    _ => {}
                }
                lower_try_expr(value, ret, types, locals, pass);
            }
            Stmt::Return { value: Some(v), .. } => {
                if let Some(ret) = ret {
                    type_literals(v, ret, types);
                }
                lower_try_expr(v, ret, types, locals, pass);
            }
            Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                lower_try_expr(v, ret, types, locals, pass);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_try_expr(cond, ret, types, locals, pass);
                lower_try_block(then_blk, ret, types, locals, pass);
                if let Some(eb) = else_blk {
                    lower_try_block(eb, ret, types, locals, pass);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                lower_try_expr(cond, ret, types, locals, pass);
                for clause in invariants.iter_mut().chain(decreases) {
                    lower_try_expr(clause, None, types, locals, pass);
                }
                lower_try_block(body, ret, types, locals, pass);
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
                lower_try_expr(start, ret, types, locals, pass);
                lower_try_expr(end, ret, types, locals, pass);
                let var_ty = types.range_ty(start, end, &lookup(locals));
                signed_range = var_ty == TypeExpr::I64;
                let hidden = bind(locals, [(var.clone(), Some(var_ty))]);
                lower_try_block(body, ret, types, locals, pass);
                unbind(locals, hidden);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                lower_try_expr(iter, ret, types, locals, pass);
                let elem = match types.expr_ty(iter, &lookup(locals)) {
                    Some(TypeExpr::Named(container)) => vec_elem_ty(&container),
                    _ => None,
                };
                let hidden = bind(locals, [(var.clone(), elem)]);
                lower_try_block(body, ret, types, locals, pass);
                unbind(locals, hidden);
            }
            Stmt::Arena { body, .. } | Stmt::Parallel { body, .. } => {
                lower_try_block(body, ret, types, locals, pass);
            }
            // A `?` in a task has no function to return from.
            Stmt::Spawn { body, .. } => {
                lower_try_block(body, None, types, locals, pass);
            }
            Stmt::Return { value: None, .. }
            | Stmt::Fail { message: None, .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
        }
        if signed_range {
            let vars = lookup(locals);
            let known = Known { types, vars: &vars };
            push_signed_range(stmt, known, &mut pass.counter, &mut stmts);
        } else {
            stmts.push(stmt);
        }
    }
    blk.stmts = stmts;
    if let Some(tail) = &mut blk.tail {
        lower_try_expr(tail, ret, types, locals, pass);
    }
    unbind(locals, hidden);
}

fn str_call<const N: usize>(method: &str, operands: [Expr; N], span: Span) -> Expr {
    Expr::MethodCall {
        receiver: "Str".into(),
        method: method.into(),
        args: operands
            .into_iter()
            .map(|expr| CallArg {
                mode: ParamMode::Read,
                expr,
                span,
            })
            .collect(),
        span,
    }
}

/// Leaves `locals` as it was.
fn lower_try_expr(
    e: &mut Expr,
    ret: Option<&TypeExpr>,
    types: &DeclaredTypes,
    locals: &mut Env,
    pass: &mut RangeLowering,
) {
    if let Some(typed) = typed_pipeline(e, types, &lookup(locals), &mut pass.counter) {
        *e = typed;
        pass.pipelines += 1;
    }
    match e {
        Expr::Try { expr: inner, span } => {
            lower_try_expr(inner, ret, types, locals, pass);
            let Some(inner_ty) = types.expr_ty(inner, &lookup(locals)) else {
                return;
            };
            let Some(inner_kind) = types.classify_try_ty(&inner_ty) else {
                *e = std::mem::replace(inner, Expr::UnitLit(*span));
                return;
            };
            let Some(ret) = ret.and_then(|ty| types.classify_try_ty(ty)) else {
                return;
            };
            let sp = *span;
            match (inner_kind, ret) {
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
                    pass.counter += 1;
                    let bind_v = format!("$try_v_{}", pass.counter);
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
                                    payload: false,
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
                                    payload: false,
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
                    pass.counter += 1;
                    let bind_v = format!("$try_v_{}", pass.counter);
                    let bind_e = format!("$try_e_{}", pass.counter);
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
                                    payload: false,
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
                                    payload: false,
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
        Expr::Binary { op, lhs, rhs, span } => {
            lower_try_expr(lhs, ret, types, locals, pass);
            lower_try_expr(rhs, ret, types, locals, pass);
            if matches!(op, BinOp::Eq | BinOp::Ne)
                && [lhs.as_ref(), rhs.as_ref()].into_iter().all(|x| {
                    types
                        .expr_ty(x, &lookup(locals))
                        .is_some_and(|ty| types.resolve(&ty) == &TypeExpr::Str)
                })
            {
                let take = |x: &mut Expr| std::mem::replace(x, Expr::UnitLit(*span));
                let eq = str_call("eq", [take(lhs), take(rhs)], *span);
                *e = if *op == BinOp::Ne {
                    Expr::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(eq),
                        span: *span,
                    }
                } else {
                    eq
                };
            }
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Old(x, _) => lower_try_expr(x, ret, types, locals, pass),
        Expr::Call { callee, args, .. } => {
            for (nth, a) in args.iter_mut().enumerate() {
                let place = types.param_ty(callee, nth, &lookup(locals));
                let takes = place.as_ref().and_then(TypeExpr::fn_signature);
                match (&mut a.expr, takes) {
                    (Expr::Closure { params, body, .. }, Some((tys, gives))) => {
                        type_literals(body, &gives, types);
                        let typed = params.iter().cloned().zip(tys.into_iter().map(Some));
                        let hidden = bind(locals, typed);
                        lower_try_expr(body, Some(&gives), types, locals, pass);
                        unbind(locals, hidden);
                    }
                    (e, _) => {
                        if let Some(place) = &place {
                            type_literals(e, place, types);
                        }
                        lower_try_expr(e, ret, types, locals, pass);
                    }
                }
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => {
            if method == "len"
                && args.is_empty()
                && locals
                    .get(receiver)
                    .and_then(Option::as_ref)
                    .is_some_and(|ty| types.resolve(ty) == &TypeExpr::Str)
            {
                *e = str_call("len", [Expr::Var(std::mem::take(receiver), *span)], *span);
                return;
            }
            pass.observe(method);
            // A name that is no variable is a type, whose method takes no `self`, or an effect.
            let owner = match locals.get(receiver) {
                Some(ty) => ty.clone(),
                None => Some(TypeExpr::Named(receiver.clone())),
            };
            type_method_args(owner.as_ref(), method, args, types);
            for a in args {
                lower_try_expr(&mut a.expr, ret, types, locals, pass);
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } => {
            // Both interpreter contracts and guards inserted for unchecked
            // callers execute ordinary reads. No view handle is materialized.
            use crate::verify::expr_ty::{view_projection_ty, view_receiver};
            if let Some(name) = view_receiver(receiver, method, args) {
                if locals
                    .get(name)
                    .and_then(Option::as_ref)
                    .and_then(|ty| view_projection_ty(types, ty, method))
                    .is_some()
                {
                    *e = Expr::MethodCall {
                        receiver: name.to_owned(),
                        method: std::mem::take(method),
                        args: std::mem::take(args),
                        span: *span,
                    };
                    return;
                }
            }
            lower_try_expr(receiver, ret, types, locals, pass);
            if method == "len"
                && args.is_empty()
                && types
                    .expr_ty(receiver, &lookup(locals))
                    .is_some_and(|ty| types.resolve(&ty) == &TypeExpr::Str)
            {
                let recv = std::mem::replace(receiver.as_mut(), Expr::UnitLit(*span));
                *e = str_call("len", [recv], *span);
                return;
            }
            pass.observe(method);
            let owner = types.expr_ty(receiver, &lookup(locals));
            type_method_args(owner.as_ref(), method, args, types);
            for a in args {
                lower_try_expr(&mut a.expr, ret, types, locals, pass);
            }
        }
        Expr::StructLit { .. } | Expr::VariantLit { .. } => {
            let of = types.expr_ty(e, &lookup(locals));
            let (Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. }) = e else {
                return;
            };
            for (name, v) in fields {
                if let Some(place) = of.as_ref().and_then(|of| types.member(of, name)) {
                    type_literals(v, &place, types);
                }
                lower_try_expr(v, ret, types, locals, pass);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                lower_try_expr(el, ret, types, locals, pass);
            }
            if matches!(e, Expr::VecLit { ty: None, .. }) {
                // Words can also be what a closure gets, whose type is not known here.
                let known = types.expr_ty(e, &lookup(locals));
                let known = known.filter(|ty| *ty != TypeExpr::Named("Vec".into()));
                if let Expr::VecLit { ty, .. } = e {
                    *ty = known;
                }
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_try_expr(ex, ret, types, locals, pass);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_try_expr(cond, ret, types, locals, pass);
            lower_try_block(then_blk, ret, types, locals, pass);
            lower_try_block(else_blk, ret, types, locals, pass);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_try_expr(scrutinee, ret, types, locals, pass);
            for arm in arms {
                let bound = types.pattern_vars(&arm.pattern, scrutinee, &lookup(locals));
                let named = bound.into_iter().map(|(name, ty)| (name.to_string(), ty));
                let named: Vec<_> = named.collect();
                let hidden = bind(locals, named);
                if let Some(g) = &mut arm.guard {
                    lower_try_expr(g, ret, types, locals, pass);
                }
                lower_try_expr(&mut arm.body, ret, types, locals, pass);
                unbind(locals, hidden);
            }
        }
        Expr::Handle {
            body, effect, arms, ..
        } => {
            lower_try_expr(body, ret, types, locals, pass);
            for arm in arms {
                let op = types.effect_op(effect, &arm.op_name);
                let params = op.into_iter().flat_map(|op| &op.params);
                let typed = |(name, p): (&String, &Param)| (name.clone(), Some(p.ty.clone()));
                let hidden = bind(locals, arm.params.iter().zip(params).map(typed));
                let gives = op.map(|op| &op.ret_ty);
                if let Some(gives) = gives {
                    type_literals(&mut arm.body, gives, types);
                }
                lower_try_expr(&mut arm.body, gives, types, locals, pass);
                unbind(locals, hidden);
            }
        }
        Expr::Closure { params, body, .. } => {
            // The checker gives the parameters of any other closure this type.
            let typed = params.iter().map(|p| (p.clone(), Some(TypeExpr::U64)));
            let hidden = bind(locals, typed);
            lower_try_expr(body, None, types, locals, pass);
            unbind(locals, hidden);
        }
        Expr::TierRpc { body, .. } => {
            lower_try_block(body, None, types, locals, pass);
        }
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
    }
}

// PART 0A: ERGONOMIC LOWERING (`[a,b,c]`, `for x in vec`, `v[i]`) + BOUNDS ELISION
// ============================================================================

/// What is known about the variables of a function, which all have different names.
struct Bounds<'a> {
    limits: BTreeSet<&'a str>,
    presize: bool,
    names: Names,
    /// See `LoopBody`.
    calls_change: bool,
}

impl<'a> Bounds<'a> {
    fn new(params: &'a [Param], names: Names, (presize, calls_change): (bool, bool)) -> Self {
        Self {
            limits: (if presize { params } else { &[] })
                .iter()
                .filter(|p| p.mode == ParamMode::Read && p.ty == TypeExpr::U64)
                .map(|p| p.name.as_str())
                .collect(),
            presize,
            names,
            calls_change,
        }
    }
}

fn method_call<const N: usize>(receiver: &str, method: &str, args: [Expr; N], span: Span) -> Expr {
    let arg = |expr| CallArg {
        mode: ParamMode::Read,
        expr,
        span,
    };
    Expr::MethodCall {
        receiver: receiver.to_string(),
        method: method.to_string(),
        args: args.into_iter().map(arg).collect(),
        span,
    }
}

/// Makes the variable `copy` with the elements of `vector`, which has the type `ty`.
fn copy_vector(
    types: &DeclaredTypes,
    vector: &str,
    copy: &str,
    ty: Option<&TypeExpr>,
    span: Span,
    out: &mut Vec<Stmt>,
) {
    let len = method_call(vector, "len", [], span);
    // Packed vectors lack slice. Row snapshots must acquire a share of each
    // inner vector through push before the body can replace the original row.
    let per_element = ty.is_some_and(|ty| types.owns_vector_rows(ty))
        || matches!(ty, Some(TypeExpr::Named(n)) if matches!(n.as_str(), "Vec<u8>" | "Vec<f32>"));
    let value = if per_element {
        veclit_new([ty], span).0
    } else {
        method_call(vector, "slice", [Expr::IntLit(0, span), len.clone()], span)
    };
    out.push(Stmt::Let {
        mutable: per_element,
        name: copy.to_string(),
        ty: ty.cloned(),
        value,
        span,
    });
    if per_element {
        let var = format!("{copy}_i");
        let elem = method_call(vector, "get", [Expr::Var(var.clone(), span)], span);
        out.push(Stmt::ForRange {
            var,
            start: Expr::IntLit(0, span),
            end: len,
            body: Block {
                stmts: vec![Stmt::ExprStmt {
                    expr: method_call(copy, "push", [elem], span),
                    span,
                }],
                tail: None,
                span,
            },
            span,
        });
    }
}

/// The types with a `Drop` impl.
pub(super) fn dropped_types(m: &Module) -> BTreeSet<String> {
    (m.items.iter())
        .filter_map(|item| match item {
            Item::Impl(im) if im.trait_name == "Drop" => Some(im.target_ty.clone()),
            _ => None,
        })
        .collect()
}

pub(super) fn lower_ergonomics_and_bounds(m: &mut Module, stats: &mut MonoStats) {
    let lowered = lower_tries_and_ranges(m);
    stats.iterator_chains_fused = lowered.pipelines;
    // Fill preallocation must be both useful and unobservable in this module.
    let presize = lowered.has_push && !lowered.observes_allocations;
    let types = DeclaredTypes::of(m);
    let dropped = dropped_types(m);
    let locals_of = |params: &[Param], target: Option<&str>| {
        let target = target.map(|name| TypeExpr::Named(name.to_string()));
        let ty = |p: &Param| match &target {
            Some(target) if p.name == "self" => target.clone(),
            _ => p.ty.clone(),
        };
        let mut locals = Locals::new(&types, &dropped, "operand");
        (locals.vars).extend(params.iter().map(|p| (p.name.clone(), Some(ty(p)))));
        locals
    };
    let table_names: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let calls_change = loop_vectors::calls_change(m, &types);
    let mut bodies: Vec<(&[Param], Option<&str>, &mut Block)> = Vec::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => bodies.push((&f.params, None, &mut f.body)),
            Item::Test(t) => bodies.push((&[], None, &mut t.body)),
            Item::Impl(im) => bodies.extend((im.methods.iter_mut()).map(|f| {
                (
                    f.params.as_slice(),
                    Some(im.target_ty.as_str()),
                    &mut f.body,
                )
            })),
            _ => {}
        }
    }
    let names: Vec<_> = (bodies.iter_mut())
        .map(|(.., body)| Names::of(body))
        .collect();
    let mut counter = 0usize;
    for ((params, target, body), names) in bodies.into_iter().zip(names) {
        let mut locals = locals_of(params, target);
        let bounds = Bounds::new(params, names, (presize, calls_change));
        lower_ergo_block(
            body,
            &table_names,
            &mut locals,
            &bounds,
            &mut counter,
            stats,
        );
    }
}

/// The variables that some code can use, with their types.
#[derive(Clone)]
pub(super) struct Locals<'t> {
    types: &'t DeclaredTypes,
    /// The types with a `Drop` impl.
    dropped: &'t BTreeSet<String>,
    /// The start of the names of the variables for operands. Each pass has its own.
    operand: &'static str,
    pub(super) vars: Env,
}

impl<'t> Locals<'t> {
    pub(super) fn new(
        types: &'t DeclaredTypes,
        dropped: &'t BTreeSet<String>,
        operand: &'static str,
    ) -> Self {
        let vars = Env::new();
        Self {
            types,
            dropped,
            operand,
            vars,
        }
    }

    /// What a group of statements has to know. `vars` is `lookup(&self.vars)`.
    pub(super) fn known<'k>(&'k self, vars: &'k dyn Fn(&str) -> VarTy) -> Known<'k> {
        let types = self.types;
        Known { types, vars }
    }

    pub(super) fn ty_of(&self, e: &Expr) -> Option<TypeExpr> {
        self.types.expr_ty(e, &lookup(&self.vars))
    }

    /// The type of the variable of a loop over `start..end`.
    pub(super) fn range_ty(&self, start: &Expr, end: &Expr) -> TypeExpr {
        self.types.range_ty(start, end, &lookup(&self.vars))
    }

    /// The type of the variable of a loop over `iter`.
    pub(super) fn elem_ty(&self, iter: &Expr) -> Option<TypeExpr> {
        let ty = self.ty_of(iter)?;
        let ty = self.types.resolve(&ty);
        pipeline_elem_ty(ty).or_else(|| match ty {
            TypeExpr::Named(container) => vec_elem_ty(container),
            _ => None,
        })
    }

    /// A marked expansion can join the surrounding statement if it owns
    /// nothing. A scalar initializer can still borrow a temporary from a call.
    fn owns_nothing(&self, block: &Block) -> bool {
        let marked = block
            .stmts
            .iter()
            .any(|s| crate::opt::drop_pass::marker(s).is_some());
        let plain = |value: &Expr| {
            !marked
                || only_reads(value, &|name| {
                    self.vars
                        .get(name)
                        .and_then(Option::as_ref)
                        .is_some_and(|ty| self.types.is_container(ty))
                })
        };
        block.stmts.iter().all(|stmt| match stmt {
            _ if crate::opt::drop_pass::marker(stmt).is_some() => true,
            Stmt::Let {
                name, ty, value, ..
            } => {
                let ty = (ty.as_ref()).or_else(|| self.vars.get(name)?.as_ref());
                ty.is_some_and(|ty| self.is_scalar(ty)) && plain(value)
            }
            Stmt::ExprStmt { expr, .. } => plain(expr),
            _ => true,
        })
    }

    fn is_scalar(&self, ty: &TypeExpr) -> bool {
        matches!(
            self.types.resolve(ty),
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
        )
    }

    /// Declares the variables of `pattern` in a `match` on `scrutinee`.
    pub(super) fn bind_pattern(&mut self, pattern: &Pattern, scrutinee: &Expr) {
        let bound = (self.types).pattern_vars(pattern, scrutinee, &lookup(&self.vars));
        let named = bound.into_iter().map(|(name, ty)| (name.to_string(), ty));
        let named: Vec<_> = named.collect();
        self.vars.extend(named);
    }

    /// Gives the operand `e` a variable. A variable with a container stays where it is, because a
    /// second name for it is no copy. One with a `Drop` impl stays, because this would move it.
    pub(super) fn bind_operand(&mut self, e: &mut Expr, counter: &mut usize, out: &mut Vec<Stmt>) {
        let ty = self.ty_of(e);
        let has_no_copy = |ty: &TypeExpr| {
            self.types.is_container(ty)
                || matches!(ty, TypeExpr::Named(name) if self.dropped.contains(name))
        };
        let shares = (ty.as_ref()).is_some_and(|ty| self.types.has_part(ty, &has_no_copy));
        match e {
            Expr::Var(..) if shares => {}
            Expr::FieldAccess { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
                if shares =>
            {
                self.bind_operand(expr, counter, out);
            }
            _ if is_constant(e) => {}
            _ => {
                *counter += 1;
                let name = format!("${}_{counter}", self.operand);
                self.vars.insert(name.clone(), ty.clone());
                move_out(e, name, ty, out);
            }
        }
    }
}

/// The call that makes the vector of a literal and the type of the vector, from the first of
/// `types` that says that the elements are not plain words.
fn veclit_new<const N: usize>(types: [Option<&TypeExpr>; N], span: Span) -> (Expr, TypeExpr) {
    let mut names = types.into_iter().flatten().filter_map(|ty| match ty {
        TypeExpr::Named(name) => Some(name.as_str()),
        _ => None,
    });
    let is_typed = |name: &&str| name.starts_with("Vec<") && *name != "Vec<u64>";
    let ty = names.find(is_typed).unwrap_or("Vec");
    let (receiver, method) = match ty {
        "Vec<f64>" => ("Vec", "new_f64"),
        "Vec<str>" => ("Vec", "new_str"),
        "Vec<u8>" => ("Vec", "new_u8"),
        "Vec<f32>" => ("Vec", "new_f32"),
        ty => (ty, "new"),
    };
    let new = Expr::MethodCall {
        receiver: receiver.into(),
        method: method.into(),
        args: Vec::new(),
        span,
    };
    (new, TypeExpr::Named(ty.into()))
}

/// `name.push(e)` for each `e` of a vector literal.
fn veclit_pushes(name: &str, elems: &mut Vec<Expr>, span: Span) -> Vec<Stmt> {
    let push = |expr| Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: name.to_string(),
            method: "push".into(),
            args: vec![CallArg {
                mode: ParamMode::Read,
                expr,
                span,
            }],
            span,
        },
        span,
    };
    std::mem::take(elems).into_iter().map(push).collect()
}

/// `lower_ergo_expr` for an `e` that runs several times, or not at all, while the statement around
/// it runs once. So the literals in `e` are made in `e`, and not before the statement.
fn lower_ergo_in_place(
    e: &mut Expr,
    table_names: &BTreeSet<String>,
    locals: &mut Locals<'_>,
    bounds: &Bounds<'_>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let mut literals = Vec::new();
    lower_ergo_expr(
        e,
        table_names,
        locals,
        bounds,
        &mut literals,
        counter,
        stats,
    );
    run_before(literals, e, locals.known(&lookup(&locals.vars)));
}

/// `lower_ergo_expr` for each of `operands`, which run in this order.
fn lower_ergo_operands<'e>(
    operands: impl IntoIterator<Item = (&'e mut Expr, Role)>,
    table_names: &BTreeSet<String>,
    locals: &mut Locals<'_>,
    bounds: &Bounds<'_>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let mut order = InOrder::default();
    for (e, role) in operands {
        let mut moved = Vec::new();
        if role == Role::InPlace {
            lower_ergo_in_place(e, table_names, locals, bounds, counter, stats);
        } else {
            lower_ergo_expr(e, table_names, locals, bounds, &mut moved, counter, stats);
        }
        order.add((e, role), moved, hoist, |e, hoist| {
            locals.bind_operand(e, counter, hoist);
        });
    }
}

fn lower_ergo_expr(
    e: &mut Expr,
    table_names: &BTreeSet<String>,
    locals: &mut Locals<'_>,
    bounds: &Bounds<'_>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    if let Some(block) = e.own_block() {
        lower_ergo_block(block, table_names, locals, bounds, counter, stats);
        if locals.owns_nothing(block) {
            // The enclosing hoist supplies the boundary, including for a tail.
            block
                .stmts
                .retain(|s| crate::opt::drop_pass::marker(s).is_none());
            hoist.append(&mut block.stmts);
            if let Some(tail) = block.tail.take() {
                *e = *tail;
            }
        }
        return;
    }
    match e {
        Expr::VecLit { elems, ty, span } => {
            let s = *span;
            lower_ergo_operands(
                elems.iter_mut().map(|e| (e, Role::Value)),
                table_names,
                locals,
                bounds,
                hoist,
                counter,
                stats,
            );
            let (new, vty) = veclit_new([ty.as_ref()], s);
            *counter += 1;
            let tmp = format!("$veclit_{}", *counter);
            let vty = Some(vty);
            locals.vars.insert(tmp.clone(), vty.clone());
            let mut made = vec![Stmt::Let {
                mutable: true,
                name: tmp.clone(),
                ty: vty,
                value: new,
                span: s,
            }];
            made.extend(veclit_pushes(&tmp, elems, s));
            *e = Expr::Var(tmp, s);
            run_before(made, e, locals.known(&lookup(&locals.vars)));
        }
        Expr::TableIndex { table, key, span } if !table_names.contains(table) => {
            lower_ergo_expr(key, table_names, locals, bounds, hoist, counter, stats);
            *e = method_call(table, "get", [(**key).clone()], *span);
        }
        // The literals in the arguments of a call are made in the arguments: a variable made before
        // the statement would keep a literal that the call takes.
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                lower_ergo_in_place(&mut a.expr, table_names, locals, bounds, counter, stats);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            let args = args.iter_mut().map(|a| (&mut a.expr, Role::InPlace));
            lower_ergo_operands(
                [(receiver.as_mut(), Role::Value)].into_iter().chain(args),
                table_names,
                locals,
                bounds,
                hoist,
                counter,
                stats,
            );
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            // A condition is a statement of its own.
            lower_ergo_in_place(cond, table_names, locals, bounds, counter, stats);
            lower_ergo_block(then_blk, table_names, locals, bounds, counter, stats);
            lower_ergo_block(else_blk, table_names, locals, bounds, counter, stats);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            for arm in arms.iter() {
                locals.bind_pattern(&arm.pattern, scrutinee);
            }
            lower_ergo_expr(
                scrutinee,
                table_names,
                locals,
                bounds,
                hoist,
                counter,
                stats,
            );
            for a in arms {
                for e in a.guard.iter_mut().chain([&mut a.body]) {
                    lower_ergo_in_place(e, table_names, locals, bounds, counter, stats);
                }
            }
        }
        Expr::TierRpc { body, .. } => {
            lower_ergo_block(body, table_names, locals, bounds, counter, stats);
        }
        _ => lower_ergo_operands(
            operands(e),
            table_names,
            locals,
            bounds,
            hoist,
            counter,
            stats,
        ),
    }
}

/// Match adjacent instructions without moving lifetime boundaries. Keep physical
/// indices for rewrites that insert a binding before a matched statement.
fn instructions(stmts: &mut [Stmt]) -> impl DoubleEndedIterator<Item = (usize, &mut Stmt)> {
    stmts
        .iter_mut()
        .enumerate()
        .filter(|(_, s)| crate::opt::drop_pass::marker(s).is_none())
}

fn split_last_instruction(stmts: &mut [Stmt]) -> Option<(&mut Stmt, &mut [Stmt])> {
    let (at, _) = instructions(stmts).next_back()?;
    stmts[..=at].split_last_mut()
}

/// Reserve once for an immediately following, fixed-size fill. Keep push
/// checked unless the SSA pass independently proves it safe to elide.
fn presize_fill(stmts: &mut [Stmt], bounds: &Bounds<'_>, stats: &mut MonoStats) {
    fn scalar(expr: &Expr) -> bool {
        match expr {
            Expr::IntLit(..) | Expr::FloatLit(..) | Expr::Var(..) => true,
            Expr::Binary { lhs, rhs, .. } => scalar(lhs) && scalar(rhs),
            Expr::Unary { expr, .. } => scalar(expr),
            _ => false,
        }
    }

    let Some((last, before)) = split_last_instruction(stmts) else {
        return;
    };
    let (prefix, pushes, start, end, step, index) = match last {
        Stmt::ForRange {
            var,
            start: first,
            end,
            body,
            ..
        } if body.tail.is_none() => (
            before,
            body.stmts.as_mut_slice(),
            &*first,
            &*end,
            1,
            var.as_str(),
        ),
        Stmt::While {
            cond:
                Expr::Binary {
                    op: BinOp::Lt,
                    lhs,
                    rhs,
                    ..
                },
            body,
            invariants,
            decreases,
            ..
        } if body.tail.is_none() && invariants.is_empty() && decreases.is_none() => {
            let Expr::Var(i, _) = &**lhs else {
                return;
            };
            let Some((
                Stmt::Let {
                    name,
                    ty: None | Some(TypeExpr::U64),
                    mutable: true,
                    value: first,
                    ..
                },
                prefix,
            )) = split_last_instruction(before)
            else {
                return;
            };
            let Some((
                Stmt::Assign {
                    target: LValue::Var(dest, _),
                    op,
                    value,
                    ..
                },
                pushes,
            )) = split_last_instruction(&mut body.stmts)
            else {
                return;
            };
            if name != i || dest != i {
                return;
            }
            let step = match (op, value) {
                (AssignOp::AddAssign, Expr::IntLit(k, _)) => *k,
                (
                    AssignOp::Assign,
                    Expr::Binary {
                        op: BinOp::Add,
                        lhs,
                        rhs,
                        ..
                    },
                ) if matches!(&**lhs, Expr::Var(src, _) if src == i) => {
                    let Expr::IntLit(k, _) = &**rhs else { return };
                    *k
                }
                _ => return,
            };
            (prefix, pushes, &*first, &**rhs, step, i.as_str())
        }
        _ => return,
    };
    // Read a parameter only if it is still in scope at the constructors.
    // Never move the evaluation of a call or a mutable load ahead of them.
    let base = match start {
        Expr::IntLit(a, _) if u64::try_from(*a).is_ok() => Some(*a),
        Expr::Var(a, _) if a != index && bounds.limits.contains(a.as_str()) => None,
        _ => return,
    };
    if !(1..=u64::MAX as i128).contains(&step) || matches!(end, Expr::Var(n, _) if n == index) {
        return;
    }

    // Each straight-line push executes exactly once per iteration. Count
    // repeated pushes separately and reject the whole loop on a side exit,
    // call or conditional. No pointer or length assumptions are needed.
    let mut per_iter = BTreeMap::<&str, i128>::new();
    for (_, stmt) in instructions(pushes) {
        let Stmt::ExprStmt {
            expr:
                Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    ..
                },
            ..
        } = stmt
        else {
            return;
        };
        if method != "push"
            || args.len() != 1
            || args[0].mode != ParamMode::Read
            || !scalar(&args[0].expr)
        {
            return;
        }
        *per_iter.entry(receiver).or_default() += 1;
    }

    // Only scan adjacent fresh constructors, once per distinct destination.
    // A named bound may be the immutable literal immediately before them.
    if per_iter.is_empty() {
        return;
    }
    let Some((first, _)) = instructions(prefix).nth_back(per_iter.len() - 1) else {
        return;
    };
    let limit = match end {
        Expr::IntLit(n, _) => Some(*n),
        Expr::Var(bound, _) if !per_iter.contains_key(bound.as_str()) => {
            match instructions(&mut prefix[..first])
                .next_back()
                .map(|(_, s)| &*s)
            {
                Some(Stmt::Let {
                    name,
                    mutable: false,
                    ty: None | Some(TypeExpr::U64),
                    value: Expr::IntLit(n, _),
                    ..
                }) if name == bound => Some(*n),
                Some(Stmt::Let {
                    name,
                    mutable: false,
                    ty: Some(TypeExpr::U64),
                    ..
                }) if name == bound => None,
                _ if bounds.limits.contains(bound.as_str()) => None,
                _ => return,
            }
        }
        _ => return,
    };

    // Count the bytes across all destinations before changing any constructor.
    // A final increment out of range would trap instead of leaving the loop.
    let mut bytes_per_trip = 0i128;
    let mut planned = Vec::new();
    for (_, stmt) in instructions(&mut prefix[first..]) {
        let Stmt::Let {
            name,
            value:
                Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    span,
                },
            ..
        } = stmt
        else {
            return;
        };
        if receiver != "Vec" || !args.is_empty() {
            return;
        }
        let Some(times) = per_iter.remove(name.as_str()) else {
            return;
        };
        let (ctor, bytes) = match method.as_str() {
            "new" => ("with_capacity", 8),
            "new_u8" => ("with_capacity_u8", 1),
            "new_f32" => ("with_capacity_f32", 4),
            "new_f64" => ("with_capacity_f64", 8),
            _ => return,
        };
        bytes_per_trip += bytes * times;
        planned.push((method, ctor, args, times, *span));
    }
    let origin = base.unwrap_or(0);
    let max_trips = ((8 << 20) / bytes_per_trip).min((u64::MAX as i128 - origin) / step);
    let upper = origin + max_trips * step;
    if max_trips == 0
        || limit.is_some_and(|n| {
            n <= origin || u64::try_from(n).is_err() || (base.is_some() && n > upper)
        })
    {
        return;
    }

    let static_trips = match (base, limit) {
        (Some(a), Some(n)) => {
            let Some(trips) = crate::opt::fill_trips(a, n, step) else {
                return;
            };
            Some(trips)
        }
        _ => None,
    };
    let mut changed = false;
    for (method, ctor, args, times, span) in planned {
        let min_trips = 16 / times + 1;
        if max_trips < min_trips {
            continue;
        }
        let capacity = if let Some(trips) = static_trips {
            if trips < min_trips {
                continue;
            }
            Expr::IntLit(trips * times, span)
        } else {
            // The exclusive bound must exceed the previous iteration's index.
            let lower = origin + (min_trips - 1) * step;
            guarded_capacity(end, lower, upper, start, step, times, span)
        };
        *method = ctor.into();
        args.push(CallArg::read(capacity));
        changed = true;
    }
    stats.vector_fills_presized += usize::from(changed);
}

// All operations must be total, even if if-conversion evaluates both arms.
// The guard proves that operations in the selected arm do not wrap. Outside
// the admissible range, with_capacity(0) preserves ordinary geometric growth.
fn guarded_capacity(
    end: &Expr,
    lower: i128,
    upper: i128,
    start: &Expr,
    step: i128,
    times: i128,
    span: Span,
) -> Expr {
    let int = |n| Expr::IntLit(n, span);
    let binary = |op, lhs, rhs| Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span,
    };
    let arm = |expr| Block {
        stmts: Vec::new(),
        tail: Some(Box::new(expr)),
        span,
    };
    let dynamic = matches!(start, Expr::Var(..));
    let distance = if matches!(start, Expr::IntLit(0, _)) {
        end.clone()
    } else {
        binary(BinOp::WrapSub, end.clone(), start.clone())
    };
    // One unsigned comparison for lower < x <= upper. After subtracting
    // lower + 1, smaller inputs wrap above the entire accepted interval.
    let bound = if dynamic {
        distance.clone()
    } else {
        end.clone()
    };
    let offset = binary(BinOp::WrapSub, bound, int(lower + 1));
    let mut guard = binary(BinOp::Lt, offset, int(upper - lower));
    let trips = if step == 1 {
        distance
    } else {
        let delta = match start {
            Expr::IntLit(a, _) => binary(BinOp::WrapSub, end.clone(), int(a + 1)),
            _ => binary(BinOp::WrapSub, distance, int(1)),
        };
        binary(BinOp::WrapAdd, binary(BinOp::Div, delta, int(step)), int(1))
    };
    if dynamic {
        // The budget also bounds trips * step by u64::MAX. A reversed
        // window wraps to a distance larger than MAX - start, so the
        // final-increment check rejects both reversal and overshoot.
        let fits = if step == 1 {
            binary(BinOp::Gt, end.clone(), start.clone())
        } else {
            let room = binary(BinOp::WrapSub, int(u64::MAX as i128), start.clone());
            let advance = binary(BinOp::WrapMul, trips.clone(), int(step));
            binary(BinOp::Le, advance, room)
        };
        // Evaluate the total stride calculation first, so its quotient
        // dominates both branches and can be reused by value numbering.
        guard = binary(BinOp::And, fits, guard);
    }
    let count = if times == 1 {
        trips
    } else {
        binary(BinOp::WrapMul, trips, int(times))
    };
    Expr::IfExpr {
        cond: Box::new(guard),
        then_blk: arm(count),
        else_blk: arm(int(0)),
        span,
    }
}

fn lower_ergo_block(
    blk: &mut Block,
    table_names: &BTreeSet<String>,
    locals: &mut Locals<'_>,
    bounds: &Bounds<'_>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut stmt in orig {
        let span = *stmt.span_mut();
        let mut from = out.len();
        let mut hoist = Vec::new();
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let mut used = BTreeSet::new();
                if let Expr::VecLit { ty: known, .. } = &mut *value {
                    if ty.is_some() {
                        *known = ty.clone();
                    }
                    collect_free_vars_expr(value, &BTreeSet::new(), &mut used);
                }
                // `let v = [v[0], 1]` reads the `v` before it, so it is not made in the new `v`.
                let in_place = !used.contains(name);
                if let (
                    Expr::VecLit {
                        elems, ty: known, ..
                    },
                    true,
                ) = (&mut *value, in_place)
                {
                    let s = *span;
                    lower_ergo_operands(
                        elems.iter_mut().map(|e| (e, Role::Value)),
                        table_names,
                        locals,
                        bounds,
                        &mut hoist,
                        counter,
                        stats,
                    );
                    let (new, vty) = veclit_new([ty.as_ref(), known.as_ref()], s);
                    let pushes = veclit_pushes(name, elems, s);
                    let made = ty.clone().or_else(|| known.clone());
                    if ty.is_none() {
                        *ty = Some(vty);
                    }
                    (locals.vars).insert(name.clone(), made.or_else(|| ty.clone()));
                    *value = new;
                    out.extend(hoist);
                    out.push(stmt);
                    out.extend(pushes);
                    group(
                        &mut out,
                        from,
                        Group::Statement,
                        s,
                        locals.known(&lookup(&locals.vars)),
                    );
                    continue;
                }
                let known = ty.clone().or_else(|| locals.ty_of(value));
                lower_ergo_expr(
                    value,
                    table_names,
                    locals,
                    bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                locals.vars.insert(name.clone(), known);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let place = match target {
                    LValue::Index { index: at, .. } | LValue::TableField { key: at, .. } => {
                        Some(at.as_mut())
                    }
                    LValue::Var(..) | LValue::Field { .. } => None,
                };
                let mut operands: Vec<_> = place.into_iter().chain([&mut *value]).collect();
                lower_ergo_operands(
                    operands.iter_mut().map(|e| (&mut **e, Role::Value)),
                    table_names,
                    locals,
                    bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                // First the place, once, then the value, and then the old value for `+=`.
                if let [at, value] = operands.as_mut_slice() {
                    let is_container = |name: &str| {
                        let ty = locals.vars.get(name).and_then(Option::as_ref);
                        ty.is_some_and(|ty| locals.types.is_container(ty))
                    };
                    if !cannot_fail(at) || !only_reads(value, &is_container) {
                        locals.bind_operand(at, counter, &mut hoist);
                    }
                    if *op != AssignOp::Assign && !cannot_fail(value) {
                        locals.bind_operand(value, counter, &mut hoist);
                    }
                }
                if let LValue::Index { base, index, .. } = target {
                    let s = *span;
                    let idx_expr = (**index).clone();
                    let new_val = match op {
                        AssignOp::Assign => value.clone(),
                        AssignOp::AddAssign | AssignOp::SubAssign => Expr::Binary {
                            op: if *op == AssignOp::AddAssign {
                                BinOp::Add
                            } else {
                                BinOp::Sub
                            },
                            lhs: Box::new(method_call(base, "get", [idx_expr.clone()], s)),
                            rhs: Box::new(value.clone()),
                            span: s,
                        },
                    };
                    out.extend(hoist);
                    out.push(Stmt::ExprStmt {
                        expr: method_call(base, "set", [idx_expr, new_val], s),
                        span: s,
                    });
                    group(
                        &mut out,
                        from,
                        Group::Statement,
                        s,
                        locals.known(&lookup(&locals.vars)),
                    );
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
                let elem = locals.elem_ty(iter);
                lower_ergo_expr(
                    iter,
                    table_names,
                    locals,
                    bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                *counter += 1;
                let idx_name = format!("$forin_i_{}", *counter);
                let len_name = format!("$forin_n_{}", *counter);
                let ty = locals.ty_of(iter);
                locals.vars.insert(var.clone(), elem.clone());
                lower_ergo_block(body, table_names, locals, bounds, counter, stats);
                let own_name = match iter {
                    Expr::Var(name, _) if !gives_new_value(body, name) => Some(name),
                    _ => None,
                };
                let mut recv_name = if let Some(name) = own_name {
                    name.clone()
                } else {
                    let vn = format!("$forin_v_{}", *counter);
                    hoist.push(Stmt::Let {
                        mutable: false,
                        name: vn.clone(),
                        ty: None,
                        value: iter.clone(),
                        span: s,
                    });
                    vn
                };
                // The loop gives the elements that were there at its start.
                let in_loop = LoopBody {
                    names: &bounds.names,
                    types: locals.types,
                    vars: &locals.vars,
                    vector: iter,
                    ty: ty.as_ref(),
                    calls_change: bounds.calls_change,
                };
                if in_loop.changes_vector(body) {
                    let copy = format!("{}{}", crate::opt::drop_pass::LOOP_SNAPSHOT, *counter);
                    copy_vector(locals.types, &recv_name, &copy, ty.as_ref(), s, &mut hoist);
                    recv_name = copy;
                }
                let mut loop_stmts = Vec::with_capacity(1 + body.stmts.len());
                loop_stmts.push(Stmt::Let {
                    mutable: false,
                    name: var.clone(),
                    ty: elem.clone(),
                    value: method_call(&recv_name, "get", [Expr::Var(idx_name.clone(), s)], s),
                    span: s,
                });
                loop_stmts.extend(std::mem::take(&mut body.stmts));
                out.extend(hoist);
                let len = method_call(&recv_name, "len", [], s);
                let mut before_loop = out.len();
                // If the loop fills a vector of this length, both use one value for it, which shows
                // the optimiser that every `push` fits.
                if let Some((
                    at,
                    Stmt::Let {
                        value: Expr::MethodCall { method, args, .. },
                        ..
                    },
                )) = instructions(&mut out).next_back()
                {
                    if let ("with_capacity", [capacity]) = (method.as_str(), args.as_mut_slice()) {
                        if capacity.expr == len {
                            capacity.expr = Expr::Var(len_name.clone(), s);
                            before_loop = at;
                        }
                    }
                }
                let len = Stmt::Let {
                    mutable: false,
                    name: len_name.clone(),
                    ty: Some(TypeExpr::U64),
                    value: len,
                    span: s,
                };
                // Inserting before a previous constructor also shifts the
                // start of this statement past that constructor's closing marker.
                if before_loop < from {
                    from += 1;
                }
                out.insert(before_loop, len);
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
                group(
                    &mut out,
                    from,
                    Group::For,
                    s,
                    locals.known(&lookup(&locals.vars)),
                );
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                for bound in [&mut *start, end] {
                    lower_ergo_in_place(bound, table_names, locals, bounds, counter, stats);
                }
                locals.vars.insert(var.clone(), Some(TypeExpr::U64));
                lower_ergo_block(body, table_names, locals, bounds, counter, stats);
                out.push(stmt);
                if bounds.presize {
                    presize_fill(&mut out, bounds, stats);
                }
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                for bound in [&mut *start, end] {
                    lower_ergo_in_place(bound, table_names, locals, bounds, counter, stats);
                }
                locals.vars.insert(var.clone(), Some(TypeExpr::U64));
                lower_ergo_block(body, table_names, locals, bounds, counter, stats);
                out.push(stmt);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_ergo_in_place(cond, table_names, locals, bounds, counter, stats);
                lower_ergo_block(then_blk, table_names, locals, bounds, counter, stats);
                if let Some(eb) = else_blk {
                    lower_ergo_block(eb, table_names, locals, bounds, counter, stats);
                }
                out.push(stmt);
            }
            Stmt::While { cond, body, .. } => {
                lower_ergo_in_place(cond, table_names, locals, bounds, counter, stats);
                lower_ergo_block(body, table_names, locals, bounds, counter, stats);
                out.push(stmt);
                if bounds.presize {
                    presize_fill(&mut out, bounds, stats);
                }
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                lower_ergo_block(body, table_names, locals, bounds, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                lower_ergo_expr(v, table_names, locals, bounds, &mut hoist, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value: None, .. }
            | Stmt::Fail { message: None, .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => out.push(stmt),
        }
        group(
            &mut out,
            from,
            Group::Statement,
            span,
            locals.known(&lookup(&locals.vars)),
        );
    }
    if let Some(tail) = &mut blk.tail {
        let mut hoist = Vec::new();
        let span = tail.span();
        lower_ergo_expr(
            tail,
            table_names,
            locals,
            bounds,
            &mut hoist,
            counter,
            stats,
        );
        // In a `parallel` block they are one branch.
        for made in &mut hoist {
            *made.span_mut() = span;
        }
        let from = out.len();
        out.extend(hoist);
        group(
            &mut out,
            from,
            Group::Tail,
            span,
            locals.known(&lookup(&locals.vars)),
        );
    }
    blk.stmts = out;
}

// ============================================================================
// PART 0B: ZERO-COST STATIC `trait` / `impl` MONOMORPHIZATION (`0 ns`, NO VTABLES!)
