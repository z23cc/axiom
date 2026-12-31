//! The tasks that `spawn` starts. A task can run after the code that starts it, so it cannot use a
//! container of that code. What it changes is checked in `races`.
use super::*;

impl Checker<'_> {
    pub(super) fn check_spawn_race_freedom(
        &mut self,
        blk: &Block,
        outer_vars: &BTreeSet<String>,
        inner_vars: &mut BTreeSet<String>,
        taken_outer: &mut BTreeSet<String>,
        env: &BTreeMap<String, VarInfo>,
        fn_name: &str,
    ) {
        for s in &blk.stmts {
            match s {
                Stmt::Let { name, value, .. } => {
                    self.check_spawn_expr_races(
                        value,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    inner_vars.insert(name.clone());
                }
                Stmt::Assign { target, value, .. } => {
                    let index = match target {
                        LValue::Index { index: e, .. } | LValue::TableField { key: e, .. } => {
                            Some(&**e)
                        }
                        LValue::Var(..) | LValue::Field { .. } => None,
                    };
                    for e in [Some(value), index].into_iter().flatten() {
                        self.check_spawn_expr_races(
                            e,
                            outer_vars,
                            inner_vars,
                            taken_outer,
                            env,
                            fn_name,
                        );
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.check_spawn_expr_races(
                        cond,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    self.check_spawn_race_freedom(
                        then_blk,
                        outer_vars,
                        &mut inner_vars.clone(),
                        taken_outer,
                        env,
                        fn_name,
                    );
                    if let Some(eb) = else_blk {
                        self.check_spawn_race_freedom(
                            eb,
                            outer_vars,
                            &mut inner_vars.clone(),
                            taken_outer,
                            env,
                            fn_name,
                        );
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.check_spawn_expr_races(
                        cond,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut inner_vars.clone(),
                        taken_outer,
                        env,
                        fn_name,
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
                    self.check_spawn_expr_races(
                        start,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    self.check_spawn_expr_races(
                        end,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    let mut iv = inner_vars.clone();
                    iv.insert(var.clone());
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut iv,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    self.check_spawn_expr_races(
                        iter,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    let mut iv = inner_vars.clone();
                    iv.insert(var.clone());
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut iv,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => {
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut inner_vars.clone(),
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.check_spawn_expr_races(
                        expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::Break(_) | Stmt::Continue(_) => {}
                Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                    if let Some(v) = value {
                        self.check_spawn_expr_races(
                            v,
                            outer_vars,
                            inner_vars,
                            taken_outer,
                            env,
                            fn_name,
                        );
                    }
                }
            }
        }
        if let Some(t) = &blk.tail {
            self.check_spawn_expr_races(t, outer_vars, inner_vars, taken_outer, env, fn_name);
        }
    }

    /// Refuses in the closure `name` of the enclosing function what the block that uses it could not
    /// do itself.
    fn check_spawn_closure_races(
        &mut self,
        name: &str,
        env: &BTreeMap<String, VarInfo>,
        fn_name: &str,
    ) {
        let id = env.get(name).map(|info| info.binding_id);
        let Some(code) = id.and_then(|id| self.closure_code.get(&id).cloned()) else {
            return;
        };
        let is_first = self.spawned_closures.is_empty();
        if !id.is_some_and(|id| self.spawned_closures.insert(id)) {
            return;
        }
        let before = self.diagnostics.len();
        let outer_vars = code.env.keys().cloned().collect();
        self.check_spawn_expr_races(
            &code.body,
            &outer_vars,
            &code.params.iter().cloned().collect(),
            &mut BTreeSet::new(),
            &code.env,
            fn_name,
        );
        if is_first {
            self.spawned_closures.clear();
        }
        for mut d in self.diagnostics.split_off(before) {
            let place = |d: &Diagnostic| (d.code.clone(), d.line, d.col);
            if self.diagnostics.iter().any(|old| place(old) == place(&d)) {
                continue;
            }
            d.message += &format!(" (a `spawn` block runs the closure '{name}')");
            d.suggestions = vec![
                "read what the closure needs into a variable before the closure, or make the \
                 closure in the `spawn` block"
                    .into(),
            ];
            d.auto_patches.clear();
            self.diagnostics.push(d);
        }
    }

    fn check_spawn_expr_races(
        &mut self,
        e: &Expr,
        outer_vars: &BTreeSet<String>,
        inner_vars: &BTreeSet<String>,
        taken_outer: &mut BTreeSet<String>,
        env: &BTreeMap<String, VarInfo>,
        fn_name: &str,
    ) {
        match e {
            Expr::Var(v, span) => {
                if outer_vars.contains(v) && !inner_vars.contains(v) {
                    self.check_spawn_closure_races(v, env, fn_name);
                    if let Some(vi) = env.get(v) {
                        if self.is_non_channel_owned_handle_ty(&vi.ty) {
                            self.error(
                                "CONCURRENT_SHARED_OWNED_HANDLE",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot borrow parent-owned heap handle '{}' ({}) across threads without ownership transfer",
                                    v,
                                    vi.ty.display()
                                ),
                                vec![format!(
                                    "transfer ownership with `take {}` or send `take {}` over a `Channel<{}>`",
                                    v,
                                    v,
                                    vi.ty.display()
                                )],
                            );
                        }
                    }
                }
            }
            Expr::TableIndex { table, key, span } => {
                if outer_vars.contains(table) && !inner_vars.contains(table) {
                    if let Some(vi) = env.get(table) {
                        if self.is_non_channel_owned_handle_ty(&vi.ty) {
                            self.error(
                                "CONCURRENT_SHARED_OWNED_HANDLE",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot index parent-owned collection '{}' ({}) across threads",
                                    table,
                                    vi.ty.display()
                                ),
                                vec![format!(
                                    "send `take {}` over a `Channel<{}>` instead",
                                    table,
                                    vi.ty.display()
                                )],
                            );
                        }
                    }
                }
                self.check_spawn_expr_races(key, outer_vars, inner_vars, taken_outer, env, fn_name);
            }
            Expr::Call { callee, args, .. } => {
                if outer_vars.contains(callee) && !inner_vars.contains(callee) {
                    self.check_spawn_closure_races(callee, env, fn_name);
                }
                for a in args {
                    if a.mode == ParamMode::Take {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                if let Some(vi) = env.get(&root) {
                                    if !self.is_owned(vi)
                                        && self.is_non_channel_owned_handle_ty(&vi.ty)
                                    {
                                        self.error(
                                            "MVS_MOVE_FROM_BORROW",
                                            fn_name,
                                            a.span,
                                            format!(
                                                "spawn block cannot `take {}` because '{}' is only borrowed in enclosing function",
                                                root, root
                                            ),
                                            vec![],
                                        );
                                    } else if self.is_non_channel_owned_handle_ty(&vi.ty) {
                                        taken_outer.insert(root);
                                    }
                                }
                                continue;
                            }
                        }
                    }
                    self.check_spawn_expr_races(
                        &a.expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.check_spawn_expr_races(
                    receiver,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
                for a in args {
                    self.check_spawn_expr_races(
                        &a.expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                if outer_vars.contains(receiver) && !inner_vars.contains(receiver) {
                    let is_owned = |v: &VarInfo| self.is_non_channel_owned_handle_ty(&v.ty);
                    if env.get(receiver).is_some_and(is_owned) {
                        self.error(
                            "CONCURRENT_SHARED_OWNED_HANDLE",
                            fn_name,
                            *span,
                            format!(
                                "spawn block cannot call '{}.{}' on parent-owned heap handle across threads without `take` ownership transfer",
                                receiver, method
                            ),
                            vec![format!(
                                "move '{}' into a `Channel` via `ch.send(take {})` or into a `take` function",
                                receiver, receiver
                            )],
                        );
                    }
                }
                for a in args {
                    if a.mode == ParamMode::Take {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                if let Some(vi) = env.get(&root) {
                                    if !self.is_owned(vi)
                                        && self.is_non_channel_owned_handle_ty(&vi.ty)
                                    {
                                        self.error(
                                            "MVS_MOVE_FROM_BORROW",
                                            fn_name,
                                            a.span,
                                            format!(
                                                "spawn block cannot `take {}` because '{}' is only borrowed in enclosing function",
                                                root, root
                                            ),
                                            vec![],
                                        );
                                    } else if self.is_non_channel_owned_handle_ty(&vi.ty) {
                                        taken_outer.insert(root);
                                    }
                                }
                                continue;
                            }
                        }
                    }
                    self.check_spawn_expr_races(
                        &a.expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.check_spawn_expr_races(lhs, outer_vars, inner_vars, taken_outer, env, fn_name);
                self.check_spawn_expr_races(rhs, outer_vars, inner_vars, taken_outer, env, fn_name);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => {
                self.check_spawn_expr_races(
                    expr,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, fe) in fields {
                    self.check_spawn_expr_races(
                        fe,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::VecLit { elems, .. } => {
                for el in elems {
                    self.check_spawn_expr_races(
                        el,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::FormatStr { parts, .. } => {
                for p in parts {
                    if let FormatPart::Expr(ex) = p {
                        self.check_spawn_expr_races(
                            ex,
                            outer_vars,
                            inner_vars,
                            taken_outer,
                            env,
                            fn_name,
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
                self.check_spawn_expr_races(
                    cond,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
                self.check_spawn_race_freedom(
                    then_blk,
                    outer_vars,
                    &mut inner_vars.clone(),
                    taken_outer,
                    env,
                    fn_name,
                );
                self.check_spawn_race_freedom(
                    else_blk,
                    outer_vars,
                    &mut inner_vars.clone(),
                    taken_outer,
                    env,
                    fn_name,
                );
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.check_spawn_expr_races(
                    scrutinee,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
                for arm in arms {
                    let mut arm_inner = inner_vars.clone();
                    fn add_arm_binds(pat: &Pattern, arm_inner: &mut BTreeSet<String>) {
                        match pat {
                            Pattern::Bind(b) | Pattern::Variant { bind: Some(b), .. } => {
                                arm_inner.insert(b.clone());
                            }
                            Pattern::Tuple(ps) | Pattern::Or(ps) => {
                                for p in ps {
                                    add_arm_binds(p, arm_inner);
                                }
                            }
                            _ => {}
                        }
                    }
                    add_arm_binds(&arm.pattern, &mut arm_inner);
                    if let Some(g) = &arm.guard {
                        self.check_spawn_expr_races(
                            g,
                            outer_vars,
                            &arm_inner,
                            taken_outer,
                            env,
                            fn_name,
                        );
                    }
                    self.check_spawn_expr_races(
                        &arm.body,
                        outer_vars,
                        &arm_inner,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::Handle { body, arms, .. } => {
                self.check_spawn_expr_races(
                    body,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
                for arm in arms {
                    let mut arm_inner = inner_vars.clone();
                    for p in &arm.params {
                        arm_inner.insert(p.clone());
                    }
                    self.check_spawn_expr_races(
                        &arm.body,
                        outer_vars,
                        &arm_inner,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::Closure { params, body, .. } => {
                let mut c_inner = inner_vars.clone();
                for p in params {
                    c_inner.insert(p.clone());
                }
                self.check_spawn_expr_races(body, outer_vars, &c_inner, taken_outer, env, fn_name);
            }
            Expr::TierRpc { body, .. } => {
                self.check_spawn_race_freedom(
                    body,
                    outer_vars,
                    &mut inner_vars.clone(),
                    taken_outer,
                    env,
                    fn_name,
                );
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StrLit(_, _)
            | Expr::UnitLit(_)
            | Expr::Hole { .. } => {}
        }
    }
}
