use super::*;
use crate::opt::concurrent::collect_free_vars_expr;
use crate::opt::egraph::{
    collect_expr_mutated_vars, collect_loop_mutated_vars, collect_stmt_mutated_vars, MutatedVars,
};
use crate::verify::effects::collect_expr_calls;
use crate::verify::expr_ty::{builtin_method_ty, DeclaredTypes};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

// ============================================================================

type VarTys = BTreeMap<String, TypeExpr>;

/// The functions that a pass makes out of closures, and the types that they and the module declare.
struct Helpers {
    types: DeclaredTypes,
    fns: Vec<FnDef>,
}

impl Helpers {
    fn new(types: DeclaredTypes) -> Self {
        let fns = Vec::new();
        Helpers { types, fns }
    }

    fn push(&mut self, f: FnDef) {
        self.types.record_fn(&f);
        self.fns.push(f);
    }

    fn ty_of(&self, e: &Expr, var_tys: &VarTys) -> Option<TypeExpr> {
        let var = |name: &str| var_tys.get(name).cloned().map(Some);
        let ty = self.types.expr_ty(e, &var)?;
        Some(match self.types.resolve(&ty) {
            // A variable that holds it can get another variant.
            TypeExpr::Typestate(name, _) if matches!(e, Expr::VariantLit { .. }) => {
                TypeExpr::Named(name.clone())
            }
            ty => ty.clone(),
        })
    }

    /// The variables that `pattern` binds in a `match` on `scrutinee`, and their types.
    fn pattern_vars<'p>(
        &self,
        pattern: &'p Pattern,
        scrutinee: &'p Expr,
        var_tys: &VarTys,
    ) -> Vec<(&'p str, Option<TypeExpr>)> {
        let var = |name: &str| var_tys.get(name).cloned().map(Some);
        self.types.pattern_vars(pattern, scrutinee, &var)
    }

    /// The variables of a handler of an operation of `effect`, and their types.
    fn handler_vars(&self, effect: &str, arm: &HandlerArm) -> Vec<(String, Option<TypeExpr>)> {
        let op = self.types.effect_op(effect, &arm.op_name);
        let ty = |nth: usize| op.and_then(|op| Some(op.params.get(nth)?.ty.clone()));
        let params = arm.params.iter().cloned().enumerate();
        params.map(|(nth, name)| (name, ty(nth))).collect()
    }

    /// The variables that hold the values of `captures` from statement `at` on. A closure reads
    /// them where it is made, but a helper gets them where the closure is called. So a variable
    /// that `changes` until then has its value in another one. The drop pass frees nothing that
    /// has two names, so the other variables stay as they are.
    #[allow(clippy::too_many_arguments)]
    fn keep_captures(
        &self,
        captures: &[String],
        (at, changes): (usize, &LastChanges),
        prefix: &str,
        span: Span,
        locals: &mut BTreeSet<String>,
        var_tys: &mut VarTys,
        out: &mut Vec<Stmt>,
    ) -> Vec<String> {
        let keep = |captured: &String| {
            let ty = var_tys.get(captured).cloned();
            let in_place = !ty.as_ref().is_some_and(|ty| self.types.is_container(ty));
            if !changes.after(at, captured, in_place) {
                return captured.clone();
            }
            let name = format!("{prefix}{captured}");
            locals.insert(name.clone());
            bind_ty(var_tys, &name, ty.clone());
            out.push(Stmt::Let {
                mutable: false,
                name: name.clone(),
                ty,
                value: Expr::Var(captured.clone(), span),
                span,
            });
            name
        };
        captures.iter().map(keep).collect()
    }

    /// The parameter of a function that was a closure for a captured variable. If the closure
    /// `changes` a value in place, that can be a container that the variable stands for or has in
    /// it. Then the parameter is `mut`, so that the passes after this one see it in the call.
    fn capture(&self, name: &str, ty: Option<TypeExpr>, changes: bool, span: Span) -> Param {
        let ty = ty.unwrap_or(TypeExpr::U64);
        let has_container = matches!(
            self.types.resolve(&ty),
            TypeExpr::Named(_) | TypeExpr::Typestate(..) | TypeExpr::Union(_)
        );
        let mode = if changes && has_container {
            ParamMode::Mut
        } else {
            ParamMode::Read
        };
        Param {
            mode,
            name: name.to_string(),
            ty,
            span,
        }
    }

    /// If `made` makes the vector of a literal and `push` puts the first element in, gives the
    /// vector the type for this element. Both have the span of the literal then. A program that
    /// calls `Vec.new()` and `push` itself gets a vector of words.
    fn retype_literal(&self, made: &mut Stmt, push: &Stmt, var_tys: &mut VarTys) {
        let Stmt::Let {
            name, ty, value, ..
        } = made
        else {
            return;
        };
        let (
            Expr::MethodCall {
                receiver,
                method,
                span: literal,
                ..
            },
            Stmt::ExprStmt {
                expr:
                    Expr::MethodCall {
                        receiver: vector,
                        method: push,
                        args,
                        ..
                    },
                span,
            },
        ) = (value, push)
        else {
            return;
        };
        if (receiver.as_str(), method.as_str(), push.as_str()) != ("Vec", "new", "push")
            || vector != name
            || span != literal
        {
            return;
        }
        let elem = args.first().and_then(|e| self.ty_of(&e.expr, var_tys));
        let ctor = match elem {
            Some(TypeExpr::F64) => "new_f64",
            Some(TypeExpr::Str) => "new_str",
            _ => return,
        };
        *method = ctor.into();
        *ty = builtin_method_ty("Vec", ctor);
        bind_ty(var_tys, name, ty.clone());
    }
}

/// The start of the name of a function that was a closure in a call.
const HOF_HELPER: &str = "__ax_hof_cb_";

/// The start of the name of a function that was a closure in a variable.
pub(crate) const CLOSURE_HELPER: &str = "__ax_closure_";

/// Whether the closure with this `body` changes a value in place.
pub(super) fn changes_in_place(body: &Expr) -> bool {
    let mut changes = LastChanges::default();
    collect_expr_mutated_vars(body, &mut changes);
    !changes.in_place.is_empty()
}

/// The body of a function that was a closure and has these parameters. A closure gives another
/// value to its own variables only, and these are copies of the ones that it captured.
fn closure_block(params: &[Param], body: Expr, span: Span) -> Block {
    Block {
        stmts: own_copies(params, span),
        tail: Some(Box::new(body)),
        span,
    }
}

/// Variables that hold the parameters passed by reference.
fn own_copies(params: &[Param], span: Span) -> Vec<Stmt> {
    let by_reference = params.iter().filter(|p| p.mode == ParamMode::Mut);
    let own = |p: &Param| Stmt::Let {
        mutable: true,
        name: p.name.clone(),
        ty: Some(p.ty.clone()),
        value: Expr::Var(p.name.clone(), span),
        span,
    };
    by_reference.map(own).collect()
}

/// The last statement of a block that changes each variable, for a block that makes closures. The
/// tail of the block comes after the statements.
#[derive(Default)]
struct LastChanges {
    at: usize,
    rebound: BTreeMap<String, usize>,
    in_place: BTreeMap<String, usize>,
}

impl LastChanges {
    fn of(blk: &Block) -> Self {
        let mut changes = LastChanges::default();
        let makes_closure = |stmt: &Stmt| {
            matches!(
                stmt,
                Stmt::Let {
                    value: Expr::Closure { .. },
                    ..
                }
            )
        };
        if blk.stmts.iter().any(makes_closure) {
            for stmt in &blk.stmts {
                collect_stmt_mutated_vars(stmt, &mut changes);
                changes.at += 1;
            }
            if let Some(tail) = &blk.tail {
                collect_expr_mutated_vars(tail, &mut changes);
            }
        }
        changes
    }

    /// Whether a statement after `at` changes `name`, with or without a change `in_place`.
    fn after(&self, at: usize, name: &str, in_place: bool) -> bool {
        let is_after = |last: &BTreeMap<String, usize>| last.get(name).is_some_and(|&n| n > at);
        is_after(&self.rebound) || (in_place && is_after(&self.in_place))
    }
}

impl MutatedVars for LastChanges {
    fn rebound(&mut self, name: &str) {
        self.rebound.insert(name.to_string(), self.at);
    }

    fn changed_in_place(&mut self, name: &str) {
        self.in_place.insert(name.to_string(), self.at);
    }
}

/// Gives `name` the type `ty`, or no type if it is not known.
fn bind_ty(var_tys: &mut VarTys, name: &str, ty: Option<TypeExpr>) {
    match ty {
        Some(ty) => var_tys.insert(name.to_string(), ty),
        None => var_tys.remove(name),
    };
}

/// Makes `name` a variable of type `ty`. It hides a closure with the same name.
fn bind_local<C>(
    name: &str,
    ty: Option<TypeExpr>,
    locals: &mut BTreeSet<String>,
    var_tys: &mut VarTys,
    local_closures: &mut BTreeMap<String, C>,
) {
    locals.insert(name.to_string());
    bind_ty(var_tys, name, ty);
    local_closures.remove(name);
}

/// The start of the name of a call that no engine can run. The reason follows.
pub(crate) const REFUSED_CALL: &str = "__refused: ";

/// Refuses a call of `callee`. The name cannot stay, because a function can have it, too.
fn refuse_call(callee: &mut String, reason: &str) {
    *callee = format!("{REFUSED_CALL}cannot call `{callee}` here: {reason}");
}

/// The closure that `value` is another name for.
fn same_closure<C: Clone>(value: &Expr, local_closures: &BTreeMap<String, C>) -> Option<C> {
    match value {
        Expr::Var(name, _) => local_closures.get(name).cloned(),
        _ => None,
    }
}

/// The variables that the closure with these `params` and this `body` uses.
pub(super) fn free_vars(params: &[String], body: &Expr) -> BTreeSet<String> {
    let bound = params.iter().cloned().collect();
    let mut used = BTreeSet::new();
    collect_free_vars_expr(body, &bound, &mut used);
    used
}

