//! Path-sensitive symbolic statement & inductive loop execution for SMT proofs.

use super::*;

/// Whether an arm of an `if`, or an arm of the `if` that is its value, has statements.
fn arm_has_statements(arm: &Block) -> bool {
    !arm.stmts.is_empty()
        || matches!(arm.tail.as_deref(), Some(Expr::IfExpr { then_blk, else_blk, .. })
            if arm_has_statements(then_blk) || arm_has_statements(else_blk))
}

impl<'a> SmtBuilder<'a> {
    fn eval_binding(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let value = self.eval_expr(expr, state, initial, true)?;
        // Copying an SMT array into another binding loses shared mutations.
        if matches!(value, SymVal::Vec { .. } | SymVal::Map { .. })
            && matches!(expr, Expr::Var(..) | Expr::FieldAccess { .. })
        {
            self.unsupported_reason = Some(
                "shared container bindings require alias tracking; falling back to Tier 2 simulation".into(),
            );
            return None;
        }
        Some(value)
    }

    /// Follows every path from `state` to the end of `stmts` and `tail`. `None` means that a
    /// path could not be translated, and `unsupported_reason` says why: a proof over the other
    /// paths would claim too much.
    pub(super) fn exec_stmts(
        &mut self,
        stmts: &[Stmt],
        tail: Option<&Expr>,
        state: SymState,
        initial: &SymState,
        out_paths: &mut Vec<SymState>,
    ) -> Option<()> {
        if out_paths.len() > MAX_PATHS {
            self.unsupported_reason =
                Some(format!("path explosion limit reached (>{MAX_PATHS} paths)"));
        }
        if self.unsupported_reason.is_some() {
            return None;
        }
        let mut cur = state;
        let Some((first, rest)) = stmts.split_first() else {
            // An arm with statements can assign, return or fail, so each arm is its own path.
            if let Some(Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            }) = tail
            {
                if arm_has_statements(then_blk) || arm_has_statements(else_blk) {
                    let csmt = self.eval_scalar(cond, &mut cur, initial, true)?;
                    let (then_state, else_state) = cur.split(&csmt);
                    out_paths.extend(self.exec_block(then_blk, then_state, initial)?);
                    out_paths.extend(self.exec_block(else_blk, else_state, initial)?);
                    return Some(());
                }
            }
            if let Some(Expr::Try { expr: inner, .. }) = tail {
                let paths = self.eval_try_source_paths(inner, &mut cur, initial)?;
                for (mut pstate, raw) in paths {
                    match self.split_try_val(&raw) {
                        Some(Err(early)) => {
                            pstate.return_val = Some(early);
                            pstate.returned = true;
                            out_paths.push(pstate);
                        }
                        Some(Ok(unwrapped)) => {
                            pstate.return_val = Some(unwrapped);
                            out_paths.push(pstate);
                        }
                        None => {
                            pstate.return_val = Some(raw);
                            out_paths.push(pstate);
                        }
                    }
                }
                return Some(());
            }
            cur.return_val = Some(match tail {
                Some(tail) => self.eval_expr(tail, &mut cur, initial, true)?,
                None => SymVal::Unit,
            });
            out_paths.push(cur);
            return Some(());
        };

