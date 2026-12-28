use super::*;

impl Checker {
    pub(super) fn check_stmt(
        &mut self,
        stmt: &Stmt,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                span,
            } => {
                let vty = self.check_expr(value, f, active_tier, env, ty.as_ref(), false);
                let final_ty = if let Some(ann) = ty {
                    if !self.type_assignable(&vty, ann) {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "cannot assign {} to '{}' of declared type {}",
                                vty.display(),
                                name,
                                ann.display()
                            ),
                            vec![format!("convert expression to {}", ann.display())],
                        );
                    }
                    ann.clone()
                } else {
                    vty
                };
                self.require_drop_effects(&final_ty, f, *span);
                if self.custom_drop(&final_ty).is_some()
                    && (!matches!(value, Expr::StructLit { .. } | Expr::Call { .. })
                        || env.contains_key(name))
                {
                    self.error(
                        "DROP_ALIAS",
                        &f.name,
                        *span,
                        "a Drop value needs a fresh owner; transfer it via take".into(),
                        vec![],
                    );
                }
                let linear = self.is_linear_type(&final_ty);
                if self.arena_depth > 0 && self.is_heap_handle_ty(&final_ty) {
                    let src_depth = self.expr_arena_depth(value).max(self.arena_depth);
                    self.arena_vars.insert(name.clone(), src_depth);
                }
                env.insert(
                    name.clone(),
                    VarInfo {
                        ty: final_ty,
                        mutable: *mutable,
                        linear,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
            }
            Stmt::Assign {
                target,
                op: _,
                value,
                span,
            } => {
                let target_ty = match target {
                    LValue::Var(name, tspan) => {
                        if let Some(info) = env.get(name).cloned() {
                            if self.custom_drop(&info.ty).is_some() {
                                self.error(
                                    "DROP_OVERWRITE",
                                    &f.name,
                                    *tspan,
                                    "cannot overwrite a Drop owner; use a fresh binding".into(),
                                    vec![],
                                );
                            }
                            if info.moved {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *tspan,
                                    format!("cannot assign to moved variable '{}'", name),
                                    vec![],
                                );
                            }
                            if !info.mutable {
                                self.error(
                                    "MVS_IMMUTABLE_WRITE",
                                    &f.name,
                                    *tspan,
                                    format!(
                                        "cannot mutate immutable binding '{}' (MVS enforces explicit `mut`)",
                                        name
                                    ),
                                    vec![format!("declare parameter as `mut {}` or `let mut {}`", name, name)],
                                );
                            }
                            info.ty
                        } else {
                            self.error(
                                "UNKNOWN_VAR",
                                &f.name,
                                *tspan,
                                format!("undefined variable '{}'", name),
                                vec![],
                            );
                            TypeExpr::Unit
                        }
                    }
                    LValue::Field {
                        base,
                        field,
                        span: fspan,
                    } => {
                        if let Some(info) = env.get(base).cloned() {
                            if info.moved {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *fspan,
                                    format!("cannot mutate field of moved value '{}'", base),
                                    vec![],
                                );
                            }
                            if !info.mutable {
                                self.error(
                                    "MVS_IMMUTABLE_WRITE",
                                    &f.name,
                                    *fspan,
                                    format!(
                                        "cannot mutate '{}.{}' because '{}' is a read-only borrow",
                                        base, field, base
                                    ),
                                    vec![format!(
                                        "change parameter signature to `mut {}: {}`",
                                        base,
                                        info.ty.display()
                                    )],
                                );
                            }
                            self.lookup_field_type(&info.ty, field, &f.name, *fspan)
                        } else {
                            self.error(
                                "UNKNOWN_VAR",
                                &f.name,
                                *fspan,
                                format!("undefined variable '{}'", base),
                                vec![],
                            );
                            TypeExpr::Unit
                        }
                    }
                    LValue::TableField {
                        table,
                        key,
                        field,
                        span: tspan,
                    } => {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *tspan);
                        let kty = self.check_expr(
                            key,
                            f,
                            active_tier,
                            env,
                            Some(&TypeExpr::Key(table.clone())),
                            false,
                        );
                        if kty != TypeExpr::Key(table.clone()) && kty != TypeExpr::U64 {
                            self.error(
                                "KEY_TYPE_MISMATCH",
                                &f.name,
                                key.span(),
                                format!("expected Key<{}>, found {}", table, kty.display()),
                                vec![],
                            );
                        }
                        self.lookup_table_field(table, field, &f.name, *tspan)
                    }
                    LValue::Index {
                        base,
                        index,
                        span: ispan,
                    } => {
                        let _ = self.check_expr(index, f, active_tier, env, None, false);
                        if let Some(vinfo) = env.get(base).cloned() {
                            if vinfo.moved {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *ispan,
                                    format!(
                                        "use of moved handle '{}' in index assignment (moved at line {})",
                                        base,
                                        vinfo.moved_line.unwrap_or(0)
                                    ),
                                    vec![format!("'{}' was moved via `take {}` and cannot be mutated afterward", base, base)],
                                );
                            }
                            if !vinfo.mutable {
                                self.error(
                                    "IMMUTABLE_MUTATION",
                                    &f.name,
                                    *ispan,
                                    format!(
                                        "cannot mutate element of immutable binding '{}'",
                                        base
                                    ),
                                    vec![format!("declare `let mut {} = ...;`", base)],
                                );
                            }
                            match vinfo.ty {
                                TypeExpr::Named(ref n) if n == "Vec<f64>" => TypeExpr::F64,
                                TypeExpr::Named(ref n) if n == "Vec<str>" => TypeExpr::Str,
                                TypeExpr::Named(ref n) if parse_map_kv_tys(n).is_some() => {
                                    parse_map_kv_tys(n).unwrap().1
                                }
                                TypeExpr::Named(ref n)
                                    if n.starts_with("Vec<") && n.ends_with('>') =>
                                {
                                    TypeExpr::Named(n[4..n.len() - 1].to_string())
                                }
                                _ => TypeExpr::U64,
                            }
                        } else {
                            self.error(
                                "UNDEFINED_VAR",
                                &f.name,
                                *ispan,
                                format!("undefined collection '{}' in index assignment", base),
                                vec![],
                            );
                            TypeExpr::U64
                        }
                    }
                };
                let vty = self.check_expr(value, f, active_tier, env, Some(&target_ty), false);
                if self.arena_depth > 0 && self.is_heap_handle_ty(&vty) {
                    if let LValue::Var(tname, _) = target {
                        let t_depth = self.arena_vars.get(tname).copied().unwrap_or(0);
                        let v_depth = self.expr_arena_depth(value);
                        if v_depth > t_depth {
                            self.error(
                                "ARENA_ESCAPE_VIOLATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot assign arena-scoped value ({}) to outer variable '{}' (compile-time escape rejected!)",
                                    vty.display(),
                                    tname
                                ),
                                vec!["extract scalar values before exiting `arena { ... }` or allocate outside the arena".into()],
                            );
                        }
                    }
                }
                if vty.is_tainted() && !target_ty.is_tainted() {
                    self.error(
                        "INFO_FLOW_TAINTED_SINK",
                        &f.name,
                        *span,
                        format!(
                            "cannot write Tainted value ({}) into trusted storage ({}) without sanitize(...)",
                            vty.display(),
                            target_ty.display()
                        ),
                        vec!["wrap untrusted input with `sanitize(...)` before storing".into()],
                    );
                } else if !self.type_assignable(&vty, &target_ty) {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "cannot assign {} to target of type {}",
                            vty.display(),
                            target_ty.display()
                        ),
                        vec![],
                    );
                }
            }
            Stmt::Return { value, span } => {
                let rty = match value {
                    Some(v) => self.check_expr(v, f, active_tier, env, Some(&f.ret_ty), false),
                    None => TypeExpr::Unit,
                };
                if let Some(Expr::Var(vn, vspan)) = value {
                    if let Some(vinfo) = env.get(vn) {
                        if !vinfo.owned && self.is_owned_heap_handle_ty(&vinfo.ty) {
                            self.error(
                                "MVS_BORROW_ESCAPE_RETURN",
                                &f.name,
                                *vspan,
                                format!(
                                    "cannot return borrowed handle '{}' ({}) from '{}'; ownership must be transferred via `take`",
                                    vn,
                                    vinfo.ty.display(),
                                    f.name
                                ),
                                vec![format!(
                                    "change parameter signature to `take {}: {}`",
                                    vn,
                                    vinfo.ty.display()
                                )],
                            );
                        }
                    }
                }
                if self.arena_depth > 0 && self.is_heap_handle_ty(&rty) {
                    if let Some(v) = value {
                        if self.expr_arena_depth(v) > 0 {
                            self.error(
                                "ARENA_ESCAPE_VIOLATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot return arena-scoped value ({}) out of `arena {{ ... }}` (prevents dangling pointer!)",
                                    rty.display()
                                ),
                                vec!["return a scalar/copy value or allocate outside the arena block".into()],
                            );
                        }
                    }
                }
                if !self.type_assignable(&rty, &f.ret_ty) {
                    self.error(
                        "RETURN_TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "return value type {} is incompatible with function return type {}",
                            rty.display(),
                            f.ret_ty.display()
                        ),
                        vec![],
                    );
                }
            }
            Stmt::Fail {
                err_name,
                message,
                span,
            } => {
                if !f.fails.contains(err_name) {
                    self.error(
                        "UNDECLARED_FAILURE",
                        &f.name,
                        *span,
                        format!(
                            "function '{}' fails with '{}' which is not declared in `fails {{ ... }}`",
                            f.name, err_name
                        ),
                        vec![format!("add `{}` to `fails {{ {} }}` in function signature", err_name, err_name)],
                    );
                }
                if let Some(m) = message {
                    self.check_expr(m, f, active_tier, env, Some(&TypeExpr::Str), false);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let cty = self.check_expr(cond, f, active_tier, env, Some(&TypeExpr::Bool), false);
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("if condition must be bool, found {}", cty.display()),
                        vec![],
                    );
                }
                let mut then_env = env.clone();
                self.check_block(then_blk, f, active_tier, &mut then_env, None);
                let mut else_env = env.clone();
                if let Some(eb) = else_blk {
                    self.check_block(eb, f, active_tier, &mut else_env, None);
                }
                self.check_branch_moves(then_blk, f, env, &then_env);
                if let Some(eb) = else_blk {
                    self.check_branch_moves(eb, f, env, &else_env);
                }
                let then_term = block_always_terminates(then_blk);
                let else_term = else_blk.as_ref().is_some_and(block_always_terminates);
                for (k, v) in env.iter_mut() {
                    let tm = !then_term && then_env.get(k).is_some_and(|x| x.moved);
                    let em = !else_term && else_env.get(k).is_some_and(|x| x.moved);
                    v.moved |= tm || em || (then_term && else_term);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                let cty = self.check_expr(cond, f, active_tier, env, Some(&TypeExpr::Bool), false);
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("while condition must be bool, found {}", cty.display()),
                        vec![],
                    );
                }
                for inv in invariants {
                    self.check_expr(
                        inv,
                        f,
                        active_tier,
                        &mut env.clone(),
                        Some(&TypeExpr::Bool),
                        true,
                    );
                }
                if let Some(dec) = decreases {
                    let dty = self.check_expr(
                        dec,
                        f,
                        active_tier,
                        &mut env.clone(),
                        Some(&TypeExpr::U64),
                        true,
                    );
                    if !dty.is_numeric() {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            dec.span(),
                            format!(
                                "loop `decreases` measure must be numeric, found {}",
                                dty.display()
                            ),
                            vec![],
                        );
                    }
                }
                let mut body_env = env.clone();
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                let ity = self.check_expr(iter, f, active_tier, env, None, false);
                let elem_ty = match ity {
                    TypeExpr::Named(ref n) if n == "Vec<f64>" => TypeExpr::F64,
                    TypeExpr::Named(ref n) if n == "Vec<str>" => TypeExpr::Str,
                    TypeExpr::Named(ref n) if n == "Vec" => TypeExpr::U64,
                    TypeExpr::Named(ref n) if n.starts_with("Vec<") && n.ends_with('>') => {
                        TypeExpr::Named(n[4..n.len() - 1].to_string())
                    }
                    _ => {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            iter.span(),
                            format!(
                                "`for {} in ...` requires Vec/Vec<T>, found {}",
                                var,
                                ity.display()
                            ),
                            vec![],
                        );
                        TypeExpr::U64
                    }
                };
                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    VarInfo {
                        ty: elem_ty,
                        mutable: false,
                        linear: false,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let st = self.check_expr(start, f, active_tier, env, Some(&TypeExpr::U64), false);
                let en = self.check_expr(end, f, active_tier, env, Some(&TypeExpr::U64), false);
                if !st.is_numeric() || !en.is_numeric() {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        start.span(),
                        "for range bounds must be numeric".into(),
                        vec![],
                    );
                }
                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    VarInfo {
                        ty: TypeExpr::U64,
                        mutable: false,
                        linear: false,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                let st = self.check_expr(start, f, active_tier, env, Some(&TypeExpr::U64), false);
                let en = self.check_expr(end, f, active_tier, env, Some(&TypeExpr::U64), false);
                if !st.is_numeric() || !en.is_numeric() {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        start.span(),
                        "par_for range bounds must be numeric".into(),
                        vec![],
                    );
                }
                let outer_vars: BTreeSet<String> = env.keys().cloned().collect();
                let mut inner_vars = BTreeSet::new();
                inner_vars.insert(var.clone());
                self.check_par_for_race_freedom(body, var, &outer_vars, &mut inner_vars, &f.name);

                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    VarInfo {
                        ty: TypeExpr::U64,
                        mutable: false,
                        linear: false,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::Parallel { body, span } => {
                // Static Zero-Data-Race Disjointness Proof across all concurrent branches!
                let mut branch_rw: Vec<(BTreeSet<String>, BTreeSet<String>)> = Vec::new();
                for s in &body.stmts {
                    let mut writes = BTreeSet::new();
                    let mut reads = BTreeSet::new();
                    self.collect_stmt_rw(s, &mut writes, &mut reads);
                    branch_rw.push((writes, reads));
                }
                for i in 0..branch_rw.len() {
                    for j in (i + 1)..branch_rw.len() {
                        let (ref wi, ref ri) = branch_rw[i];
                        let (ref wj, ref rj) = branch_rw[j];
                        if let Some(conflict) = wi
                            .iter()
                            .find(|k| wj.contains(*k) || rj.contains(*k))
                            .or_else(|| wj.iter().find(|k| ri.contains(*k)))
                        {
                            self.error(
                                "DATA_RACE_CONFLICT",
                                &f.name,
                                *span,
                                format!(
                                    "parallel branches #{} and #{} conflict on shared state '{}' (compile-time data race rejected!)",
                                    i + 1,
                                    j + 1,
                                    conflict
                                ),
                                vec![format!(
                                    "separate writes to '{}' into distinct tables/variables or run sequentially",
                                    conflict
                                )],
                            );
                        }
                    }
                }
                self.check_block(body, f, active_tier, env, None);
            }
            Stmt::Spawn { body, span } => {
                let outer_vars: BTreeSet<String> = env.keys().cloned().collect();
                let mut inner_vars = BTreeSet::new();
                let mut taken_outer = BTreeSet::new();
                self.check_spawn_race_freedom(
                    body,
                    &outer_vars,
                    &mut inner_vars,
                    &mut taken_outer,
                    env,
                    &f.name,
                );
                let mut spawn_env = env.clone();
                for tv in &taken_outer {
                    if let Some(vi) = spawn_env.get_mut(tv) {
                        vi.owned = true;
                        vi.moved = false;
                    }
                }
                self.check_block(body, f, active_tier, &mut spawn_env, None);
                // Any outer owned handle moved via `take v` into `spawn` is moved in the parent!
                for tv in taken_outer {
                    if let Some(vi) = env.get_mut(&tv) {
                        vi.moved = true;
                        vi.moved_line = Some(span.line);
                    }
                }
            }
            Stmt::Arena { body, .. } => {
                let saved_vars = self.arena_vars.clone();
                self.arena_depth += 1;
                let mut arena_env = env.clone();
                self.check_block(body, f, active_tier, &mut arena_env, None);
                self.arena_depth -= 1;
                self.arena_vars = saved_vars;
            }
            Stmt::ExprStmt { expr, .. } => {
                self.check_expr(expr, f, active_tier, env, None, false);
            }
        }
    }
}