/// The ones of `local_closures` that the closure with these `params` and this `body` runs.
fn callees_of<C: Clone>(
    params: &[String],
    body: &Expr,
    local_closures: &BTreeMap<String, C>,
) -> BTreeMap<String, C> {
    let mut called = BTreeSet::new();
    collect_expr_calls(body, &mut called);
    let called = called.iter().filter_map(|name| name.strip_prefix("fn:"));
    let called = called.filter(|name| params.iter().all(|param| param != name));
    // `v.map(f)` uses `f`.
    let used = free_vars(params, body);
    let names = called.chain(used.iter().map(String::as_str));
    names
        .filter_map(|name| local_closures.get_key_value(name))
        .map(|(name, closure)| (name.clone(), closure.clone()))
        .collect()
}

struct ClosureDefunc {
    counter: usize,
    helpers: Helpers,
    inlined: usize,
    fused_chains: usize,
    module_fns: BTreeMap<String, usize>,
    /// Whether the code was a closure in a variable. Its vector literals were made for parameters
    /// of type `u64`.
    was_closure: bool,
}

enum IterStage {
    Map { param: String, body: Expr },
    Filter { param: String, pred: Expr },
}

enum IterSink {
    Fold {
        init: Box<Expr>,
        acc_var: String,
        elem_var: String,
        body: Box<Expr>,
    },
    Sum,
    Count,
    CollectVec,
}

fn subst_var_expr(e: &Expr, from: &str, to: &str) -> Expr {
    if from == to {
        return e.clone();
    }
    match e {
        Expr::Var(n, sp) if n == from => Expr::Var(to.to_string(), *sp),
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_var_expr(expr, from, to)),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_var_expr(lhs, from, to)),
            rhs: Box::new(subst_var_expr(rhs, from, to)),
            span: *span,
        },
        Expr::FieldAccess { expr, field, span } => Expr::FieldAccess {
            expr: Box::new(subst_var_expr(expr, from, to)),
            field: field.clone(),
            span: *span,
        },
        Expr::Call { callee, args, span } => Expr::Call {
            callee: callee.clone(),
            args: args
                .iter()
                .map(|a| CallArg {
                    mode: a.mode,
                    expr: subst_var_expr(&a.expr, from, to),
                    span: a.span,
                })
                .collect(),
            span: *span,
        },
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => Expr::MethodCall {
            receiver: if receiver == from {
                to.to_string()
            } else {
                receiver.clone()
            },
            method: method.clone(),
            args: args
                .iter()
                .map(|a| CallArg {
                    mode: a.mode,
                    expr: subst_var_expr(&a.expr, from, to),
                    span: a.span,
                })
                .collect(),
            span: *span,
        },
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } => Expr::MethodCallExpr {
            receiver: Box::new(subst_var_expr(receiver, from, to)),
            method: method.clone(),
            args: args
                .iter()
                .map(|a| CallArg {
                    mode: a.mode,
                    expr: subst_var_expr(&a.expr, from, to),
                    span: a.span,
                })
                .collect(),
            span: *span,
        },
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            span,
        } if then_blk.stmts.is_empty() && else_blk.stmts.is_empty() => Expr::IfExpr {
            cond: Box::new(subst_var_expr(cond, from, to)),
            then_blk: Block {
                stmts: Vec::new(),
                tail: then_blk
                    .tail
                    .as_ref()
                    .map(|t| Box::new(subst_var_expr(t, from, to))),
                span: then_blk.span,
            },
            else_blk: Block {
                stmts: Vec::new(),
                tail: else_blk
                    .tail
                    .as_ref()
                    .map(|t| Box::new(subst_var_expr(t, from, to))),
                span: else_blk.span,
            },
            span: *span,
        },
        Expr::Declassify { expr, span } => Expr::Declassify {
            expr: Box::new(subst_var_expr(expr, from, to)),
            span: *span,
        },
        Expr::Sanitize { expr, span } => Expr::Sanitize {
            expr: Box::new(subst_var_expr(expr, from, to)),
            span: *span,
        },
        Expr::Closure { params, .. } if params.iter().any(|p| p == from) => e.clone(),
        Expr::Closure { params, body, span } => Expr::Closure {
            params: params.clone(),
            body: Box::new(subst_var_expr(body, from, to)),
            span: *span,
        },
        _ => {
            let mut free = BTreeSet::new();
            collect_free_vars_expr(e, &BTreeSet::new(), &mut free);
            if !free.contains(from) {
                return e.clone();
            }
            let span = e.span();
            e.clone().in_block(vec![Stmt::Let {
                mutable: false,
                name: from.to_string(),
                ty: None,
                value: Expr::Var(to.to_string(), span),
                span,
            }])
        }
    }
}

/// Extract a fusable `Vec` iterator chain (`v.filter(...).map(...).fold(...)`,
/// `v.filter(...).map(...).sum()`, `v.map(...).filter(...).map(...)`, etc.) into
/// `(source_vec_expr, ordered_stages, terminal_sink, span)`.
fn extract_iter_chain(expr: &Expr) -> Option<(Expr, Vec<IterStage>, IterSink, Span)> {
    let Expr::MethodCallExpr {
        receiver,
        method,
        args,
        span,
    } = expr
    else {
        return None;
    };
    let mut stages_rev: Vec<IterStage> = Vec::new();
    let sink = match (method.as_str(), args.as_slice()) {
        (
            "fold",
            [init_arg, CallArg {
                expr: Expr::Closure { params, body, .. },
                ..
            }],
        ) if params.len() == 2 => IterSink::Fold {
            init: Box::new(init_arg.expr.clone()),
            acc_var: params[0].clone(),
            elem_var: params[1].clone(),
            body: body.clone(),
        },
        ("sum", []) => IterSink::Sum,
        ("count", []) => IterSink::Count,
        ("collect", []) => IterSink::CollectVec,
        (
            "map",
            [CallArg {
                expr: Expr::Closure { params, body, .. },
                ..
            }],
        ) if params.len() == 1 => {
            stages_rev.push(IterStage::Map {
                param: params[0].clone(),
                body: (**body).clone(),
            });
            IterSink::CollectVec
        }
        (
            "filter",
            [CallArg {
                expr: Expr::Closure { params, body, .. },
                ..
            }],
        ) if params.len() == 1 => {
            stages_rev.push(IterStage::Filter {
                param: params[0].clone(),
                pred: (**body).clone(),
            });
            IterSink::CollectVec
        }
        _ => return None,
    };

    let mut cur: &Expr = receiver;
    let source_expr = loop {
        match cur {
            Expr::MethodCallExpr {
                receiver: inner,
                method: m,
                args: a,
                ..
            } => match (m.as_str(), a.as_slice()) {
                (
                    "map",
                    [CallArg {
                        expr: Expr::Closure { params, body, .. },
                        ..
                    }],
                ) if params.len() == 1 => {
                    stages_rev.push(IterStage::Map {
                        param: params[0].clone(),
                        body: (**body).clone(),
                    });
                    cur = inner;
                }
                (
                    "filter",
                    [CallArg {
                        expr: Expr::Closure { params, body, .. },
                        ..
                    }],
                ) if params.len() == 1 => {
                    stages_rev.push(IterStage::Filter {
                        param: params[0].clone(),
                        pred: (**body).clone(),
                    });
                    cur = inner;
                }
                _ => return None,
            },
            Expr::MethodCall {
                receiver: root_name,
                method: m,
                args: a,
                span: root_sp,
            } => match (root_name.as_str(), m.as_str(), a.as_slice()) {
                ("Range", "new", [_, _]) => {
                    break cur.clone();
                }
                (
                    _,
                    "map",
                    [CallArg {
                        expr: Expr::Closure { params, body, .. },
                        ..
                    }],
                ) if params.len() == 1 => {
                    stages_rev.push(IterStage::Map {
                        param: params[0].clone(),
                        body: (**body).clone(),
                    });
                    break Expr::Var(root_name.clone(), *root_sp);
                }
                (
                    _,
                    "filter",
                    [CallArg {
                        expr: Expr::Closure { params, body, .. },
                        ..
                    }],
                ) if params.len() == 1 => {
                    stages_rev.push(IterStage::Filter {
                        param: params[0].clone(),
                        pred: (**body).clone(),
                    });
                    break Expr::Var(root_name.clone(), *root_sp);
                }
                _ => return None,
            },
            _ => return None,
        }
    };

    let is_range = matches!(
        &source_expr,
        Expr::MethodCall { receiver, method, args, .. }
            if receiver == "Range" && method == "new" && args.len() == 2
    );
    if !is_range
        && (stages_rev.is_empty() || (stages_rev.len() < 2 && matches!(sink, IterSink::CollectVec)))
    {
        return None;
    }
    stages_rev.reverse();
    Some((source_expr, stages_rev, sink, *span))
}

const MERGED: &str = "__merged_";

/// `method`, and whether it is a stage that `mark_merged_stages` marked.
pub(crate) fn merged_stage(method: &str) -> (&str, bool) {
    match method.strip_prefix(MERGED) {
        Some(method) => (method, true),
        None => (method, false),
    }
}

/// Marks each `map` and `filter` that is merged into the next stage of its chain, so that a
/// native program makes no vector for it. The interpreter runs the stages one by one, and must
/// not count these vectors in `Mem.live_allocs()`.
pub(crate) fn mark_merged_stages(m: &mut Module) {
    map_module_types(m, &MergedStages);
}

struct MergedStages;

impl Rewrite for MergedStages {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr {
        ty.clone()
    }

    fn expr(&self, chain: &mut Expr) {
        if extract_iter_chain(chain).is_none() {
            return;
        }
        let mut stage = chain;
        while let Expr::MethodCallExpr { receiver, .. } = stage {
            stage = receiver;
            if let Expr::MethodCallExpr { method, .. } | Expr::MethodCall { method, .. } = stage {
                method.insert_str(0, MERGED);
            }
        }
    }
}