        match first {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Expr::Try { expr: inner, .. } = value {
                    let paths = self.eval_try_source_paths(inner, &mut cur, initial)?;
                    for (mut pstate, raw) in paths {
                        let mut v = match self.split_try_val(&raw) {
                            Some(Err(early)) => {
                                pstate.return_val = Some(early);
                                pstate.returned = true;
                                out_paths.push(pstate);
                                continue;
                            }
                            Some(Ok(unwrapped)) => unwrapped,
                            None => raw,
                        };
                        if let Some(ty) = ty {
                            v = self.conform(v, ty);
                        }
                        if let Some(TypeExpr::Named(aname)) = ty {
                            if let Some(td) = self.refinements.get(aname) {
                                let mut rstate = pstate.clone();
                                rstate.vars.insert("self".into(), v.clone());
                                let rsnap = rstate.clone();
                                let rsmt =
                                    self.eval_scalar(&td.predicate, &mut rstate, &rsnap, false)?;
                                self.obligations.push(Obligation {
                                    clause_label: format!(
                                        "let refinement `{}: {}`: {}",
                                        name,
                                        aname,
                                        fmt::format_expr(&td.predicate)
                                    ),
                                    fault_kind: format!("refinement_violated({})", aname),
                                    path_conds: pstate.path_conds.clone(),
                                    assertion: rsmt,
                                    extra_assumptions: pstate.assumptions.clone(),
                                    suggestions: vec![format!(
                                        "ensure value assigned to `{}` satisfies `{}`",
                                        name,
                                        fmt::format_expr(&td.predicate)
                                    )],
                                    inspect_exprs: pstate.inspect_exprs.clone(),
                                });
                            }
                        }
                        pstate.bind(name, v);
                        self.exec_stmts(rest, tail, pstate, initial, out_paths)?;
                    }
                    return Some(());
                }
                let mut v = self.eval_binding(value, &mut cur, initial)?;
                if let Some(ty) = ty {
                    v = self.conform(v, ty);
                }
                if let Some(TypeExpr::Named(aname)) = ty {
                    if let Some(td) = self.refinements.get(aname) {
                        let mut rstate = cur.clone();
                        rstate.vars.insert("self".into(), v.clone());
                        let rsnap = rstate.clone();
                        let rsmt = self.eval_scalar(&td.predicate, &mut rstate, &rsnap, false)?;
                        self.obligations.push(Obligation {
                            clause_label: format!(
                                "let refinement `{}: {}`: {}",
                                name,
                                aname,
                                fmt::format_expr(&td.predicate)
                            ),
                            fault_kind: format!("refinement_violated({})", aname),
                            path_conds: cur.path_conds.clone(),
                            assertion: rsmt,
                            extra_assumptions: cur.assumptions.clone(),
                            suggestions: vec![format!(
                                "ensure value assigned to `{}` satisfies `{}`",
                                name,
                                fmt::format_expr(&td.predicate)
                            )],
                            inspect_exprs: cur.inspect_exprs.clone(),
                        });
                    }
                }
                cur.bind(name, v);
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let rhs_val = self.eval_binding(value, &mut cur, initial)?;
                match target {
                    LValue::Var(vname, _) => {
                        let old = cur.vars.get(vname);
                        let new_val = match (op, old) {
                            (AssignOp::Assign, Some(old)) => self.conform(rhs_val, &old.ty()),
                            (AssignOp::Assign, None) => rhs_val,
                            (AssignOp::AddAssign | AssignOp::SubAssign, _) => {
                                self.apply_compound_assign(vname, old, *op, &rhs_val, value, &cur)?
                            }
                        };
                        cur.vars.insert(vname.clone(), new_val);
                    }
                    LValue::Field { base, field, .. } => {
                        let label = format!("{}.{}", base, field);
                        let old_field = match cur.vars.get(base) {
                            Some(SymVal::Struct(_, fs)) | Some(SymVal::Variant(_, _, fs)) => {
                                fs.get(field).cloned()
                            }
                            _ => None,
                        };
                        let old = old_field.as_ref();
                        let new_val = match (op, old) {
                            (AssignOp::Assign, Some(old)) => self.conform(rhs_val, &old.ty()),
                            (AssignOp::Assign, None) => rhs_val,
                            (AssignOp::AddAssign | AssignOp::SubAssign, _) => {
                                self.apply_compound_assign(&label, old, *op, &rhs_val, value, &cur)?
                            }
                        };
                        if let Some(SymVal::Struct(_, fs)) | Some(SymVal::Variant(_, _, fs)) =
                            cur.vars.get_mut(base)
                        {
                            fs.insert(field.clone(), new_val);
                        }
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        let ksmt = self.eval_scalar(key, &mut cur, initial, true)?;
                        let human_key = fmt::format_expr(key);
                        let old = self.select_cell(table, field, &ksmt, &human_key, &mut cur)?;
                        let fty = self.column_ty(table, field)?;
                        let label = format!("{table}[{human_key}].{field}");
                        let new_val = match op {
                            AssignOp::Assign => self.conform(rhs_val, &fty),
                            AssignOp::AddAssign | AssignOp::SubAssign => self
                                .apply_compound_assign(
                                    &label,
                                    Some(&old),
                                    *op,
                                    &rhs_val,
                                    value,
                                    &cur,
                                )?,
                        };
                        if let Some(new_smt) = new_val.smt_expr() {
                            let arr = cur.column(table, field);
                            let updated = format!("(store {arr} {ksmt} {new_smt})");
                            let updated = self.symbols.short(column_sort(&fty), updated);
                            cur.tables.insert((table.clone(), field.clone()), updated);
                        }
                    }
                    LValue::Index { base, index, .. } => {
                        let iv = self.eval_expr(index, &mut cur, initial, true)?;
                        match cur.vars.get(base).cloned() {
                            Some(SymVal::Vec {
                                arr,
                                len,
                                ty_name,
                                elem_ty,
                            }) => {
                                let ismt = iv.smt_expr()?;
                                let label = format!("{base}[{}]", fmt::format_expr(index));
                                self.emit_vec_bounds_obligation(base, &len, index, &ismt, &cur);
                                if elem_ty == TypeExpr::U64 {
                                    let old = {
                                        let el = format!("(select {arr} {ismt})");
                                        if ty_name == "Vec<u8>" {
                                            let domain = format!("(and (>= {el} 0) (<= {el} 255))");
                                            if !cur.assumptions.contains(&domain) {
                                                cur.assumptions.push(domain);
                                            }
                                        } else {
                                            self.assume_int_domain(&el, &TypeExpr::U64, &mut cur);
                                        }
                                        SymVal::Int(el, TypeExpr::U64)
                                    };
                                    let new_val = match op {
                                        AssignOp::Assign => self.conform(rhs_val, &TypeExpr::U64),
                                        AssignOp::AddAssign | AssignOp::SubAssign => self
                                            .apply_compound_assign(
                                                &label,
                                                Some(&old),
                                                *op,
                                                &rhs_val,
                                                value,
                                                &cur,
                                            )?,
                                    };
                                    if let Some(nsmt) = new_val.smt_expr() {
                                        let stored = if ty_name == "Vec<u8>" {
                                            format!("(mod {nsmt} 256)")
                                        } else {
                                            nsmt
                                        };
                                        let new_arr = self.symbols.short(
                                            "(Array Int Int)",
                                            format!("(store {arr} {ismt} {stored})"),
                                        );
                                        cur.vars.insert(
                                            base.clone(),
                                            SymVal::Vec {
                                                arr: new_arr,
                                                len,
                                                ty_name,
                                                elem_ty,
                                            },
                                        );
                                    }
                                }
                            }
                            Some(SymVal::Map {
                                vals,
                                has,
                                len,
                                ty_name,
                                val_ty,
                            }) => {
                                let ksmt = iv.smt_expr()?;
                                let label = format!("{base}[{}]", fmt::format_expr(index));
                                let old = self.eval_map_get(&vals, &has, &ksmt, &val_ty, &mut cur);
                                let new_val = match op {
                                    AssignOp::Assign => self.conform(rhs_val, &val_ty),
                                    AssignOp::AddAssign | AssignOp::SubAssign => self
                                        .apply_compound_assign(
                                            &label,
                                            Some(&old),
                                            *op,
                                            &rhs_val,
                                            value,
                                            &cur,
                                        )?,
                                };
                                if let Some(nsmt) = new_val.smt_expr() {
                                    let was_present = format!("(select {has} {ksmt})");
                                    let new_vals = self.symbols.short(
                                        "(Array Int Int)",
                                        format!("(store {vals} {ksmt} {nsmt})"),
                                    );
                                    let new_has = self.symbols.short(
                                        "(Array Int Bool)",
                                        format!("(store {has} {ksmt} true)"),
                                    );
                                    let new_len = self.symbols.short(
                                        "Int",
                                        format!("(ite {was_present} {len} (+ {len} 1))"),
                                    );
                                    cur.vars.insert(
                                        base.clone(),
                                        SymVal::Map {
                                            vals: new_vals,
                                            has: new_has,
                                            len: new_len,
                                            ty_name,
                                            val_ty,
                                        },
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Return { value, .. } => {
                if let Some(Expr::Try { expr: inner, .. }) = value {
                    let paths = self.eval_try_source_paths(inner, &mut cur, initial)?;
                    for (mut pstate, raw) in paths {
                        let rv = match self.split_try_val(&raw) {
                            Some(Err(early)) => early,
                            Some(Ok(unwrapped)) => unwrapped,
                            None => raw,
                        };
                        pstate.return_val = Some(rv);
                        pstate.returned = true;
                        out_paths.push(pstate);
                    }
                    return Some(());
                }
                cur.return_val = Some(match value {
                    Some(v) => self.eval_expr(v, &mut cur, initial, true)?,
                    None => SymVal::Unit,
                });
                cur.returned = true;
                out_paths.push(cur);
                Some(())
            }
            Stmt::Fail { .. } => {
                cur.failed = true;
                out_paths.push(cur);
                Some(())
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let csmt = self.eval_scalar(cond, &mut cur, initial, true)?;
                let (then_state, else_state) = cur.split(&csmt);
                for (block, state) in [
                    (Some(then_blk), then_state),
                    (else_blk.as_ref(), else_state),
                ] {
                    let paths = match block {
                        Some(block) => self.exec_block(block, state, initial)?,
                        None => vec![state],
                    };
                    for path in paths {
                        if path.has_left() {
                            out_paths.push(path);
                        } else {
                            self.exec_stmts(rest, tail, path, initial, out_paths)?;
                        }
                    }
                }
                Some(())
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                if invariants.is_empty() && decreases.is_none() {
                    // 1. Try bounded constant `while` unrolling (up to 16 iterations, exact!).
                    if let Some(unrolled_states) =
                        self.try_unroll_const_while(cond, body, &cur, initial, out_paths)
                    {
                        for st in unrolled_states {
                            self.exec_stmts(rest, tail, st, initial, out_paths)?;
                        }
                        return Some(());
                    }
                    // 2. Try automatic inductive accumulator/induction invariant synthesis,
                    // committing ONLY when every base/step/termination obligation is Z3-proven.
                    let effects = self.effects.of_loop(cond, body);
                    let next_read = match rest {
                        [] => tail,
                        [Stmt::Return { value, .. }, ..] => value.as_ref(),
                        _ => None,
                    };
                    if let Some((synth_invs, synth_dec)) = synthesize_while_invariants(
                        cond,
                        body,
                        &cur,
                        &effects,
                        &self.symbols,
                        next_read,
                    ) {
                        let saved_obs = self.obligations.len();
                        let saved_out = out_paths.len();
                        let saved_unsup = self.unsupported_reason.clone();
                        let mut loop_escapes = Vec::new();
                        let ok = self
                            .verify_inductive_while(
                                cond,
                                &synth_invs,
                                synth_dec.as_ref(),
                                body,
                                &effects,
                                cur.clone(),
                                initial,
                                &mut loop_escapes,
                            )
                            .and_then(|post_loop| {
                                let new_obs = &self.obligations[saved_obs..];
                                if self.unsupported_reason.is_none()
                                    && !new_obs.is_empty()
                                    && all_obligations_unsat(&self.symbols, new_obs)
                                {
                                    Some(post_loop)
                                } else {
                                    None
                                }
                            });
                        if let Some(post_loop) = ok {
                            out_paths.extend(loop_escapes);
                            return self.exec_stmts(rest, tail, post_loop, initial, out_paths);
                        }
                        self.obligations.truncate(saved_obs);
                        out_paths.truncate(saved_out);
                        self.unsupported_reason = saved_unsup;
                    }
                    self.unsupported_reason = Some(
                        "loop without `invariant { ... }` or `decreases` deferred to Tier 2 Deterministic Simulation"
                            .into(),
                    );
                    return None;
                }
                let effects = self.effects.of_loop(cond, body);
                let post_loop = self.verify_inductive_while(
                    cond,
                    invariants,
                    decreases.as_ref(),
                    body,
                    &effects,
                    cur,
                    initial,
                    out_paths,
                )?;
                self.exec_stmts(rest, tail, post_loop, initial, out_paths)
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let sv = self.eval_expr(start, &mut cur, initial, true)?;
                let ev = self.eval_expr(end, &mut cur, initial, true)?;
                let (sv, ev) = SymVal::same_int_ty(sv, ev);
                let parse_const = |v: &SymVal| -> Option<i128> {
                    let s = v.smt_expr()?;
                    let tr = s.trim();
                    if let Ok(n) = tr.parse::<i128>() {
                        return Some(n);
                    }
                    tr.strip_prefix("(- ")
                        .and_then(|r| r.strip_suffix(')'))
                        .and_then(|n| n.trim().parse::<i128>().ok())
                        .map(|n| -n)
                };
                if let (Some(lo), Some(hi)) = (parse_const(&sv), parse_const(&ev)) {
                    let iters = hi.saturating_sub(lo);
                    if (0..=16).contains(&iters) {
                        let iv_ty = sv.ty();
                        let mut active = vec![cur];
                        for k in lo..hi {
                            let mut next_active = Vec::new();
                            let kval_smt = if k < 0 {
                                format!("(- {})", k.unsigned_abs())
                            } else {
                                k.to_string()
                            };
                            for mut st in active {
                                let depth = st.shadowed.len();
                                st.bind(var, SymVal::Int(kval_smt.clone(), iv_ty.clone()));
                                for mut after in self.exec_block(body, st, initial)? {
                                    after.leave_scope(depth);
                                    if after.has_left() {
                                        out_paths.push(after);
                                    } else {
                                        next_active.push(after);
                                    }
                                }
                                if next_active.len() > 32 {
                                    self.unsupported_reason = Some(
                                        "for-range unrolling exceeded path limit (>32 paths); deferred to Tier 2 Simulation"
                                            .into(),
                                    );
                                    return None;
                                }
                            }
                            active = next_active;
                        }
                        for st in active {
                            self.exec_stmts(rest, tail, st, initial, out_paths)?;
                        }
                        return Some(());
                    }
                }
                self.unsupported_reason = Some(
                    "loop/parallel block verification deferred to Tier 0 race-freedom + Tier 2 Simulation"
                        .into(),
                );
                None
            }
            Stmt::ForIn { .. }
            | Stmt::ParFor { .. }
            | Stmt::Parallel { .. }
            | Stmt::Spawn { .. }
            | Stmt::Arena { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {
                self.unsupported_reason = Some(
                    "loop/parallel block verification deferred to Tier 0 race-freedom + Tier 2 Simulation"
                        .into(),
                );
                None
            }
            Stmt::ExprStmt { expr, .. } => {
                self.eval_expr(expr, &mut cur, initial, true)?;
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
        }
    }

    /// Runs a nested block, including its tail, and ends its scope. The value of the tail is
    /// the `return_val` of a path that has not left the function.
    fn exec_block(
        &mut self,
        block: &Block,
        state: SymState,
        initial: &SymState,
    ) -> Option<Vec<SymState>> {
        let depth = state.shadowed.len();
        let mut paths = Vec::new();
        self.exec_stmts(
            &block.stmts,
            block.tail.as_deref(),
            state,
            initial,
            &mut paths,
        )?;
        for path in paths.iter_mut().filter(|p| !p.has_left()) {
            path.leave_scope(depth);
        }
        Some(paths)
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_inductive_while(
        &mut self,
        cond: &Expr,
        invariants: &[Expr],
        decreases: Option<&Expr>,
        body: &Block,
        effects: &Effects,
        mut cur: SymState,
        initial: &SymState,
        out_paths: &mut Vec<SymState>,
    ) -> Option<SymState> {
        // Inductive Hoare Logic Loop Verification + Z3 Termination Proof (`decreases`)!
        for (iidx, inv) in invariants.iter().enumerate() {
            if let Some(ismt) = self.eval_scalar(inv, &mut cur, initial, false) {
                self.obligations.push(Obligation {
                    clause_label: format!(
                        "loop invariant base[{}]: {}",
                        iidx,
                        fmt::format_expr(inv)
                    ),
                    fault_kind: "loop_invariant_entry_violated".into(),
                    path_conds: cur.path_conds.clone(),
                    assertion: ismt,
                    extra_assumptions: cur.assumptions.clone(),
                    suggestions: vec![
                        "ensure loop invariant holds before entering the loop".into(),
                    ],
                    inspect_exprs: cur.inspect_exprs.clone(),
                });
            }
        }

        let mut ind_state = cur.clone();
        self.havoc(effects, "inv", &mut ind_state);
        for inv in invariants {
            if let Some(ismt) = self.eval_scalar(inv, &mut ind_state, initial, false) {
                ind_state.assumptions.push(ismt);
            }
        }
        if let Some(csmt) = self.eval_scalar(cond, &mut ind_state, initial, true) {
            ind_state.path_conds.push(csmt);
        }

        let dec_before_smt = decreases.and_then(|dec| {
            let mut ds = ind_state.clone();
            let snap = ds.clone();
            self.eval_measure(dec, &mut ds, &snap)
        });

        for mut sp in self.exec_block(body, ind_state, initial)? {
            if sp.has_left() {
                out_paths.push(sp);
                continue;
            }
            if let (Some(dec), Some(ref before_smt)) = (decreases, &dec_before_smt) {
                if let Some(after_smt) = self.eval_measure(dec, &mut sp, initial) {
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "loop termination `decreases {}`",
                            fmt::format_expr(dec)
                        ),
                        fault_kind: "loop_termination_not_decreasing".into(),
                        path_conds: sp.path_conds.clone(),
                        assertion: format!(
                            "(and (>= {} 0) (>= {} 0) (< {} {}))",
                            before_smt, after_smt, after_smt, before_smt
                        ),
                        extra_assumptions: sp.assumptions.clone(),
                        suggestions: vec![format!(
                            "ensure every loop iteration strictly decreases `{}`",
                            fmt::format_expr(dec)
                        )],
                        inspect_exprs: sp.inspect_exprs.clone(),
                    });
                }
            }
            for (iidx, inv) in invariants.iter().enumerate() {
                if let Some(ismt) = self.eval_scalar(inv, &mut sp, initial, false) {
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "loop invariant step[{}]: {}",
                            iidx,
                            fmt::format_expr(inv)
                        ),
                        fault_kind: "loop_invariant_not_preserved".into(),
                        path_conds: sp.path_conds.clone(),
                        assertion: ismt,
                        extra_assumptions: sp.assumptions.clone(),
                        suggestions: vec![
                            "strengthen or correct loop invariant so one iteration preserves it"
                                .into(),
                        ],
                        inspect_exprs: sp.inspect_exprs.clone(),
                    });
                }
            }
        }

        let mut post_loop = cur;
        self.havoc(effects, "postloop", &mut post_loop);
        for inv in invariants {
            if let Some(ismt) = self.eval_scalar(inv, &mut post_loop, initial, false) {
                post_loop.assumptions.push(ismt);
            }
        }
        if let Some(csmt) = self.eval_scalar(cond, &mut post_loop, initial, false) {
            post_loop.path_conds.push(format!("(not {})", csmt));
        }
        Some(post_loop)
    }

    fn try_unroll_const_while(
        &mut self,
        cond: &Expr,
        body: &Block,
        cur: &SymState,
        initial: &SymState,
        out_paths: &mut Vec<SymState>,
    ) -> Option<Vec<SymState>> {
        // Quick guard: initial condition must already evaluate concretely.
        eval_const_bool(cond, cur, &self.symbols)?;

        let saved_obs = self.obligations.len();
        let saved_unsup = self.unsupported_reason.clone();
        let mut active = vec![cur.clone()];
        let mut exited = Vec::new();
        let mut escaped = Vec::new();

        for step in 0..=16 {
            if active.is_empty() {
                out_paths.extend(escaped);
                return Some(exited);
            }
            if step == 16 {
                break;
            }
            let mut next_active = Vec::new();
            let mut aborted = false;
            for mut st in active {
                match eval_const_bool(cond, &st, &self.symbols) {
                    Some(false) => {
                        if self.eval_scalar(cond, &mut st, initial, true).is_none()
                            || self.unsupported_reason.is_some()
                        {
                            aborted = true;
                            break;
                        }
                        exited.push(st);
                    }
                    Some(true) => {
                        if self.eval_scalar(cond, &mut st, initial, true).is_none()
                            || self.unsupported_reason.is_some()
                        {
                            aborted = true;
                            break;
                        }
                        let Some(afters) = self.exec_block(body, st, initial) else {
                            aborted = true;
                            break;
                        };
                        if self.unsupported_reason.is_some() {
                            aborted = true;
                            break;
                        }
                        for after in afters {
                            if after.has_left() {
                                escaped.push(after);
                            } else {
                                next_active.push(after);
                            }
                        }
                        if next_active.len() + exited.len() > 32 {
                            aborted = true;
                            break;
                        }
                    }
                    None => {
                        aborted = true;
                        break;
                    }
                }
            }
            if aborted {
                break;
            }
            active = next_active;
        }

        self.obligations.truncate(saved_obs);
        self.unsupported_reason = saved_unsup;
        None
    }

    fn apply_compound_assign(
        &mut self,
        lhs_label: &str,
        old_val: Option<&SymVal>,
        op: AssignOp,
        rhs_val: &SymVal,
        rhs_expr: &Expr,
        state: &SymState,
    ) -> Option<SymVal> {
        let ty = old_val.map_or(TypeExpr::Unit, SymVal::ty);
        let (left, right) = SymVal::same_int_ty(old_val?.clone(), rhs_val.clone());
        let (Some(ls), Some(rs)) = (left.smt_expr(), right.smt_expr()) else {
            self.unsupported_reason = Some(format!(
                "cannot translate `{lhs_label} {} {}` to SMT",
                op.as_str(),
                fmt::format_expr(rhs_expr)
            ));
            return None;
        };
        if left.ty() == TypeExpr::I64 {
            let operator = match op {
                AssignOp::AddAssign => "+",
                AssignOp::SubAssign => "-",
                AssignOp::Assign => return Some(right),
            };
            let label = format!("{lhs_label} {} {}", op.as_str(), fmt::format_expr(rhs_expr));
            let value = self.checked_i64(format!("({operator} {ls} {rs})"), label, state);
            return Some(self.short(value.stored_over(old_val)));
        }
        match op {
            AssignOp::AddAssign => {
                let res = format!("(+ {} {})", ls, rs);
                if ty == TypeExpr::U64 {
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "arithmetic safety: {} += {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        fault_kind: format!(
                            "u64_overflow on {} += {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        path_conds: state.path_conds.clone(),
                        assertion: format!("(<= {} {})", res, U64_MAX_STR),
                        extra_assumptions: state.assumptions.clone(),
                        suggestions: vec![
                            format!(
                                "add guard: {} <= {} - {}",
                                lhs_label,
                                U64_MAX_STR,
                                fmt::format_expr(rhs_expr)
                            ),
                            "or add precondition to `requires { ... }`".into(),
                        ],
                        inspect_exprs: state.inspect_exprs.clone(),
                    });
                }
                let sum = self.checked(ty, res);
                Some(self.short(sum))
            }
            AssignOp::SubAssign => {
                let res = format!("(- {} {})", ls, rs);
                if ty == TypeExpr::U64 {
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "arithmetic safety: {} -= {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        fault_kind: format!(
                            "u64_underflow on {} -= {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        path_conds: state.path_conds.clone(),
                        assertion: format!("(>= {} 0)", res),
                        extra_assumptions: state.assumptions.clone(),
                        suggestions: vec![format!(
                            "add guard: {} >= {} before subtracting",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        )],
                        inspect_exprs: state.inspect_exprs.clone(),
                    });
                }
                let difference = self.checked(ty, res);
                Some(self.short(difference))
            }
            AssignOp::Assign => Some(right),
        }
    }
}

