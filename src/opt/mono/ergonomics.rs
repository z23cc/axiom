use super::closures::{changes_in_place, free_vars};
use super::pipelines::{typed_pipeline, Pipeline};
use super::*;
use crate::opt::concurrent::collect_free_vars_expr;
use crate::opt::egraph::{collect_expr_mutated_vars, collect_loop_mutated_vars, MutatedVars};
use crate::opt::generic_fns::{lookup, Env};
use crate::opt::operands::{
    cannot_fail, is_constant, move_out, only_reads, operands, InOrder, Role,
};
use crate::verify::check::parse_channel_elem_ty;
use crate::verify::expr_ty::{vec_elem_ty, DeclaredTypes, TryKind};
use std::rc::Rc;

// PART 0A-0: REAL `?` (`Expr::Try`) PROPAGATION LOWERING FOR `Option<T>` / `Result<T, E>`
// ============================================================================
// Desugars `inner?` on any Option-like or Result-like enum into an explicit `match` with
// early-return `IfExpr` on `None` / `Err`, running AFTER `monomorphize_generic_types` and
// BEFORE `drop_pass` so every backend (Interpreter, ARM64/x86_64 JIT, LLVM, WASM) shares
// identical short-circuiting and 0-leak deterministic MVS cleanup.
// Non-Option/Result `?` (legacy `fails { ... }`) is preserved untouched.
//
// The same walk turns each range over `i64` into a loop that counts in `i64`, because every pass
// and engine after this one counts a range in `u64`. Pipelines have the same problem, and
// `pipelines.rs` turns them into such loops first.

// Observe allocation counters during the existing traversal instead of
// allocating a whole-module set of call names on the JIT path.
#[derive(Default)]
struct RangeLowering {
    counter: usize,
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

/// Whether fill preallocation is both useful and unobservable in this module.
pub(crate) fn lower_tries_and_ranges(m: &mut Module) -> bool {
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
            let ret_kind = types.classify_try_ty(&f.ret_ty);
            // The generic functions that are left have no code of their own.
            let ret_kind = ret_kind.as_ref().filter(|_| f.type_params.is_empty());
            lower_try_block(&mut f.body, ret_kind, &types, &mut locals, &mut pass);
        }
    }
    pass.has_push && !pass.observes_allocations
}

