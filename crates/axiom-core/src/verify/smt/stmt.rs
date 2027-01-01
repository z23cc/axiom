//! Path-sensitive symbolic statement & inductive loop execution for SMT proofs.

use super::*;

/// Whether an arm of an `if`, or an arm of the branches that are its value, has statements.
fn arm_has_statements(arm: &Block) -> bool {
    !arm.stmts.is_empty() || arm.tail.as_deref().is_some_and(has_paths)
}

/// Whether `expr` branches, and an arm has statements that can assign, return or fail. Then each
/// arm is a path of its own.
fn has_paths(expr: &Expr) -> bool {
    match expr {
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => match expr.as_block() {
            Some(block) => block_has_paths(block),
            None => arm_has_statements(then_blk) || arm_has_statements(else_blk),
        },
        Expr::Match { arms, .. } => arms.iter().any(|arm| match arm.body.as_block() {
            Some(block) => block_has_paths(block),
            None => has_paths(&arm.body) || matches!(arm.body, Expr::Try { .. }),
        }),
        _ => false,
    }
}

/// Whether `block` has more than `eval_block` translates.
fn block_has_paths(block: &Block) -> bool {
    let leaves = |expr: &Expr| has_paths(expr) || matches!(expr, Expr::Try { .. });
    block.tail.as_deref().is_some_and(leaves)
        || block.stmts.iter().any(|stmt| match stmt {
            Stmt::Let { value, .. } => leaves(value),
            Stmt::ExprStmt { expr, .. } => leaves(expr),
            _ => true,
        })
}

// With no intervening statement the argument still has its binding-time value.
// Captured words cannot change between definition and this immediate call.
fn scalar_body(expr: &Expr, param: &str, state: &SymState) -> bool {
    match expr {
        Expr::Var(n, _) => {
            n == param || matches!(state.vars.get(n), Some(SymVal::Int(_, TypeExpr::U64)))
        }
        Expr::IntLit(n, _) => u64::try_from(*n).is_ok(),
        Expr::BoolLit(..) => true,
        Expr::Binary { lhs, rhs, .. } => {
            scalar_body(lhs, param, state) && scalar_body(rhs, param, state)
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scalar_body(cond, param, state)
                && [then_blk, else_blk].iter().all(|b| {
                    b.stmts.is_empty()
                        && b.tail
                            .as_deref()
                            .is_some_and(|e| scalar_body(e, param, state))
                })
        }
        _ => false,
    }
}

// A taken guard exits this iteration without executing any other statement.
fn exit_guard(stmt: &Stmt) -> Option<(&Expr, bool)> {
    let Stmt::If {
        cond,
        then_blk,
        else_blk: None,
        ..
    } = stmt
    else {
        return None;
    };
    match (then_blk.stmts.as_slice(), &then_blk.tail) {
        ([Stmt::Break(_)], None) => Some((cond, true)),
        ([Stmt::Continue(_)], None) => Some((cond, false)),
        _ => None,
    }
}

enum RangeStep<'a> {
    Break,
    Continue,
    Body(&'a [Stmt]),
}

// Only consume a prefix of pure tests on the freshly bound range variable.
// Once another statement runs, the same spelling might name a new binding.
fn range_step<'a>(mut stmts: &'a [Stmt], var: &str, k: i128) -> RangeStep<'a> {
    while let Some((first, rest)) = stmts.split_first() {
        let Some((Expr::Binary { lhs, op, rhs, .. }, stop)) = exit_guard(first) else {
            break;
        };
        let (Expr::Var(name, _), Expr::IntLit(n, _)) = (&**lhs, &**rhs) else {
            break;
        };
        if name != var || u64::try_from(*n).is_err() {
            break;
        }
        let taken = match op {
            BinOp::Eq => k == *n,
            BinOp::Ne => k != *n,
            BinOp::Lt => k < *n,
            BinOp::Gt => k > *n,
            BinOp::Le => k <= *n,
            BinOp::Ge => k >= *n,
            _ => break,
        };
        if taken {
            return if stop {
                RangeStep::Break
            } else {
                RangeStep::Continue
            };
        }
        stmts = rest;
    }
    RangeStep::Body(stmts)
}