#[derive(Clone, Copy)]
enum ConstVal {
    Int(i128),
    Bool(bool),
}

pub(super) fn split_smt_args(inner: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => {
                if depth == 0 && start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(st) = start.take() {
                        args.push(&inner[st..=i]);
                    }
                }
            }
            c if c.is_whitespace() => {
                if depth == 0 {
                    if let Some(st) = start.take() {
                        args.push(&inner[st..i]);
                    }
                }
            }
            _ => {
                if depth == 0 && start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(st) = start {
        args.push(&inner[st..]);
    }
    args
}

fn parse_const_i128(s: &str, symbols: &Symbols) -> Option<i128> {
    fn eval_smt(s: &str, symbols: &Symbols, depth: usize) -> Option<i128> {
        if depth > 32 {
            return None;
        }
        let tr = s.trim();
        if let Ok(n) = tr.parse::<i128>() {
            return Some(n);
        }
        if let Some(&idx) = symbols.by_name.get(tr) {
            let term = symbols.list[idx].term.as_deref()?;
            return eval_smt(term, symbols, depth + 1);
        }
        let inner = tr.strip_prefix('(')?.strip_suffix(')')?.trim();
        let parts = split_smt_args(inner);
        match parts.as_slice() {
            ["-", a] => eval_smt(a, symbols, depth + 1)?.checked_neg(),
            ["+", a, b] => {
                eval_smt(a, symbols, depth + 1)?.checked_add(eval_smt(b, symbols, depth + 1)?)
            }
            ["-", a, b] => {
                eval_smt(a, symbols, depth + 1)?.checked_sub(eval_smt(b, symbols, depth + 1)?)
            }
            ["*", a, b] => {
                eval_smt(a, symbols, depth + 1)?.checked_mul(eval_smt(b, symbols, depth + 1)?)
            }
            _ => None,
        }
    }
    eval_smt(s, symbols, 0)
}

