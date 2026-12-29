use super::*;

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

pub(super) fn defunctionalize_vec_closures(m: &mut Module, stats: &mut MonoStats) {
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