impl<'a> SmtBuilder<'a> {
    // Join a single scalar write at the end of the iteration. Evaluate it
    // only on the fallthrough path so skipped arithmetic cannot raise faults.
    fn join_continue(
        &mut self,
        test: &str,
        remaining: &[Stmt],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<bool> {
        let [
            Stmt::Assign {
                target: target @ LValue::Var(name, _),
                op,
                value,
                ..
            },
        ] = remaining
        else {
            return Some(false);
        };
        let Some(SymVal::Int(old, TypeExpr::U64)) = state.vars.get(name) else {
            return Some(false);
        };
        if !scalar_body(value, "", state) {
            return Some(false);
        }
        let mut update = state.clone();
        update.assume(format!("(not {test})"));
        self.assign(target, *op, value, &mut update, initial)?;
        let SymVal::Int(new, TypeExpr::U64) = update.vars.get(name)? else {
            return None;
        };
        let joined = self
            .symbols
            .short("Int", format!("(ite {test} {old} {new})"));
        self.set_var(name, SymVal::Int(joined, TypeExpr::U64), state)?;
        Some(true)
    }

    fn immediate_word<'b>(
        &self,
        stmt: &'b Stmt,
        tail: Option<&Expr>,
        state: &SymState,
    ) -> Option<(&'b str, &'b Expr, SymVal)> {
        let Stmt::Let {
            name,
            mutable: false,
            ty: None,
            value: Expr::Closure { params, body, .. },
            ..
        } = stmt
        else {
            return None;
        };
        let Expr::Call { callee, args, .. } = tail? else {
            return None;
        };
        let ([param], [arg]) = (params.as_slice(), args.as_slice()) else {
            return None;
        };
        let Expr::Var(actual, _) = &arg.expr else {
            return None;
        };
        if name != callee
            || self.fns.contains_key(name)
            || name == actual
            || arg.mode != ParamMode::Read
            || !scalar_body(body, param, state)
        {
            return None;
        }
        let value @ SymVal::Int(_, TypeExpr::U64) = state.vars.get(actual)? else {
            return None;
        };
        Some((param, body, value.clone()))
    }

    pub(super) fn eval_binding(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let value = self.eval_kept(expr, state, initial)?;
        self.not_shared(expr, &value)?;
        Some(value)
    }

    /// The value of `expr` for a place that keeps it.
    pub(super) fn eval_kept(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let mut value = self.eval_expr(expr, state, initial)?;
        self.second_name(expr, &mut value, state);
        Some(value)
    }