pub(super) struct VecLen {
    pub max: usize,
    pub exact: bool,
}

/// Follow only the current length term and its exact updates, never a
/// variable name across a havoc. Only unconditional comparisons count.
pub(super) fn known_vec_len(len: &str, state: &SymState, symbols: &Symbols) -> Option<VecLen> {
    fn resolve(len: &str, state: &SymState, symbols: &Symbols, depth: u8) -> Option<VecLen> {
        let next = depth.checked_sub(1)?;
        if let Ok(max) = len.parse() {
            return Some(VecLen { max, exact: true });
        }
        let mut upper: Option<usize> = None;
        for assumption in &state.assumptions {
            let Some(inner) = assumption
                .strip_prefix('(')
                .and_then(|s| s.strip_suffix(')'))
            else {
                continue;
            };
            let Some((op, args)) = inner.split_once(' ') else {
                continue;
            };
            let left = args.strip_prefix(len).and_then(|s| s.strip_prefix(' '));
            let right = args.strip_suffix(len).and_then(|s| s.strip_suffix(' '));
            let bound = match op {
                "=" => left.or(right),
                "<=" | "<" => left,
                ">=" | ">" => right,
                _ => None,
            };
            let Some(mut max) = bound.and_then(|s| s.parse::<usize>().ok()) else {
                continue;
            };
            if op == "=" {
                return Some(VecLen { max, exact: true });
            }
            if matches!(op, "<" | ">") {
                max = max.saturating_sub(1);
            }
            upper = Some(upper.map_or(max, |old| old.min(max)));
        }
        // A pop can bring a larger input back under the expansion limit.
        // Apply that limit only to the final length at the sum site.
        let derived = from_update(len, state, symbols, next);
        match (derived, upper) {
            (Some(old), Some(max)) if old.max <= max => Some(old),
            (_, Some(max)) => Some(VecLen { max, exact: false }),
            (old, None) => old,
        }
    }

    fn from_update(len: &str, state: &SymState, symbols: &Symbols, next: u8) -> Option<VecLen> {
        let previous = |term| resolve(term, state, symbols, next);
        if let Some(&idx) = symbols.by_name.get(len) {
            return previous(symbols.list[idx].term.as_deref()?);
        }
        if let Some(old) = len.strip_prefix("(+ ").and_then(|s| s.strip_suffix(" 1)")) {
            let old = previous(old)?;
            return Some(VecLen {
                max: old.max.checked_add(1)?,
                ..old
            });
        }
        if let Some(pop) = len.strip_prefix("(ite ") {
            let args = split_smt_args(pop.strip_suffix(')')?);
            let [test, "0", dec] = args.as_slice() else {
                return None;
            };
            let old = test.strip_prefix("(= ")?.strip_suffix(" 0)")?;
            if dec.strip_prefix("(- ")?.strip_suffix(" 1)")? == old {
                let old = previous(old)?;
                return Some(VecLen {
                    max: old.max.saturating_sub(1),
                    ..old
                });
            }
        }
        None
    }
    if let Some(n) = parse_const_i128(len, symbols) {
        return Some(VecLen {
            max: usize::try_from(n).ok()?,
            exact: true,
        });
    }
    resolve(len, state, symbols, 32)
}

