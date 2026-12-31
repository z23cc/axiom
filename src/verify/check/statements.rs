use super::maps::KeyUse;
use super::*;
use crate::verify::expr_ty::{container_elem_ty, pipeline_elem_ty, vec_elem_ty};

impl Checker<'_> {
    pub(super) fn check_stmt(
        &mut self,
        stmt: &Stmt,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        if let Stmt::Spawn { span, .. } | Stmt::Parallel { span, .. } | Stmt::ParFor { span, .. } =
            stmt
        {
            self.require_effect("Task", f, *span);
        }
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                span,
            } => {
                if let Expr::Closure { span, .. } = Self::peel_transparent_expr(value) {
                    self.named_closure = Some(*span);
                }
                self.keep(value);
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
                let peeled_val = Self::peel_transparent_expr(value);
                if self.type_needs_drop(&final_ty)
                    && (!matches!(
                        peeled_val,
                        Expr::StructLit { .. }
                            | Expr::Call { .. }
                            | Expr::MethodCall { .. }
                            | Expr::IfExpr { .. }
                            | Expr::Match { .. }
                    ) || env.contains_key(name))
                {
                    self.error(
                        "DROP_ALIAS",
                        &f.name,
                        *span,
                        "a Drop value needs a fresh owner; transfer it via take".into(),
                        vec![],
                    );
                } else if matches!(peeled_val, Expr::FieldAccess { .. })
                    && self.is_owned_heap_handle_ty(&final_ty)
                {
                    self.error(
                        "DROP_ALIAS",
                        &f.name,
                        *span,
                        "cannot alias an owned field out of its enclosing struct".into(),
                        vec![],
                    );
                }
                let linear = self.is_linear_type(&final_ty);
                let guessed = ty.is_none() && Self::is_guess(value, env);
                let owned = !((guessed || self.is_owned_heap_handle_ty(&final_ty))
                    && self.expr_may_borrow_handle(value, env));
                let mut vi = self.new_var(final_ty, *mutable, linear, owned);
                vi.guessed = guessed;
                self.note_value(&vi, value, f, env);
                self.bind(env, name, vi, f, *span);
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
                            self.note_change(info.binding_id, name);
                            if self.type_needs_drop(&info.ty) {
                                self.error(
                                    "DROP_OVERWRITE",
                                    &f.name,
                                    *tspan,
                                    "cannot overwrite a Drop owner; use a fresh binding".into(),
                                    vec![],
                                );
                            }
                            let moved = self.moves.moved.get(&info.binding_id);
                            let gets_new_value = self.is_container_ty(&info.ty) && !info.linear;
                            if info.moved && moved.is_none_or(|m| m.direct) && !gets_new_value {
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
                            self.note_change(info.binding_id, base);
                            let fty = self.lookup_field_type(
                                &info.ty,
                                field,
                                &f.name,
                                &f.origin_module,
                                *fspan,
                            );
                            if self.is_owned_heap_handle_ty(&fty) {
                                self.error(
                                    "DROP_OVERWRITE",
                                    &f.name,
                                    *fspan,
                                    "cannot overwrite an owned field in place".into(),
                                    vec![],
                                );
                            }
                            fty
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
                        self.contract_effect(&format!("assigns '{table}.{field}'"), f, *tspan);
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
                        let container = env.get(base).map(|v| v.ty.clone());
                        let key = (index.as_ref(), KeyUse::Stored);
                        self.check_index(key, container.as_ref(), f, active_tier, env, false);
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
                            self.note_change(vinfo.binding_id, base);
                            container_elem_ty(&vinfo.ty).unwrap_or(TypeExpr::U64)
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
                // This drops the old value, but not that of an element of a vector.
                let is_element = |base: &str| {
                    let ty = env.get(base).map(|info| &info.ty);
                    matches!(ty, Some(TypeExpr::Named(n)) if vec_elem_ty(n).is_some())
                };
                if !matches!(target, LValue::Index { base, .. } if is_element(base)) {
                    self.require_drop_effects(&target_ty, f, *span);
                }
                if matches!(target, LValue::Index { .. } | LValue::TableField { .. }) {
                    self.keep_value(value, &target_ty, f, env, false);
                }
                if closure_sig(self.resolve_alias(&target_ty)).is_some() {
                    // What a call runs must be known at the call.
                    self.error(
                        "CLOSURE_ASSIGNMENT",
                        &f.name,
                        *span,
                        "a variable that holds a closure cannot get another one".into(),
                        vec![
                            "give the new closure a name of its own with `let`, or decide in the \
                             body of one closure what to do"
                                .into(),
                        ],
                    );
                } else if vty.is_tainted() && !target_ty.is_tainted() {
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
                    let vector = match target {
                        LValue::Index { base, .. } => env.get(base).map(|v| (base, v.ty.clone())),
                        _ => None,
                    };
                    match vector {
                        Some((base, TypeExpr::Named(vec))) if vec_elem_ty(&vec).is_some() => {
                            let vector = Expr::Var(base.clone(), *span);
                            self.refuse_elem((&vector, &vec), &vty, f, *span);
                        }
                        _ => self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "cannot assign {} to target of type {}",
                                vty.display(),
                                target_ty.display()
                            ),
                            vec![],
                        ),
                    }
                }
                if let LValue::Var(name, _) = target {
                    if let Some(info) = env.get(name).cloned() {
                        let borrows = self.expr_may_borrow_handle(value, env);
                        self.note_value(&info, value, f, env);
                        if borrows && self.is_owned_heap_handle_ty(&info.ty) {
                            self.moves.borrowed.insert(info.binding_id);
                        }
                        if !self.moves.moved.contains_key(&info.binding_id) {
                            let info = VarInfo {
                                moved: false,
                                moved_line: None,
                                ..info
                            };
                            env.insert(name.clone(), info);
                        }
                    }
                }
            }
            Stmt::Return { value, span } => {
                if let Some(v) = value {
                    self.keep(v);
                }
                let rty = match value {
                    Some(v) => self.check_expr(v, f, active_tier, env, Some(&f.ret_ty), false),
                    None => TypeExpr::Unit,
                };
                if let Some(v) = value {
                    let peeled_ret = Self::peel_transparent_expr(v);
                    if let Expr::Var(vn, vspan) = peeled_ret {
                        if let Some(vinfo) = env.get(vn) {
                            if !self.is_owned(vinfo) && self.is_owned_heap_handle_ty(&vinfo.ty) {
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
                    } else if matches!(peeled_ret, Expr::FieldAccess { .. })
                        && self.is_owned_heap_handle_ty(&rty)
                    {
                        self.error(
                            "DROP_ALIAS",
                            &f.name,
                            *span,
                            "cannot move an owned field out of its enclosing struct".into(),
                            vec![],
                        );
                    } else if self.is_owned_heap_handle_ty(&rty)
                        && self.expr_may_borrow_handle(v, env)
                    {
                        self.error(
                            "MVS_BORROW_ESCAPE_RETURN",
                            &f.name,
                            *span,
                            format!(
                                "cannot return borrowed container element ({}) from '{}'",
                                rty.display(),
                                f.name
                            ),
                            vec![],
                        );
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
                let base = self.moves.clone();
                let mut then_env = env.clone();
                self.refine_match_bounds(&mut then_env, cond, true);
                self.check_block(then_blk, f, active_tier, &mut then_env, None);
                let then_moves = std::mem::replace(&mut self.moves, base.clone());
                if let Some(eb) = else_blk {
                    let mut else_env = env.clone();
                    self.refine_match_bounds(&mut else_env, cond, false);
                    self.check_block(eb, f, active_tier, &mut else_env, None);
                }
                let else_moves = std::mem::take(&mut self.moves);

                let then_term = block_always_terminates(then_blk);
                let else_term = else_blk.as_ref().is_some_and(block_always_terminates);
                let else_leaves = else_blk.as_ref().is_some_and(block_always_leaves);
                let paths = [
                    (!block_always_leaves(then_blk)).then_some(then_moves),
                    (!else_leaves).then_some(else_moves),
                ];
                self.moves = Moves::after_paths(paths.into_iter().flatten()).unwrap_or(base);
                self.sync_env_moved(env);
                if then_term != else_term {
                    self.refine_match_bounds(env, cond, else_term);
                }
                if then_term && else_term {
                    for v in env.values_mut() {
                        v.moved = true;
                    }
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                let outer = env.clone();
                let before = self.moves.clone();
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
                    self.check_contract(inv, f, active_tier, env, &TypeExpr::Bool);
                }
                if let Some(dec) = decreases {
                    let dty = self.check_contract(dec, f, active_tier, env, &TypeExpr::U64);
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
                let cond = Some(cond);
                self.check_loop_body(cond, body, f, active_tier, env, (&outer, &before));
                self.sync_env_moved(env);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
            } => {
                let ity = self.check_expr_or_pipeline(iter, f, active_tier, env, None, false);
                let elem_ty = pipeline_elem_ty(&ity).or_else(|| match &ity {
                    TypeExpr::Named(n) => vec_elem_ty(n),
                    _ => None,
                });
                let elem_ty = elem_ty.unwrap_or_else(|| {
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
                });
                let before = self.moves.clone();
                let mut body_env = env.clone();
                let owned = !self.is_owned_heap_handle_ty(&elem_ty);
                let mut vi = self.new_var(elem_ty, false, false, owned);
                vi.guessed = Self::is_guess(iter, env);
                self.note_borrow(vi.binding_id..vi.binding_id + 1, iter, env);
                self.bind(&mut body_env, var, vi, f, *span);
                self.check_loop_body(None, body, f, active_tier, &body_env, (env, &before));
                self.sync_env_moved(env);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
                ..
            } => {
                let var_ty = self.check_range(start, end, f, active_tier, env, false);
                let before = self.moves.clone();
                let mut body_env = env.clone();
                let vi = self.new_var(var_ty, false, false, true);
                self.bind(&mut body_env, var, vi, f, *span);
                self.check_loop_body(None, body, f, active_tier, &body_env, (env, &before));
                self.sync_env_moved(env);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                reduce,
                body,
                span,
                ..
            } => {
                let var_ty = self.check_range(start, end, f, active_tier, env, false);
                let mut outer_vars: BTreeSet<String> = env.keys().cloned().collect();
                if let Some((acc, op)) = reduce {
                    match env.get(acc) {
                        None => self.error(
                            "UNDEFINED_VAR",
                            &f.name,
                            *span,
                            format!("undefined reduction variable '{acc}' in par_for reduce"),
                            vec![],
                        ),
                        Some(vinfo) => {
                            if !vinfo.mutable {
                                self.error(
                                    "IMMUTABLE_MUTATION",
                                    &f.name,
                                    *span,
                                    format!(
                                        "par_for reduction variable '{acc}' must be declared `let mut {acc}`"
                                    ),
                                    vec![format!("declare `let mut {acc} = ...;`")],
                                );
                            }
                            let ty_ok = match op {
                                BinOp::Add => {
                                    matches!(
                                        vinfo.ty,
                                        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64
                                    )
                                }
                                BinOp::WrapAdd | BinOp::BitXor => {
                                    matches!(vinfo.ty, TypeExpr::U64 | TypeExpr::I64)
                                }
                                _ => false,
                            };
                            if !ty_ok {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    *span,
                                    format!(
                                        "par_for reduce({}: {}) requires a compatible numeric accumulator, found {}",
                                        op.as_str(),
                                        acc,
                                        vinfo.ty.display()
                                    ),
                                    vec![],
                                );
                            }
                            // Privatized per-chunk accumulator is race-free by construction.
                            outer_vars.remove(acc);
                        }
                    }
                }
                let mut inner_vars = BTreeSet::new();
                inner_vars.insert(var.clone());
                if let Some((acc, _)) = reduce {
                    inner_vars.insert(acc.clone());
                }
                self.check_par_for_race_freedom(body, var, &outer_vars, &mut inner_vars, &f.name);
                let mut writes = BTreeSet::new();
                self.collect_closure_rw(stmt, env, &mut writes, &mut BTreeSet::new());
                for changed in writes {
                    self.error(
                        "DATA_RACE_SHARED_MUT",
                        &f.name,
                        *span,
                        format!(
                            "par_for cannot run a closure that changes outer variable '{changed}' across parallel threads"
                        ),
                        vec!["send the values over a `Channel`, or use a `for` loop".into()],
                    );
                }
                for resized in self.resized_by_turns(body, env) {
                    self.error(
                        "DATA_RACE_SHARED_MUT",
                        &f.name,
                        *span,
                        format!(
                            "par_for cannot make outer variable '{resized}' longer or shorter across parallel threads"
                        ),
                        vec!["send the values over a `Channel`, or use a `for` loop".into()],
                    );
                }

                let before = self.moves.clone();
                let mut body_env = env.clone();
                let vi = self.new_var(var_ty, false, false, true);
                self.bind(&mut body_env, var, vi, f, *span);
                self.check_block(body, f, active_tier, &mut body_env, None);
                let after = std::mem::replace(&mut self.moves, before);
                for (name, info) in env.iter() {
                    let is_new = |moves: &Moves| moves.moved.contains_key(&info.binding_id);
                    if is_new(&after) && !is_new(&self.moves) && self.is_container_ty(&info.ty) {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!("par_for cannot move outer variable '{name}' in every turn"),
                            vec!["make the value in the body".into()],
                        );
                    }
                }
            }
            Stmt::Parallel { body, span } => {
                // Static Zero-Data-Race Disjointness Proof across all concurrent branches!
                let mut branch_rw: Vec<(BTreeSet<String>, BTreeSet<String>)> = Vec::new();
                for s in &body.stmts {
                    let mut writes = BTreeSet::new();
                    let mut reads = BTreeSet::new();
                    self.collect_stmt_rw(s, &mut writes, &mut reads);
                    self.collect_closure_rw(s, env, &mut writes, &mut reads);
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
                    self.mark_var_moved(env, &tv, span.line);
                }
            }
            Stmt::Arena { body, .. } => {
                self.has_arena = true;
                let mut arena_env = env.clone();
                self.check_block(body, f, active_tier, &mut arena_env, None);
                self.sync_env_moved(env);
            }
            Stmt::Break(span) => {
                if self.loop_depth == 0 {
                    self.error(
                        "BREAK_OUTSIDE_LOOP",
                        &f.name,
                        *span,
                        "`break` can only be used inside a `while` or `for` loop".into(),
                        vec![],
                    );
                }
                self.loop_exits.breaks.push(self.moves.clone());
            }
            Stmt::Continue(span) => {
                if self.loop_depth == 0 {
                    self.error(
                        "CONTINUE_OUTSIDE_LOOP",
                        &f.name,
                        *span,
                        "`continue` can only be used inside a `while` or `for` loop".into(),
                        vec![],
                    );
                }
                self.loop_exits.continues.push(self.moves.clone());
            }
            Stmt::ExprStmt { expr, .. } => {
                if let Expr::Match {
                    scrutinee,
                    arms,
                    span,
                } = expr
                {
                    self.check_match_expr(
                        scrutinee,
                        arms,
                        *span,
                        f,
                        active_tier,
                        env,
                        None,
                        false,
                        true,
                    );
                } else {
                    let ty = self.check_expr_or_pipeline(expr, f, active_tier, env, None, false);
                    self.check_dropped(expr, &ty, f, env);
                }
            }
        }
    }
}