    /// The value of a block in an expression. A statement that could return, assign or fail is not
    /// translated.
    pub(super) fn eval_block(
        &mut self,
        block: &Block,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let depth = state.shadowed.len();
        let followed = block.stmts.iter().try_for_each(|stmt| {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    let v = self.eval_binding(value, state, initial)?;
                    self.let_var(name, ty.as_ref(), v, state)?;
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.eval_expr(expr, state, initial)?;
                }
                _ => return None,
            }
            Some(())
        });
        let value = followed.and_then(|()| match &block.tail {
            Some(tail) => self.eval_binding(tail, state, initial),
            None => Some(SymVal::Unit),
        });
        state.leave_scope(depth);
        value
    }

    /// Copying an SMT array into another binding loses shared mutations.
    pub(super) fn not_shared(&mut self, expr: &Expr, value: &SymVal) -> Option<()> {
        if value.holds_container() && matches!(expr, Expr::Var(..) | Expr::FieldAccess { .. }) {
            self.unsupported_reason = Some(
                "shared container bindings require alias tracking; falling back to Tier 2 simulation".into(),
            );
            return None;
        }
        Some(())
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
                if matches!(**cond, Expr::BoolLit(true, _)) {
                    let ty = tail.and_then(|tail| self.types.expr_ty(tail, &cur.var_tys()));
                    for mut path in self.exec_block(then_blk, cur, initial)? {
                        if !path.has_left() {
                            let v = path.return_val.take()?;
                            path.return_val = Some(self.conform_branch(v, ty.as_ref())?);
                        }
                        out_paths.push(path);
                    }
                    return Some(());
                }
                if arm_has_statements(then_blk) || arm_has_statements(else_blk) {
                    let csmt = self.eval_scalar(cond, &mut cur, initial)?;
                    let (then_state, else_state) = cur.split(&csmt);
                    out_paths.extend(self.exec_block(then_blk, then_state, initial)?);
                    out_paths.extend(self.exec_block(else_blk, else_state, initial)?);
                    return Some(());
                }
            }
            if let Some(Expr::Match {
                scrutinee, arms, ..
            }) = tail.filter(|tail| has_paths(tail))
            {
                let held = self.eval_expr(scrutinee, &mut cur, initial)?;
                let ty = self.types.match_ty(scrutinee, arms, &cur.var_tys());
                let first = out_paths.len();
                self.exec_arms(&held, arms, cur, initial, out_paths)?;
                for path in out_paths[first..].iter_mut().filter(|p| !p.has_left()) {
                    let v = path.return_val.take()?;
                    path.return_val = Some(self.conform_branch(v, ty.as_ref())?);
                }
                return Some(());
            }
            if let Some(Expr::TierRpc { body, .. }) = tail {
                out_paths.extend(self.exec_tier_block(body, cur, initial)?);
                return Some(());
            }
            if let Some(Expr::Try { expr: inner, .. }) = tail {
                let paths = self.eval_try_source_paths(inner, &mut cur, initial)?;
                for (mut pstate, raw) in paths {
                    let value = self.split_try_val(raw)?;
                    if value.is_err() {
                        self.leave_early(&pstate)?;
                        pstate.returned = true;
                    }
                    let (Ok(v) | Err(v)) = value;
                    pstate.return_val = Some(v);
                    out_paths.push(pstate);
                }
                return Some(());
            }
            cur.return_val = Some(match tail {
                Some(tail) => self.eval_expr(tail, &mut cur, initial)?,
                None => SymVal::Unit,
            });
            out_paths.push(cur);
            return Some(());
        };

        if rest.is_empty()
            && let Some((param, body, value)) = self.immediate_word(first, tail, &cur)
        {
            let depth = cur.shadowed.len();
            cur.bind(param, value, None);
            let result = self.eval_expr(body, &mut cur, initial)?;
            cur.leave_scope(depth);
            cur.return_val = Some(result);
            out_paths.push(cur);
            return Some(());
        }
        match first {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Expr::Try { expr: inner, .. } = value {
                    let paths = self.eval_try_source_paths(inner, &mut cur, initial)?;
                    for (mut pstate, raw) in paths {
                        match self.split_try_val(raw)? {
                            Ok(v) => {
                                self.let_var(name, ty.as_ref(), v, &mut pstate)?;
                                self.exec_stmts(rest, tail, pstate, initial, out_paths)?;
                            }
                            Err(early) => {
                                self.leave_early(&pstate)?;
                                pstate.return_val = Some(early);
                                pstate.returned = true;
                                out_paths.push(pstate);
                            }
                        }
                    }
                    return Some(());
                }
                if let Expr::TierRpc { body, .. } = value {
                    for mut path in self.exec_tier_block(body, cur, initial)? {
                        if path.failed {
                            out_paths.push(path);
                            continue;
                        }
                        let v = path.return_val.take()?;
                        self.let_var(name, ty.as_ref(), v, &mut path)?;
                        self.exec_stmts(rest, tail, path, initial, out_paths)?;
                    }
                    return Some(());
                }
                if has_paths(value) {
                    for mut path in self.exec_value(value, cur, initial)? {
                        if path.has_left() {
                            out_paths.push(path);
                            continue;
                        }
                        let v = path.return_val.take()?;
                        if v.holds_container() {
                            self.unsupported_reason = Some(format!(
                                "a proof does not follow the container that `{name}` gets from a \
                                 branch with statements"
                            ));
                            return None;
                        }
                        self.let_var(name, ty.as_ref(), v, &mut path)?;
                        self.exec_stmts(rest, tail, path, initial, out_paths)?;
                    }
                    return Some(());
                }
                let v = self.eval_binding(value, &mut cur, initial)?;
                self.let_var(name, ty.as_ref(), v, &mut cur)?;
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                self.assign(target, *op, value, &mut cur, initial)?;
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Return { value, .. } => {
                if let Some(Expr::Try { expr: inner, .. }) = value {
                    let paths = self.eval_try_source_paths(inner, &mut cur, initial)?;
                    for (mut pstate, raw) in paths {
                        let value = self.split_try_val(raw)?;
                        if value.is_err() {
                            self.leave_early(&pstate)?;
                        }
                        let (Ok(rv) | Err(rv)) = value;
                        pstate.return_val = Some(rv);
                        pstate.returned = true;
                        out_paths.push(pstate);
                    }
                    return Some(());
                }
                if let Some(value) = value.as_ref().filter(|value| has_paths(value)) {
                    for mut path in self.exec_value(value, cur, initial)? {
                        path.returned |= !path.failed;
                        out_paths.push(path);
                    }
                    return Some(());
                }
                cur.return_val = Some(match value {
                    Some(v) => self.eval_expr(v, &mut cur, initial)?,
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
                let csmt = self.eval_scalar(cond, &mut cur, initial)?;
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
                                true,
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
                        "loop without `invariant { ... }` or `decreases` deferred to Tier 2 Deterministic Simulation: write an `invariant` for it and for each loop inside of it"
                            .into(),
                    );
                    return None;
                }
                let effects = self.effects.of_loop(cond, body);
                let post_loop = self.verify_inductive_while(
                    cond,
                    invariants,
                    decreases.as_ref(),
                    false,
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
                let sv = self.eval_expr(start, &mut cur, initial)?;
                let ev = self.eval_expr(end, &mut cur, initial)?;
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
                        let mut exits = Vec::new();
                        for k in lo..hi {
                            let remaining = if iv_ty == TypeExpr::U64 {
                                match range_step(&body.stmts, var, k) {
                                    RangeStep::Continue => continue,
                                    RangeStep::Break => break,
                                    RangeStep::Body(stmts) => stmts,
                                }
                            } else {
                                &body.stmts
                            };
                            let mut next_active = Vec::new();
                            let kval_smt = if k < 0 {
                                format!("(- {})", k.unsigned_abs())
                            } else {
                                k.to_string()
                            };
                            for mut st in active {
                                let depth = st.shadowed.len();
                                st.bind(var, SymVal::Int(kval_smt.clone(), iv_ty.clone()), None);
                                let mut pending = remaining;
                                while let Some((first, more)) = pending.split_first() {
                                    let Some((cond, stop)) = exit_guard(first) else {
                                        break;
                                    };
                                    let test = self.eval_scalar(cond, &mut st, initial)?;
                                    if !stop
                                        && body.tail.is_none()
                                        && self.join_continue(&test, more, &mut st, initial)?
                                    {
                                        pending = &[];
                                        break;
                                    }
                                    let (mut taken, fallthrough) = st.split(&test);
                                    taken.leave_scope(depth);
                                    if stop {
                                        exits.push(taken);
                                    } else {
                                        next_active.push(taken);
                                    }
                                    if exits.len() + next_active.len() >= 32 {
                                        self.unsupported_reason = Some(
                                            "for-range guard exceeded path limit (>32 paths)"
                                                .into(),
                                        );
                                        return None;
                                    }
                                    st = fallthrough;
                                    pending = more;
                                }
                                let mut paths = Vec::new();
                                self.exec_stmts(
                                    pending,
                                    body.tail.as_deref(),
                                    st,
                                    initial,
                                    &mut paths,
                                )?;
                                for mut after in paths {
                                    after.leave_scope(depth);
                                    if after.has_left() {
                                        out_paths.push(after);
                                    } else {
                                        next_active.push(after);
                                    }
                                }
                                if exits.len() + next_active.len() > 32 {
                                    self.unsupported_reason = Some(
                                        "for-range unrolling exceeded path limit (>32 paths); deferred to Tier 2 Simulation"
                                            .into(),
                                    );
                                    return None;
                                }
                            }
                            active = next_active;
                        }
                        for st in active.into_iter().chain(exits) {
                            self.exec_stmts(rest, tail, st, initial, out_paths)?;
                        }
                        return Some(());
                    }
                }
                if sv.ty() == TypeExpr::U64
                    && ev.ty() == TypeExpr::U64
                    && let Some(counted) = counted_sum_loop(var, body)
                {
                    // Snapshot both endpoints before introducing the loop variable.
                    let depth = cur.shadowed.len();
                    cur.bind(RANGE_END, ev, None);
                    cur.bind(var, sv, None);
                    let mut exits = Vec::new();
                    self.exec_stmts(&[counted], None, cur, initial, &mut exits)?;
                    for mut exit in exits {
                        exit.leave_scope(depth);
                        self.exec_stmts(rest, tail, exit, initial, out_paths)?;
                    }
                    return Some(());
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
            Stmt::ExprStmt {
                expr: Expr::Try { expr: inner, .. },
                ..
            } => {
                for (mut path, raw) in self.eval_try_source_paths(inner, &mut cur, initial)? {
                    if let Err(early) = self.split_try_val(raw)? {
                        self.leave_early(&path)?;
                        path.return_val = Some(early);
                        path.returned = true;
                        out_paths.push(path);
                    } else {
                        self.exec_stmts(rest, tail, path, initial, out_paths)?;
                    }
                }
                Some(())
            }
            Stmt::ExprStmt {
                expr: Expr::TierRpc { body, .. },
                ..
            } => {
                for path in self.exec_tier_block(body, cur, initial)? {
                    if path.failed {
                        out_paths.push(path);
                    } else {
                        self.exec_stmts(rest, tail, path, initial, out_paths)?;
                    }
                }
                Some(())
            }
            Stmt::ExprStmt { expr, .. } if has_paths(expr) => {
                for path in self.exec_value(expr, cur, initial)? {
                    if path.has_left() {
                        out_paths.push(path);
                    } else {
                        self.exec_stmts(rest, tail, path, initial, out_paths)?;
                    }
                }
                Some(())
            }
            Stmt::ExprStmt { expr, .. } => {
                self.eval_expr(expr, &mut cur, initial)?;
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
        }
    }

    fn let_var(
        &mut self,
        name: &str,
        ty: Option<&TypeExpr>,
        mut v: SymVal,
        state: &mut SymState,
    ) -> Option<()> {
        if let Some(ty) = ty {
            v = self.conform(v, ty);
            self.refine(None, name, &v, ty, state)?;
        }
        state.bind(name, v, ty);
        Some(())
    }

    /// Gives the variable `name` a new value.
    pub(super) fn set_var(&mut self, name: &str, v: SymVal, state: &mut SymState) -> Option<()> {
        let v = match state.vars.get(name).map(SymVal::ty) {
            Some(ty) => self.conform(v, &ty),
            None => v,
        };
        self.store(name, &[], v, state)
    }

    /// Puts `v` into the field at the end of `path`, or into the variable `name` itself. That
    /// changes every value on the way there, so each of them must still be one of its type.
    pub(super) fn store(
        &mut self,
        name: &str,
        path: &[&str],
        v: SymVal,
        state: &mut SymState,
    ) -> Option<()> {
        let ty = state.declared.get(name).cloned();
        let mut held = match path {
            [] => SymVal::Unit,
            _ => state.vars.get(name)?.clone(),
        };
        self.store_in(name, &mut held, ty.as_ref(), path, v, state)?;
        state.vars.insert(name.into(), held);
        Some(())
    }

    /// `store` for the value `held` of `place`, which has the type `ty`.
    fn store_in(
        &mut self,
        place: &str,
        held: &mut SymVal,
        ty: Option<&TypeExpr>,
        path: &[&str],
        v: SymVal,
        state: &mut SymState,
    ) -> Option<()> {
        if let [field, path @ ..] = path {
            let types = self.types;
            let (fields, ty) = match held {
                SymVal::Struct(s, fields) => (fields, types.field(s, field)),
                SymVal::Variant(t, v, fields) => (fields, types.variant_field(t, v, field)),
                _ => return None,
            };
            let place = format!("{place}.{field}");
            self.store_in(&place, fields.get_mut(*field)?, ty, path, v, state)?;
        } else {
            *held = v;
        }
        match ty {
            Some(ty) => self.refine(None, place, held, ty, state),
            None => Some(()),
        }
    }

    /// The index or the key runs first and then the value. `op=` reads its place after that.
    fn assign(
        &mut self,
        target: &LValue,
        op: AssignOp,
        value: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<()> {
        match target {
            LValue::Var(name, _) => {
                let rhs = self.eval_binding(value, state, initial)?;
                let old = state.vars.get(name)?.clone();
                let new = self.compound_assign(name, old, op, rhs, value, state)?;
                self.set_var(name, new, state)?;
            }
            LValue::Field { base, field, .. } => {
                let place = format!("{base}.{field}");
                let rhs = self.eval_binding(value, state, initial)?;
                let (SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields)) =
                    state.vars.get(base)?
                else {
                    return None;
                };
                let old = fields.get(field)?.clone();
                let new = self.compound_assign(&place, old, op, rhs, value, state)?;
                self.store(base, &[field], new, state)?;
            }
            LValue::TableField {
                table, key, field, ..
            } => {
                let at = self.eval_scalar(key, state, initial)?;
                let rhs = self.eval_binding(value, state, initial)?;
                let human_key = self.label(key);
                let place = format!("{table}[{human_key}].{field}");
                self.require_row(table, &at, &human_key, state)?;
                let old = self.select_cell(table, field, &at, key, state)?;
                let new = self.compound_assign(&place, old, op, rhs, value, state)?;
                let types = self.types;
                self.refine(None, &place, &new, types.field(table, field)?, state)?;
                self.store_cell(table, field, &at, &new, state)?;
            }
            LValue::Index { base, index, .. } => {
                let at = self.eval_expr(index, state, initial)?;
                let mut new = self.eval_binding(value, state, initial)?;
                let container = state.vars.get(base)?.clone();
                let mut written = self.label(value);
                if op != AssignOp::Assign {
                    let place = format!("{base}[{}]", self.label(index));
                    written = format!("{place} {} {written}", op.as_str());
                    let old = self.read_elem(&container, base, index, at.clone(), state)?;
                    new = self.compound_assign(&place, old, op, new, value, state)?;
                }
                self.byte_fits(&new, &written, &container.ty().display(), state)?;
                let changed = self.write_elem(container.clone(), base, index, at, new, state)?;
                let changed = self.changed(&container, changed, false, state);
                self.store(base, &[], changed, state)?;
            }
        }
        Some(())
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

    /// The paths through `expr`. The value is the `return_val` of a path that has not left.
    fn exec_value(
        &mut self,
        expr: &Expr,
        state: SymState,
        initial: &SymState,
    ) -> Option<Vec<SymState>> {
        let mut paths = Vec::new();
        self.exec_stmts(&[], Some(expr), state, initial, &mut paths)?;
        Some(paths)
    }

    /// `exec_block` for a block that runs on another tier.
    fn exec_tier_block(
        &mut self,
        block: &Block,
        state: SymState,
        initial: &SymState,
    ) -> Option<Vec<SymState>> {
        let paths = self.exec_block(block, state, initial)?;
        if paths.iter().any(|path| path.returned) {
            self.unsupported_reason =
                Some("a proof does not follow a `return` or `?` that ends a tier block".into());
            return None;
        }
        if let Some(tail) = &block.tail {
            for value in paths.iter().filter_map(|path| path.return_val.as_ref()) {
                self.not_shared(tail, value)?;
            }
        }
        Some(paths)
    }

    fn eval_invariant(
        &mut self,
        mode: Mode,
        invariant: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<String> {
        self.as_clause(|this| {
            this.in_mode(mode, |this| this.eval_scalar(invariant, state, initial))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_inductive_while(
        &mut self,
        cond: &Expr,
        invariants: &[Expr],
        decreases: Option<&Expr>,
        synthesized: bool,
        body: &Block,
        effects: &Effects,
        mut cur: SymState,
        initial: &SymState,
        out_paths: &mut Vec<SymState>,
    ) -> Option<SymState> {
        if matches!(self.mode, Mode::Ghost | Mode::MeasureOperand) {
            self.unsupported_reason = Some("a proof does not follow a loop in a measure".into());
            return None;
        }
        if self.in_clause && decreases.is_none() {
            self.unsupported_reason =
                Some("a clause runs a loop that is not known to end: write `decreases`".into());
            return None;
        }
        // An invariant that the program does not have is never run.
        let (checked, known) = if synthesized {
            (Mode::Ghost, Mode::Ghost)
        } else {
            (Mode::Runs, Mode::HasRun)
        };
        for (i, inv) in invariants.iter().enumerate() {
            let holds = self.eval_invariant(checked, inv, &mut cur, initial)?;
            let (label, fault) = InvariantFailure::Entry(i).diagnostic(&fmt::format_expr(inv));
            self.prove(
                label,
                fault.into(),
                holds,
                vec!["ensure loop invariant holds before entering the loop".into()],
                &cur,
            );
        }

        // A found invariant need not say all that is true after the loop, and nobody promised it.
        let forget = |this: &mut Self, prefix: &str, state: &mut SymState| {
            if synthesized {
                this.untracked(|this| this.havoc_proven(effects, prefix, state))
            } else {
                this.havoc_proven(effects, prefix, state)
            }
        };
        let mut ind_state = cur.clone();
        forget(self, "inv", &mut ind_state)?;
        for inv in invariants {
            let holds = self.eval_invariant(known, inv, &mut ind_state, initial)?;
            ind_state.assume(holds);
        }
        // The condition can change what the measure counts, so it is taken at the loop head.
        let before = match decreases {
            Some(dec) => Some(self.eval_measure(dec, &mut ind_state, initial)?),
            None => None,
        };
        let entered = self.eval_scalar(cond, &mut ind_state, initial)?;
        ind_state.path_conds.push(entered);

        for mut sp in self.exec_block(body, ind_state, initial)? {
            if sp.has_left() {
                out_paths.push(sp);
                continue;
            }
            if let (Some(dec), Some(before)) = (decreases, &before) {
                let after = self.eval_measure(dec, &mut sp, initial)?;
                let measure = fmt::format_expr(dec);
                self.prove(
                    format!("loop termination `decreases {measure}`"),
                    "loop_termination_not_decreasing".into(),
                    format!("(and (>= {before} 0) (>= {after} 0) (< {after} {before}))"),
                    vec![format!(
                        "ensure every loop iteration strictly decreases `{measure}`"
                    )],
                    &sp,
                );
            }
            for (i, inv) in invariants.iter().enumerate() {
                let holds = self.eval_invariant(checked, inv, &mut sp, initial)?;
                let (label, fault) = InvariantFailure::Step(i).diagnostic(&fmt::format_expr(inv));
                self.prove(
                    label,
                    fault.into(),
                    holds,
                    vec![
                        "strengthen or correct loop invariant so one iteration preserves it".into(),
                    ],
                    &sp,
                );
            }
        }

        let mut post_loop = cur;
        forget(self, "postloop", &mut post_loop)?;
        for inv in invariants {
            let holds = self.eval_invariant(known, inv, &mut post_loop, initial)?;
            post_loop.assume(holds);
        }
        // Each evaluation of the condition was checked above, the last one, too.
        let left = self.in_mode(Mode::HasRun, |this| {
            this.eval_scalar(cond, &mut post_loop, initial)
        })?;
        post_loop.path_conds.push(format!("(not {left})"));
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
                let term = self.eval_scalar(cond, &mut st, initial);
                let taken = term
                    .as_ref()
                    .and_then(|term| fold(term, &self.symbols, MAX_FOLD));
                // The condition stays on the path, so a wrong constant could only lose a path.
                match (term, taken) {
                    (Some(term), Some(ConstVal::Bool(false))) => {
                        st.path_conds.push(format!("(not {term})"));
                        exited.push(st);
                    }
                    (Some(term), Some(ConstVal::Bool(true))) => {
                        st.path_conds.push(term);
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
                    _ => {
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

    /// The value of a place after `place op= rhs`.
    fn compound_assign(
        &mut self,
        place: &str,
        old: SymVal,
        op: AssignOp,
        rhs: SymVal,
        rhs_expr: &Expr,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let ty = old.ty();
        let rhs_label = self.label(rhs_expr);
        let label = format!("{place} {} {rhs_label}", op.as_str());
        let binary = match op {
            AssignOp::Assign => return Some(self.conform(rhs, &ty)),
            AssignOp::AddAssign => BinOp::Add,
            AssignOp::SubAssign => BinOp::Sub,
        };
        let changed = self.arithmetic(binary, (old, rhs), (place, &rhs_label), &label, state);
        if changed.is_none() {
            self.unsupported_reason = Some(format!("cannot translate `{label}` to SMT"));
        }
        let changed = self.conform(changed?, &ty);
        Some(self.short(changed))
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
                if depth == 0
                    && let Some(st) = start.take()
                {
                    args.push(&inner[st..=i]);
                }
            }
            c if c.is_whitespace() => {
                if depth == 0
                    && let Some(st) = start.take()
                {
                    args.push(&inner[st..i]);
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

const MAX_FOLD: usize = 32;

/// The value of a term without unknown constants.
fn fold(term: &str, symbols: &Symbols, depth: usize) -> Option<ConstVal> {
    use ConstVal::{Bool, Int};
    let depth = depth.checked_sub(1)?;
    match term {
        "true" => return Some(Bool(true)),
        "false" => return Some(Bool(false)),
        _ => {}
    }
    if let Ok(n) = term.parse::<i128>() {
        return Some(Int(n));
    }
    if let Some(&idx) = symbols.by_name.get(term) {
        return fold(symbols.list[idx].term.as_deref()?, symbols, depth);
    }
    let args = split_smt_args(term.strip_prefix('(')?.strip_suffix(')')?);
    let (op, args) = args.split_first()?;
    let truth = |arg: &str| match fold(arg, symbols, depth)? {
        Bool(b) => Some(b),
        Int(_) => None,
    };
    if let ("ite", [cond, a, b]) = (*op, args) {
        return fold(if truth(cond)? { a } else { b }, symbols, depth);
    }
    if let "and" | "or" = *op {
        // One operand can decide.
        let decides = *op == "or";
        let mut all_known = true;
        for arg in args {
            match truth(arg) {
                Some(b) if b == decides => return Some(Bool(decides)),
                Some(_) => {}
                None => all_known = false,
            }
        }
        return all_known.then_some(Bool(!decides));
    }
    let args: Option<Vec<ConstVal>> = args.iter().map(|a| fold(a, symbols, depth)).collect();
    Some(match (*op, args?.as_slice()) {
        ("not", [Bool(a)]) => Bool(!a),
        ("=", [Bool(a), Bool(b)]) => Bool(a == b),
        ("-", [Int(a)]) => Int(a.checked_neg()?),
        (_, [Int(a), Int(b)]) => match *op {
            "=" => Bool(a == b),
            "<" => Bool(a < b),
            "<=" => Bool(a <= b),
            ">" => Bool(a > b),
            ">=" => Bool(a >= b),
            "+" => Int(a.checked_add(*b)?),
            "-" => Int(a.checked_sub(*b)?),
            "*" => Int(a.checked_mul(*b)?),
            "div" if *b > 0 => Int(a.div_euclid(*b)),
            "mod" if *b > 0 => Int(a.rem_euclid(*b)),
            _ => return None,
        },
        _ => return None,
    })
}

fn parse_const_i128(term: &str, symbols: &Symbols) -> Option<i128> {
    match fold(term, symbols, MAX_FOLD)? {
        ConstVal::Int(n) => Some(n),
        ConstVal::Bool(_) => None,
    }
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
            let [test, empty, rest] = args.as_slice() else {
                return None;
            };
            let old = test.strip_prefix("(= ")?.strip_suffix(" 0)")?;
            let dec = rest.strip_prefix("(- ").and_then(|s| s.strip_suffix(" 1)"));
            if *empty == "0" && dec == Some(old) {
                let old = previous(old)?;
                return Some(VecLen {
                    max: old.max.saturating_sub(1),
                    ..old
                });
            }
            // `v.pop()` leaves an empty vector as it is.
            if *empty == "0" || *empty == old {
                let rest = previous(rest)?;
                let exact = match previous(old) {
                    Some(old) if old.exact && old.max == 0 => return Some(old),
                    old => rest.exact && (rest.max == 0 || old.is_some_and(|old| old.exact)),
                };
                return Some(VecLen {
                    max: rest.max,
                    exact,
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

// This name cannot occur in source.
const RANGE_END: &str = "$range_end";

fn counted_sum_loop(iv: &str, body: &Block) -> Option<Stmt> {
    let [
        stmt @ Stmt::Assign {
            target: LValue::Var(acc, _),
            ..
        },
    ] = body.stmts.as_slice()
    else {
        return None;
    };
    if acc == iv || body.tail.is_some() {
        return None;
    }
    // Only lower a straight-line sum: nothing can skip the synthesized step.
    let delta = extract_add_update(stmt, acc)?;
    if !matches!(delta, Expr::IntLit(..) | Expr::Var(..)) && residue_modulus(iv, delta).is_none() {
        return None;
    }
    let mut body = body.clone();
    body.stmts.push(Stmt::Assign {
        target: LValue::Var(iv.into(), body.span),
        op: AssignOp::AddAssign,
        value: syn_int(1),
        span: body.span,
    });
    Some(Stmt::While {
        cond: syn_bin(BinOp::Lt, syn_var(iv), syn_var(RANGE_END)),
        invariants: Vec::new(),
        decreases: None,
        span: body.span,
        body,
    })
}

fn residue_modulus(iv: &str, delta: &Expr) -> Option<i128> {
    let Expr::Binary {
        op: BinOp::Mod,
        lhs,
        rhs,
        ..
    } = delta
    else {
        return None;
    };
    let Expr::IntLit(d, _) = rhs.as_ref() else {
        return None;
    };
    if *d <= 0 || !matches!(lhs.as_ref(), Expr::Var(v, _) if v == iv) {
        return None;
    }
    Some(*d)
}

// For i = q*d + r, the sum of k % d over 0..i is
// q*d*(d-1)/2 + r*(r-1)/2. Eliminate q and keep the identity in ghost integers.
fn residue_sum(iv: &str, acc: &str, initial: i128, delta: &Expr) -> Option<Expr> {
    let d = residue_modulus(iv, delta)?;
    let sum = syn_bin(BinOp::Sub, syn_var(acc), syn_int(initial));
    let correction = syn_bin(
        BinOp::Mul,
        delta.clone(),
        syn_bin(BinOp::Sub, syn_int(d), delta.clone()),
    );
    Some(syn_bin(
        BinOp::Eq,
        syn_bin(BinOp::Add, syn_bin(BinOp::Mul, syn_int(2), sum), correction),
        syn_bin(BinOp::Mul, syn_var(iv), syn_int(d - 1)),
    ))
}

/// Synthesize candidate inductive `(invariants, decreases)` for simple counting-up/down `while`
/// loops with linear, triangular or periodic scalar sums and `Vec.push` length tracking.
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
                        } else if upd_pos < iv_step_pos
                            && let Some(inv) = residue_sum(iv, var, a0, delta_expr)
                        {
                            invs.push(inv);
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
                                && let Some(inv) =
                                    fill_read_invariant(next_read, var, iv, cur, effects)
                            {
                                invs.push(inv);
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
                if k != iv
                    && !effects.vars.contains(k)
                    && let SymVal::Int(s, TypeExpr::U64) = v
                    && s == iv_init_smt
                {
                    return Some(syn_var(k));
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
                if let Some(SymVal::Int(init_smt, TypeExpr::U64)) = cur.vars.get(var)
                    && parse_const_i128(init_smt, symbols) == Some(0)
                {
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
        let dec = Some(syn_var(iv));
        return Some((invs, dec));
    }

    None
}