fn eval_const_expr(expr: &Expr, state: &SymState, symbols: &Symbols) -> Option<ConstVal> {
    match expr {
        Expr::IntLit(n, _) => Some(ConstVal::Int(*n)),
        Expr::BoolLit(b, _) => Some(ConstVal::Bool(*b)),
        Expr::Var(name, _) => match state.vars.get(name)? {
            SymVal::Int(s, _) => parse_const_i128(s, symbols).map(ConstVal::Int),
            SymVal::Bool(s) if s == "true" => Some(ConstVal::Bool(true)),
            SymVal::Bool(s) if s == "false" => Some(ConstVal::Bool(false)),
            _ => None,
        },
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } if method == "len" && args.is_empty() => match state.vars.get(receiver)? {
            SymVal::Vec { len, .. } | SymVal::Map { len, .. } => {
                parse_const_i128(len, symbols).map(ConstVal::Int)
            }
            _ => None,
        },
        Expr::Unary { op, expr, .. } => match (op, eval_const_expr(expr, state, symbols)?) {
            (UnaryOp::Not, ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
            (UnaryOp::Neg, ConstVal::Int(n)) => n.checked_neg().map(ConstVal::Int),
            _ => None,
        },
        Expr::Binary { op, lhs, rhs, .. } => match op {
            BinOp::And => {
                let ConstVal::Bool(l) = eval_const_expr(lhs, state, symbols)? else {
                    return None;
                };
                if !l {
                    return Some(ConstVal::Bool(false));
                }
                eval_const_expr(rhs, state, symbols)
            }
            BinOp::Or => {
                let ConstVal::Bool(l) = eval_const_expr(lhs, state, symbols)? else {
                    return None;
                };
                if l {
                    return Some(ConstVal::Bool(true));
                }
                eval_const_expr(rhs, state, symbols)
            }
            _ => match (
                eval_const_expr(lhs, state, symbols)?,
                eval_const_expr(rhs, state, symbols)?,
            ) {
                (ConstVal::Int(a), ConstVal::Int(b)) => match op {
                    BinOp::Add => a.checked_add(b).map(ConstVal::Int),
                    BinOp::Sub => a.checked_sub(b).map(ConstVal::Int),
                    BinOp::Mul => a.checked_mul(b).map(ConstVal::Int),
                    BinOp::Div if b != 0 => a.checked_div(b).map(ConstVal::Int),
                    BinOp::Mod if b != 0 => a.checked_rem(b).map(ConstVal::Int),
                    BinOp::Eq => Some(ConstVal::Bool(a == b)),
                    BinOp::Ne => Some(ConstVal::Bool(a != b)),
                    BinOp::Lt => Some(ConstVal::Bool(a < b)),
                    BinOp::Le => Some(ConstVal::Bool(a <= b)),
                    BinOp::Gt => Some(ConstVal::Bool(a > b)),
                    BinOp::Ge => Some(ConstVal::Bool(a >= b)),
                    _ => None,
                },
                (ConstVal::Bool(a), ConstVal::Bool(b)) => match op {
                    BinOp::Eq => Some(ConstVal::Bool(a == b)),
                    BinOp::Ne => Some(ConstVal::Bool(a != b)),
                    _ => None,
                },
                _ => None,
            },
        },
        _ => None,
    }
}

