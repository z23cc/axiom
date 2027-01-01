use super::maps::KeyUse;
use super::*;
use crate::verify::expr_ty::{container_elem_ty, pipeline_elem_ty, vec_elem_ty};

impl Checker<'_> {
    fn check_discarded_result(&mut self, expr: &Expr, f: &FnDef) {
        match expr {
            Expr::Binary { op, span, .. } if op.is_comparison() => self.error(
                "DISCARDED_COMPARISON",
                &f.name,
                *span,
                format!("the result of `{}` is discarded", op.as_str()),
                vec![
                    "use the comparison in a condition or assertion, or write `=` for assignment"
                        .into(),
                ],
            ),
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                self.check_discarded_tail(then_blk, f);
                self.check_discarded_tail(else_blk, f);
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    self.check_discarded_result(&arm.body, f);
                }
            }
            _ => {}
        }
    }

    fn check_discarded_tail(&mut self, block: &Block, f: &FnDef) {
        if let Some(tail) = &block.tail {
            self.check_discarded_result(tail, f);
        }
    }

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
        // Follow only discarded results, never conditions, arguments or closure bodies.
        match stmt {
            Stmt::ExprStmt { expr, .. } => self.check_discarded_result(expr, f),
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                self.check_discarded_tail(then_blk, f);
                if let Some(block) = else_blk {
                    self.check_discarded_tail(block, f);
                }
            }
            Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::While { body, .. }
            | Stmt::ParFor { body, .. } => self.check_discarded_tail(body, f),
            _ => {}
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
                // The parser takes `let (a, b) = (v, 1);` apart. A container moves, as into a tuple.
                let moved = match value {
                    Expr::Var(source, span)
                        if (name.starts_with("__tup_") || source.starts_with("__tup_"))
                            && env
                                .get(source)
                                .is_some_and(|var| self.is_owned_heap_handle_ty(&var.ty)) =>
                    {
                        Some(value.clone().into_taken(*span))
                    }
                    _ => None,
                };
                let value = moved.as_ref().unwrap_or(value);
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
                            vec![self.take_out_advice(&vty, Some(ann)).unwrap_or_else(|| {
                                format!("convert expression to {}", ann.display())
                            })],
                        );
                    }
                    ann.clone()
                } else {
                    vty
                };
                if let Some(arity) = tuple_binding_arity(name)
                    && !self
                        .tuple_types(&final_ty)
                        .is_some_and(|parts| parts.len() == arity)
                {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "expected a tuple of {arity} elements, found {}",
                            final_ty.display()
                        ),
                        vec![],
                    );
                }
                // What a contract only borrows cannot end there, because nothing in it changes a
                // container.
                if !self.in_contract || !self.is_only_borrowed(value, env) {
                    self.require_drop_effects(&final_ty, f, *span);
                }
                self.check_named(value, &final_ty, name, f, env);
                self.check_alias(value, &final_ty, (name, *mutable), f, env);
                let linear = self.is_linear_type(&final_ty);
                let guessed = ty.is_none() && Self::is_guess(value, env);
                let owned = !((guessed || self.is_owned_heap_handle_ty(&final_ty))
                    && self.is_borrowed(value, env));
                let mut vi = self.new_var(final_ty, *mutable, linear, owned);
                vi.guessed = guessed;
                vi.unwritten_elems = ty.is_none() && self.has_unwritten_elems(value, env);
                self.note_value(&vi, value, Gets::Value, f, env);
                self.bind(env, name, vi, f, *span);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let base = match target {
                    LValue::Field { base, .. } | LValue::Index { base, .. } => {
                        env.get_key_value(base)
                    }
                    LValue::Var(..) | LValue::TableField { .. } => None,
                };
                let base = base.map(|(name, var)| {
                    let base = Expr::Var(name.clone(), *span);
                    self.operand(&base, &var.ty, ParamMode::Mut, env)
                });
                let target_ty = match target {
                    LValue::Var(name, tspan) => {
                        if let Some(info) = env.get(name).cloned() {
                            self.note_change(info.binding_id, name);
                            self.note_new_value((name, &info), *span);
                            if self.params.contains(&info.binding_id) {
                                self.replacements.assign(f, name);
                            }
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
                            let is_buffer = matches!(self.resolve_alias(&info.ty), TypeExpr::Named(n) if n == "StrBuf");
                            let gets_new_value = (is_buffer || self.is_container_ty(&info.ty))
                                && !self.is_linear_type(&info.ty);
                            if info.moved && moved.is_none_or(|m| m.direct) && !gets_new_value {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *tspan,
                                    format!("cannot assign to moved variable '{}'", name),
                                    vec![],
                                );
                            }
                            self.check_not_in_transit(name, info.binding_id, f, *tspan);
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
                            if !self.refuse_expired_element(base, info.binding_id, f, *fspan)
                                && info.moved
                            {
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
                            self.note_whole((base, &info), How::Assigns, *span);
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
                        self.check_row_key(table, key, f, active_tier, env, false);
                        self.note_column_change((table, key, field), env, *span);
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
                            if !self.refuse_expired_element(base, vinfo.binding_id, f, *ispan)
                                && vinfo.moved
                            {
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
                            self.note_index_change((base, &vinfo), index, env, *span);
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
                let before_rhs = self.changes.len();
                let vty = self.check_expr(value, f, active_tier, env, Some(&target_ty), false);
                // Except for += and -=, the parser gives the binary operator the assignment token.
                // Resolve mutations by binding after checking the RHS, including method modes.
                let compound = *op != AssignOp::Assign
                    || matches!(value,
                    Expr::Binary { span: operator, .. } if operator.start == span.start && span.end > span.start);
                if compound
                    && let LValue::Var(name, _) | LValue::Field { base: name, .. } = target
                    && env
                        .get(name)
                        .is_some_and(|var| self.changed_since(before_rhs, var.binding_id))
                {
                    self.error(
                        "COMPOUND_TARGET_WRITE",
                        &f.name,
                        *span,
                        format!("compound assignment value may modify '{name}'"),
                        vec!["evaluate it in a let binding first".into()],
                    );
                }
                if !compound
                    && let LValue::Index { base, .. } = target
                    && let Some(TypeExpr::Named(vec)) =
                        env.get(base).map(|var| self.resolve_alias(&var.ty).clone())
                {
                    self.check_byte_literal(value, &vec, f);
                }
                // The right side can still read the old element.
                let is_element = |base: &str| {
                    let ty = env.get(base).map(|info| &info.ty);
                    matches!(ty, Some(TypeExpr::Named(n)) if vec_elem_ty(n).is_some())
                };
                if matches!(target, LValue::Index { base, .. } if is_element(base)) {
                    self.keep_vec_element(value, &target_ty, f, env, false);
                } else {
                    self.require_drop_effects(&target_ty, f, *span);
                    if let LValue::Var(name, _) = target {
                        self.check_alias(value, &target_ty, (name, true), f, env);
                    }
                    if matches!(target, LValue::Index { .. } | LValue::TableField { .. }) {
                        self.keep_value(value, &target_ty, f, env, false);
                    }
                }
                self.check_operands_stay(base.as_slice(), f);
                match target {
                    LValue::Var(name, _) => self.replace_value(name, *span, env),
                    LValue::Index { base, index, .. } => {
                        let what = format!("{base}[...] = ...");
                        let whole = Expr::Var(base.clone(), *span);
                        self.change_container(&whole, Does::Swaps, &what, *span, env);
                        let element = Expr::TableIndex {
                            table: base.clone(),
                            key: index.clone(),
                            span: *span,
                        };
                        self.change_container(&element, Does::Keeps, &what, *span, env);
                    }
                    // An owned field cannot get another value.
                    LValue::Field { .. } | LValue::TableField { .. } => {}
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
                } else if *op != AssignOp::Assign
                    && !self.check_arithmetic(op.as_str(), (&target_ty, &vty), f, *span)
                {
                    // `x += y` computes, as `x = x + y` does.
                } else if !self.type_assignable(&vty, &target_ty) {
                    let vector = match target {
                        LValue::Index { base, .. } => env.get(base).map(|v| (base, v.ty.clone())),
                        _ => None,
                    };
                    match vector {
                        Some((base, TypeExpr::Named(vec))) if vec_elem_ty(&vec).is_some() => {
                            let vector = Expr::Var(base.clone(), *span);
                            let elem = vec_elem_ty(&vec).unwrap_or(TypeExpr::U64);
                            if !self.refuse_signed_elem(value, (&vector, &elem), &vty, f, env) {
                                self.refuse_elem((&vector, &vec), &vty, f, *span);
                            }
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
                            self.take_out_advice(&vty, Some(&target_ty))
                                .into_iter()
                                .collect(),
                        ),
                    }
                }
                if let LValue::Var(name, _) = target
                    && let Some(info) = env.get(name).cloned()
                {
                    let borrows = self.is_borrowed(value, env);
                    self.note_value(&info, value, Gets::Value, f, env);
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
            Stmt::Return { value, span } => {
                if let Some(v) = value {
                    self.keep(v);
                }
                let from = match self.body.name() {
                    Some(name) => format!("from {name}"),
                    None => format!("from '{}'", f.name),
                };
                let expected = self.body.expected(f);
                let given = value.as_ref().map(|v| {
                    let ty = self.check_expr(v, f, active_tier, env, expected.as_ref(), false);
                    self.check_gives(v, &ty, Goes::Out(&from), f, env);
                    (Self::is_guessed_ty(v, &ty, env), ty)
                });
                self.check_return(given, f, *span);
                if matches!(self.body, Body::Function) {
                    self.unconsumed.extend(self.moves.pending.keys());
                    self.moves.pending.clear();
                }
            }
            Stmt::Fail {
                err_name,
                message,
                span,
            } => {
                self.contract_effect(&format!("fails with `{err_name}`"), f, *span);
                if !self.in_contract && !f.fails.contains(err_name) {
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
                self.moves.pending.clear();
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
                        self.unlabel_advice(&cty),
                    );
                }
                let base = self.moves.clone();
                let mut then_env = env.clone();
                self.moves.on_condition(cond, true);
                self.refine_match_bounds(&mut then_env, cond, true);
                self.check_block(then_blk, f, active_tier, &mut then_env, None);
                let then_moves = std::mem::replace(&mut self.moves, base.clone());
                self.moves.on_condition(cond, false);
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
                self.moves = base.after_branches(paths.into_iter().flatten());
                self.sync_env_moved(env);
                if then_term != else_term {
                    self.refine_match_bounds(env, cond, else_term);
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
                let head = |checker: &mut Self, env: &mut BTreeMap<String, VarInfo>| {
                    let bool = Some(&TypeExpr::Bool);
                    let cty = checker.check_expr(cond, f, active_tier, env, bool, false);
                    if cty != TypeExpr::Bool {
                        checker.error(
                            "COND_NOT_BOOL",
                            &f.name,
                            cond.span(),
                            format!("while condition must be bool, found {}", cty.display()),
                            checker.unlabel_advice(&cty),
                        );
                    }
                    for inv in invariants {
                        checker.check_condition("invariant", inv, f, active_tier, env);
                    }
                    if let Some(dec) = decreases {
                        checker.check_decreases("loop", dec, f, active_tier, env);
                    }
                };
                head(self, env);
                let head = LoopHead { cond, check: &head };
                self.check_loop_body(Some(head), body, f, active_tier, env, (&outer, &before));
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
                vi.unwritten_elems = self.has_unwritten_elems(iter, env);
                self.note_value(&vi, iter, Gets::Element, f, env);
                self.bind(&mut body_env, var, vi, f, *span);
                self.start_iteration(iter, env);
                self.check_loop_body(None, body, f, active_tier, &body_env, (env, &before));
                self.end_iteration(f);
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
                        }
                    }
                }
                let before = self.moves.clone();
                let turn = self.new_var(var_ty, false, false, true);
                let sum = reduce.as_ref().map(|(acc, _)| acc.as_str());
                self.check_turns((var, turn), body, sum, f, active_tier, env, *span);
                let after = std::mem::replace(&mut self.moves, before);
                for (name, info) in env.iter() {
                    let is_new = |moves: &Moves| moves.moved.contains_key(&info.binding_id);
                    let is_owner = self.is_owned_heap_handle_ty(&info.ty);
                    if is_new(&after) && !is_new(&self.moves) && is_owner {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!("par_for cannot move outer variable '{name}' in every turn"),
                            vec!["make the value in the body".into()],
                        );
                    }
                }
                // Each turn can change a container, but that moves nothing.
                let outer = |var| env.values().any(|info| info.binding_id == var);
                self.moves.loans.join_expired(&after.loans, outer);
            }
            Stmt::Parallel { body, span } => {
                self.check_branches(body, f, active_tier, env, *span);
            }
            Stmt::Spawn { body, span } => {
                self.can_escape = true;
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
                self.check_task(body, f, active_tier, &mut spawn_env);
                // Any outer owned handle moved via `take v` into `spawn` is moved in the parent!
                for tv in taken_outer {
                    self.mark_var_moved(env, &tv, *span);
                }
            }
            Stmt::Arena { body, .. } => {
                self.can_escape = true;
                let mut arena_env = env.clone();
                self.check_block(body, f, active_tier, &mut arena_env, None);
                self.sync_env_moved(env);
            }
            Stmt::Break(span) => {
                self.check_loop_jump("BREAK_OUTSIDE_LOOP", "break", f, *span);
                self.loop_exits.breaks.push(self.moves.clone());
                self.moves.pending.clear();
            }
            Stmt::Continue(span) => {
                self.check_loop_jump("CONTINUE_OUTSIDE_LOOP", "continue", f, *span);
                self.loop_exits.continues.push(self.moves.clone());
                self.moves.pending.clear();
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
