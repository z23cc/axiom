//! Scope-level reverse-order drop emission and dynamic drop-flag management.

use super::*;

/// No variable has these names. In `outer_live` they are before the owners that were made since the
/// start of the body of a loop. A `return` in the body of a `par_for` only ends the turn.
const LOOP_BODY: &str = "";
const PARALLEL_TURN: &str = "par_for";

/// The part of `outer_live` that a jump leaves which goes to the last of these `marks`.
fn owners_since<'a>(
    outer_live: &'a [(String, Span)],
    marks: &[&str],
) -> Option<&'a [(String, Span)]> {
    let mark = (outer_live.iter()).rposition(|(name, _)| marks.contains(&name.as_str()))?;
    Some(&outer_live[mark + 1..])
}

/// The owners to drop on a jump out of a block, the last made first. `outer_live` are the ones
/// outside of the block that the jump leaves.
fn owners_left(
    stmt_temps: &[(String, Span)],
    local_owned: &[(String, Span)],
    outer_live: &[(String, Span)],
    escaped: &BTreeSet<String>,
    returned: Option<&str>,
) -> Vec<(String, Span)> {
    let outer = (outer_live.iter().rev())
        .filter(|(name, _)| name != LOOP_BODY && name != PARALLEL_TURN && !escaped.contains(name));
    let owners =
        (local_owned.iter().rev().chain(outer)).filter(|(name, _)| returned != Some(name.as_str()));
    stmt_temps.iter().rev().chain(owners).cloned().collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_block(
    blk: &mut Block,
    in_arena: bool,
    is_value_branch: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &mut BTreeSet<String>,
    soa_ret_vars: &mut BTreeSet<String>,
    initial_owned: Vec<(String, Span)>,
    outer_live: &[(String, Span)],
    inherited_flags: &BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    blk.stmts = bind_loop_inputs(std::mem::take(&mut blk.stmts), ip, counter);
    let mut cond_moved = BTreeSet::new();
    collect_cond_moved_in_block(blk, ip, var_types, false, false, &mut cond_moved);

    let mut escaped = BTreeSet::new();
    collect_escaped_in_block(blk, ip, var_types, true, &cond_moved, &mut escaped);
    escaped.extend(collect_viewed_outside(blk, ip, var_types, &initial_owned));

    let stmts_terminate = stmts_always_terminate(&blk.stmts);
    let ends_with_return =
        stmts_terminate || blk.tail.as_deref().is_some_and(expr_always_terminates);
    let mut outer_live = outer_live.to_vec();
    let mut flags = inherited_flags.clone();
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len() + 4);
    let mut local_owned: Vec<(String, Span)> = Vec::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    for (n, sp) in initial_owned {
        if !in_arena && !escaped.contains(&n) && seen_names.insert(n.clone()) {
            if cond_moved.contains(&n) {
                *counter += 1;
                let flag = format!("__ax_live_{}_{}", n, *counter);
                out.push(Stmt::Let {
                    mutable: true,
                    name: flag.clone(),
                    ty: Some(TypeExpr::Bool),
                    value: Expr::BoolLit(true, sp),
                    span: sp,
                });
                flags.insert(n.clone(), flag);
            }
            local_owned.push((n, sp));
        }
    }

    for mut stmt in orig {
        let loop_mark = match stmt {
            Stmt::ParFor { .. } => PARALLEL_TURN,
            _ => LOOP_BODY,
        };
        let arena_frees_body = in_arena || matches!(stmt, Stmt::Arena { .. });
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let sp = *span;
                let bname = name.clone();
                let mut stmt_temps = Vec::new();
                hoist_owned_temps_in_expr(
                    value,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_soa_read = is_soa_read_binding(&bname);
                let pre_owned_ctor = if !is_soa_read {
                    infer_owned_ctor(
                        value,
                        ty.as_ref(),
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    )
                } else {
                    None
                };
                let mut mixed_flag_allocated = false;
                if let Some((_, kind, Provenance::Mixed)) = pre_owned_ctor {
                    if (!in_arena || matches!(kind, OwnedKind::Custom(_)))
                        && !escaped.contains(&bname)
                    {
                        *counter += 1;
                        let flag = format!("__ax_live_{}_{}", bname, *counter);
                        out.push(Stmt::Let {
                            mutable: true,
                            name: flag.clone(),
                            ty: Some(TypeExpr::Bool),
                            value: Expr::BoolLit(false, sp),
                            span: sp,
                        });
                        mark_owned_arms_set_flag_expr(
                            value,
                            &flag,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            ip,
                        );
                        flags.insert(bname.clone(), flag);
                        mixed_flag_allocated = true;
                    }
                }
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    live.extend(stmt_temps.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(value, true, &mut nested);
                }
                // Disarm any handles moved via `take` or struct init while evaluating RHS!
                disarm_moved_expr(
                    value,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                if is_returned_soa_vec(ty.as_ref()) {
                    soa_ret_vars.insert(bname.clone());
                }
                let inferred_ty = ty
                    .clone()
                    .or_else(|| infer_expr_type(value, None, var_types, soa_ret_vars, ip));
                if let Some(ref it) = inferred_ty {
                    var_types.insert(bname.clone(), it.clone());
                }
                let mut alloc_flag_for: Option<(String, Span)> = None;
                if is_soa_read {
                    borrowed_vars.insert(bname.clone());
                } else if let Some((owned_ty, kind, prov)) = pre_owned_ctor {
                    var_kinds.insert(bname.clone(), kind);
                    var_types.entry(bname.clone()).or_insert(owned_ty);
                    borrowed_vars.remove(&bname);
                    if (!in_arena || matches!(kind, OwnedKind::Custom(_)))
                        && !escaped.contains(&bname)
                        && seen_names.insert(bname.clone())
                    {
                        if prov == Provenance::Owned
                            && !mixed_flag_allocated
                            && cond_moved.contains(&bname)
                        {
                            *counter += 1;
                            let flag = format!("__ax_live_{}_{}", bname, *counter);
                            flags.insert(bname.clone(), flag.clone());
                            alloc_flag_for = Some((flag, sp));
                        }
                        local_owned.push((bname, sp));
                    }
                } else if expr_provenance(value, var_types, borrowed_vars, soa_ret_vars, ip)
                    == Provenance::Borrowed
                {
                    borrowed_vars.insert(bname.clone());
                    // `for x in f().v` reads the vector after this statement, so the temporary
                    // that owns it has to live as long as the variable.
                    if inferred_ty.is_none_or(|t| ip.kind_from_type(&t).is_some()) {
                        let owner = projection_root(value);
                        if let Some(i) = stmt_temps.iter().position(|(t, _)| Some(t) == owner) {
                            local_owned.push(stmt_temps.remove(i));
                        } else if is_lent(value, ip) {
                            local_owned.append(&mut stmt_temps);
                        }
                    }
                }
                out.push(stmt);
                if let Some((flag, fsp)) = alloc_flag_for {
                    out.push(Stmt::Let {
                        mutable: true,
                        name: flag,
                        ty: Some(TypeExpr::Bool),
                        value: Expr::BoolLit(true, fsp),
                        span: fsp,
                    });
                }
                for (tn, tsp) in stmt_temps.iter().rev() {
                    out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
            Stmt::ExprStmt { expr, span } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                hoist_owned_temps_in_expr(
                    expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let discard_owned =
                    infer_owned_ctor(expr, None, var_types, borrowed_vars, soa_ret_vars, ip);
                let mut discard_tmp_and_flag: Option<(String, Option<String>)> = None;
                if let Some((_, _, prov)) = &discard_owned {
                    *counter += 1;
                    let tmp = format!("__ax_tmp_{}", *counter);
                    let flag = if *prov == Provenance::Mixed {
                        *counter += 1;
                        let fl = format!("__ax_live_{}_{}", tmp, *counter);
                        out.push(Stmt::Let {
                            mutable: true,
                            name: fl.clone(),
                            ty: Some(TypeExpr::Bool),
                            value: Expr::BoolLit(false, sp),
                            span: sp,
                        });
                        mark_owned_arms_set_flag_expr(
                            expr,
                            &fl,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            ip,
                        );
                        flags.insert(tmp.clone(), fl.clone());
                        Some(fl)
                    } else {
                        None
                    };
                    discard_tmp_and_flag = Some((tmp, flag));
                }
                let match_val = discard_owned.is_some();
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    live.extend(stmt_temps.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(expr, match_val, &mut nested);
                }
                disarm_moved_expr(
                    expr,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                if let Some((ty, kind, _)) = discard_owned {
                    let (tmp, _) = discard_tmp_and_flag.unwrap();
                    let owned_expr = std::mem::replace(expr, Expr::UnitLit(sp));
                    out.push(Stmt::Let {
                        mutable: false,
                        name: tmp.clone(),
                        ty: Some(ty.clone()),
                        value: owned_expr,
                        span: sp,
                    });
                    var_kinds.insert(tmp.clone(), kind);
                    var_types.insert(tmp.clone(), ty);
                    out.push(make_guarded_drop_stmt(&tmp, sp, var_kinds, &flags, ip));
                    *inserted += 1;
                } else {
                    out.push(stmt);
                }
                for (tn, tsp) in stmt_temps.iter().rev() {
                    out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                let val_hoists =
                    expr_will_hoist_temp(value, var_types, borrowed_vars, soa_ret_vars, ip);
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    hoist_owned_temps_in_expr(
                        key,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        &mut out,
                        &mut stmt_temps,
                        &mut local_owned,
                        &mut outer_live,
                        &mut flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    if val_hoists
                        && should_bind_ord_prefix(key, ParamMode::Read, false, var_types, ip)
                    {
                        bind_ord_prefix_expr(
                            key,
                            false,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            &mut out,
                            &stmt_temps,
                            &mut local_owned,
                            &mut outer_live,
                            &mut flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    }
                }
                hoist_owned_temps_in_expr(
                    value,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    live.extend(stmt_temps.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } =
                        target
                    {
                        visit_expr_blocks(key, true, &mut nested);
                    }
                    visit_expr_blocks(value, true, &mut nested);
                }
                disarm_moved_expr(
                    value,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                out.push(stmt);
                for (tn, tsp) in stmt_temps.iter().rev() {
                    out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
            Stmt::Return { value, span }
            | Stmt::Fail {
                message: value,
                span,
                ..
            } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                if let Some(rv) = value.as_mut() {
                    hoist_owned_temps_in_expr(
                        rv,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        &mut out,
                        &mut stmt_temps,
                        &mut local_owned,
                        &mut outer_live,
                        &mut flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    {
                        let mut live = outer_live.to_vec();
                        live.extend(local_owned.iter().cloned());
                        live.extend(stmt_temps.iter().cloned());
                        let mut nested = |body: &mut Block, val_branch: bool| {
                            process_block(
                                body,
                                in_arena,
                                val_branch,
                                ip,
                                &mut var_kinds.clone(),
                                &mut var_types.clone(),
                                &mut borrowed_vars.clone(),
                                &mut soa_ret_vars.clone(),
                                Vec::new(),
                                &live,
                                &flags,
                                counter,
                                inserted,
                                moves_tracked,
                            );
                        };
                        visit_expr_blocks(rv, true, &mut nested);
                    }
                    disarm_moved_expr(
                        rv,
                        sp,
                        ip,
                        var_types,
                        &mut out,
                        &mut local_owned,
                        &mut outer_live,
                        &flags,
                        moves_tracked,
                    );
                }
                let ret_var = value.as_ref().and_then(|rv| match peel_transparent(rv) {
                    Expr::Var(vn, _) => Some(vn.as_str()),
                    _ => None,
                });
                let outer = owners_since(&outer_live, &[PARALLEL_TURN]).unwrap_or(&outer_live);
                let to_drop = owners_left(&stmt_temps, &local_owned, outer, &escaped, ret_var);
                if !to_drop.is_empty() {
                    if let Some(rv) = value.as_ref() {
                        // A local string may still refer to a StrBuf via as_str().
                        if expr_mentions_any(rv, &to_drop)
                            || to_drop.iter().any(|(v, _)| {
                                matches!(
                                    var_kinds.get(v),
                                    Some(OwnedKind::Custom(_) | OwnedKind::StrBuf)
                                )
                            })
                        {
                            *counter += 1;
                            let tmp = format!("__ax_drop_ret_{}", *counter);
                            let rv_owned = value.take().unwrap();
                            out.push(Stmt::Let {
                                mutable: false,
                                name: tmp.clone(),
                                ty: None,
                                value: rv_owned,
                                span: sp,
                            });
                            for (vn, dsp) in &to_drop {
                                out.push(make_guarded_drop_stmt(vn, *dsp, var_kinds, &flags, ip));
                                *inserted += 1;
                            }
                            *value = Some(Expr::Var(tmp, sp));
                            out.push(stmt);
                            continue;
                        }
                    }
                    for (vn, dsp) in &to_drop {
                        out.push(make_guarded_drop_stmt(vn, *dsp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                }
                out.push(stmt);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                hoist_owned_temps_in_expr(
                    cond,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    live.extend(stmt_temps.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(cond, true, &mut nested);
                }
                disarm_moved_expr(
                    cond,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                if !stmt_temps.is_empty() {
                    *counter += 1;
                    let ctmp = format!("__ax_cond_{}", *counter);
                    let orig_cond = std::mem::replace(cond, Expr::Var(ctmp.clone(), sp));
                    out.push(Stmt::Let {
                        mutable: false,
                        name: ctmp,
                        ty: Some(TypeExpr::Bool),
                        value: orig_cond,
                        span: sp,
                    });
                    for (tn, tsp) in stmt_temps.iter().rev() {
                        out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                }
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                process_block(
                    then_blk,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut var_types.clone(),
                    &mut borrowed_vars.clone(),
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                if let Some(eb) = else_blk {
                    process_block(
                        eb,
                        in_arena,
                        false,
                        ip,
                        &mut var_kinds.clone(),
                        &mut var_types.clone(),
                        &mut borrowed_vars.clone(),
                        &mut soa_ret_vars.clone(),
                        Vec::new(),
                        &live,
                        &flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
                out.push(stmt);
            }
            Stmt::While {
                cond, body, span, ..
            } => {
                let sp = *span;
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |b: &mut Block, val_branch: bool| {
                        process_block(
                            b,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(cond, true, &mut nested);
                }
                disarm_moved_expr(
                    cond,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                live.push((LOOP_BODY.into(), sp));
                process_block(
                    body,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut var_types.clone(),
                    &mut borrowed_vars.clone(),
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
                ..
            } => {
                let sp = *span;
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |b: &mut Block, val_branch: bool| {
                        process_block(
                            b,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(iter, true, &mut nested);
                }
                disarm_moved_expr(
                    iter,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                let mut inner_types = var_types.clone();
                if let Some(TypeExpr::Named(rn)) =
                    infer_expr_type(iter, None, var_types, soa_ret_vars, ip)
                {
                    if let Some(elem) = rn.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                        inner_types.insert(var.clone(), TypeExpr::Named(elem.trim().to_string()));
                    }
                }
                let mut inner_borrowed = borrowed_vars.clone();
                inner_borrowed.insert(var.clone());
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                live.push((LOOP_BODY.into(), sp));
                process_block(
                    body,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut inner_types,
                    &mut inner_borrowed,
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::ForRange {
                start,
                end,
                body,
                span,
                ..
            }
            | Stmt::ParFor {
                start,
                end,
                body,
                span,
                ..
            } => {
                let sp = *span;
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |b: &mut Block, val_branch: bool| {
                        process_block(
                            b,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(start, true, &mut nested);
                    visit_expr_blocks(end, true, &mut nested);
                }
                disarm_moved_expr(
                    start,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                disarm_moved_expr(
                    end,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                live.push((loop_mark.into(), sp));
                process_block(
                    body,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut var_types.clone(),
                    &mut borrowed_vars.clone(),
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::Spawn { body, span } => {
                // 1. Collect all outer owners moved via `take` / struct packing anywhere inside
                // `spawn`: ownership transfers unconditionally to the spawned worker thread once
                // `spawn` executes, so disarm from BOTH `local_owned` and `outer_live` (and clear
                // any enclosing drop flag), and pass them as `spawn_initial_owned` so the worker
                // drops them if an inner branch skips moving them.
                let mut moved_in_spawn = BTreeSet::new();
                collect_any_moved_in_block(body, ip, var_types, &mut moved_in_spawn);
                let mut spawn_initial_owned: Vec<(String, Span)> = Vec::new();
                for vn in &moved_in_spawn {
                    let was_live = local_owned.iter().any(|(n, _)| n == vn)
                        || outer_live.iter().any(|(n, _)| n == vn);
                    if was_live && var_kinds.contains_key(vn) {
                        spawn_initial_owned.push((vn.clone(), *span));
                    }
                }
                for vn in &moved_in_spawn {
                    disarm_var_name(
                        vn,
                        *span,
                        &mut out,
                        &mut local_owned,
                        &mut outer_live,
                        &flags,
                        moves_tracked,
                    );
                }
                // 2. Retain any borrowed `Channel` before spawning so parent & worker share it safely!
                let mut used_in_spawn = BTreeSet::new();
                collect_all_vars_in_block(body, &mut used_in_spawn);
                for vn in &used_in_spawn {
                    if !moved_in_spawn.contains(vn)
                        && var_kinds.get(vn) == Some(&OwnedKind::Channel)
                    {
                        out.push(make_retain_stmt(vn, *span));
                        spawn_initial_owned.push((vn.clone(), *span));
                    }
                }
                // 3. Process the spawned body independently (worker owns its own locals,
                // transferred owners, & retained Channels!).
                let mut vkb = var_kinds.clone();
                let mut vtb = var_types.clone();
                let mut bvb = borrowed_vars.clone();
                for (n, _) in &spawn_initial_owned {
                    bvb.remove(n);
                }
                let mut srb = soa_ret_vars.clone();
                process_block(
                    body,
                    false,
                    false,
                    ip,
                    &mut vkb,
                    &mut vtb,
                    &mut bvb,
                    &mut srb,
                    spawn_initial_owned,
                    &[],
                    &BTreeMap::new(),
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                let mut combined = outer_live.to_vec();
                combined.extend(local_owned.iter().cloned());
                let mut vkb = var_kinds.clone();
                let mut vtb = var_types.clone();
                let mut bvb = borrowed_vars.clone();
                let mut srb = soa_ret_vars.clone();
                process_block(
                    body,
                    arena_frees_body,
                    false,
                    ip,
                    &mut vkb,
                    &mut vtb,
                    &mut bvb,
                    &mut srb,
                    Vec::new(),
                    &combined,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                // Only unconditionally moved outer owners without a dynamic drop flag are disarmed
                // statically on exit from `arena`; flag-governed conditional moves remain guarded.
                let mut moved_in_arena = BTreeSet::new();
                collect_uncond_moved_in_block(body, ip, var_types, &mut moved_in_arena);
                moved_in_arena.retain(|vn| !flags.contains_key(vn));
                if !moved_in_arena.is_empty() {
                    let before = local_owned.len();
                    local_owned.retain(|(vn, _)| !moved_in_arena.contains(vn));
                    *moves_tracked += before - local_owned.len();
                    outer_live.retain(|(vn, _)| !moved_in_arena.contains(vn));
                }
                out.push(stmt);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {
                let marks = [LOOP_BODY, PARALLEL_TURN];
                let in_loop = owners_since(&outer_live, &marks).unwrap_or_default();
                for (v, dsp) in owners_left(&[], &local_owned, in_loop, &escaped, None) {
                    out.push(make_guarded_drop_stmt(&v, dsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
                local_owned.clear();
                out.push(stmt);
            }
        }
    }

    // Process tail expression whenever preceding statements did not already unconditionally
    // terminate (even when the tail itself terminates, e.g. `if c { return ... } else { return ... }`
    // or a diverging `match` arm, so nested `return` statements still drop live owners!).
    if !stmts_terminate {
        let mut tail_temps = Vec::new();
        if let Some(tail_expr) = blk.tail.as_mut() {
            let tail_span = tail_expr.span();
            hoist_owned_temps_in_expr(
                tail_expr,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                &mut out,
                &mut tail_temps,
                &mut local_owned,
                &mut outer_live,
                &mut flags,
                counter,
                inserted,
                moves_tracked,
            );
            {
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                live.extend(tail_temps.iter().cloned());
                let mut nested = |body: &mut Block, val_branch: bool| {
                    process_block(
                        body,
                        in_arena,
                        val_branch,
                        ip,
                        &mut var_kinds.clone(),
                        &mut var_types.clone(),
                        &mut borrowed_vars.clone(),
                        &mut soa_ret_vars.clone(),
                        Vec::new(),
                        &live,
                        &flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                };
                visit_expr_blocks(tail_expr, true, &mut nested);
            }
            disarm_moved_expr(
                tail_expr,
                tail_span,
                ip,
                var_types,
                &mut out,
                &mut local_owned,
                &mut outer_live,
                &flags,
                moves_tracked,
            );
            // If tail directly returns a handle variable (even wrapped in sanitize/declassify),
            // do not drop it (ownership transfers to caller/enclosing let).
            if !ends_with_return {
                if let Expr::Var(vn, _) = peel_transparent(tail_expr) {
                    if is_value_branch {
                        if let Some(flag_name) = flags.get(vn) {
                            out.push(make_clear_flag_stmt(flag_name, tail_span));
                        }
                    }
                    local_owned.retain(|(n, _)| n != vn);
                }
            }
        }
        if !ends_with_return {
            let mut to_drop: Vec<(String, Span)> = Vec::new();
            for item in tail_temps.iter().rev() {
                to_drop.push(item.clone());
            }
            for item in local_owned.iter().rev() {
                to_drop.push(item.clone());
            }
            if !to_drop.is_empty() {
                if let Some(tail_expr) = blk.tail.as_ref() {
                    // Evaluate borrowed strings before dropping their buffers.
                    if expr_mentions_any(tail_expr, &to_drop)
                        || to_drop.iter().any(|(v, _)| {
                            matches!(
                                var_kinds.get(v),
                                Some(OwnedKind::Custom(_) | OwnedKind::StrBuf)
                            )
                        })
                    {
                        *counter += 1;
                        let tmp = format!("__ax_drop_tail_{}", *counter);
                        let s = blk.span;
                        let t_owned = *blk.tail.take().unwrap();
                        out.push(Stmt::Let {
                            mutable: false,
                            name: tmp.clone(),
                            ty: None,
                            value: t_owned,
                            span: s,
                        });
                        for (vn, sp) in &to_drop {
                            out.push(make_guarded_drop_stmt(vn, *sp, var_kinds, &flags, ip));
                            *inserted += 1;
                        }
                        blk.tail = Some(Box::new(Expr::Var(tmp, s)));
                    } else {
                        for (vn, sp) in &to_drop {
                            out.push(make_guarded_drop_stmt(vn, *sp, var_kinds, &flags, ip));
                            *inserted += 1;
                        }
                    }
                } else {
                    for (vn, sp) in &to_drop {
                        out.push(make_guarded_drop_stmt(vn, *sp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                }
            }
        }
    }

    blk.stmts = out;
}