fn eval_const_bool(expr: &Expr, state: &SymState, symbols: &Symbols) -> Option<bool> {
    match eval_const_expr(expr, state, symbols)? {
        ConstVal::Bool(b) => Some(b),
        _ => None,
    }
}

fn expr_mentions_any(e: &Expr, vars: &BTreeSet<String>) -> bool {
    match e {
        Expr::Var(n, _) => vars.contains(n),
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Old(expr, _) => expr_mentions_any(expr, vars),
        Expr::Binary { lhs, rhs, .. } => {
            expr_mentions_any(lhs, vars) || expr_mentions_any(rhs, vars)
        }
        Expr::Call { args, .. } => args.iter().any(|a| expr_mentions_any(&a.expr, vars)),
        Expr::MethodCall { receiver, args, .. } => {
            vars.contains(receiver) || args.iter().any(|a| expr_mentions_any(&a.expr, vars))
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            expr_mentions_any(receiver, vars)
                || args.iter().any(|a| expr_mentions_any(&a.expr, vars))
        }
        _ => false,
    }
}

fn syn_var(name: &str) -> Expr {
    Expr::Var(name.to_string(), Span::default())
}

fn fill_read_invariant(
    read: Option<&Expr>,
    vec_name: &str,
    iv: &str,
    state: &SymState,
    effects: &Effects,
) -> Option<Expr> {
    let read = read?;
    let index = match read {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } if receiver == vec_name && method == "get" && args.len() == 1 => &args[0].expr,
        Expr::TableIndex { table, key, .. } if table == vec_name => key.as_ref(),
        _ => return None,
    };
    match index {
        Expr::Var(name, _)
            if !effects.vars.contains(name)
                && matches!(state.vars.get(name), Some(SymVal::Int(_, TypeExpr::U64))) => {}
        Expr::IntLit(n, _) if u64::try_from(*n).is_ok() => {}
        _ => return None,
    }
    Some(syn_bin(
        BinOp::Or,
        syn_bin(BinOp::Ge, index.clone(), syn_var(iv)),
        syn_bin(BinOp::Eq, read.clone(), index.clone()),
    ))
}

