use super::*;

// ============================================================================

struct ClosureDefunc {
    counter: usize,
    generated: Vec<FnDef>,
    inlined: usize,
    fused_chains: usize,
    module_fns: BTreeMap<String, usize>,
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
        } => Expr::IfExpr {
            cond: Box::new(subst_var_expr(cond, from, to)),
            then_blk: Block {
                stmts: then_blk.stmts.clone(),
                tail: then_blk
                    .tail
                    .as_ref()
                    .map(|t| Box::new(subst_var_expr(t, from, to))),
                span: then_blk.span,
            },
            else_blk: Block {
                stmts: else_blk.stmts.clone(),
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
        _ => e.clone(),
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
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Old(expr, _) => collect_free_vars_expr(expr, bound, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_free_vars_expr(lhs, bound, out);
            collect_free_vars_expr(rhs, bound, out);
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_free_vars_expr(&a.expr, bound, out);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if !bound.contains(receiver) {
                out.insert(receiver.clone());
            }
            for a in args {
                collect_free_vars_expr(&a.expr, bound, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_free_vars_expr(receiver, bound, out);
            for a in args {
                collect_free_vars_expr(&a.expr, bound, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, fe) in fields {
                collect_free_vars_expr(fe, bound, out);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_free_vars_expr(el, bound, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_free_vars_expr(ex, bound, out);
                }
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_free_vars_expr(scrutinee, bound, out);
            fn add_pat_bound(pat: &Pattern, b: &mut BTreeSet<String>) {
                match pat {
                    Pattern::Bind(n) | Pattern::Variant { bind: Some(n), .. } => {
                        b.insert(n.clone());
                    }
                    Pattern::Tuple(ps) | Pattern::Or(ps) => {
                        for p in ps {
                            add_pat_bound(p, b);
                        }
                    }
                    _ => {}
                }
            }
            for a in arms {
                let mut arm_bound = bound.clone();
                add_pat_bound(&a.pattern, &mut arm_bound);
                if let Some(g) = &a.guard {
                    collect_free_vars_expr(g, &arm_bound, out);
                }
                collect_free_vars_expr(&a.body, &arm_bound, out);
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

enum HofArg {
    /// Concrete synthesized helper function `(caps..., fn_params...) -> ret`
    Helper {
        helper_fn: String,
        captures: Vec<String>,
        arity: usize,
    },
    /// Direct top-level module function reference (`double`, `is_even`, etc.)
    FnRef { target_fn: String, arity: usize },
}

fn subst_hof_expr(e: &mut Expr, fn_subst: &BTreeMap<String, HofArg>) {
    match e {
        Expr::Call { callee, args, span } => {
            for a in args.iter_mut() {
                subst_hof_expr(&mut a.expr, fn_subst);
            }
            if let Some(harg) = fn_subst.get(callee) {
                let s = *span;
                match harg {
                    HofArg::FnRef { target_fn, .. } => {
                        *callee = target_fn.clone();
                    }
                    HofArg::Helper {
                        helper_fn,
                        captures,
                        ..
                    } => {
                        let mut new_args: Vec<CallArg> = captures
                            .iter()
                            .map(|c| CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(c.clone(), s),
                                span: s,
                            })
                            .collect();
                        new_args.extend(std::mem::take(args));
                        *callee = helper_fn.clone();
                        *args = new_args;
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
                                    let mut cargs: Vec<CallArg> = captures
                                        .iter()
                                        .map(|c| CallArg {
                                            mode: ParamMode::Read,
                                            expr: Expr::Var(c.clone(), s),
                                            span: s,
                                        })
                                        .collect();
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

    struct HofMono<'a> {
        templates: &'a BTreeMap<String, FnDef>,
        all_fns: &'a BTreeMap<String, usize>,
        counter: usize,
        generated: Vec<FnDef>,
    }

    impl<'a> HofMono<'a> {
        #[allow(clippy::too_many_arguments)]
        fn rewrite_expr(
            &mut self,
            e: &mut Expr,
            locals: &BTreeSet<String>,
            var_tys: &BTreeMap<String, TypeExpr>,
            local_closures: &BTreeMap<String, (Vec<String>, Expr)>,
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
                    let mut all_caps: Vec<String> = Vec::new();
                    let mut all_caps_set: BTreeSet<String> = BTreeSet::new();

                    for (param, arg) in tpl.params.iter().zip(args.iter()) {
                        if let Some((fparams, fret)) = param.ty.parse_fn_type() {
                            // Resolve closure literal, local closure variable, or named module function
                            let closure_opt: Option<(Vec<String>, Expr)> = match &arg.expr {
                                Expr::Closure { params, body, .. } => {
                                    Some((params.clone(), (**body).clone()))
                                }
                                Expr::Var(vn, _) => local_closures.get(vn).cloned(),
                                _ => None,
                            };
                            if let Some((cparams, cbody)) = closure_opt {
                                let bound: BTreeSet<String> = cparams.iter().cloned().collect();
                                let mut free = BTreeSet::new();
                                collect_free_vars_expr(&cbody, &bound, &mut free);
                                let caps: Vec<String> = free
                                    .into_iter()
                                    .filter(|v| {
                                        locals.contains(v) && !local_closures.contains_key(v)
                                    })
                                    .collect();
                                for c in &caps {
                                    if all_caps_set.insert(c.clone()) {
                                        all_caps.push(c.clone());
                                    }
                                }
                                self.counter += 1;
                                let helper_name = format!("__ax_hof_cb_{}", self.counter);
                                let mut hparams: Vec<Param> = caps
                                    .iter()
                                    .map(|c| Param {
                                        mode: ParamMode::Read,
                                        name: c.clone(),
                                        ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                                        span: s,
                                    })
                                    .collect();
                                for (pn, pty) in cparams.iter().zip(fparams.iter()) {
                                    hparams.push(Param {
                                        mode: ParamMode::Read,
                                        name: pn.clone(),
                                        ty: pty.clone(),
                                        span: s,
                                    });
                                }
                                self.generated.push(FnDef {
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
                                    body: Block {
                                        stmts: Vec::new(),
                                        tail: Some(Box::new(cbody)),
                                        span: s,
                                    },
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
                    for c in &all_caps {
                        spec.params.push(Param {
                            mode: ParamMode::Read,
                            name: c.clone(),
                            ty: var_tys.get(c).cloned().unwrap_or(TypeExpr::U64),
                            span: s,
                        });
                        non_fn_args.push(CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(c.clone(), s),
                            span: s,
                        });
                    }
                    subst_hof_block(&mut spec.body, &fn_subst);
                    self.generated.push(spec);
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
                | Expr::Try { expr, .. } => {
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
                }
                Expr::Match {
                    scrutinee, arms, ..
                } => {
                    self.rewrite_expr(scrutinee, locals, var_tys, local_closures);
                    for a in arms {
                        if let Some(g) = &mut a.guard {
                            self.rewrite_expr(g, locals, var_tys, local_closures);
                        }
                        self.rewrite_expr(&mut a.body, locals, var_tys, local_closures);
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
                _ => {}
            }
        }

        fn rewrite_block(
            &mut self,
            blk: &mut Block,
            locals: &mut BTreeSet<String>,
            var_tys: &mut BTreeMap<String, TypeExpr>,
            local_closures: &mut BTreeMap<String, (Vec<String>, Expr)>,
        ) {
            for st in &mut blk.stmts {
                match st {
                    Stmt::Let {
                        name, ty, value, ..
                    } => {
                        if let Expr::Closure { params, body, .. } = value {
                            local_closures.insert(name.clone(), (params.clone(), (**body).clone()));
                        } else {
                            self.rewrite_expr(value, locals, var_tys, local_closures);
                            locals.insert(name.clone());
                            if let Some(t) = ty {
                                var_tys.insert(name.clone(), t.clone());
                            } else {
                                let inferred = match value {
                                    Expr::FloatLit(_, _) => TypeExpr::F64,
                                    Expr::StrLit(_, _) | Expr::FormatStr { .. } => TypeExpr::Str,
                                    Expr::BoolLit(_, _) => TypeExpr::Bool,
                                    _ => TypeExpr::U64,
                                };
                                var_tys.insert(name.clone(), inferred);
                            }
                        }
                    }
                    Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                        self.rewrite_expr(value, locals, var_tys, local_closures);
                    }
                    Stmt::Return { value: Some(v), .. }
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
                        self.rewrite_expr(cond, locals, var_tys, local_closures);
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
                        self.rewrite_expr(start, locals, var_tys, local_closures);
                        self.rewrite_expr(end, locals, var_tys, local_closures);
                        let mut il = locals.clone();
                        il.insert(var.clone());
                        let mut ivt = var_tys.clone();
                        ivt.insert(var.clone(), TypeExpr::U64);
                        self.rewrite_block(body, &mut il, &mut ivt, &mut local_closures.clone());
                    }
                    Stmt::ForIn {
                        var, iter, body, ..
                    } => {
                        self.rewrite_expr(iter, locals, var_tys, local_closures);
                        let mut il = locals.clone();
                        il.insert(var.clone());
                        self.rewrite_block(
                            body,
                            &mut il,
                            &mut var_tys.clone(),
                            &mut local_closures.clone(),
                        );
                    }
                    Stmt::Parallel { body, .. }
                    | Stmt::Spawn { body, .. }
                    | Stmt::Arena { body, .. } => {
                        self.rewrite_block(
                            body,
                            &mut locals.clone(),
                            &mut var_tys.clone(),
                            &mut local_closures.clone(),
                        );
                    }
                    _ => {}
                }
            }
            if let Some(t) = &mut blk.tail {
                self.rewrite_expr(t, locals, var_tys, local_closures);
            }
        }
    }

    let mut hm = HofMono {
        templates: &hof_templates,
        all_fns: &all_fns,
        counter: 0,
        generated: Vec::new(),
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
    let created = hm.generated.len();
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if hof_templates.contains_key(&f.name)));
    for gf in hm.generated {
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
        generated: Vec::new(),
        inlined: hof_created,
        fused_chains: 0,
        module_fns,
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
    stats.iterator_chains_fused = df.fused_chains;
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
                        let mut inner_l = locals.clone();
                        inner_l.insert(param.clone());
                        let _ = self.rewrite_expr(body, &inner_l, var_tys, local_closures);
                        let bound: BTreeSet<String> = [param.clone()].into_iter().collect();
                        collect_free_vars_expr(body, &bound, &mut free_captures);
                    }
                    IterStage::Filter { param, pred } => {
                        let mut inner_l = locals.clone();
                        inner_l.insert(param.clone());
                        let _ = self.rewrite_expr(pred, &inner_l, var_tys, local_closures);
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
                let mut inner_l = locals.clone();
                inner_l.insert(acc_var.clone());
                inner_l.insert(elem_var.clone());
                let _ = self.rewrite_expr(body, &inner_l, var_tys, local_closures);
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
                    self.generated.push(FnDef {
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

            self.generated.push(FnDef {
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
                        if let Some((synth_fn, cap_vars, arity)) = local_closures.get(cname) {
                            let synth_params: Vec<String> =
                                (0..*arity).map(|i| format!("__cp_{i}")).collect();
                            let mut call_args: Vec<CallArg> = cap_vars
                                .iter()
                                .map(|c| CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c.clone(), csp),
                                    span: csp,
                                })
                                .collect();
                            for p in &synth_params {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(p.clone(), csp),
                                    span: csp,
                                });
                            }
                            carg.expr = Expr::Closure {
                                params: synth_params,
                                body: Box::new(Expr::Call {
                                    callee: synth_fn.clone(),
                                    args: call_args,
                                    span: csp,
                                }),
                                span: csp,
                            };
                        } else if let Some(&arity) = self.module_fns.get(cname) {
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
                            let mut inner_l = locals.clone();
                            inner_l.insert(elem_var.clone());
                            let _ = self.rewrite_expr(body, &inner_l, var_tys, local_closures);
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
                            return false;
                        }
                    }
                }
                if method == "map" && args.len() == 1 {
                    if let Expr::Closure { params, body, .. } = &mut args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let mut inner_l = locals.clone();
                            inner_l.insert(elem_var.clone());
                            let _ = self.rewrite_expr(body, &inner_l, var_tys, local_closures);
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
                    if let Expr::Closure { params, body, .. } = &mut args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let mut inner_l = locals.clone();
                            inner_l.insert(elem_var.clone());
                            let _ = self.rewrite_expr(body, &inner_l, var_tys, local_closures);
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
                    if let Expr::Closure { params, body, .. } = &mut args[1].expr {
                        if params.len() == 2 {
                            let acc_var = params[0].clone();
                            let elem_var = params[1].clone();
                            let mut inner_l = locals.clone();
                            inner_l.insert(acc_var.clone());
                            inner_l.insert(elem_var.clone());
                            let _ = self.rewrite_expr(body, &inner_l, var_tys, local_closures);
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
                return false;
            }
        }
        false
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
            return self.lower_iter_chain(
                expr,
                src_expr,
                stages,
                sink,
                s,
                locals,
                var_tys,
                local_closures,
            );
        }

        match expr {
            Expr::MethodCall { method, .. }
                if matches!(
                    method.as_str(),
                    "map" | "filter" | "fold" | "any" | "all" | "find"
                ) =>
            {
                self.lower_method_combinator(expr, locals, var_tys, local_closures)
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
