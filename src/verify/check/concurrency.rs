use super::*;
use crate::opt::concurrent::collect_free_vars_stmt;
use crate::opt::egraph::{collect_expr_mutated_vars, collect_loop_mutated_vars, MutatedVars};

/// The variables that some code changes in place.
struct Changed(BTreeSet<String>);

impl MutatedVars for Changed {
    fn rebound(&mut self, _name: &str) {}

    fn changed_in_place(&mut self, name: &str) {
        self.0.insert(name.to_string());
    }
}

/// The variables that some code binds, and the vectors and maps that it can make longer or shorter.
#[derive(Default)]
struct Resized {
    bound: BTreeSet<String>,
    vectors: BTreeSet<String>,
    maps: BTreeSet<String>,
}

impl MutatedVars for Resized {
    fn rebound(&mut self, name: &str) {
        self.bound.insert(name.to_string());
    }

    fn changed_in_place(&mut self, _name: &str) {}

    fn method_called(&mut self, receiver: &str, method: &str) {
        if matches!(method, "push" | "pop" | "clear" | "reserve") {
            self.vectors.insert(receiver.to_string());
        }
        if matches!(method, "set" | "remove" | "clear" | "reserve") {
            self.maps.insert(receiver.to_string());
        }
    }
}

impl Checker<'_> {
    /// Adds the containers that the closures of `env` which `stmt` uses change and read.
    pub(super) fn collect_closure_rw(
        &self,
        stmt: &Stmt,
        env: &BTreeMap<String, VarInfo>,
        writes: &mut BTreeSet<String>,
        reads: &mut BTreeSet<String>,
    ) {
        let mut names = BTreeSet::new();
        collect_free_vars_stmt(stmt, &mut BTreeSet::new(), &mut names);
        let mut seen = BTreeSet::new();
        self.collect_captured_rw(&names, env, env, writes, reads, &mut seen);
    }

    /// `names` are of `closure_env`. A closure can have the value of a variable that `env` hides.
    fn collect_captured_rw(
        &self,
        names: &BTreeSet<String>,
        closure_env: &BTreeMap<String, VarInfo>,
        env: &BTreeMap<String, VarInfo>,
        writes: &mut BTreeSet<String>,
        reads: &mut BTreeSet<String>,
        seen: &mut BTreeSet<usize>,
    ) {
        for name in names {
            let info = closure_env.get(name.strip_prefix("fn:").unwrap_or(name));
            let id = info.map(|info| info.binding_id);
            let code = id.and_then(|id| self.closure_code.get(&id).filter(|_| seen.insert(id)));
            let Some(code) = code else {
                continue;
            };
            let mut names = BTreeSet::new();
            collect_free_vars_expr(
                &code.body,
                &code.params.iter().cloned().collect(),
                &mut names,
            );
            let mut changed = Changed(BTreeSet::new());
            collect_expr_mutated_vars(&code.body, &mut changed);
            for name in &names {
                let info = code.env.get(name);
                let info = info.filter(|info| self.is_non_channel_owned_handle_ty(&info.ty));
                let Some(info) = info else {
                    continue;
                };
                let hidden = env
                    .get(name)
                    .is_some_and(|other| other.binding_id != info.binding_id);
                let container = match hidden {
                    true => format!("{name} (hidden by another variable {})", info.binding_id),
                    false => name.clone(),
                };
                if changed.0.contains(name) {
                    writes.insert(container.clone());
                }
                reads.insert(container);
            }
            self.collect_captured_rw(&names, &code.env, env, writes, reads, seen);
        }
    }

    /// The containers of `env` that the `body` of a `par_for` can make longer or shorter. The
    /// other turns use their memory at the same time.
    pub(super) fn resized_by_turns(
        &self,
        body: &Block,
        env: &BTreeMap<String, VarInfo>,
    ) -> Vec<String> {
        let mut resized = Resized::default();
        collect_loop_mutated_vars(body, &mut resized);
        let is_map = |ty: &TypeExpr| match self.resolve_alias(ty) {
            TypeExpr::Named(n) => n == "Map" || n == "StrMap" || n.starts_with("Map<"),
            _ => false,
        };
        let is_resized = |(name, info): &(&String, &VarInfo)| {
            let names = match is_map(&info.ty) {
                true => &resized.maps,
                false => &resized.vectors,
            };
            names.contains(*name)
                && !resized.bound.contains(*name)
                && self.is_container_ty(&info.ty)
        };
        env.iter()
            .filter(is_resized)
            .map(|(name, _)| name.clone())
            .collect()
    }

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
                Stmt::Assign {
                    target,
                    value,
                    span,
                    ..
                } => {
                    self.check_spawn_expr_races(
                        value,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    match target {
                        LValue::Var(v, _)
                        | LValue::Field { base: v, .. }
                        | LValue::Index { base: v, .. } => {
                            if let LValue::Index { index, .. } = target {
                                self.check_spawn_expr_races(
                                    index,
                                    outer_vars,
                                    inner_vars,
                                    taken_outer,
                                    env,
                                    fn_name,
                                );
                            }
                            if outer_vars.contains(v) && !inner_vars.contains(v) {
                                self.error(
                                    "DATA_RACE_SPAWN_SHARED_MUT",
                                    fn_name,
                                    *span,
                                    format!(
                                        "spawn block cannot mutate captured outer variable '{}' (compile-time data race rejected!)",
                                        v
                                    ),
                                    vec!["communicate between spawned tasks via a thread-safe `Channel` instead".into()],
                                );
                            }
                        }
                        LValue::TableField { table, key, .. } => {
                            self.check_spawn_expr_races(
                                key,
                                outer_vars,
                                inner_vars,
                                taken_outer,
                                env,
                                fn_name,
                            );
                            self.error(
                                "DATA_RACE_SPAWN_SHARED_MUT",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot mutate shared table '{}' directly (use Channel or par_for)",
                                    table
                                ),
                                vec![],
                            );
                        }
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
                    if a.mode == ParamMode::Mut {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                self.error(
                                    "DATA_RACE_SPAWN_SHARED_MUT",
                                    fn_name,
                                    a.span,
                                    format!(
                                        "spawn block cannot pass outer variable '{}' as `mut` across threads",
                                        root
                                    ),
                                    vec!["use `Channel` for race-free message passing".into()],
                                );
                            }
                        }
                    }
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
                    let is_chan = env
                        .get(receiver)
                        .is_some_and(|v| matches!(&v.ty, TypeExpr::Named(n) if parse_channel_elem_ty(n).is_some()));
                    if !is_chan {
                        if matches!(method.as_str(), "push" | "pop" | "set" | "remove") {
                            self.error(
                                "DATA_RACE_SPAWN_SHARED_MUT",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot mutate outer non-sync collection '{}.{}' across threads",
                                    receiver, method
                                ),
                                vec!["send updates over a `Channel` instead".into()],
                            );
                        } else if env
                            .get(receiver)
                            .is_some_and(|v| self.is_non_channel_owned_handle_ty(&v.ty))
                        {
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

    pub(super) fn check_par_for_race_freedom(
        &mut self,
        blk: &Block,
        loop_var: &str,
        outer_vars: &BTreeSet<String>,
        inner_vars: &mut BTreeSet<String>,
        fn_name: &str,
    ) {
        for s in &blk.stmts {
            match s {
                Stmt::Let { name, value, .. } => {
                    self.check_par_for_expr_races(value, outer_vars, inner_vars, fn_name);
                    inner_vars.insert(name.clone());
                }
                Stmt::Assign {
                    target,
                    value,
                    span,
                    ..
                } => {
                    self.check_par_for_expr_races(value, outer_vars, inner_vars, fn_name);
                    match target {
                        LValue::Var(v, _)
                        | LValue::Field { base: v, .. }
                        | LValue::Index { base: v, .. } => {
                            if let LValue::Index { index, .. } = target {
                                self.check_par_for_expr_races(
                                    index, outer_vars, inner_vars, fn_name,
                                );
                            }
                            if outer_vars.contains(v) && !inner_vars.contains(v) {
                                self.error(
                                    "DATA_RACE_SHARED_MUT",
                                    fn_name,
                                    *span,
                                    format!(
                                        "par_for cannot mutate outer variable '{}' across parallel threads (compile-time data race rejected!)",
                                        v
                                    ),
                                    vec![format!(
                                        "write per-lane outputs to `Table[{}].col` or use `Table.sum(col)` after `par_for`",
                                        loop_var
                                    )],
                                );
                            }
                        }
                        LValue::TableField { table, key, .. } => {
                            let disjoint = matches!(key.as_ref(), Expr::Var(v, _) if v == loop_var);
                            if !disjoint {
                                self.error(
                                    "DATA_RACE_TABLE_ALIAS",
                                    fn_name,
                                    *span,
                                    format!(
                                        "par_for table write on '{}' must index strictly by loop variable '{}' to guarantee disjoint lanes",
                                        table, loop_var
                                    ),
                                    vec![format!("index `{table}[{loop_var}].col` instead")],
                                );
                            }
                        }
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.check_par_for_expr_races(cond, outer_vars, inner_vars, fn_name);
                    self.check_par_for_race_freedom(
                        then_blk,
                        loop_var,
                        outer_vars,
                        &mut inner_vars.clone(),
                        fn_name,
                    );
                    if let Some(eb) = else_blk {
                        self.check_par_for_race_freedom(
                            eb,
                            loop_var,
                            outer_vars,
                            &mut inner_vars.clone(),
                            fn_name,
                        );
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.check_par_for_expr_races(cond, outer_vars, inner_vars, fn_name);
                    self.check_par_for_race_freedom(
                        body,
                        loop_var,
                        outer_vars,
                        &mut inner_vars.clone(),
                        fn_name,
                    );
                }
                Stmt::ForRange { var, body, .. } | Stmt::ParFor { var, body, .. } => {
                    let mut iv = inner_vars.clone();
                    iv.insert(var.clone());
                    self.check_par_for_race_freedom(body, loop_var, outer_vars, &mut iv, fn_name);
                }
                Stmt::Parallel { body, .. } => {
                    self.check_par_for_race_freedom(
                        body,
                        loop_var,
                        outer_vars,
                        &mut inner_vars.clone(),
                        fn_name,
                    );
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.check_par_for_expr_races(expr, outer_vars, inner_vars, fn_name);
                }
                Stmt::Return { value: Some(v), .. } => {
                    self.check_par_for_expr_races(v, outer_vars, inner_vars, fn_name);
                }
                _ => {}
            }
        }
    }

    fn check_par_for_expr_races(
        &mut self,
        e: &Expr,
        outer_vars: &BTreeSet<String>,
        inner_vars: &BTreeSet<String>,
        fn_name: &str,
    ) {
        match e {
            Expr::Call { args, .. } => {
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                self.error(
                                    "DATA_RACE_SHARED_MUT",
                                    fn_name,
                                    a.span,
                                    format!(
                                        "par_for cannot pass outer variable '{}' as `mut` across parallel threads",
                                        root
                                    ),
                                    vec![],
                                );
                            }
                        }
                    }
                    self.check_par_for_expr_races(&a.expr, outer_vars, inner_vars, fn_name);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                if self.tables.contains_key(receiver)
                    && matches!(
                        method.as_str(),
                        "insert"
                            | "fill_seq"
                            | "add_all"
                            | "map_gpu"
                            | "map_reduce_sum_gpu"
                            | "gpu_apply"
                    )
                {
                    self.error(
                        "DATA_RACE_TABLE_ALIAS",
                        fn_name,
                        *span,
                        format!(
                            "par_for cannot invoke whole-table mutator '{}.{}' inside parallel loop",
                            receiver, method
                        ),
                        vec![],
                    );
                }
                for a in args {
                    self.check_par_for_expr_races(&a.expr, outer_vars, inner_vars, fn_name);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.check_par_for_expr_races(lhs, outer_vars, inner_vars, fn_name);
                self.check_par_for_expr_races(rhs, outer_vars, inner_vars, fn_name);
            }
            Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
                self.check_par_for_expr_races(expr, outer_vars, inner_vars, fn_name);
            }
            _ => {}
        }
    }

    pub(super) fn collect_stmt_rw(
        &self,
        s: &Stmt,
        writes: &mut BTreeSet<String>,
        reads: &mut BTreeSet<String>,
    ) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.collect_expr_rw(value, writes, reads);
                writes.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                self.collect_expr_rw(value, writes, reads);
                match target {
                    LValue::Var(v, _) | LValue::Field { base: v, .. } => {
                        writes.insert(v.clone());
                    }
                    LValue::Index { base: v, index, .. } => {
                        writes.insert(v.clone());
                        self.collect_expr_rw(index, writes, reads);
                    }
                    LValue::TableField { table, key, .. } => {
                        writes.insert(format!("table:{}", table));
                        self.collect_expr_rw(key, writes, reads);
                    }
                }
            }
            Stmt::ExprStmt { expr, .. } => self.collect_expr_rw(expr, writes, reads),
            Stmt::Return { value: Some(v), .. } => self.collect_expr_rw(v, writes, reads),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.collect_expr_rw(cond, writes, reads);
                for st in &then_blk.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
                if let Some(eb) = else_blk {
                    for st in &eb.stmts {
                        self.collect_stmt_rw(st, writes, reads);
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                self.collect_expr_rw(cond, writes, reads);
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                self.collect_expr_rw(start, writes, reads);
                self.collect_expr_rw(end, writes, reads);
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            Stmt::ForIn { iter, body, .. } => {
                self.collect_expr_rw(iter, writes, reads);
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            Stmt::Parallel { body, .. } => {
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            _ => {}
        }
    }

    fn collect_expr_rw(
        &self,
        e: &Expr,
        writes: &mut BTreeSet<String>,
        reads: &mut BTreeSet<String>,
    ) {
        match e {
            Expr::Var(v, _) => {
                reads.insert(v.clone());
            }
            Expr::TableIndex { table, key, .. } => {
                reads.insert(format!("table:{}", table));
                self.collect_expr_rw(key, writes, reads);
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.collect_expr_rw(receiver, writes, reads);
                for a in args {
                    self.collect_expr_rw(&a.expr, writes, reads);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                if self.tables.contains_key(receiver) {
                    if matches!(
                        method.as_str(),
                        "insert"
                            | "fill_seq"
                            | "add_all"
                            | "map_gpu"
                            | "map_reduce_sum_gpu"
                            | "gpu_apply"
                    ) {
                        writes.insert(format!("table:{}", receiver));
                    } else {
                        reads.insert(format!("table:{}", receiver));
                    }
                } else if matches!(method.as_str(), "push" | "pop" | "set" | "remove") {
                    writes.insert(receiver.clone());
                } else {
                    reads.insert(receiver.clone());
                }
                for a in args {
                    self.collect_expr_rw(&a.expr, writes, reads);
                }
            }
            Expr::Call { callee, args, .. } => {
                if let Some(fdef) = self.fns.get(callee) {
                    for u in &fdef.uses {
                        if self.tables.contains_key(u) {
                            writes.insert(format!("table:{}", u));
                        }
                    }
                }
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(root) = expr_root_var(&a.expr) {
                            writes.insert(root);
                        }
                    }
                    self.collect_expr_rw(&a.expr, writes, reads);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.collect_expr_rw(lhs, writes, reads);
                self.collect_expr_rw(rhs, writes, reads);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. } => self.collect_expr_rw(expr, writes, reads),
            _ => {}
        }
    }
}