fn syn_int(v: i128) -> Expr {
    Expr::IntLit(v, Span::default())
}

fn syn_bin(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span: Span::default(),
    }
}

fn is_unit_step_stmt(stmt: &Stmt, iv: &str, delta: i64) -> bool {
    let Stmt::Assign {
        target: LValue::Var(name, _),
        op,
        value,
        ..
    } = stmt
    else {
        return false;
    };
    if name != iv {
        return false;
    }
    match (op, delta) {
        (AssignOp::AddAssign, 1) | (AssignOp::SubAssign, -1) => {
            matches!(value, Expr::IntLit(1, _))
        }
        (AssignOp::Assign, 1) => matches!(
            value,
            Expr::Binary {
                op: BinOp::Add,
                lhs,
                rhs,
                ..
            } if (matches!(lhs.as_ref(), Expr::Var(v, _) if v == iv)
                && matches!(rhs.as_ref(), Expr::IntLit(1, _)))
                || (matches!(rhs.as_ref(), Expr::Var(v, _) if v == iv)
                    && matches!(lhs.as_ref(), Expr::IntLit(1, _)))
        ),
        (AssignOp::Assign, -1) => matches!(
            value,
            Expr::Binary {
                op: BinOp::Sub,
                lhs,
                rhs,
                ..
            } if matches!(lhs.as_ref(), Expr::Var(v, _) if v == iv)
                && matches!(rhs.as_ref(), Expr::IntLit(1, _))
        ),
        _ => false,
    }
}

/// Extract an additive update `acc += rhs` or `acc = acc + rhs` (or `rhs + acc`) from a statement.
fn extract_add_update<'s>(stmt: &'s Stmt, acc: &str) -> Option<&'s Expr> {
    let Stmt::Assign {
        target: LValue::Var(name, _),
        op,
        value,
        ..
    } = stmt
    else {
        return None;
    };
    if name != acc {
        return None;
    }
    match op {
        AssignOp::AddAssign => Some(value),
        AssignOp::Assign => match value {
            Expr::Binary {
                op: BinOp::Add,
                lhs,
                rhs,
                ..
            } => {
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc) {
                    Some(rhs)
                } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc) {
                    Some(lhs)
                } else {
                    None
                }
            }
            _ => None,
        },
        _ => None,
    }
}