fn build_fused_stage_stmts(
    stages: &[IterStage],
    cur_var: &str,
    chain_id: usize,
    stage_idx: usize,
    sink_stmt: Stmt,
    span: Span,
) -> Vec<Stmt> {
    let Some((first, rest)) = stages.split_first() else {
        return vec![sink_stmt];
    };
    match first {
        IterStage::Map { param, body } => {
            let next_var = format!("__fuse_v_{}_{}", chain_id, stage_idx + 1);
            let mapped = subst_var_expr(body, param, cur_var);
            let mut stmts = vec![Stmt::Let {
                mutable: false,
                name: next_var.clone(),
                ty: Some(TypeExpr::U64),
                value: mapped,
                span,
            }];
            stmts.extend(build_fused_stage_stmts(
                rest,
                &next_var,
                chain_id,
                stage_idx + 1,
                sink_stmt,
                span,
            ));
            stmts
        }
        IterStage::Filter { param, pred } => {
            let cond = subst_var_expr(pred, param, cur_var);
            let inner_stmts =
                build_fused_stage_stmts(rest, cur_var, chain_id, stage_idx + 1, sink_stmt, span);
            vec![Stmt::If {
                cond,
                then_blk: Block {
                    stmts: inner_stmts,
                    tail: None,
                    span,
                },
                else_blk: None,
                span,
            }]
        }
    }
}

/// A closure in a variable. Its parameters have the types that a call gives to them, so a helper
/// is made by the first call with some types, and not before.
struct LocalClosure {
    params: Vec<String>,
    body: Expr,
    span: Span,
    /// The variables around the closure that a helper needs, and their types.
    captures: Vec<(String, Option<TypeExpr>)>,
    /// The variables that hold the values of `captures`.
    kept: Vec<String>,
    /// Whether the body, or one of `callees`, changes a value in place.
    changes: bool,
    /// The closures around this one that the body calls.
    callees: LocalClosureMap,
    /// The names of the helpers that calls made, by the types of the parameters.
    helpers: RefCell<HashMap<Vec<TypeExpr>, String>>,
}

type LocalClosureMap = BTreeMap<String, Rc<LocalClosure>>;

enum HofArg {
    /// Concrete synthesized helper function `(caps..., fn_params...) -> ret`
    Helper {
        helper_fn: String,
        captures: Vec<CallArg>,
        arity: usize,
    },
    /// Direct top-level module function reference (`double`, `is_even`, etc.)
    FnRef { target_fn: String, arity: usize },
}

fn subst_hof_expr(e: &mut Expr, fn_subst: &BTreeMap<String, HofArg>) {
    match e {
        Expr::Call { callee, args, .. } => {
            for a in args.iter_mut() {
                subst_hof_expr(&mut a.expr, fn_subst);
            }
            if let Some(harg) = fn_subst.get(callee) {
                match harg {
                    HofArg::FnRef { target_fn, .. } => {
                        *callee = target_fn.clone();
                    }
                    HofArg::Helper {
                        helper_fn,
                        captures,
                        ..
                    } => {
                        *callee = helper_fn.clone();
                        args.splice(0..0, captures.iter().cloned());
                    }
                }
            }
        }
        Expr::MethodCall {
            method, args, span, ..
        } => {
            for a in args.iter_mut() {
                subst_hof_expr(&mut a.expr, fn_subst);
            }
            if matches!(
                method.as_str(),
                "map" | "filter" | "fold" | "any" | "all" | "find"
            ) {
                let cidx = if method == "fold" { 1 } else { 0 };
                if let Some(carg) = args.get_mut(cidx) {
                    if let Expr::Var(vn, vsp) = &carg.expr {
                        if let Some(harg) = fn_subst.get(vn) {
                            let s = *vsp;
                            match harg {
                                HofArg::FnRef { target_fn, arity } => {
                                    let ps: Vec<String> =
                                        (0..*arity).map(|i| format!("__hp_{i}")).collect();
                                    let cargs = ps
                                        .iter()
                                        .map(|p| CallArg {
                                            mode: ParamMode::Read,
                                            expr: Expr::Var(p.clone(), s),
                                            span: s,
                                        })
                                        .collect();
                                    carg.expr = Expr::Closure {
                                        params: ps,
                                        body: Box::new(Expr::Call {
                                            callee: target_fn.clone(),
                                            args: cargs,
                                            span: s,
                                        }),
                                        span: s,
                                    };
                                }
                                HofArg::Helper {
                                    helper_fn,
                                    captures,
                                    arity,
                                } => {
                                    let ps: Vec<String> =
                                        (0..*arity).map(|i| format!("__hp_{i}")).collect();
                                    let mut cargs = captures.clone();
                                    for p in &ps {
                                        cargs.push(CallArg {
                                            mode: ParamMode::Read,
                                            expr: Expr::Var(p.clone(), s),
                                            span: s,
                                        });
                                    }
                                    carg.expr = Expr::Closure {
                                        params: ps,
                                        body: Box::new(Expr::Call {
                                            callee: helper_fn.clone(),
                                            args: cargs,
                                            span: s,
                                        }),
                                        span: s,
                                    };
                                }
                            }
                        }
                    }
                }
            }
            let _ = span;
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            subst_hof_expr(receiver, fn_subst);
            for a in args.iter_mut() {
                subst_hof_expr(&mut a.expr, fn_subst);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            subst_hof_expr(lhs, fn_subst);
            subst_hof_expr(rhs, fn_subst);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Closure { body: expr, .. } => subst_hof_expr(expr, fn_subst),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            subst_hof_expr(cond, fn_subst);
            subst_hof_block(then_blk, fn_subst);
            subst_hof_block(else_blk, fn_subst);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            subst_hof_expr(scrutinee, fn_subst);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    subst_hof_expr(g, fn_subst);
                }
                subst_hof_expr(&mut a.body, fn_subst);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                subst_hof_expr(v, fn_subst);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                subst_hof_expr(el, fn_subst);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    subst_hof_expr(ex, fn_subst);
                }
            }
        }
        _ => {}
    }
}