/// Replaces a range over `i64` by a loop that every engine counts right.
fn push_signed_range(range: Stmt, counter: &mut usize, out: &mut Vec<Stmt>) {
    *counter += 1;
    let local = |name: &str| format!("__range_{name}_{counter}");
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
            out.push(bind(true, &next, TypeExpr::I64, start));
            out.push(bind(false, &stop, TypeExpr::I64, end));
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
            out.push(bind(false, &first, TypeExpr::I64, start));
            out.push(bind(false, &stop, TypeExpr::I64, end));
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

/// Gives the literals in a message the type that the channel carries.
fn type_message(channel: Option<TypeExpr>, message: &mut Expr, counter: &mut usize) {
    if let Some(TypeExpr::Named(channel)) = channel {
        if let Some(ty) = parse_channel_elem_ty(&channel) {
            type_literals(message, &ty, counter);
        }
    }
}

/// Binds each vector literal that `e` can stand for to a local of type `ty`, because later passes
/// take the type of a bare literal from its first element.
fn type_literals(e: &mut Expr, ty: &TypeExpr, counter: &mut usize) {
    match e {
        Expr::VecLit { span, .. } => {
            *counter += 1;
            let name = format!("__literal_{counter}");
            let local = Expr::Var(name.clone(), *span);
            let literal = Stmt::Let {
                mutable: true,
                name,
                ty: Some(ty.clone()),
                span: *span,
                value: std::mem::replace(e, Expr::UnitLit(local.span())),
            };
            *e = local.in_block(vec![literal]);
        }
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            for tail in [&mut then_blk.tail, &mut else_blk.tail]
                .into_iter()
                .flatten()
            {
                type_literals(tail, ty, counter);
            }
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                type_literals(&mut arm.body, ty, counter);
            }
        }
        _ => {}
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
    ret_kind: Option<&TryKind>,
    types: &DeclaredTypes,
    locals: &mut Env,
    pass: &mut RangeLowering,
) {
    let mut hidden = Hidden::new();
    let mut stmts = Vec::with_capacity(blk.stmts.len());
    for mut stmt in std::mem::take(&mut blk.stmts) {
        let mut signed_range = false;
        if let Stmt::ForIn {
            var, iter, body, ..
        } = &mut stmt
        {
            if let Some(iter) = Pipeline::of_loop(iter, types, &lookup(locals), &mut pass.counter) {
                stmt = iter.into_loop(|value, ty| {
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
                });
            }
        }
        match &mut stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                lower_try_expr(value, ret_kind, types, locals, pass);
                let ty = ty.clone().or_else(|| types.expr_ty(value, &lookup(locals)));
                hidden.extend(bind(locals, [(name.clone(), ty)]));
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => {
                        lower_try_expr(key, ret_kind, types, locals, pass);
                    }
                    LValue::Index { index, .. } => {
                        lower_try_expr(index, ret_kind, types, locals, pass);
                    }
                    _ => {}
                }
                lower_try_expr(value, ret_kind, types, locals, pass);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                lower_try_expr(v, ret_kind, types, locals, pass);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_try_expr(cond, ret_kind, types, locals, pass);
                lower_try_block(then_blk, ret_kind, types, locals, pass);
                if let Some(eb) = else_blk {
                    lower_try_block(eb, ret_kind, types, locals, pass);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                lower_try_expr(cond, ret_kind, types, locals, pass);
                for clause in invariants.iter_mut().chain(decreases) {
                    lower_try_expr(clause, None, types, locals, pass);
                }
                lower_try_block(body, ret_kind, types, locals, pass);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                lower_try_expr(start, ret_kind, types, locals, pass);
                lower_try_expr(end, ret_kind, types, locals, pass);
                let var_ty = types.range_ty(start, end, &lookup(locals));
                signed_range = var_ty == TypeExpr::I64;
                let hidden = bind(locals, [(var.clone(), Some(var_ty))]);
                lower_try_block(body, ret_kind, types, locals, pass);
                unbind(locals, hidden);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                lower_try_expr(start, ret_kind, types, locals, pass);
                lower_try_expr(end, ret_kind, types, locals, pass);
                let var_ty = types.range_ty(start, end, &lookup(locals));
                signed_range = var_ty == TypeExpr::I64;
                let hidden = bind(locals, [(var.clone(), Some(var_ty))]);
                lower_try_block(body, None, types, locals, pass);
                unbind(locals, hidden);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                lower_try_expr(iter, ret_kind, types, locals, pass);
                let elem = match types.expr_ty(iter, &lookup(locals)) {
                    Some(TypeExpr::Named(container)) => vec_elem_ty(&container),
                    _ => None,
                };
                let hidden = bind(locals, [(var.clone(), elem)]);
                lower_try_block(body, ret_kind, types, locals, pass);
                unbind(locals, hidden);
            }
            Stmt::Arena { body, .. } => {
                lower_try_block(body, ret_kind, types, locals, pass);
            }
            // A `?` in a task has no function to return from.
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                lower_try_block(body, None, types, locals, pass);
            }
            Stmt::Return { value: None, .. }
            | Stmt::Fail { message: None, .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
        }
        if signed_range {
            push_signed_range(stmt, &mut pass.counter, &mut stmts);
        } else {
            stmts.push(stmt);
        }
    }
    blk.stmts = stmts;
    if let Some(tail) = &mut blk.tail {
        lower_try_expr(tail, ret_kind, types, locals, pass);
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
    ret_kind: Option<&TryKind>,
    types: &DeclaredTypes,
    locals: &mut Env,
    pass: &mut RangeLowering,
) {
    if let Some(typed) = typed_pipeline(e, types, &lookup(locals), &mut pass.counter) {
        *e = typed;
    }
    match e {
        Expr::Try { expr: inner, span } => {
            lower_try_expr(inner, ret_kind, types, locals, pass);
            let Some(ret_kind) = ret_kind else {
                return;
            };
            let Some(inner_ty) = types.expr_ty(inner, &lookup(locals)) else {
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
                    pass.counter += 1;
                    let bind_v = format!("__try_v_{}", pass.counter);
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
                    pass.counter += 1;
                    let bind_v = format!("__try_v_{}", pass.counter);
                    let bind_e = format!("__try_e_{}", pass.counter);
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
        Expr::Binary { op, lhs, rhs, span } => {
            lower_try_expr(lhs, ret_kind, types, locals, pass);
            lower_try_expr(rhs, ret_kind, types, locals, pass);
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
        | Expr::Old(x, _) => lower_try_expr(x, ret_kind, types, locals, pass),
        Expr::Call { callee, args, .. } => {
            for (nth, a) in args.iter_mut().enumerate() {
                match (&mut a.expr, types.closure_params(callee, nth)) {
                    (Expr::Closure { params, body, .. }, Some(tys)) => {
                        let typed = params.iter().cloned().zip(tys.into_iter().map(Some));
                        let hidden = bind(locals, typed);
                        lower_try_expr(body, None, types, locals, pass);
                        unbind(locals, hidden);
                    }
                    (e, _) => lower_try_expr(e, ret_kind, types, locals, pass),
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
            for a in &mut *args {
                lower_try_expr(&mut a.expr, ret_kind, types, locals, pass);
            }
            if let ("send", [message]) = (method.as_str(), args.as_mut_slice()) {
                let channel = locals.get(receiver).cloned().flatten();
                type_message(channel, &mut message.expr, &mut pass.counter);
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
                    .and_then(|ty| view_projection_ty(ty, method))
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
            lower_try_expr(receiver, ret_kind, types, locals, pass);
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
            for a in &mut *args {
                lower_try_expr(&mut a.expr, ret_kind, types, locals, pass);
            }
            if let ("send", [message]) = (method.as_str(), args.as_mut_slice()) {
                let channel = types.expr_ty(receiver, &lookup(locals));
                type_message(channel, &mut message.expr, &mut pass.counter);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                lower_try_expr(v, ret_kind, types, locals, pass);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                lower_try_expr(el, ret_kind, types, locals, pass);
            }
            let known = types.expr_ty(e, &lookup(locals));
            if let Expr::VecLit { ty, .. } = e {
                *ty = known;
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_try_expr(ex, ret_kind, types, locals, pass);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_try_expr(cond, ret_kind, types, locals, pass);
            lower_try_block(then_blk, ret_kind, types, locals, pass);
            lower_try_block(else_blk, ret_kind, types, locals, pass);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_try_expr(scrutinee, ret_kind, types, locals, pass);
            for arm in arms {
                let bound = types.bound_ty(&arm.pattern, scrutinee, &lookup(locals));
                let hidden = bind(locals, bound.map(|(name, ty)| (name.to_string(), ty)));
                if let Some(g) = &mut arm.guard {
                    lower_try_expr(g, ret_kind, types, locals, pass);
                }
                lower_try_expr(&mut arm.body, ret_kind, types, locals, pass);
                unbind(locals, hidden);
            }
        }
        Expr::Handle {
            body, effect, arms, ..
        } => {
            lower_try_expr(body, ret_kind, types, locals, pass);
            for arm in arms {
                let op = types.effect_op(effect, &arm.op_name);
                let params = op.into_iter().flat_map(|op| &op.params);
                let typed = |(name, p): (&String, &Param)| (name.clone(), Some(p.ty.clone()));
                let hidden = bind(locals, arm.params.iter().zip(params).map(typed));
                lower_try_expr(&mut arm.body, None, types, locals, pass);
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

#[derive(Clone)]
struct Bounds<'a> {
    indices: BTreeMap<String, String>,
    limits: BTreeSet<&'a str>,
    presize: bool,
    /// The variables whose vectors can get shorter wherever a closure runs.
    in_closures: Rc<BTreeSet<String>>,
}

/// Finds what the closures of a function use, if they change anything in place.
struct ClosureChanges(BTreeSet<String>);

impl MutatedVars for ClosureChanges {
    fn rebound(&mut self, _name: &str) {}

    fn changed_in_place(&mut self, _name: &str) {}

    fn closure(&mut self, params: &[String], body: &Expr) {
        if changes_in_place(body) {
            self.0.extend(free_vars(params, body));
        }
    }
}

/// What some code does with the variable `name`, which holds a vector.
struct VectorChanges<'a> {
    name: &'a str,
    /// The name stands for another vector.
    rebound: bool,
    /// The length of what the name stands for is not the same any more.
    resized: bool,
    /// An element is gone or has another value.
    replaced: bool,
}

impl<'a> VectorChanges<'a> {
    fn of(name: &'a str, body: &Block) -> Self {
        let mut changes = Self {
            name,
            rebound: false,
            resized: false,
            replaced: false,
        };
        collect_loop_mutated_vars(body, &mut changes);
        changes
    }
}

impl MutatedVars for VectorChanges<'_> {
    fn rebound(&mut self, name: &str) {
        if name == self.name {
            self.rebound = true;
            self.resized = true;
        }
    }

    fn changed_in_place(&mut self, name: &str) {
        self.resized |= name == self.name;
        self.replaced |= name == self.name;
    }

    fn element_set(&mut self, name: &str) {
        self.replaced |= name == self.name;
    }

    fn pushed(&mut self, name: &str) {
        self.resized |= name == self.name;
    }
}

impl<'a> Bounds<'a> {
    fn new(params: &'a [Param], body: &Block, presize: bool) -> Self {
        let mut changes = ClosureChanges(BTreeSet::new());
        collect_loop_mutated_vars(body, &mut changes);
        Self {
            indices: BTreeMap::new(),
            limits: (if presize { params } else { &[] })
                .iter()
                .filter(|p| p.mode == ParamMode::Read && p.ty == TypeExpr::U64)
                .map(|p| p.name.as_str())
                .collect(),
            presize,
            in_closures: Rc::new(changes.0),
        }
    }

    /// The bounds for code where any name can stand for a new variable.
    fn unknown(&self) -> Self {
        Self {
            indices: BTreeMap::new(),
            limits: BTreeSet::new(),
            presize: self.presize,
            in_closures: self.in_closures.clone(),
        }
    }

    /// Whether `body` can change the length of `vector`, which has the name `name` in it.
    fn resizes(&self, body: &Block, vector: &Expr, name: &str) -> bool {
        let used = free_vars(&[], vector);
        !self.in_closures.is_disjoint(&used) || VectorChanges::of(name, body).resized
    }

    /// Whether `body` can change or remove an element of `vector`.
    fn replaces(&self, body: &Block, vector: &Expr) -> bool {
        let used = free_vars(&[], vector);
        !self.in_closures.is_disjoint(&used)
            || (used.iter()).any(|name| VectorChanges::of(name, body).replaced)
    }

    /// Forgets what is known about `name`, which stands for a new variable from here on.
    fn hide(&mut self, name: &str) {
        self.indices
            .retain(|index, vec| index != name && vec != name);
        self.limits.remove(name);
    }
}

pub(super) fn lower_ergonomics_and_bounds(m: &mut Module, stats: &mut MonoStats) {
    let presize = lower_tries_and_ranges(m);
    let types = DeclaredTypes::of(m);
    let dropped = (m.items.iter())
        .filter_map(|item| match item {
            Item::Impl(im) if im.trait_name == "Drop" => Some(im.target_ty.clone()),
            _ => None,
        })
        .collect();
    let locals_of = |params: &[Param], target: Option<&str>| {
        let target = target.map(|name| TypeExpr::Named(name.to_string()));
        let ty = |p: &Param| match &target {
            Some(target) if p.name == "self" => target.clone(),
            _ => p.ty.clone(),
        };
        Locals {
            types: &types,
            dropped: &dropped,
            vars: (params.iter().map(|p| (p.name.clone(), Some(ty(p))))).collect(),
        }
    };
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
                let mut locals = locals_of(&f.params, None);
                let mut safe_bounds = Bounds::new(&f.params, &f.body, presize);
                lower_ergo_block(
                    &mut f.body,
                    &table_names,
                    &mut locals,
                    &mut safe_bounds,
                    &mut counter,
                    stats,
                );
            }
            Item::Test(t) => {
                let mut locals = locals_of(&[], None);
                let mut safe_bounds = Bounds::new(&[], &t.body, presize);
                lower_ergo_block(
                    &mut t.body,
                    &table_names,
                    &mut locals,
                    &mut safe_bounds,
                    &mut counter,
                    stats,
                );
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    let mut locals = locals_of(&mf.params, Some(&im.target_ty));
                    let mut safe_bounds = Bounds::new(&mf.params, &mf.body, presize);
                    lower_ergo_block(
                        &mut mf.body,
                        &table_names,
                        &mut locals,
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

/// The variables that some code can use, with their types.
#[derive(Clone)]
struct Locals<'t> {
    types: &'t DeclaredTypes,
    /// The types with a `Drop` impl.
    dropped: &'t BTreeSet<String>,
    vars: Env,
}

impl Locals<'_> {
    fn ty_of(&self, e: &Expr) -> Option<TypeExpr> {
        self.types.expr_ty(e, &lookup(&self.vars))
    }

    /// The name of the type of `var`, if it is one of the vectors that have a type of their own in
    /// the runtime.
    fn vector(&self, var: &str) -> Option<&str> {
        let ty = self.vars.get(var)?.as_ref()?;
        let TypeExpr::Named(name) = self.types.resolve(ty) else {
            return None;
        };
        let known = [
            "Vec", "Vec<u64>", "Vec<f64>", "Vec<str>", "Vec<u8>", "Vec<f32>",
        ];
        known.contains(&name.as_str()).then_some(name)
    }

    /// Gives the operand `e` a variable. A variable with a container stays where it is, because a
    /// second name for it is no copy. One with a `Drop` impl stays, because this would move it.
    fn bind_operand(&mut self, e: &mut Expr, counter: &mut usize, out: &mut Vec<Stmt>) {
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
                let name = format!("$operand_{counter}");
                self.vars.insert(name.clone(), ty.clone());
                move_out(e, name, ty, out);
            }
        }
    }
}

/// The constructor and the type of a vector literal, from the first of `types` that says that the
/// elements are not plain words.
fn veclit_ctor<const N: usize>(types: [Option<&TypeExpr>; N]) -> (&'static str, &'static str) {
    let ctor = |ty: &TypeExpr| match ty {
        TypeExpr::Named(name) => match name.as_str() {
            "Vec<f64>" => Some(("new_f64", "Vec<f64>")),
            "Vec<str>" => Some(("new_str", "Vec<str>")),
            "Vec<u8>" => Some(("new_u8", "Vec<u8>")),
            "Vec<f32>" => Some(("new_f32", "Vec<f32>")),
            _ => None,
        },
        _ => None,
    };
    let mut known = types.into_iter().flatten();
    known.find_map(ctor).unwrap_or(("new", "Vec"))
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
    safe_bounds: &Bounds<'_>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let mut literals = Vec::new();
    lower_ergo_expr(
        e,
        table_names,
        locals,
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

/// Whether `e` is a closure, and one of the operands after it changes a variable that it reads.
fn reads_before_change(e: &Expr, later: &[(&mut Expr, Role)]) -> bool {
    let Expr::Closure { params, body, .. } = e else {
        return false;
    };
    let mut changed = BTreeSet::new();
    for (e, _) in later {
        collect_expr_mutated_vars(e, &mut changed);
    }
    !changed.is_disjoint(&free_vars(params, body))
}

/// Gives each closure that `call` gets a variable in `hoist`, if a later operand changes what the
/// closure reads.
fn make_closures_first(
    call: &mut Expr,
    locals: &mut Locals<'_>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
) {
    let mut operands = operands(call);
    let nth = |nth: &usize| reads_before_change(operands[*nth].0, &operands[nth + 1..]);
    let Some(last) = (0..operands.len()).rfind(nth) else {
        return;
    };
    for (e, role) in &mut operands[..=last] {
        if *role == Role::Value {
            locals.bind_operand(e, counter, hoist);
        }
    }
}

/// `lower_ergo_expr` for each of `operands`, which run in this order.
fn lower_ergo_operands<'e>(
    operands: impl IntoIterator<Item = (&'e mut Expr, Role)>,
    table_names: &BTreeSet<String>,
    locals: &mut Locals<'_>,
    safe_bounds: &Bounds<'_>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let mut order = InOrder::default();
    for (e, role) in operands {
        let mut moved = Vec::new();
        if role == Role::InPlace {
            lower_ergo_in_place(e, table_names, locals, safe_bounds, counter, stats);
        } else {
            lower_ergo_expr(
                e,
                table_names,
                locals,
                safe_bounds,
                &mut moved,
                counter,
                stats,
            );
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
    safe_bounds: &Bounds<'_>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    match e {
        Expr::VecLit { elems, ty, span } => {
            let s = *span;
            lower_ergo_operands(
                elems.iter_mut().map(|e| (e, Role::Value)),
                table_names,
                locals,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            let (ctor, vty) = veclit_ctor([ty.as_ref()]);
            *counter += 1;
            let tmp = format!("__veclit_{}", *counter);
            let vty = Some(TypeExpr::Named(vty.to_string()));
            locals.vars.insert(tmp.clone(), vty.clone());
            hoist.push(Stmt::Let {
                mutable: true,
                name: tmp.clone(),
                ty: vty,
                value: Expr::MethodCall {
                    receiver: "Vec".into(),
                    method: ctor.into(),
                    args: Vec::new(),
                    span: s,
                },
                span: s,
            });
            hoist.extend(veclit_pushes(&tmp, elems, s));
            *e = Expr::Var(tmp, s);
        }
        Expr::TableIndex { table, key, span } if !table_names.contains(table) => {
            let tname = table.clone();
            let s = *span;
            lower_ergo_expr(key, table_names, locals, safe_bounds, hoist, counter, stats);
            let is_safe = locals.vector(&tname).is_some()
                && matches!(key.as_ref(), Expr::Var(kv, _) if safe_bounds.indices.get(kv) == Some(&tname));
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
        // The literals in the arguments of a call are made in the arguments: a variable made before
        // the statement would keep a literal that the call takes.
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                lower_ergo_in_place(
                    &mut a.expr,
                    table_names,
                    locals,
                    safe_bounds,
                    counter,
                    stats,
                );
            }
            make_closures_first(e, locals, hoist, counter);
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            let args = args.iter_mut().map(|a| (&mut a.expr, Role::InPlace));
            lower_ergo_operands(
                [(receiver.as_mut(), Role::Value)].into_iter().chain(args),
                table_names,
                locals,
                safe_bounds,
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
            lower_ergo_expr(
                cond,
                table_names,
                locals,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            let mut sb1 = safe_bounds.clone();
            lower_ergo_block(then_blk, table_names, locals, &mut sb1, counter, stats);
            let mut sb2 = safe_bounds.clone();
            lower_ergo_block(else_blk, table_names, locals, &mut sb2, counter, stats);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let bound: Vec<Vec<_>> = (arms.iter())
                .map(|a| {
                    let vars = lookup(&locals.vars);
                    let bound = locals.types.pattern_vars(&a.pattern, scrutinee, &vars);
                    let named = bound.into_iter().map(|(name, ty)| (name.to_string(), ty));
                    named.collect()
                })
                .collect();
            lower_ergo_expr(
                scrutinee,
                table_names,
                locals,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            // The variables of a pattern can hide an index or its vector.
            let unknown = safe_bounds.unknown();
            for (a, bound) in arms.iter_mut().zip(bound) {
                let bounds = match a.pattern {
                    Pattern::Bind(_) | Pattern::Tuple(_) | Pattern::Or(_) => &unknown,
                    Pattern::Variant { bind: Some(_), .. } => &unknown,
                    _ => safe_bounds,
                };
                let hidden = bind(&mut locals.vars, bound);
                for e in a.guard.iter_mut().chain([&mut a.body]) {
                    lower_ergo_in_place(e, table_names, locals, bounds, counter, stats);
                }
                unbind(&mut locals.vars, hidden);
            }
        }
        Expr::Closure { params, body, .. } => {
            let hidden = bind(&mut locals.vars, params.iter().map(|p| (p.clone(), None)));
            let bounds = safe_bounds.unknown();
            lower_ergo_in_place(body, table_names, locals, &bounds, counter, stats);
            unbind(&mut locals.vars, hidden);
        }
        Expr::Handle {
            body, effect, arms, ..
        } => {
            lower_ergo_in_place(body, table_names, locals, safe_bounds, counter, stats);
            let bounds = safe_bounds.unknown();
            for arm in arms {
                let op = locals.types.effect_op(effect, &arm.op_name);
                let tys = op.into_iter().flat_map(|op| &op.params);
                let tys = tys.map(|p| Some(p.ty.clone()));
                let params = arm.params.iter().cloned();
                let hidden = bind(
                    &mut locals.vars,
                    params.zip(tys.chain(std::iter::repeat(None))),
                );
                lower_ergo_in_place(&mut arm.body, table_names, locals, &bounds, counter, stats);
                unbind(&mut locals.vars, hidden);
            }
        }
        Expr::TierRpc { body, .. } => {
            let mut bounds = safe_bounds.unknown();
            lower_ergo_block(body, table_names, locals, &mut bounds, counter, stats);
        }
        _ => lower_ergo_operands(
            operands(e),
            table_names,
            locals,
            safe_bounds,
            hoist,
            counter,
            stats,
        ),
    }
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

    let Some((last, before)) = stmts.split_last_mut() else {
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
            body.stmts.as_slice(),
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
            )) = before.split_last_mut()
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
            )) = body.stmts.split_last()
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
    if pushes.is_empty()
        || !(1..=u64::MAX as i128).contains(&step)
        || matches!(end, Expr::Var(n, _) if n == index)
    {
        return;
    }

    // Each straight-line push executes exactly once per iteration. Count
    // repeated pushes separately and reject the whole loop on a side exit,
    // call or conditional. No pointer or length assumptions are needed.
    let mut per_iter = BTreeMap::<&str, i128>::new();
    for stmt in pushes {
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
    let Some(first) = prefix.len().checked_sub(per_iter.len()) else {
        return;
    };
    let limit = match end {
        Expr::IntLit(n, _) => Some(*n),
        Expr::Var(bound, _) if !per_iter.contains_key(bound.as_str()) => {
            match prefix[..first].last() {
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
    for stmt in &mut prefix[first..] {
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
    safe_bounds: &mut Bounds<'_>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    let mut hidden = Hidden::new();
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
                        safe_bounds,
                        &mut hoist,
                        counter,
                        stats,
                    );
                    let (ctor, vty) = veclit_ctor([ty.as_ref(), known.as_ref()]);
                    let pushes = veclit_pushes(name, elems, s);
                    let vty = Some(TypeExpr::Named(vty.to_string()));
                    if ty.is_none() {
                        *ty = vty.clone();
                    }
                    hidden.extend(bind(&mut locals.vars, [(name.clone(), vty)]));
                    safe_bounds.hide(name);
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
                let known = ty.clone().or_else(|| locals.ty_of(value));
                lower_ergo_expr(
                    value,
                    table_names,
                    locals,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                hidden.extend(bind(&mut locals.vars, [(name.clone(), known)]));
                safe_bounds.hide(name);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let is_safe = matches!(&*target, LValue::Index { base, index, .. }
                    if locals.vector(base).is_some()
                        && matches!(&**index, Expr::Var(kv, _) if safe_bounds.indices.get(kv) == Some(base)));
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
                    safe_bounds,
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
                    let bname = base.clone();
                    let idx_expr = (**index).clone();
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
                let elem = match locals.ty_of(iter) {
                    Some(TypeExpr::Named(container)) => vec_elem_ty(&container),
                    _ => None,
                };
                lower_ergo_expr(
                    iter,
                    table_names,
                    locals,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                *counter += 1;
                let idx_name = format!("__forin_i_{}", *counter);
                let len_name = format!("__forin_n_{}", *counter);
                let own_name = match iter {
                    Expr::Var(name, _) if !VectorChanges::of(name, body).rebound => Some(name),
                    _ => None,
                };
                let mut recv_name = if let Some(name) = own_name {
                    name.clone()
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
                // The loop gives the elements that were there at its start. No packed vector has a
                // `slice`: the loop stops when an element of one is gone.
                let packed = matches!(iter, Expr::Var(name, _)
                    if matches!(locals.vector(name), Some("Vec<u8>" | "Vec<f32>")));
                let copied = !packed && safe_bounds.replaces(body, iter);
                if copied {
                    let copy = format!("__forin_c_{}", *counter);
                    let arg = |expr| CallArg {
                        mode: ParamMode::Read,
                        expr,
                        span: s,
                    };
                    let len = Expr::MethodCall {
                        receiver: recv_name.clone(),
                        method: "len".into(),
                        args: Vec::new(),
                        span: s,
                    };
                    hoist.push(Stmt::Let {
                        mutable: false,
                        name: copy.clone(),
                        ty: None,
                        value: Expr::MethodCall {
                            receiver: recv_name,
                            method: "slice".into(),
                            args: vec![arg(Expr::IntLit(0, s)), arg(len)],
                            span: s,
                        },
                        span: s,
                    });
                    recv_name = copy;
                }
                let mut child_sb = safe_bounds.clone();
                child_sb.hide(var);
                let hidden = bind(&mut locals.vars, [(var.clone(), elem)]);
                lower_ergo_block(body, table_names, locals, &mut child_sb, counter, stats);
                unbind(&mut locals.vars, hidden);
                let use_unchecked = copied || !safe_bounds.resizes(body, iter, &recv_name);
                if use_unchecked {
                    stats.bounds_checks_elided += 1;
                }
                let mut loop_stmts = Vec::with_capacity(1 + body.stmts.len());
                loop_stmts.push(Stmt::Let {
                    mutable: false,
                    name: var.clone(),
                    ty: None,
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
                lower_ergo_operands(
                    [&mut *start, end].map(|e| (e, Role::Value)),
                    table_names,
                    locals,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut child_sb = safe_bounds.clone();
                child_sb.hide(var);
                if matches!(start, Expr::IntLit(0, _)) {
                    if let Expr::MethodCall {
                        receiver, method, ..
                    } = &*end
                    {
                        if method == "len" && !safe_bounds.resizes(body, end, receiver) {
                            child_sb.indices.insert(var.clone(), receiver.clone());
                        }
                    }
                }
                let hidden = bind(&mut locals.vars, [(var.clone(), Some(TypeExpr::U64))]);
                lower_ergo_block(body, table_names, locals, &mut child_sb, counter, stats);
                unbind(&mut locals.vars, hidden);
                out.extend(hoist);
                out.push(stmt);
                if safe_bounds.presize {
                    presize_fill(&mut out, safe_bounds, stats);
                }
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                lower_ergo_operands(
                    [&mut *start, end].map(|e| (e, Role::Value)),
                    table_names,
                    locals,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut child_sb = safe_bounds.clone();
                child_sb.hide(var);
                let hidden = bind(&mut locals.vars, [(var.clone(), Some(TypeExpr::U64))]);
                lower_ergo_block(body, table_names, locals, &mut child_sb, counter, stats);
                unbind(&mut locals.vars, hidden);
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
                    locals,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut sb1 = safe_bounds.clone();
                lower_ergo_block(then_blk, table_names, locals, &mut sb1, counter, stats);
                if let Some(eb) = else_blk {
                    let mut sb2 = safe_bounds.clone();
                    lower_ergo_block(eb, table_names, locals, &mut sb2, counter, stats);
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::While { cond, body, .. } => {
                lower_ergo_in_place(cond, table_names, locals, safe_bounds, counter, stats);
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, locals, &mut sb, counter, stats);
                out.push(stmt);
                if safe_bounds.presize {
                    presize_fill(&mut out, safe_bounds, stats);
                }
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, locals, &mut sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                lower_ergo_expr(
                    v,
                    table_names,
                    locals,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value: None, .. }
            | Stmt::Fail { message: None, .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => out.push(stmt),
        }
    }
    if let Some(tail) = &mut blk.tail {
        let mut hoist = Vec::new();
        lower_ergo_expr(
            tail,
            table_names,
            locals,
            safe_bounds,
            &mut hoist,
            counter,
            stats,
        );
        out.extend(hoist);
    }
    unbind(&mut locals.vars, hidden);
    blk.stmts = out;
}

// ============================================================================
// PART 0B: ZERO-COST STATIC `trait` / `impl` MONOMORPHIZATION (`0 ns`, NO VTABLES!)
