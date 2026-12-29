//! Path-sensitive symbolic statement & inductive loop execution for SMT proofs.

use super::*;

impl<'a> SmtBuilder<'a> {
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
        if out_paths.len() > 48 {
            self.unsupported_reason = Some("path explosion limit reached (>48 paths)".into());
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
                if !then_blk.stmts.is_empty() || !else_blk.stmts.is_empty() {
                    let csmt = self.eval_scalar(cond, &mut cur, initial, true)?;
                    let (then_state, else_state) = cur.split(&csmt);
                    out_paths.extend(self.exec_block(then_blk, then_state, initial)?);
                    out_paths.extend(self.exec_block(else_blk, else_state, initial)?);
                    return Some(());
                }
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
                let mut v = self.eval_expr(value, &mut cur, initial, true)?;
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
                let rhs_val = self.eval_expr(value, &mut cur, initial, true)?;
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
                    LValue::Index { index, .. } => {
                        self.eval_expr(index, &mut cur, initial, true)?;
                    }
                }
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Return { value, .. } => {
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
                    self.unsupported_reason = Some(
                        "loop without `invariant { ... }` or `decreases` deferred to Tier 2 Deterministic Simulation"
                            .into(),
                    );
                    return None;
                }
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

                let effects = self.effects.of_loop(cond, body);
                let mut ind_state = cur.clone();
                self.havoc(&effects, "inv", &mut ind_state);
                for inv in invariants {
                    if let Some(ismt) = self.eval_scalar(inv, &mut ind_state, initial, false) {
                        ind_state.assumptions.push(ismt);
                    }
                }
                if let Some(csmt) = self.eval_scalar(cond, &mut ind_state, initial, true) {
                    ind_state.path_conds.push(csmt);
                }

                // Evaluate loop termination measure BEFORE body execution!
                let dec_before_smt = decreases.as_ref().and_then(|dec| {
                    let mut ds = ind_state.clone();
                    let snap = ds.clone();
                    self.eval_measure(dec, &mut ds, &snap)
                });

                for mut sp in self.exec_block(body, ind_state, initial)? {
                    if sp.has_left() {
                        out_paths.push(sp);
                        continue;
                    }
                    if let (Some(dec), Some(ref before_smt)) = (decreases.as_ref(), &dec_before_smt)
                    {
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
                                        "strengthen or correct loop invariant so one iteration preserves it".into(),
                                    ],
                                    inspect_exprs: sp.inspect_exprs.clone(),
                                });
                        }
                    }
                }

                let mut post_loop = cur;
                self.havoc(&effects, "postloop", &mut post_loop);
                for inv in invariants {
                    if let Some(ismt) = self.eval_scalar(inv, &mut post_loop, initial, false) {
                        post_loop.assumptions.push(ismt);
                    }
                }
                if let Some(csmt) = self.eval_scalar(cond, &mut post_loop, initial, false) {
                    post_loop.path_conds.push(format!("(not {})", csmt));
                }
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
            | Stmt::Arena { .. } => {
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
        let rhs_val = if ty == TypeExpr::I64 {
            rhs_val.clone().into_i64()
        } else {
            rhs_val.clone()
        };
        let (Some(ls), Some(rs)) = (old_val.and_then(SymVal::smt_expr), rhs_val.smt_expr()) else {
            self.unsupported_reason = Some(format!(
                "cannot translate `{lhs_label} {} {}` to SMT",
                op.as_str(),
                fmt::format_expr(rhs_expr)
            ));
            return None;
        };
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
            AssignOp::Assign => Some(rhs_val),
        }
    }
}