fn subst_hof_block(blk: &mut Block, fn_subst: &BTreeMap<String, HofArg>) {
    for st in &mut blk.stmts {
        match st {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => subst_hof_expr(value, fn_subst),
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => subst_hof_expr(v, fn_subst),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                subst_hof_expr(cond, fn_subst);
                subst_hof_block(then_blk, fn_subst);
                if let Some(eb) = else_blk {
                    subst_hof_block(eb, fn_subst);
                }
            }
            Stmt::While { cond, body, .. } => {
                subst_hof_expr(cond, fn_subst);
                subst_hof_block(body, fn_subst);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                subst_hof_expr(start, fn_subst);
                subst_hof_expr(end, fn_subst);
                subst_hof_block(body, fn_subst);
            }
            Stmt::ForIn { iter, body, .. } => {
                subst_hof_expr(iter, fn_subst);
                subst_hof_block(body, fn_subst);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                subst_hof_block(body, fn_subst);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        subst_hof_expr(t, fn_subst);
    }
}

/// Zero-cost compile-time monomorphization of functions accepting `fn(T1, ...) -> Ret` parameters.
fn monomorphize_hof_fns(m: &mut Module) -> usize {
    let mut hof_templates: BTreeMap<String, FnDef> = BTreeMap::new();
    let mut all_fns: BTreeMap<String, usize> = BTreeMap::new();
    for it in &m.items {
        if let Item::Fn(f) = it {
            all_fns.insert(f.name.clone(), f.params.len());
            if f.params.iter().any(|p| p.ty.parse_fn_type().is_some()) {
                hof_templates.insert(f.name.clone(), f.clone());
            }
        }
    }
    if hof_templates.is_empty() {
        return 0;
    }

    #[derive(Clone)]
    struct LocalClosure {
        params: Vec<String>,
        body: Expr,
        captures: Vec<String>,
        /// The variables that hold the values of `captures`.
        kept: Vec<String>,
        /// Whether the body runs another closure in a variable.
        is_nested: bool,
    }

    struct HofMono<'a> {
        templates: &'a BTreeMap<String, FnDef>,
        all_fns: &'a BTreeMap<String, usize>,
        counter: usize,
        helpers: Helpers,
    }

    impl<'a> HofMono<'a> {
        fn captures(
            params: &[String],
            body: &Expr,
            locals: &BTreeSet<String>,
            local_closures: &BTreeMap<String, LocalClosure>,
        ) -> Vec<String> {
            free_vars(params, body)
                .into_iter()
                .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                .collect()
        }

        fn rewrite_expr(
            &mut self,
            e: &mut Expr,
            locals: &BTreeSet<String>,
            var_tys: &VarTys,
            local_closures: &BTreeMap<String, LocalClosure>,
        ) {
            match e {
                Expr::Call { callee, args, span } => {
                    for a in args.iter_mut() {
                        self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                    }
                    let Some(tpl) = self.templates.get(callee.as_str()).cloned() else {
                        return;
                    };
                    if args.len() != tpl.params.len() {
                        return;
                    }
                    let s = *span;
                    let mut fn_subst: BTreeMap<String, HofArg> = BTreeMap::new();
                    let mut non_fn_args: Vec<CallArg> = Vec::new();
                    let mut non_fn_params: Vec<Param> = Vec::new();
                    let mut cap_params: Vec<Param> = Vec::new();
                    let mut cap_args: Vec<CallArg> = Vec::new();

                    for (param, arg) in tpl.params.iter().zip(args.iter()) {
                        if let Some((fparams, fret)) = param.ty.parse_fn_type() {
                            // Resolve closure literal, local closure variable, or named module function
                            let closure_opt = match &arg.expr {
                                Expr::Closure { params, body, .. } => {
                                    let captures =
                                        Self::captures(params, body, locals, local_closures);
                                    Some(LocalClosure {
                                        params: params.clone(),
                                        body: (**body).clone(),
                                        kept: captures.clone(),
                                        captures,
                                        is_nested: !callees_of(params, body, local_closures)
                                            .is_empty(),
                                    })
                                }
                                arg => same_closure(arg, local_closures),
                            };
                            if let Some(closure) = closure_opt {
                                let (cparams, cbody) = (closure.params, closure.body);
                                if closure.is_nested {
                                    let reason = "the closure that it gets runs another closure; \
                                                  make that one in it, or a function out of it";
                                    refuse_call(callee, reason);
                                    return;
                                }
                                let mut kept = closure.kept.iter();
                                if let Some(name) = kept.find(|c| !var_tys.contains_key(*c)) {
                                    let reason = format!(
                                        "the closure that it gets uses `{name}`, and the type of \
                                         that is not known; give the variable a type"
                                    );
                                    refuse_call(callee, &reason);
                                    return;
                                }
                                self.counter += 1;
                                let helper_name = format!("{HOF_HELPER}{}", self.counter);
                                let changes = changes_in_place(&cbody);
                                let mut hparams: Vec<Param> = closure
                                    .captures
                                    .iter()
                                    .zip(&closure.kept)
                                    .map(|(c, kept)| {
                                        let ty = var_tys.get(kept).cloned();
                                        self.helpers.capture(c, ty, changes, s)
                                    })
                                    .collect();
                                let mut caps = Vec::new();
                                for (p, kept) in hparams.iter().zip(closure.kept) {
                                    // `tpl` can have a variable with this name, too.
                                    let cap = format!("__cap_{}_{}", self.counter, p.name);
                                    let arg = |name| CallArg {
                                        mode: p.mode,
                                        ..CallArg::read(Expr::Var(name, s))
                                    };
                                    caps.push(arg(cap.clone()));
                                    cap_args.push(arg(kept));
                                    cap_params.push(Param {
                                        name: cap,
                                        ..p.clone()
                                    });
                                }
                                for (pn, pty) in cparams.iter().zip(fparams.iter()) {
                                    hparams.push(Param {
                                        mode: ParamMode::Read,
                                        name: pn.clone(),
                                        ty: pty.clone(),
                                        span: s,
                                    });
                                }
                                let body = closure_block(&hparams, cbody, s);
                                self.helpers.push(FnDef {
                                    tier: Tier::Shared,
                                    reactive: false,
                                    memo: false,
                                    fast_math: false,
                                    is_priv: false,
                                    origin_module: None,
                                    name: helper_name.clone(),
                                    type_params: Vec::new(),
                                    type_bounds: Vec::new(),
                                    params: hparams,
                                    ret_ty: fret,
                                    uses: Vec::new(),
                                    fails: Vec::new(),
                                    requires: Vec::new(),
                                    ensures_bind: None,
                                    ensures: Vec::new(),
                                    decreases: None,
                                    body,
                                    span: s,
                                });
                                fn_subst.insert(
                                    param.name.clone(),
                                    HofArg::Helper {
                                        helper_fn: helper_name,
                                        captures: caps,
                                        arity: cparams.len(),
                                    },
                                );
                            } else if let Expr::Var(vn, _) = &arg.expr {
                                if let Some(&arity) = self.all_fns.get(vn) {
                                    fn_subst.insert(
                                        param.name.clone(),
                                        HofArg::FnRef {
                                            target_fn: vn.clone(),
                                            arity,
                                        },
                                    );
                                } else {
                                    return;
                                }
                            } else {
                                return;
                            }
                        } else {
                            non_fn_params.push(param.clone());
                            non_fn_args.push(arg.clone());
                        }
                    }

                    self.counter += 1;
                    let spec_name = format!("{}__hof_{}", tpl.name, self.counter);
                    let mut spec = tpl.clone();
                    spec.name = spec_name.clone();
                    spec.params = non_fn_params;
                    spec.params.extend(cap_params);
                    non_fn_args.extend(cap_args);
                    subst_hof_block(&mut spec.body, &fn_subst);
                    self.helpers.push(spec);
                    *callee = spec_name;
                    *args = non_fn_args;
                }
                Expr::Binary { lhs, rhs, .. } => {
                    self.rewrite_expr(lhs, locals, var_tys, local_closures);
                    self.rewrite_expr(rhs, locals, var_tys, local_closures);
                }
                Expr::Unary { expr, .. }
                | Expr::FieldAccess { expr, .. }
                | Expr::TableIndex { key: expr, .. }
                | Expr::Declassify { expr, .. }
                | Expr::Sanitize { expr, .. }
                | Expr::Comptime { expr, .. }
                | Expr::Try { expr, .. }
                | Expr::Old(expr, _) => {
                    self.rewrite_expr(expr, locals, var_tys, local_closures);
                }
                Expr::MethodCall { args, .. } => {
                    for a in args {
                        self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                    }
                }
                Expr::MethodCallExpr { receiver, args, .. } => {
                    self.rewrite_expr(receiver, locals, var_tys, local_closures);
                    for a in args {
                        self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                    }
                }
                Expr::IfExpr {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.rewrite_expr(cond, locals, var_tys, local_closures);
                    self.rewrite_inner(then_blk, None, locals, var_tys, local_closures);
                    self.rewrite_inner(else_blk, None, locals, var_tys, local_closures);
                }
                Expr::Match {
                    scrutinee, arms, ..
                } => {
                    self.rewrite_expr(scrutinee, locals, var_tys, local_closures);
                    for a in arms {
                        let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
                        let mut closures = local_closures.clone();
                        let vars = self.helpers.pattern_vars(&a.pattern, scrutinee, &var_tys);
                        for (name, ty) in vars {
                            bind_local(name, ty, &mut locals, &mut var_tys, &mut closures);
                        }
                        for e in a.guard.iter_mut().chain([&mut a.body]) {
                            self.rewrite_expr(e, &locals, &var_tys, &closures);
                        }
                    }
                }
                Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                    for (_, v) in fields {
                        self.rewrite_expr(v, locals, var_tys, local_closures);
                    }
                }
                Expr::VecLit { elems, .. } => {
                    for el in elems {
                        self.rewrite_expr(el, locals, var_tys, local_closures);
                    }
                }
                Expr::FormatStr { parts, .. } => {
                    for part in parts {
                        if let FormatPart::Expr(e) = part {
                            self.rewrite_expr(e, locals, var_tys, local_closures);
                        }
                    }
                }
                Expr::TierRpc { body, .. } => {
                    self.rewrite_inner(body, None, locals, var_tys, local_closures);
                }
                Expr::Handle {
                    body, effect, arms, ..
                } => {
                    self.rewrite_expr(body, locals, var_tys, local_closures);
                    for a in arms {
                        let vars = self.helpers.handler_vars(effect, a);
                        self.rewrite_body(&mut a.body, vars, locals, var_tys, local_closures);
                    }
                }
                // Each call decides the types of the parameters.
                Expr::Closure { params, body, .. } => {
                    let vars = params.iter().map(|name| (name.clone(), None)).collect();
                    self.rewrite_body(body, vars, locals, var_tys, local_closures);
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

        /// `rewrite_expr` for a `body` that has the variables `bound`, too.
        fn rewrite_body(
            &mut self,
            body: &mut Expr,
            bound: Vec<(String, Option<TypeExpr>)>,
            locals: &BTreeSet<String>,
            var_tys: &VarTys,
            local_closures: &BTreeMap<String, LocalClosure>,
        ) {
            let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
            let mut closures = local_closures.clone();
            for (name, ty) in bound {
                bind_local(&name, ty, &mut locals, &mut var_tys, &mut closures);
            }
            self.rewrite_expr(body, &locals, &var_tys, &closures);
        }

        /// `rewrite_block` for a block in the one with these variables, and with a variable
        /// `bound` of its own.
        fn rewrite_inner(
            &mut self,
            blk: &mut Block,
            bound: Option<(&str, Option<TypeExpr>)>,
            locals: &BTreeSet<String>,
            var_tys: &VarTys,
            local_closures: &BTreeMap<String, LocalClosure>,
        ) {
            let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
            let mut closures = local_closures.clone();
            if let Some((name, ty)) = bound {
                bind_local(name, ty, &mut locals, &mut var_tys, &mut closures);
            }
            self.rewrite_block(blk, &mut locals, &mut var_tys, &mut closures);
        }

        fn rewrite_block(
            &mut self,
            blk: &mut Block,
            locals: &mut BTreeSet<String>,
            var_tys: &mut VarTys,
            local_closures: &mut BTreeMap<String, LocalClosure>,
        ) {
            let changes = LastChanges::of(blk);
            let mut stmts = Vec::with_capacity(blk.stmts.len());
            for (at, mut st) in std::mem::take(&mut blk.stmts).into_iter().enumerate() {
                match &mut st {
                    Stmt::Let {
                        name,
                        ty,
                        value,
                        span,
                        ..
                    } => {
                        if let Expr::Closure { params, body, .. } = value {
                            let unknown = params.iter().map(|name| (name.clone(), None)).collect();
                            self.rewrite_body(body, unknown, locals, var_tys, local_closures);
                            let captures = Self::captures(params, body, locals, local_closures);
                            let is_nested = !callees_of(params, body, local_closures).is_empty();
                            self.counter += 1;
                            let prefix = format!("__hof_captured_{}_", self.counter);
                            let kept = self.helpers.keep_captures(
                                &captures,
                                (at, &changes),
                                &prefix,
                                *span,
                                locals,
                                var_tys,
                                &mut stmts,
                            );
                            let closure = LocalClosure {
                                params: params.clone(),
                                body: (**body).clone(),
                                captures,
                                kept,
                                is_nested,
                            };
                            local_closures.insert(name.clone(), closure);
                        } else if let Some(closure) = same_closure(value, local_closures) {
                            local_closures.insert(name.clone(), closure);
                        } else {
                            self.rewrite_expr(value, locals, var_tys, local_closures);
                            locals.insert(name.clone());
                            local_closures.remove(name);
                        }
                        let ty = ty.clone().or_else(|| self.helpers.ty_of(value, var_tys));
                        bind_ty(var_tys, name, ty);
                    }
                    Stmt::Assign { target, value, .. } => {
                        match target {
                            LValue::Index { index: at, .. }
                            | LValue::TableField { key: at, .. } => {
                                self.rewrite_expr(at, locals, var_tys, local_closures);
                            }
                            LValue::Var(..) | LValue::Field { .. } => {}
                        }
                        self.rewrite_expr(value, locals, var_tys, local_closures);
                    }
                    Stmt::ExprStmt { expr: v, .. }
                    | Stmt::Return { value: Some(v), .. }
                    | Stmt::Fail {
                        message: Some(v), ..
                    } => {
                        self.rewrite_expr(v, locals, var_tys, local_closures);
                    }
                    Stmt::If {
                        cond,
                        then_blk,
                        else_blk,
                        ..
                    } => {
                        self.rewrite_expr(cond, locals, var_tys, local_closures);
                        self.rewrite_inner(then_blk, None, locals, var_tys, local_closures);
                        if let Some(eb) = else_blk {
                            self.rewrite_inner(eb, None, locals, var_tys, local_closures);
                        }
                    }
                    // Native code does not run the invariants.
                    Stmt::While { cond, body, .. } => {
                        self.rewrite_expr(cond, locals, var_tys, local_closures);
                        self.rewrite_inner(body, None, locals, var_tys, local_closures);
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
                        self.rewrite_expr(start, locals, var_tys, local_closures);
                        self.rewrite_expr(end, locals, var_tys, local_closures);
                        let var = Some((var.as_str(), Some(TypeExpr::U64)));
                        self.rewrite_inner(body, var, locals, var_tys, local_closures);
                    }
                    Stmt::ForIn {
                        var, iter, body, ..
                    } => {
                        self.rewrite_expr(iter, locals, var_tys, local_closures);
                        let var = Some((var.as_str(), None));
                        self.rewrite_inner(body, var, locals, var_tys, local_closures);
                    }
                    Stmt::Parallel { body, .. }
                    | Stmt::Spawn { body, .. }
                    | Stmt::Arena { body, .. } => {
                        self.rewrite_inner(body, None, locals, var_tys, local_closures);
                    }
                    Stmt::Return { value: None, .. }
                    | Stmt::Fail { message: None, .. }
                    | Stmt::Break(_)
                    | Stmt::Continue(_) => {}
                }
                stmts.push(st);
            }
            blk.stmts = stmts;
            if let Some(t) = &mut blk.tail {
                self.rewrite_expr(t, locals, var_tys, local_closures);
            }
        }
    }

    let mut hm = HofMono {
        templates: &hof_templates,
        all_fns: &all_fns,
        counter: 0,
        helpers: Helpers::new(DeclaredTypes::of(m)),
    };
    for it in &mut m.items {
        match it {
            Item::Fn(f) if !hof_templates.contains_key(&f.name) => {
                let mut locals = BTreeSet::new();
                let mut var_tys = BTreeMap::new();
                for p in &f.params {
                    locals.insert(p.name.clone());
                    var_tys.insert(p.name.clone(), p.ty.clone());
                }
                let mut local_closures = BTreeMap::new();
                hm.rewrite_block(&mut f.body, &mut locals, &mut var_tys, &mut local_closures);
            }
            Item::Test(t) => {
                let mut locals = BTreeSet::new();
                let mut var_tys = BTreeMap::new();
                let mut local_closures = BTreeMap::new();
                hm.rewrite_block(&mut t.body, &mut locals, &mut var_tys, &mut local_closures);
            }
            _ => {}
        }
    }
    let created = hm.helpers.fns.len();
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if hof_templates.contains_key(&f.name)));
    for gf in hm.helpers.fns {
        m.items.push(Item::Fn(gf));
    }
    created
}