/// Synthesize candidate inductive `(invariants, decreases)` for simple counting-up/down `while`
/// loops with linear/triangular scalar accumulators and `Vec.push` length tracking.
/// Soundness is guaranteed because the caller verifies every base/step/decreases obligation in Z3.
fn synthesize_while_invariants(
    cond: &Expr,
    body: &Block,
    cur: &SymState,
    effects: &Effects,
    symbols: &Symbols,
    next_read: Option<&Expr>,
) -> Option<(Vec<Expr>, Option<Expr>)> {
    // Only synthesize for straight-line top-level loop updates (no nested loops or control escapes).
    if body.stmts.iter().any(|s| {
        matches!(
            s,
            Stmt::While { .. }
                | Stmt::ForRange { .. }
                | Stmt::ForIn { .. }
                | Stmt::Return { .. }
                | Stmt::Fail { .. }
        )
    }) {
        return None;
    }

    let Expr::Binary { op, lhs, rhs, .. } = cond else {
        return None;
    };

    // Case 1: Counting up `while iv < bound` with `iv += 1` / `iv = iv + 1`
    if *op == BinOp::Lt {
        let Expr::Var(iv, _) = lhs.as_ref() else {
            return None;
        };
        if expr_mentions_any(rhs, &effects.vars) {
            return None;
        }
        let Some(SymVal::Int(iv_init_smt, TypeExpr::U64)) = cur.vars.get(iv) else {
            return None;
        };
        let step_positions: Vec<usize> = body
            .stmts
            .iter()
            .enumerate()
            .filter(|(_, s)| is_unit_step_stmt(s, iv, 1))
            .map(|(idx, _)| idx)
            .collect();
        if step_positions.len() != 1 {
            return None;
        }
        let iv_step_pos = step_positions[0];

        let mut invs = vec![syn_bin(BinOp::Le, syn_var(iv), rhs.as_ref().clone())];
        let dec = Some(syn_bin(BinOp::Sub, rhs.as_ref().clone(), syn_var(iv)));
        let iv_init_const = parse_const_i128(iv_init_smt, symbols);

        if iv_init_const == Some(0) {
            for var in &effects.vars {
                if var == iv {
                    continue;
                }
                match cur.vars.get(var) {
                    Some(SymVal::Int(init_smt, TypeExpr::U64)) => {
                        let Some(a0) = parse_const_i128(init_smt, symbols) else {
                            continue;
                        };
                        let updates: Vec<(usize, &Expr)> = body
                            .stmts
                            .iter()
                            .enumerate()
                            .filter_map(|(idx, s)| extract_add_update(s, var).map(|e| (idx, e)))
                            .collect();
                        if updates.len() != 1 {
                            continue;
                        }
                        let (upd_pos, delta_expr) = updates[0];
                        if !expr_mentions_any(delta_expr, &effects.vars) {
                            let prod = if matches!(delta_expr, Expr::IntLit(1, _)) {
                                syn_var(iv)
                            } else {
                                syn_bin(BinOp::Mul, syn_var(iv), delta_expr.clone())
                            };
                            let rhs_inv = if a0 == 0 {
                                prod
                            } else {
                                syn_bin(BinOp::Add, syn_int(a0), prod)
                            };
                            invs.push(syn_bin(BinOp::Eq, syn_var(var), rhs_inv));
                        } else if a0 == 0 && matches!(delta_expr, Expr::Var(v, _) if v == iv) {
                            // Triangular accumulator:
                            // - `acc += i; i += 1;` -> `acc * 2 + i == i * i`
                            // - `i += 1; acc += i;` -> `acc * 2 == i * (i + 1)`
                            let two_acc = syn_bin(BinOp::Mul, syn_var(var), syn_int(2));
                            if upd_pos < iv_step_pos {
                                invs.push(syn_bin(
                                    BinOp::Eq,
                                    syn_bin(BinOp::Add, two_acc, syn_var(iv)),
                                    syn_bin(BinOp::Mul, syn_var(iv), syn_var(iv)),
                                ));
                            } else {
                                invs.push(syn_bin(
                                    BinOp::Eq,
                                    two_acc,
                                    syn_bin(
                                        BinOp::Mul,
                                        syn_var(iv),
                                        syn_bin(BinOp::Add, syn_var(iv), syn_int(1)),
                                    ),
                                ));
                            }
                        }
                    }
                    Some(SymVal::Vec { len, ty_name, .. }) => {
                        let Some(l0) = parse_const_i128(len, symbols) else {
                            continue;
                        };
                        let push_count = body
                            .stmts
                            .iter()
                            .filter(|s| {
                                matches!(
                                    s,
                                    Stmt::ExprStmt {
                                        expr: Expr::MethodCall {
                                            receiver,
                                            method,
                                            args,
                                            ..
                                        },
                                        ..
                                    } if receiver == var && method == "push" && args.len() == 1
                                )
                            })
                            .count();
                        let other_mut = body.stmts.iter().any(|s| {
                            matches!(
                                s,
                                Stmt::ExprStmt {
                                    expr: Expr::MethodCall {
                                        receiver,
                                        method,
                                        ..
                                    },
                                    ..
                                } if receiver == var && method == "pop"
                            )
                        });
                        if push_count == 1 && !other_mut {
                            let v_len = Expr::MethodCall {
                                receiver: var.clone(),
                                method: "len".into(),
                                args: Vec::new(),
                                span: Span::default(),
                            };
                            let rhs_len = if l0 == 0 {
                                syn_var(iv)
                            } else {
                                syn_bin(BinOp::Add, syn_int(l0), syn_var(iv))
                            };
                            invs.push(syn_bin(BinOp::Eq, v_len, rhs_len));
                            // For an identity fill followed by one indexed read,
                            // prove the property at that index instead of adding
                            // quantifiers (or extra work for length-only loops).
                            if l0 == 0
                                && ty_name == "Vec"
                                && iv_step_pos == 1
                                && body.stmts.len() == 2
                                && body.tail.is_none()
                                && matches!(&body.stmts[0], Stmt::ExprStmt {
                                    expr: Expr::MethodCall { receiver, method, args, .. }, ..
                                } if receiver == var && method == "push" && args.len() == 1
                                    && matches!(&args[0].expr, Expr::Var(x, _) if x == iv))
                            {
                                if let Some(inv) =
                                    fill_read_invariant(next_read, var, iv, cur, effects)
                                {
                                    invs.push(inv);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        return Some((invs, dec));
    }

    // Case 2: Counting down `while iv > 0` with `iv -= 1` / `iv = iv - 1`
    if *op == BinOp::Gt && matches!(rhs.as_ref(), Expr::IntLit(0, _)) {
        let Expr::Var(iv, _) = lhs.as_ref() else {
            return None;
        };
        let Some(SymVal::Int(iv_init_smt, TypeExpr::U64)) = cur.vars.get(iv) else {
            return None;
        };
        let step_count = body
            .stmts
            .iter()
            .filter(|s| is_unit_step_stmt(s, iv, -1))
            .count();
        if step_count != 1 {
            return None;
        }
        // Check if `iv`'s entry value matches a non-mutated variable or integer literal
        let init_bound_expr = if let Some(c) = parse_const_i128(iv_init_smt, symbols) {
            Some(syn_int(c))
        } else {
            cur.vars.iter().find_map(|(k, v)| {
                if k != iv && !effects.vars.contains(k) {
                    if let SymVal::Int(s, TypeExpr::U64) = v {
                        if s == iv_init_smt {
                            return Some(syn_var(k));
                        }
                    }
                }
                None
            })
        };
        let mut invs = Vec::new();
        if let Some(ref init_b) = init_bound_expr {
            invs.push(syn_bin(BinOp::Le, syn_var(iv), init_b.clone()));
            for var in &effects.vars {
                if var == iv {
                    continue;
                }
                if let Some(SymVal::Int(init_smt, TypeExpr::U64)) = cur.vars.get(var) {
                    if parse_const_i128(init_smt, symbols) == Some(0) {
                        let updates: Vec<&Expr> = body
                            .stmts
                            .iter()
                            .filter_map(|s| extract_add_update(s, var))
                            .collect();
                        if updates.len() == 1 && !expr_mentions_any(updates[0], &effects.vars) {
                            let done_steps = syn_bin(BinOp::Sub, init_b.clone(), syn_var(iv));
                            let rhs_inv = if matches!(updates[0], Expr::IntLit(1, _)) {
                                done_steps
                            } else {
                                syn_bin(BinOp::Mul, done_steps, updates[0].clone())
                            };
                            invs.push(syn_bin(BinOp::Eq, syn_var(var), rhs_inv));
                        }
                    }
                }
            }
        }
        let dec = Some(syn_var(iv));
        return Some((invs, dec));
    }

    None
}