pub(super) fn defunctionalize_vec_closures(m: &mut Module, stats: &mut MonoStats) {
    let hof_created = monomorphize_hof_fns(m);
    let mut module_fns: BTreeMap<String, usize> = BTreeMap::new();
    for it in &m.items {
        if let Item::Fn(f) = it {
            module_fns.insert(f.name.clone(), f.params.len());
        }
    }
    let mut df = ClosureDefunc {
        counter: 0,
        helpers: Helpers::new(DeclaredTypes::of(m)),
        inlined: hof_created,
        fused_chains: 0,
        module_fns,
        was_closure: false,
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                df.was_closure = f.name.starts_with(HOF_HELPER);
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
    stats.iterator_chains_fused = df.fused_chains;
    for gf in df.helpers.fns {
        m.items.push(Item::Fn(gf));
    }
}

impl ClosureDefunc {
    /// The function that runs `closure` on arguments of the types `arg_tys`.
    fn helper_of(&mut self, closure: &LocalClosure, arg_tys: Vec<TypeExpr>) -> String {
        if let Some(name) = closure.helpers.borrow().get(&arg_tys) {
            return name.clone();
        }
        self.counter += 1;
        let name = format!("{CLOSURE_HELPER}{}", self.counter);
        let span = closure.span;
        let mut params = self.captures(closure);
        let mut var_tys = VarTys::new();
        for (name, ty) in &closure.captures {
            bind_ty(&mut var_tys, name, ty.clone());
        }
        for (name, ty) in closure.params.iter().zip(&arg_tys) {
            params.push(Param {
                mode: ParamMode::Read,
                name: name.clone(),
                ty: ty.clone(),
                span,
            });
            var_tys.insert(name.clone(), ty.clone());
        }
        let locals = params.iter().map(|p| p.name.clone()).collect();
        let mut body = closure.body.clone();
        let around = std::mem::replace(&mut self.was_closure, true);
        self.rewrite_expr(&mut body, &locals, &var_tys, &closure.callees);
        self.was_closure = around;
        let ret_ty = self.helpers.ty_of(&body, &var_tys);
        let body = closure_block(&params, body, span);
        self.helpers.push(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_priv: false,
            origin_module: None,
            name: name.clone(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params,
            ret_ty: ret_ty.unwrap_or(TypeExpr::U64),
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body,
            span,
        });
        closure.helpers.borrow_mut().insert(arg_tys, name.clone());
        name
    }

    /// The parameters of a helper of `closure` for what it captures.
    fn captures(&self, closure: &LocalClosure) -> Vec<Param> {
        let capture = |(name, ty): &(String, Option<TypeExpr>)| {
            let (changes, span) = (closure.changes, closure.span);
            self.helpers.capture(name, ty.clone(), changes, span)
        };
        closure.captures.iter().map(capture).collect()
    }

    /// Rewrites the `body` of a closure that a pipeline runs on words.
    fn rewrite_stage(
        &mut self,
        params: &[&String],
        body: &mut Expr,
        locals: &BTreeSet<String>,
        var_tys: &VarTys,
        local_closures: &LocalClosureMap,
    ) {
        let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
        let mut closures = local_closures.clone();
        for param in params {
            let ty = Some(TypeExpr::U64);
            bind_local(param, ty, &mut locals, &mut var_tys, &mut closures);
        }
        let _ = self.rewrite_expr(body, &locals, &var_tys, &closures);
    }

    fn rewrite_block(
        &mut self,
        blk: &mut Block,
        locals: &mut BTreeSet<String>,
        var_tys: &mut BTreeMap<String, TypeExpr>,
        local_closures: &mut LocalClosureMap,
    ) {
        let changes = LastChanges::of(blk);
        let mut kept_stmts = Vec::with_capacity(blk.stmts.len());
        for (at, mut stmt) in std::mem::take(&mut blk.stmts).into_iter().enumerate() {
            match &mut stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    // First-class local capturing closure: `let f = |x, y| x * scale + y + bias;`
                    if let Expr::Closure { params, body, .. } = value {
                        let callees = callees_of(params, body, local_closures);
                        let mut used = free_vars(params, body);
                        used.retain(|v| locals.contains(v) && !local_closures.contains_key(v));
                        used.extend(callees.values().flat_map(|f| f.kept.iter().cloned()));
                        let used: Vec<String> = used.into_iter().collect();

                        self.counter += 1;
                        self.inlined += 1;
                        let ty_of = |name: &String| var_tys.get(name).cloned();
                        let captures = used.iter().map(|v| (v.clone(), ty_of(v))).collect();
                        let kept = self.helpers.keep_captures(
                            &used,
                            (at, &changes),
                            &format!("__captured_{}_", self.counter),
                            *span,
                            locals,
                            var_tys,
                            &mut kept_stmts,
                        );
                        let closure = LocalClosure {
                            params: std::mem::take(params),
                            body: (**body).clone(),
                            span: *span,
                            captures,
                            kept,
                            changes: changes_in_place(body) || callees.values().any(|f| f.changes),
                            callees,
                            helpers: RefCell::default(),
                        };
                        bind_ty(var_tys, name, None);
                        local_closures.insert(name.clone(), Rc::new(closure));
                        continue; // Erase zero-cost closure binding!
                    }
                    if let Some(closure) = same_closure(value, local_closures) {
                        bind_ty(var_tys, name, None);
                        local_closures.insert(name.clone(), closure);
                        continue;
                    }

                    let produced_vec = self.rewrite_expr(value, locals, var_tys, local_closures);
                    if produced_vec && ty.is_none() {
                        *ty = Some(TypeExpr::Named("Vec".into()));
                    }
                    let ty = ty.clone().or_else(|| self.helpers.ty_of(value, var_tys));
                    bind_local(name, ty, locals, var_tys, local_closures);
                }
                Stmt::Assign { target, value, .. } => {
                    match target {
                        LValue::Index { index: at, .. } | LValue::TableField { key: at, .. } => {
                            let _ = self.rewrite_expr(at, locals, var_tys, local_closures);
                        }
                        LValue::Var(..) | LValue::Field { .. } => {}
                    }
                    let _ = self.rewrite_expr(value, locals, var_tys, local_closures);
                }
                Stmt::ExprStmt { expr: value, .. }
                | Stmt::Return {
                    value: Some(value), ..
                }
                | Stmt::Fail {
                    message: Some(value),
                    ..
                } => {
                    let _ = self.rewrite_expr(value, locals, var_tys, local_closures);
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let _ = self.rewrite_expr(cond, locals, var_tys, local_closures);
                    self.rewrite_inner(then_blk, None, locals, var_tys, local_closures);
                    if let Some(eb) = else_blk {
                        self.rewrite_inner(eb, None, locals, var_tys, local_closures);
                    }
                }
                // Native code does not run the invariants.
                Stmt::While { cond, body, .. } => {
                    let _ = self.rewrite_expr(cond, locals, var_tys, local_closures);
                    self.rewrite_inner(body, None, locals, var_tys, local_closures);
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
                    let var = Some((var.as_str(), Some(TypeExpr::U64)));
                    self.rewrite_inner(body, var, locals, var_tys, local_closures);
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    let _ = self.rewrite_expr(iter, locals, var_tys, local_closures);
                    self.rewrite_inner(body, Some((var, None)), locals, var_tys, local_closures);
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => {
                    self.rewrite_inner(body, None, locals, var_tys, local_closures);
                }
                Stmt::Return { value: None, .. }
                | Stmt::Fail { message: None, .. }
                | Stmt::Break(_)
                | Stmt::Continue(_) => {}
            }
            if let (true, Some(made)) = (self.was_closure, kept_stmts.last_mut()) {
                self.helpers.retype_literal(made, &stmt, var_tys);
            }
            kept_stmts.push(stmt);
        }
        blk.stmts = kept_stmts;
        if let Some(t) = &mut blk.tail {
            let _ = self.rewrite_expr(t, locals, var_tys, local_closures);
        }
    }

    /// `rewrite_block` for a block in the one with these variables, and with a variable `bound` of
    /// its own.
    fn rewrite_inner(
        &mut self,
        blk: &mut Block,
        bound: Option<(&str, Option<TypeExpr>)>,
        locals: &BTreeSet<String>,
        var_tys: &VarTys,
        local_closures: &LocalClosureMap,
    ) {
        let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
        let mut local_closures = local_closures.clone();
        if let Some((name, ty)) = bound {
            bind_local(name, ty, &mut locals, &mut var_tys, &mut local_closures);
        }
        self.rewrite_block(blk, &mut locals, &mut var_tys, &mut local_closures);
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn lower_iter_chain(
        &mut self,
        expr: &mut Expr,
        mut src_expr: Expr,
        mut stages: Vec<IterStage>,
        mut sink: IterSink,
        s: Span,
        locals: &BTreeSet<String>,
        var_tys: &BTreeMap<String, TypeExpr>,
        local_closures: &LocalClosureMap,
    ) -> bool {
        {
            let _ = self.rewrite_expr(&mut src_expr, locals, var_tys, local_closures);
            let mut free_captures: BTreeSet<String> = BTreeSet::new();
            for st in &mut stages {
                match st {
                    IterStage::Map { param, body } => {
                        self.rewrite_stage(&[param], body, locals, var_tys, local_closures);
                        let bound: BTreeSet<String> = [param.clone()].into_iter().collect();
                        collect_free_vars_expr(body, &bound, &mut free_captures);
                    }
                    IterStage::Filter { param, pred } => {
                        self.rewrite_stage(&[param], pred, locals, var_tys, local_closures);
                        let bound: BTreeSet<String> = [param.clone()].into_iter().collect();
                        collect_free_vars_expr(pred, &bound, &mut free_captures);
                    }
                }
            }
            if let IterSink::Fold {
                init,
                acc_var,
                elem_var,
                body,
            } = &mut sink
            {
                let _ = self.rewrite_expr(init, locals, var_tys, local_closures);
                let params = [&*acc_var, &*elem_var];
                self.rewrite_stage(&params, body, locals, var_tys, local_closures);
                let bound: BTreeSet<String> =
                    [acc_var.clone(), elem_var.clone()].into_iter().collect();
                collect_free_vars_expr(body, &bound, &mut free_captures);
            }
            let captures: Vec<String> = free_captures
                .into_iter()
                .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                .collect();

            self.counter += 1;
            let chain_id = self.counter;
            self.inlined += stages.len() + usize::from(matches!(sink, IterSink::Fold { .. }));
            self.fused_chains += 1;

            // Determine the variable name holding the final element reaching the sink.
            let v0_name = format!("__fuse_v_{chain_id}_0");
            let mut final_var = v0_name.clone();
            for (idx, st) in stages.iter().enumerate() {
                if matches!(st, IterStage::Map { .. }) {
                    final_var = format!("__fuse_v_{}_{}", chain_id, idx + 1);
                }
            }

            // Zero-allocation Range Iterator Fusion: `(lo..hi).filter(...).map(...).sum()/fold/count/collect`!
            if let Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } = &src_expr
            {
                if receiver == "Range" && method == "new" && args.len() == 2 {
                    let lo_e = args[0].expr.clone();
                    let hi_e = args[1].expr.clone();
                    if matches!(
                        sink,
                        IterSink::Fold { .. } | IterSink::Sum | IterSink::Count
                    ) {
                        let acc_name = format!("__fuse_acc_{chain_id}");
                        let i_name = format!("__fuse_i_{chain_id}");
                        let (init_expr, sink_stmt) = match sink {
                            IterSink::Fold {
                                init,
                                acc_var,
                                elem_var,
                                body,
                            } => {
                                let b1 = subst_var_expr(&body, &elem_var, &final_var);
                                let b2 = subst_var_expr(&b1, &acc_var, &acc_name);
                                (
                                    *init,
                                    Stmt::Assign {
                                        target: LValue::Var(acc_name.clone(), s),
                                        op: AssignOp::Assign,
                                        value: b2,
                                        span: s,
                                    },
                                )
                            }
                            IterSink::Sum => (
                                Expr::IntLit(0, s),
                                Stmt::Assign {
                                    target: LValue::Var(acc_name.clone(), s),
                                    op: AssignOp::AddAssign,
                                    value: Expr::Var(final_var.clone(), s),
                                    span: s,
                                },
                            ),
                            IterSink::Count => (
                                Expr::IntLit(0, s),
                                Stmt::Assign {
                                    target: LValue::Var(acc_name.clone(), s),
                                    op: AssignOp::AddAssign,
                                    value: Expr::IntLit(1, s),
                                    span: s,
                                },
                            ),
                            IterSink::CollectVec => unreachable!(),
                        };
                        let mut loop_body_stmts = vec![Stmt::Let {
                            mutable: false,
                            name: v0_name.clone(),
                            ty: Some(TypeExpr::U64),
                            value: Expr::Var(i_name.clone(), s),
                            span: s,
                        }];
                        loop_body_stmts.extend(build_fused_stage_stmts(
                            &stages, &v0_name, chain_id, 0, sink_stmt, s,
                        ));
                        *expr = Expr::IfExpr {
                            cond: Box::new(Expr::BoolLit(true, s)),
                            then_blk: Block {
                                stmts: vec![
                                    Stmt::Let {
                                        mutable: true,
                                        name: acc_name.clone(),
                                        ty: Some(TypeExpr::U64),
                                        value: init_expr,
                                        span: s,
                                    },
                                    Stmt::ForRange {
                                        var: i_name,
                                        start: lo_e,
                                        end: hi_e,
                                        body: Block {
                                            stmts: loop_body_stmts,
                                            tail: None,
                                            span: s,
                                        },
                                        span: s,
                                    },
                                ],
                                tail: Some(Box::new(Expr::Var(acc_name, s))),
                                span: s,
                            },
                            else_blk: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(Expr::IntLit(0, s))),
                                span: s,
                            },
                            span: s,
                        };
                        return false;
                    }
                    // Range `.collect()` -> helper fn returning preallocated `Vec` (zero intermediate allocs)
                    let fname = format!("__ax_range_fused_collect_{chain_id}");
                    let mut fn_params = vec![
                        Param {
                            mode: ParamMode::Read,
                            name: "__lo".into(),
                            ty: TypeExpr::U64,
                            span: s,
                        },
                        Param {
                            mode: ParamMode::Read,
                            name: "__hi".into(),
                            ty: TypeExpr::U64,
                            span: s,
                        },
                    ];
                    let mut call_args = vec![
                        CallArg {
                            mode: ParamMode::Read,
                            expr: lo_e,
                            span: s,
                        },
                        CallArg {
                            mode: ParamMode::Read,
                            expr: hi_e,
                            span: s,
                        },
                    ];
                    for cap in &captures {
                        let cty = var_tys.get(cap).cloned().unwrap_or(TypeExpr::U64);
                        fn_params.push(Param {
                            mode: ParamMode::Read,
                            name: cap.clone(),
                            ty: cty,
                            span: s,
                        });
                        call_args.push(CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(cap.clone(), s),
                            span: s,
                        });
                    }
                    let sink_stmt = Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: "__fuse_out".into(),
                            method: "push".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(final_var.clone(), s),
                                span: s,
                            }],
                            span: s,
                        },
                        span: s,
                    };
                    let mut loop_body_stmts = vec![Stmt::Let {
                        mutable: false,
                        name: v0_name.clone(),
                        ty: Some(TypeExpr::U64),
                        value: Expr::Var("__i".into(), s),
                        span: s,
                    }];
                    loop_body_stmts.extend(build_fused_stage_stmts(
                        &stages, &v0_name, chain_id, 0, sink_stmt, s,
                    ));
                    let fn_body = Block {
                        stmts: vec![
                            Stmt::Let {
                                mutable: false,
                                name: "__cap".into(),
                                ty: Some(TypeExpr::U64),
                                value: Expr::IfExpr {
                                    cond: Box::new(Expr::Binary {
                                        op: BinOp::Gt,
                                        lhs: Box::new(Expr::Var("__hi".into(), s)),
                                        rhs: Box::new(Expr::Var("__lo".into(), s)),
                                        span: s,
                                    }),
                                    then_blk: Block {
                                        stmts: Vec::new(),
                                        tail: Some(Box::new(Expr::Binary {
                                            op: BinOp::Sub,
                                            lhs: Box::new(Expr::Var("__hi".into(), s)),
                                            rhs: Box::new(Expr::Var("__lo".into(), s)),
                                            span: s,
                                        })),
                                        span: s,
                                    },
                                    else_blk: Block {
                                        stmts: Vec::new(),
                                        tail: Some(Box::new(Expr::IntLit(0, s))),
                                        span: s,
                                    },
                                    span: s,
                                },
                                span: s,
                            },
                            Stmt::Let {
                                mutable: true,
                                name: "__fuse_out".into(),
                                ty: Some(TypeExpr::Named("Vec".into())),
                                value: Expr::MethodCall {
                                    receiver: "Vec".into(),
                                    method: "with_capacity".into(),
                                    args: vec![CallArg {
                                        mode: ParamMode::Read,
                                        expr: Expr::Var("__cap".into(), s),
                                        span: s,
                                    }],
                                    span: s,
                                },
                                span: s,
                            },
                            Stmt::ForRange {
                                var: "__i".into(),
                                start: Expr::Var("__lo".into(), s),
                                end: Expr::Var("__hi".into(), s),
                                body: Block {
                                    stmts: loop_body_stmts,
                                    tail: None,
                                    span: s,
                                },
                                span: s,
                            },
                        ],
                        tail: Some(Box::new(Expr::Var("__fuse_out".into(), s))),
                        span: s,
                    };
                    self.helpers.push(FnDef {
                        tier: Tier::Shared,
                        reactive: false,
                        memo: false,
                        fast_math: false,
                        is_priv: false,
                        origin_module: None,
                        name: fname.clone(),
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
                        body: fn_body,
                        span: s,
                    });
                    *expr = Expr::Call {
                        callee: fname,
                        args: call_args,
                        span: s,
                    };
                    return true;
                }
            }

            // Inline Fold / Sum / Count chains directly at the call site when `src_expr` is a local `Vec`
            // variable so SSA Value-Range Propagation (VRP) sees the Vec's element bounds, proves
            // inner map arithmetic overflow-free (`nuw`), and if-converts `filter` to branchless `Select`!
            if let Expr::Var(ref src_var, _) = src_expr {
                if matches!(
                    sink,
                    IterSink::Fold { .. } | IterSink::Sum | IterSink::Count
                ) {
                    let acc_name = format!("__fuse_acc_{chain_id}");
                    let n_name = format!("__fuse_n_{chain_id}");
                    let i_name = format!("__fuse_i_{chain_id}");
                    let (init_expr, sink_stmt) = match sink {
                        IterSink::Fold {
                            init,
                            acc_var,
                            elem_var,
                            body,
                        } => {
                            let b1 = subst_var_expr(&body, &elem_var, &final_var);
                            let b2 = subst_var_expr(&b1, &acc_var, &acc_name);
                            (
                                *init,
                                Stmt::Assign {
                                    target: LValue::Var(acc_name.clone(), s),
                                    op: AssignOp::Assign,
                                    value: b2,
                                    span: s,
                                },
                            )
                        }
                        IterSink::Sum => (
                            Expr::IntLit(0, s),
                            Stmt::Assign {
                                target: LValue::Var(acc_name.clone(), s),
                                op: AssignOp::AddAssign,
                                value: Expr::Var(final_var.clone(), s),
                                span: s,
                            },
                        ),
                        IterSink::Count => (
                            Expr::IntLit(0, s),
                            Stmt::Assign {
                                target: LValue::Var(acc_name.clone(), s),
                                op: AssignOp::AddAssign,
                                value: Expr::IntLit(1, s),
                                span: s,
                            },
                        ),
                        IterSink::CollectVec => unreachable!(),
                    };
                    let mut loop_body_stmts = vec![Stmt::Let {
                        mutable: false,
                        name: v0_name.clone(),
                        ty: Some(TypeExpr::U64),
                        value: Expr::MethodCall {
                            receiver: src_var.clone(),
                            method: "get_unchecked".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(i_name.clone(), s),
                                span: s,
                            }],
                            span: s,
                        },
                        span: s,
                    }];
                    loop_body_stmts.extend(build_fused_stage_stmts(
                        &stages, &v0_name, chain_id, 0, sink_stmt, s,
                    ));
                    *expr = Expr::IfExpr {
                        cond: Box::new(Expr::BoolLit(true, s)),
                        then_blk: Block {
                            stmts: vec![
                                Stmt::Let {
                                    mutable: true,
                                    name: acc_name.clone(),
                                    ty: Some(TypeExpr::U64),
                                    value: init_expr,
                                    span: s,
                                },
                                Stmt::Let {
                                    mutable: false,
                                    name: n_name.clone(),
                                    ty: Some(TypeExpr::U64),
                                    value: Expr::MethodCall {
                                        receiver: src_var.clone(),
                                        method: "len".into(),
                                        args: Vec::new(),
                                        span: s,
                                    },
                                    span: s,
                                },
                                Stmt::ForRange {
                                    var: i_name,
                                    start: Expr::IntLit(0, s),
                                    end: Expr::Var(n_name, s),
                                    body: Block {
                                        stmts: loop_body_stmts,
                                        tail: None,
                                        span: s,
                                    },
                                    span: s,
                                },
                            ],
                            tail: Some(Box::new(Expr::Var(acc_name, s))),
                            span: s,
                        },
                        else_blk: Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(Expr::IntLit(0, s))),
                            span: s,
                        },
                        span: s,
                    };
                    return false;
                }
            }

            let (fn_name, ret_ty, mut fn_params, mut pre_stmts, sink_stmt, tail_var, returns_vec) =
                match &sink {
                    IterSink::Fold {
                        acc_var,
                        elem_var,
                        body,
                        ..
                    } => {
                        let fname = format!("__ax_vec_fused_fold_{chain_id}");
                        let params = vec![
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
                        let pre = vec![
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
                            Stmt::Let {
                                mutable: true,
                                name: "__fuse_acc".into(),
                                ty: Some(TypeExpr::U64),
                                value: Expr::Var("__init".into(), s),
                                span: s,
                            },
                        ];
                        let b1 = subst_var_expr(body, elem_var, &final_var);
                        let b2 = subst_var_expr(&b1, acc_var, "__fuse_acc");
                        let sstmt = Stmt::Assign {
                            target: LValue::Var("__fuse_acc".into(), s),
                            op: AssignOp::Assign,
                            value: b2,
                            span: s,
                        };
                        (
                            fname,
                            TypeExpr::U64,
                            params,
                            pre,
                            sstmt,
                            "__fuse_acc",
                            false,
                        )
                    }
                    IterSink::Sum | IterSink::Count => {
                        let is_count = matches!(sink, IterSink::Count);
                        let fname = if is_count {
                            format!("__ax_vec_fused_count_{chain_id}")
                        } else {
                            format!("__ax_vec_fused_sum_{chain_id}")
                        };
                        let params = vec![Param {
                            mode: ParamMode::Read,
                            name: "__src".into(),
                            ty: TypeExpr::Named("Vec".into()),
                            span: s,
                        }];
                        let pre = vec![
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
                            Stmt::Let {
                                mutable: true,
                                name: "__fuse_acc".into(),
                                ty: Some(TypeExpr::U64),
                                value: Expr::IntLit(0, s),
                                span: s,
                            },
                        ];
                        let sstmt = Stmt::Assign {
                            target: LValue::Var("__fuse_acc".into(), s),
                            op: AssignOp::AddAssign,
                            value: if is_count {
                                Expr::IntLit(1, s)
                            } else {
                                Expr::Var(final_var.clone(), s)
                            },
                            span: s,
                        };
                        (
                            fname,
                            TypeExpr::U64,
                            params,
                            pre,
                            sstmt,
                            "__fuse_acc",
                            false,
                        )
                    }
                    IterSink::CollectVec => {
                        let fname = format!("__ax_vec_fused_collect_{chain_id}");
                        let params = vec![Param {
                            mode: ParamMode::Read,
                            name: "__src".into(),
                            ty: TypeExpr::Named("Vec".into()),
                            span: s,
                        }];
                        let pre = vec![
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
                            Stmt::Let {
                                mutable: true,
                                name: "__out".into(),
                                ty: Some(TypeExpr::Named("Vec".into())),
                                value: Expr::MethodCall {
                                    receiver: "Vec".into(),
                                    method: "with_capacity".into(),
                                    args: vec![CallArg {
                                        mode: ParamMode::Read,
                                        expr: Expr::Var("__n".into(), s),
                                        span: s,
                                    }],
                                    span: s,
                                },
                                span: s,
                            },
                        ];
                        let sstmt = Stmt::ExprStmt {
                            expr: Expr::MethodCall {
                                receiver: "__out".into(),
                                method: "push".into(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(final_var.clone(), s),
                                    span: s,
                                }],
                                span: s,
                            },
                            span: s,
                        };
                        (
                            fname,
                            TypeExpr::Named("Vec".into()),
                            params,
                            pre,
                            sstmt,
                            "__out",
                            true,
                        )
                    }
                };

            for c in &captures {
                fn_params.push(Param {
                    mode: ParamMode::Read,
                    name: c.clone(),
                    ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                    span: s,
                });
            }

            let mut loop_body_stmts = vec![Stmt::Let {
                mutable: false,
                name: v0_name.clone(),
                ty: Some(TypeExpr::U64),
                value: Expr::MethodCall {
                    receiver: "__src".into(),
                    method: "get_unchecked".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var("__i".into(), s),
                        span: s,
                    }],
                    span: s,
                },
                span: s,
            }];
            loop_body_stmts.extend(build_fused_stage_stmts(
                &stages, &v0_name, chain_id, 0, sink_stmt, s,
            ));

            pre_stmts.push(Stmt::ForRange {
                var: "__i".into(),
                start: Expr::IntLit(0, s),
                end: Expr::Var("__n".into(), s),
                body: Block {
                    stmts: loop_body_stmts,
                    tail: None,
                    span: s,
                },
                span: s,
            });

            self.helpers.push(FnDef {
                tier: Tier::Shared,
                reactive: false,
                memo: false,
                fast_math: false,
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
                    stmts: pre_stmts,
                    tail: Some(Box::new(Expr::Var(tail_var.into(), s))),
                    span: s,
                },
                span: s,
            });

            let mut call_args = vec![CallArg {
                mode: ParamMode::Read,
                expr: src_expr,
                span: s,
            }];
            if let IterSink::Fold { init, .. } = sink {
                call_args.push(CallArg {
                    mode: ParamMode::Read,
                    expr: *init,
                    span: s,
                });
            }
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
            returns_vec
        }
    }

    #[inline(never)]
    fn lower_method_combinator(
        &mut self,
        expr: &mut Expr,
        locals: &BTreeSet<String>,
        var_tys: &BTreeMap<String, TypeExpr>,
        local_closures: &LocalClosureMap,
    ) -> bool {
        if let Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } = expr
        {
            if matches!(
                method.as_str(),
                "map" | "filter" | "fold" | "any" | "all" | "find"
            ) {
                let s = *span;
                // Allow passing a named local capturing closure (`let f = |x| x * k; v.map(f)`)
                // OR a named module function (`v.map(double)`)!
                let closure_arg_idx = if method == "fold" { 1 } else { 0 };
                if let Some(carg) = args.get_mut(closure_arg_idx) {
                    if let Expr::Var(cname, cspan) = &carg.expr {
                        let csp = *cspan;
                        let closure = local_closures.get(cname);
                        let arity = closure.map(|closure| closure.params.len());
                        if let Some(arity) = arity.or(self.module_fns.get(cname).copied()) {
                            let synth_params: Vec<String> =
                                (0..arity).map(|i| format!("__cp_{i}")).collect();
                            let call_args: Vec<CallArg> = synth_params
                                .iter()
                                .map(|p| CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(p.clone(), csp),
                                    span: csp,
                                })
                                .collect();
                            carg.expr = Expr::Closure {
                                params: synth_params,
                                body: Box::new(Expr::Call {
                                    callee: cname.clone(),
                                    args: call_args,
                                    span: csp,
                                }),
                                span: csp,
                            };
                        }
                    }
                }
                if matches!(method.as_str(), "any" | "all" | "find") && args.len() == 1 {
                    let kind = method.clone();
                    if let Expr::Closure { params, body, .. } = &mut args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let params = [&elem_var];
                            self.rewrite_stage(&params, body, locals, var_tys, local_closures);
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> = free
                                .into_iter()
                                .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                                .collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_{}_{}", kind, self.counter);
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
                                    ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                                    span: s,
                                });
                            }
                            let (ret_ty, early_cond, early_val, fallback_val) = match kind.as_str()
                            {
                                "any" => (
                                    TypeExpr::Bool,
                                    (**body).clone(),
                                    Expr::BoolLit(true, s),
                                    Expr::BoolLit(false, s),
                                ),
                                "all" => (
                                    TypeExpr::Bool,
                                    Expr::Unary {
                                        op: UnaryOp::Not,
                                        expr: body.clone(),
                                        span: s,
                                    },
                                    Expr::BoolLit(false, s),
                                    Expr::BoolLit(true, s),
                                ),
                                _ => (
                                    TypeExpr::I64,
                                    (**body).clone(),
                                    Expr::Var(elem_var.clone(), s),
                                    Expr::IntLit(-1, s),
                                ),
                            };
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                fast_math: false,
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
                                    stmts: vec![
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
                                                            method: "get_unchecked".into(),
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
                                                        cond: early_cond,
                                                        then_blk: Block {
                                                            stmts: vec![Stmt::Return {
                                                                value: Some(early_val),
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
                                    tail: Some(Box::new(fallback_val)),
                                    span: s,
                                },
                                span: s,
                            };
                            self.helpers.push(helper);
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
                            return false;
                        }
                    }
                }
                if method == "map" && args.len() == 1 {
                    if let Expr::Closure { params, body, .. } = &mut args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let params = [&elem_var];
                            self.rewrite_stage(&params, body, locals, var_tys, local_closures);
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> = free
                                .into_iter()
                                .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                                .collect();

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
                                    ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                fast_math: false,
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
                                        Stmt::Let {
                                            mutable: true,
                                            name: "__out".into(),
                                            ty: Some(TypeExpr::Named("Vec".into())),
                                            value: Expr::MethodCall {
                                                receiver: "Vec".into(),
                                                method: "with_capacity".into(),
                                                args: vec![CallArg {
                                                    mode: ParamMode::Read,
                                                    expr: Expr::Var("__n".into(), s),
                                                    span: s,
                                                }],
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
                                                            method: "get_unchecked".into(),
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
                            self.helpers.push(helper);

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
                    if let Expr::Closure { params, body, .. } = &mut args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let params = [&elem_var];
                            self.rewrite_stage(&params, body, locals, var_tys, local_closures);
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> = free
                                .into_iter()
                                .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                                .collect();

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
                                    ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                fast_math: false,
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
                            self.helpers.push(helper);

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
                    let mut init_expr = args[0].expr.clone();
                    if let Expr::Closure { params, body, .. } = &mut args[1].expr {
                        if params.len() == 2 {
                            self.rewrite_expr(&mut init_expr, locals, var_tys, local_closures);
                            let acc_var = params[0].clone();
                            let elem_var = params[1].clone();
                            let params = [&acc_var, &elem_var];
                            self.rewrite_stage(&params, body, locals, var_tys, local_closures);
                            let bound: BTreeSet<String> =
                                [acc_var.clone(), elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> = free
                                .into_iter()
                                .filter(|v| locals.contains(v) && !local_closures.contains_key(v))
                                .collect();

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
                                    ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                fast_math: false,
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
                            self.helpers.push(helper);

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
                // A method of another type can have one of these names, too.
                for a in args {
                    self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                }
            }
        }
        false
    }

    /// If `call` runs the newest helper, which is a pipeline with a closure that changes a value in
    /// place, passes what the closure captured as `Helpers::capture` does.
    fn pass_changed_captures(&mut self, call: &mut Expr) {
        let Expr::Call { callee, args, span } = call else {
            return;
        };
        let Some(helper) = self.helpers.fns.pop_if(|f| f.name == *callee) else {
            return;
        };
        let mut changes = LastChanges::default();
        collect_loop_mutated_vars(&helper.body, &mut changes);
        let is_result = |name: &String| matches!(name.as_str(), "__out" | "__fuse_out");
        let changes = !changes.in_place.keys().all(is_result);
        let mut params = Vec::new();
        for (param, arg) in helper.params.into_iter().zip(args) {
            let is_captured = matches!(&arg.expr, Expr::Var(name, _) if *name == param.name);
            let ty = Some(param.ty.clone());
            let captured = self.helpers.capture(&param.name, ty, changes, *span);
            if is_captured && captured.mode == ParamMode::Mut {
                arg.mode = captured.mode;
                params.push(captured);
            } else {
                params.push(param);
            }
        }
        let mut body = helper.body;
        body.stmts.splice(0..0, own_copies(&params, *span));
        self.helpers.fns.push(FnDef {
            params,
            body,
            ..helper
        });
    }

    /// Rewrites chained `Vec` iterator pipelines (fusing into 1 zero-intermediate-allocation loop),
    /// single-stage `v.map/filter/fold(|x| ...)`, AND local capturing closure calls `f(arg0, ...)`.
    /// Returns `true` if the resulting expression returns a `Vec`.
    fn rewrite_expr(
        &mut self,
        expr: &mut Expr,
        locals: &BTreeSet<String>,
        var_tys: &BTreeMap<String, TypeExpr>,
        local_closures: &LocalClosureMap,
    ) -> bool {
        // Zero-Cost Chained Iterator Fusion (`v.filter(...).map(...).fold/sum/collect`)
        if let Some((src_expr, stages, sink, s)) = extract_iter_chain(expr) {
            let gives_vec = self.lower_iter_chain(
                expr,
                src_expr,
                stages,
                sink,
                s,
                locals,
                var_tys,
                local_closures,
            );
            self.pass_changed_captures(expr);
            return gives_vec;
        }

        match expr {
            Expr::MethodCall { method, .. }
                if matches!(
                    method.as_str(),
                    "map" | "filter" | "fold" | "any" | "all" | "find"
                ) =>
            {
                let gives_vec = self.lower_method_combinator(expr, locals, var_tys, local_closures);
                self.pass_changed_captures(expr);
                gives_vec
            }
            Expr::Binary { lhs, rhs, .. } => {
                let _ = self.rewrite_expr(lhs, locals, var_tys, local_closures);
                let _ = self.rewrite_expr(rhs, locals, var_tys, local_closures);
                false
            }
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::TableIndex { key: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. }
            | Expr::Old(inner, _) => {
                let _ = self.rewrite_expr(inner, locals, var_tys, local_closures);
                false
            }
            Expr::Call { callee, args, span } => {
                for a in args.iter_mut() {
                    let _ = self.rewrite_expr(&mut a.expr, locals, var_tys, local_closures);
                }
                if let Some(closure) = local_closures.get(callee) {
                    if args.len() == closure.params.len() {
                        let ty_of = |a: &CallArg| self.helpers.ty_of(&a.expr, var_tys);
                        let tys: Option<Vec<_>> = args.iter().map(ty_of).collect();
                        let Some(tys) = tys else {
                            let reason = "the type of an argument is not known; put the argument \
                                          in a variable with a type first";
                            refuse_call(callee, reason);
                            return false;
                        };
                        if let Some((name, _)) = closure.captures.iter().find(|c| c.1.is_none()) {
                            let reason = format!(
                                "the closure uses `{name}`, and the type of that is not known; \
                                 give the variable a type"
                            );
                            refuse_call(callee, &reason);
                            return false;
                        }
                        *callee = self.helper_of(closure, tys);
                        let captures = self.captures(closure);
                        let kept = closure.kept.iter().zip(captures).map(|(c, p)| CallArg {
                            mode: p.mode,
                            ..CallArg::read(Expr::Var(c.clone(), *span))
                        });
                        args.splice(0..0, kept);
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
            Expr::MethodCallExpr { receiver, args, .. } => {
                let _ = self.rewrite_expr(receiver, locals, var_tys, local_closures);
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
                self.rewrite_inner(then_blk, None, locals, var_tys, local_closures);
                self.rewrite_inner(else_blk, None, locals, var_tys, local_closures);
                false
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let _ = self.rewrite_expr(scrutinee, locals, var_tys, local_closures);
                for a in arms {
                    let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
                    let mut closures = local_closures.clone();
                    for (name, ty) in self.helpers.pattern_vars(&a.pattern, scrutinee, &var_tys) {
                        bind_local(name, ty, &mut locals, &mut var_tys, &mut closures);
                    }
                    for e in a.guard.iter_mut().chain([&mut a.body]) {
                        let _ = self.rewrite_expr(e, &locals, &var_tys, &closures);
                    }
                }
                false
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, value) in fields {
                    let _ = self.rewrite_expr(value, locals, var_tys, local_closures);
                }
                false
            }
            Expr::VecLit { elems, .. } => {
                for elem in elems {
                    let _ = self.rewrite_expr(elem, locals, var_tys, local_closures);
                }
                false
            }
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        let _ = self.rewrite_expr(e, locals, var_tys, local_closures);
                    }
                }
                false
            }
            Expr::TierRpc { body, .. } => {
                self.rewrite_inner(body, None, locals, var_tys, local_closures);
                false
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                let _ = self.rewrite_expr(body, locals, var_tys, local_closures);
                for a in arms {
                    let (mut locals, mut var_tys) = (locals.clone(), var_tys.clone());
                    let mut closures = local_closures.clone();
                    for (name, ty) in self.helpers.handler_vars(effect, a) {
                        bind_local(&name, ty, &mut locals, &mut var_tys, &mut closures);
                    }
                    let _ = self.rewrite_expr(&mut a.body, &locals, &var_tys, &closures);
                }
                false
            }
            // A step of a pipeline that has no loop of its own.
            Expr::Closure { params, body, .. } => {
                let params: Vec<_> = params.iter().collect();
                self.rewrite_stage(&params, body, locals, var_tys, local_closures);
                false
            }
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Hole { .. } => false,
        }
    }
}
