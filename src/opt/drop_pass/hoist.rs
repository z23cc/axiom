//! Owned-temporary hoisting, left-to-right prefix binding, and drop/retain statement builders.

use super::*;

pub(super) fn make_retain_stmt(var: &str, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__retain".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

pub(super) fn make_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    ip: &InterprocInfo,
) -> Stmt {
    if let Some(OwnedKind::Custom(idx)) = kinds.get(var) {
        return Stmt::ExprStmt {
            expr: Expr::Call {
                callee: ip.drop_fn_names[*idx].clone(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(var.into(), span),
                    span,
                }],
                span,
            },
            span,
        };
    }
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__drop".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

pub(super) fn make_guarded_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    flags: &BTreeMap<String, String>,
    ip: &InterprocInfo,
) -> Stmt {
    let drop_stmt = make_drop_stmt(var, span, kinds, ip);
    if let Some(flag_name) = flags.get(var) {
        Stmt::If {
            cond: Expr::Var(flag_name.clone(), span),
            then_blk: Block {
                stmts: vec![drop_stmt],
                tail: None,
                span,
            },
            else_blk: None,
            span,
        }
    } else {
        drop_stmt
    }
}

pub(super) fn make_clear_flag_stmt(flag_name: &str, span: Span) -> Stmt {
    Stmt::Assign {
        target: LValue::Var(flag_name.to_string(), span),
        op: AssignOp::Assign,
        value: Expr::BoolLit(false, span),
        span,
    }
}

pub(super) fn expr_mentions_any(e: &Expr, names: &[(String, Span)]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut used = BTreeSet::new();
    collect_all_vars_in_expr(e, &mut used);
    names.iter().any(|(n, _)| used.contains(n))
}

pub(super) fn wrap_arm_expr_in_block(
    expr: &mut Expr,
    val_branch: bool,
    visit: &mut impl FnMut(&mut Block, bool),
) {
    let sp = expr.span();
    let orig = std::mem::replace(expr, Expr::UnitLit(sp));
    let mut blk = Block {
        stmts: Vec::new(),
        tail: Some(Box::new(orig)),
        span: sp,
    };
    visit(&mut blk, val_branch);
    if blk.stmts.is_empty() {
        *expr = *blk.tail.unwrap();
    } else {
        *expr = Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, sp)),
            then_blk: blk,
            else_blk: Block {
                stmts: Vec::new(),
                tail: None,
                span: sp,
            },
            span: sp,
        };
    }
}

// Descend into expressions, giving every branch block (including `Match` arms & guards)
// its own scoped `process_block` traversal so branch-local moves and drops stay isolated.
pub(super) fn visit_expr_blocks(
    expr: &mut Expr,
    match_is_value: bool,
    visit: &mut impl FnMut(&mut Block, bool),
) {
    match expr {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            visit_expr_blocks(cond, true, visit);
            visit(then_blk, true);
            visit(else_blk, true);
        }
        Expr::Binary { lhs, rhs, .. } => {
            visit_expr_blocks(lhs, true, visit);
            visit_expr_blocks(rhs, true, visit);
        }
        Expr::Unary { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. } => visit_expr_blocks(expr, match_is_value, visit),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                visit_expr_blocks(&mut a.expr, true, visit);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            visit_expr_blocks(receiver, true, visit);
            for a in args {
                visit_expr_blocks(&mut a.expr, true, visit);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    visit_expr_blocks(e, true, visit);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for e in elems {
                visit_expr_blocks(e, true, visit);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, e) in fields {
                visit_expr_blocks(e, true, visit);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            visit_expr_blocks(scrutinee, true, visit);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    wrap_arm_expr_in_block(g, false, visit);
                }
                wrap_arm_expr_in_block(&mut arm.body, match_is_value, visit);
            }
        }
        Expr::Handle { body, arms, .. } => {
            visit_expr_blocks(body, match_is_value, visit);
            for arm in arms {
                visit_expr_blocks(&mut arm.body, true, visit);
            }
        }
        Expr::TierRpc { body, .. } => visit(body, match_is_value),
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(..)
        | Expr::Var(..)
        | Expr::Old(..)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => {}
    }
}

pub(super) fn expr_will_hoist_temp(
    e: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. }
        | Expr::Handle { .. }
        | Expr::TierRpc { .. } => false,
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                return false;
            }
            let takes = ip.fn_take_params.get(callee);
            args.iter().enumerate().any(|(idx, arg)| {
                if expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip) {
                    return true;
                }
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                !is_take
                    && infer_owned_ctor(&arg.expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                        .is_some()
            })
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            let recv_ty = infer_expr_type(receiver, None, var_types, soa_ret_vars, ip);
            let recv_hoist =
                !matches!(
                    peel_transparent(receiver),
                    Expr::FieldAccess { .. } | Expr::Var(_, _)
                ) && (expr_will_hoist_temp(receiver, var_types, borrowed_vars, soa_ret_vars, ip)
                    || infer_owned_ctor(
                        receiver,
                        None,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    )
                    .is_some());
            recv_hoist
                || args.iter().enumerate().any(|(idx, arg)| {
                    expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip)
                        || (arg.mode != ParamMode::Take
                            && !is_container_store_arg(recv_ty.as_ref(), method, idx, ip)
                            && infer_owned_ctor(
                                &arg.expr,
                                None,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                ip,
                            )
                            .is_some())
                })
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(method.as_str(), "__drop" | "__retain") {
                return false;
            }
            let takes = ip.method_take_params(receiver, method, var_types);
            args.iter().enumerate().any(|(idx, arg)| {
                if expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip) {
                    return true;
                }
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false))
                    || is_container_store_arg(var_types.get(receiver), method, idx, ip);
                !is_take
                    && infer_owned_ctor(&arg.expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                        .is_some()
            })
        }
        Expr::FieldAccess { expr, .. } => {
            expr_will_hoist_temp(expr, var_types, borrowed_vars, soa_ret_vars, ip)
                || infer_owned_ctor(expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                    .is_some()
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let hoists = |e: &Expr| {
                expr_will_hoist_temp(e, var_types, borrowed_vars, soa_ret_vars, ip)
                    || compared_ctor(*op, e, var_types, borrowed_vars, soa_ret_vars, ip).is_some()
            };
            hoists(lhs) || (!matches!(op, BinOp::And | BinOp::Or) && hoists(rhs))
        }
        Expr::Unary { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::IfExpr { cond: x, .. } => {
            expr_will_hoist_temp(x, var_types, borrowed_vars, soa_ret_vars, ip)
        }
        Expr::Match { scrutinee: x, .. } => {
            expr_will_hoist_temp(x, var_types, borrowed_vars, soa_ret_vars, ip)
                || (!matches!(peel_transparent(x), Expr::Var(_, _))
                    && infer_owned_ctor(x, None, var_types, borrowed_vars, soa_ret_vars, ip)
                        .is_some())
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .any(|(_, v)| expr_will_hoist_temp(v, var_types, borrowed_vars, soa_ret_vars, ip)),
        Expr::VecLit { elems, .. } => elems
            .iter()
            .any(|el| expr_will_hoist_temp(el, var_types, borrowed_vars, soa_ret_vars, ip)),
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => {
                expr_will_hoist_temp(ex, var_types, borrowed_vars, soa_ret_vars, ip)
            }
            FormatPart::Lit(_) => false,
        }),
    }
}

/// What `infer_owned_ctor` says about an operand of `==` or `!=`. The operator only reads a fresh
/// value and does not keep it, like a call.
fn compared_ctor(
    op: BinOp,
    operand: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<(TypeExpr, OwnedKind, Provenance)> {
    if !matches!(op, BinOp::Eq | BinOp::Ne) {
        return None;
    }
    infer_owned_ctor(operand, None, var_types, borrowed_vars, soa_ret_vars, ip)
}

pub(super) fn should_bind_ord_prefix(
    e: &Expr,
    mode: ParamMode,
    is_owned_transfer: bool,
    var_types: &BTreeMap<String, TypeExpr>,
    ip: &InterprocInfo,
) -> bool {
    if mode == ParamMode::Mut {
        return false;
    }
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_) => false,
        Expr::Var(vn, _) => {
            if is_owned_transfer
                || mode == ParamMode::Take
                || vn.starts_with("__ax_tmp_")
                || vn.starts_with("__ax_ord_")
            {
                return false;
            }
            // Do not rebind owned-handle variables (would create a duplicate handle alias).
            // Scalar/copy variables MUST be bound so later hoisted operands cannot observe
            // or overwrite their pre-mutation value.
            var_types
                .get(vn)
                .and_then(|ty| ip.kind_from_type(ty))
                .is_none()
        }
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_ord_prefix_expr(
    slot: &mut Expr,
    is_owned_transfer: bool,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &mut BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    out: &mut Vec<Stmt>,
    stmt_temps: &[(String, Span)],
    local_owned: &mut Vec<(String, Span)>,
    outer_live: &mut Vec<(String, Span)>,
    flags: &mut BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    let sp = slot.span();
    let inferred_ty = infer_expr_type(slot, None, var_types, soa_ret_vars, ip);
    let owned_ctor = infer_owned_ctor(
        slot,
        inferred_ty.as_ref(),
        var_types,
        borrowed_vars,
        soa_ret_vars,
        ip,
    );
    let is_unit = matches!(inferred_ty, Some(TypeExpr::Unit));
    let mut val = if is_unit {
        std::mem::replace(slot, Expr::UnitLit(sp))
    } else {
        *counter += 1;
        let ord = format!("__ax_ord_{}", *counter);
        std::mem::replace(slot, Expr::Var(ord, sp))
    };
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
                flags,
                counter,
                inserted,
                moves_tracked,
            );
        };
        visit_expr_blocks(&mut val, true, &mut nested);
    }
    disarm_moved_expr(
        &val,
        sp,
        ip,
        var_types,
        out,
        local_owned,
        outer_live,
        flags,
        moves_tracked,
    );
    if is_unit {
        out.push(Stmt::ExprStmt {
            expr: val,
            span: sp,
        });
        return;
    }
    let ord = match slot {
        Expr::Var(name, _) => name.clone(),
        _ => unreachable!(),
    };
    out.push(Stmt::Let {
        mutable: false,
        name: ord.clone(),
        ty: inferred_ty.clone(),
        value: val,
        span: sp,
    });
    if let Some(t) = inferred_ty {
        var_types.insert(ord.clone(), t);
    }
    if let Some((owned_ty, kind, prov)) = owned_ctor {
        var_kinds.insert(ord.clone(), kind);
        var_types.entry(ord.clone()).or_insert(owned_ty);
        if is_owned_transfer
            && prov == Provenance::Owned
            && (!in_arena || matches!(kind, OwnedKind::Custom(_)))
        {
            local_owned.push((ord, sp));
        }
    } else {
        borrowed_vars.insert(ord);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hoist_single_owned_temp(
    slot: &mut Expr,
    sp: Span,
    ty: TypeExpr,
    kind: OwnedKind,
    prov: Provenance,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    out: &mut Vec<Stmt>,
    stmt_temps: &mut Vec<(String, Span)>,
    local_owned: &mut Vec<(String, Span)>,
    outer_live: &mut Vec<(String, Span)>,
    flags: &mut BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    *counter += 1;
    let tmp = format!("__ax_tmp_{}", *counter);
    let mut val = std::mem::replace(slot, Expr::Var(tmp.clone(), sp));
    // Only the interpreter has literals here. For the native backends `lower_ergonomics_and_bounds`
    // has put them in variables, which live until the end of the block.
    let is_literal = matches!(peel_transparent(&val), Expr::VecLit { .. });
    if prov == Provenance::Mixed {
        *counter += 1;
        let flag = format!("__ax_live_{}_{}", tmp, *counter);
        out.push(Stmt::Let {
            mutable: true,
            name: flag.clone(),
            ty: Some(TypeExpr::Bool),
            value: Expr::BoolLit(false, sp),
            span: sp,
        });
        mark_owned_arms_set_flag_expr(&mut val, &flag, var_types, borrowed_vars, soa_ret_vars, ip);
        flags.insert(tmp.clone(), flag);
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
                flags,
                counter,
                inserted,
                moves_tracked,
            );
        };
        visit_expr_blocks(&mut val, true, &mut nested);
    }
    disarm_moved_expr(
        &val,
        sp,
        ip,
        var_types,
        out,
        local_owned,
        outer_live,
        flags,
        moves_tracked,
    );
    out.push(Stmt::Let {
        mutable: false,
        name: tmp.clone(),
        ty: Some(ty.clone()),
        value: val,
        span: sp,
    });
    var_kinds.insert(tmp.clone(), kind);
    var_types.insert(tmp.clone(), ty);
    let owned_by = if is_literal { local_owned } else { stmt_temps };
    owned_by.push((tmp, sp));
}

/// Hoist fresh owned temporaries passed as non-`take` call arguments or projected through
/// field access so they are deterministically dropped immediately after the enclosing statement,
/// while binding earlier operands left-to-right so evaluation order never changes.
#[allow(clippy::too_many_arguments)]
pub(super) fn hoist_owned_temps_in_expr(
    e: &mut Expr,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &mut BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    out: &mut Vec<Stmt>,
    stmt_temps: &mut Vec<(String, Span)>,
    local_owned: &mut Vec<(String, Span)>,
    outer_live: &mut Vec<(String, Span)>,
    flags: &mut BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    match e {
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                return;
            }
            let takes = ip.fn_take_params.get(callee);
            let last_hoist = args.iter().enumerate().rev().find_map(|(idx, arg)| {
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                let will_hoist =
                    expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip)
                        || (!is_take
                            && infer_owned_ctor(
                                &arg.expr,
                                None,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                ip,
                            )
                            .is_some());
                will_hoist.then_some(idx)
            });
            let Some(lh) = last_hoist else {
                return;
            };
            for (idx, arg) in args.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    &mut arg.expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                let mut hoisted_self = false;
                if !is_take {
                    if let Some((ty, kind, prov)) = infer_owned_ctor(
                        &arg.expr,
                        None,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    ) {
                        hoist_single_owned_temp(
                            &mut arg.expr,
                            arg.span,
                            ty,
                            kind,
                            prov,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            out,
                            stmt_temps,
                            local_owned,
                            outer_live,
                            flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                        hoisted_self = true;
                    }
                }
                if !hoisted_self
                    && idx < lh
                    && should_bind_ord_prefix(&arg.expr, arg.mode, is_take, var_types, ip)
                {
                    bind_ord_prefix_expr(
                        &mut arg.expr,
                        is_take,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } => {
            hoist_owned_temps_in_expr(
                receiver,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                out,
                stmt_temps,
                local_owned,
                outer_live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
            let recv_ty = infer_expr_type(receiver, None, var_types, soa_ret_vars, ip);
            let mut hoisted_recv_var: Option<String> = None;
            if !matches!(
                peel_transparent(receiver),
                Expr::FieldAccess { .. } | Expr::Var(_, _)
            ) {
                if let Some((ty, kind, prov)) =
                    infer_owned_ctor(receiver, None, var_types, borrowed_vars, soa_ret_vars, ip)
                {
                    let rspan = receiver.span();
                    hoist_single_owned_temp(
                        receiver,
                        rspan,
                        ty,
                        kind,
                        prov,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    if let Expr::Var(vname, _) = receiver.as_ref() {
                        hoisted_recv_var = Some(vname.clone());
                    }
                }
            }
            for (idx, arg) in args.iter_mut().enumerate() {
                hoist_owned_temps_in_expr(
                    &mut arg.expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_container_store = is_container_store_arg(recv_ty.as_ref(), method, idx, ip);
                if arg.mode != ParamMode::Take && !is_container_store {
                    if let Some((ty, kind, prov)) = infer_owned_ctor(
                        &arg.expr,
                        None,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    ) {
                        hoist_single_owned_temp(
                            &mut arg.expr,
                            arg.span,
                            ty,
                            kind,
                            prov,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            out,
                            stmt_temps,
                            local_owned,
                            outer_live,
                            flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    }
                }
            }
            if let Some(rv) = hoisted_recv_var {
                *e = Expr::MethodCall {
                    receiver: rv,
                    method: method.clone(),
                    args: args.clone(),
                    span: *span,
                };
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(method.as_str(), "__drop" | "__retain") {
                return;
            }
            let takes = ip.method_take_params(receiver, method, var_types).cloned();
            let last_hoist = args.iter().enumerate().rev().find_map(|(idx, arg)| {
                let is_take = arg.mode == ParamMode::Take
                    || takes
                        .as_ref()
                        .is_some_and(|tv| tv.get(idx).copied().unwrap_or(false))
                    || is_container_store_arg(var_types.get(receiver), method, idx, ip);
                let will_hoist =
                    expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip)
                        || (!is_take
                            && infer_owned_ctor(
                                &arg.expr,
                                None,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                ip,
                            )
                            .is_some());
                will_hoist.then_some(idx)
            });
            let Some(lh) = last_hoist else {
                return;
            };
            for (idx, arg) in args.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    &mut arg.expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_container_store =
                    is_container_store_arg(var_types.get(receiver), method, idx, ip);
                let is_take = arg.mode == ParamMode::Take
                    || takes
                        .as_ref()
                        .is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                let mut hoisted_self = false;
                if !is_take && !is_container_store {
                    if let Some((ty, kind, prov)) = infer_owned_ctor(
                        &arg.expr,
                        None,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    ) {
                        hoist_single_owned_temp(
                            &mut arg.expr,
                            arg.span,
                            ty,
                            kind,
                            prov,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            out,
                            stmt_temps,
                            local_owned,
                            outer_live,
                            flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                        hoisted_self = true;
                    }
                }
                if !hoisted_self
                    && idx < lh
                    && should_bind_ord_prefix(
                        &arg.expr,
                        arg.mode,
                        is_take || is_container_store,
                        var_types,
                        ip,
                    )
                {
                    bind_ord_prefix_expr(
                        &mut arg.expr,
                        is_take,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::FieldAccess { expr, span, .. } => {
            hoist_owned_temps_in_expr(
                expr,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                out,
                stmt_temps,
                local_owned,
                outer_live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
            if let Some((ty, kind, prov)) =
                infer_owned_ctor(expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
            {
                hoist_single_owned_temp(
                    expr.as_mut(),
                    *span,
                    ty,
                    kind,
                    prov,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let op = *op;
            // Never hoist temporaries out of a short-circuit RHS; desugar_short_circuit_expr
            // already converts short-circuit operators with RHS temporaries/moves into `if`.
            let rhs_hoists = !matches!(op, BinOp::And | BinOp::Or)
                && (expr_will_hoist_temp(rhs, var_types, borrowed_vars, soa_ret_vars, ip)
                    || compared_ctor(op, rhs, var_types, borrowed_vars, soa_ret_vars, ip)
                        .is_some());
            for (operand, is_lhs) in [(lhs, true), (rhs, false)] {
                if !is_lhs && !rhs_hoists {
                    break;
                }
                hoist_owned_temps_in_expr(
                    operand,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                if let Some((ty, kind, prov)) =
                    compared_ctor(op, operand, var_types, borrowed_vars, soa_ret_vars, ip)
                {
                    let span = operand.span();
                    hoist_single_owned_temp(
                        operand,
                        span,
                        ty,
                        kind,
                        prov,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
                if is_lhs
                    && rhs_hoists
                    && should_bind_ord_prefix(operand, ParamMode::Read, false, var_types, ip)
                {
                    bind_ord_prefix_expr(
                        operand,
                        false,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::Unary { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::IfExpr { cond: x, .. } => hoist_owned_temps_in_expr(
            x,
            in_arena,
            ip,
            var_kinds,
            var_types,
            borrowed_vars,
            soa_ret_vars,
            out,
            stmt_temps,
            local_owned,
            outer_live,
            flags,
            counter,
            inserted,
            moves_tracked,
        ),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            hoist_owned_temps_in_expr(
                scrutinee,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                out,
                stmt_temps,
                local_owned,
                outer_live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
            let any_extracts = arms
                .iter()
                .any(|arm| arm_extracts_owned_variant_field(arm, ip));
            // Hoist an owned enum rvalue scrutinee (e.g. `match make_opt_vec()` or lowered `?`)
            // into a temporary so non-moving arms still drop it and moving arms disarm its flag!
            if !matches!(peel_transparent(scrutinee), Expr::Var(_, _)) {
                if let Some((sty, kind, prov)) =
                    infer_owned_ctor(scrutinee, None, var_types, borrowed_vars, soa_ret_vars, ip)
                {
                    if !in_arena || matches!(kind, OwnedKind::Custom(_)) {
                        let sp = scrutinee.span();
                        *counter += 1;
                        let tmp = format!("__ax_mscrut_{}", *counter);
                        let mut val =
                            std::mem::replace(scrutinee.as_mut(), Expr::Var(tmp.clone(), sp));
                        let mut flag_name: Option<String> = None;
                        if prov == Provenance::Mixed {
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
                                &mut val,
                                &fl,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                ip,
                            );
                            flags.insert(tmp.clone(), fl.clone());
                            flag_name = Some(fl);
                        } else if any_extracts {
                            *counter += 1;
                            let fl = format!("__ax_live_{}_{}", tmp, *counter);
                            out.push(Stmt::Let {
                                mutable: true,
                                name: fl.clone(),
                                ty: Some(TypeExpr::Bool),
                                value: Expr::BoolLit(true, sp),
                                span: sp,
                            });
                            flags.insert(tmp.clone(), fl.clone());
                            flag_name = Some(fl);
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
                                    flags,
                                    counter,
                                    inserted,
                                    moves_tracked,
                                );
                            };
                            visit_expr_blocks(&mut val, true, &mut nested);
                        }
                        disarm_moved_expr(
                            &val,
                            sp,
                            ip,
                            var_types,
                            out,
                            local_owned,
                            outer_live,
                            flags,
                            moves_tracked,
                        );
                        out.push(Stmt::Let {
                            mutable: false,
                            name: tmp.clone(),
                            ty: Some(sty.clone()),
                            value: val,
                            span: sp,
                        });
                        var_kinds.insert(tmp.clone(), kind);
                        var_types.insert(tmp.clone(), sty);
                        stmt_temps.push((tmp, sp));
                        let _ = flag_name;
                    }
                }
            }
            // Disarm the scrutinee's drop flag on every arm that moves out an owned payload field.
            if any_extracts {
                if let Expr::Var(sv, _) = peel_transparent(scrutinee) {
                    if let Some(flag_name) = flags.get(sv).cloned() {
                        for arm in arms.iter_mut() {
                            if !arm_extracts_owned_variant_field(arm, ip) {
                                continue;
                            }
                            let clear = make_clear_flag_stmt(&flag_name, arm.span);
                            if let Expr::IfExpr {
                                cond,
                                then_blk,
                                else_blk,
                                ..
                            } = &mut arm.body
                            {
                                if matches!(cond.as_ref(), Expr::BoolLit(true, _)) {
                                    then_blk.stmts.insert(0, clear.clone());
                                    if !else_blk.stmts.is_empty() || else_blk.tail.is_some() {
                                        else_blk.stmts.insert(0, clear);
                                    }
                                    *moves_tracked += 1;
                                    continue;
                                }
                            }
                            let sp = arm.body.span();
                            let orig = std::mem::replace(&mut arm.body, Expr::UnitLit(sp));
                            arm.body = Expr::IfExpr {
                                cond: Box::new(Expr::BoolLit(true, sp)),
                                then_blk: Block {
                                    stmts: vec![clear],
                                    tail: Some(Box::new(orig)),
                                    span: sp,
                                },
                                else_blk: Block {
                                    stmts: Vec::new(),
                                    tail: None,
                                    span: sp,
                                },
                                span: sp,
                            };
                            *moves_tracked += 1;
                        }
                    }
                }
            }
        }
        Expr::StructLit { name, fields, .. } => {
            let owned_fields = ip.struct_owned_fields.get(name);
            let Some(lh) = fields.iter().enumerate().rev().find_map(|(idx, (_, v))| {
                expr_will_hoist_temp(v, var_types, borrowed_vars, soa_ret_vars, ip).then_some(idx)
            }) else {
                return;
            };
            for (idx, (fname, v)) in fields.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    v,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_owned_field = owned_fields.is_some_and(|of| of.contains(fname));
                if idx < lh
                    && should_bind_ord_prefix(v, ParamMode::Read, is_owned_field, var_types, ip)
                {
                    bind_ord_prefix_expr(
                        v,
                        is_owned_field,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::VariantLit {
            typestate,
            variant,
            fields,
            ..
        } => {
            let owned_fields = ip
                .enum_owned_fields
                .get(&(typestate.clone(), variant.clone()));
            let Some(lh) = fields.iter().enumerate().rev().find_map(|(idx, (_, v))| {
                expr_will_hoist_temp(v, var_types, borrowed_vars, soa_ret_vars, ip).then_some(idx)
            }) else {
                return;
            };
            for (idx, (fname, v)) in fields.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    v,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_owned_field = owned_fields.is_some_and(|of| of.contains(fname));
                if idx < lh
                    && should_bind_ord_prefix(v, ParamMode::Read, is_owned_field, var_types, ip)
                {
                    bind_ord_prefix_expr(
                        v,
                        is_owned_field,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            let Some(lh) = elems.iter().enumerate().rev().find_map(|(idx, el)| {
                expr_will_hoist_temp(el, var_types, borrowed_vars, soa_ret_vars, ip).then_some(idx)
            }) else {
                return;
            };
            for (idx, el) in elems.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    el,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                if idx < lh && should_bind_ord_prefix(el, ParamMode::Read, false, var_types, ip) {
                    bind_ord_prefix_expr(
                        el,
                        false,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::FormatStr { parts, .. } => {
            let Some(lh) = parts.iter().enumerate().rev().find_map(|(idx, p)| match p {
                FormatPart::Expr(ex) => {
                    expr_will_hoist_temp(ex, var_types, borrowed_vars, soa_ret_vars, ip)
                        .then_some(idx)
                }
                FormatPart::Lit(_) => None,
            }) else {
                return;
            };
            for (idx, p) in parts.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                if let FormatPart::Expr(ex) = p {
                    hoist_owned_temps_in_expr(
                        ex,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    if idx < lh && should_bind_ord_prefix(ex, ParamMode::Read, false, var_types, ip)
                    {
                        bind_ord_prefix_expr(
                            ex,
                            false,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            out,
                            stmt_temps,
                            local_owned,
                            outer_live,
                            flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    }
                }
            }
        }
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Handle { .. }
        | Expr::Closure { .. }
        | Expr::TierRpc { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn disarm_var_name(
    vn: &str,
    span: Span,
    out: &mut Vec<Stmt>,
    local_owned: &mut Vec<(String, Span)>,
    inherited: &mut Vec<(String, Span)>,
    flags: &BTreeMap<String, String>,
    moves_tracked: &mut usize,
) {
    if let Some(flag_name) = flags.get(vn) {
        out.push(make_clear_flag_stmt(flag_name, span));
    }
    for live in [local_owned, inherited] {
        let before = live.len();
        live.retain(|(n, _)| n != vn);
        *moves_tracked += before - live.len();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn disarm_moved_expr(
    e: &Expr,
    span: Span,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    out: &mut Vec<Stmt>,
    local_owned: &mut Vec<(String, Span)>,
    inherited: &mut Vec<(String, Span)>,
    flags: &BTreeMap<String, String>,
    moves_tracked: &mut usize,
) {
    let mut moved_now = BTreeSet::new();
    collect_moved_in_expr(e, ip, var_types, &mut moved_now);
    if !moved_now.is_empty() {
        for vn in &moved_now {
            if let Some(flag_name) = flags.get(vn) {
                out.push(make_clear_flag_stmt(flag_name, span));
            }
        }
        for live in [local_owned, inherited] {
            let before = live.len();
            live.retain(|(vn, _)| !moved_now.contains(vn));
            *moves_tracked += before - live.len();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_block(
    blk: &mut Block,
    in_arena: bool,
    is_value: bool,
    ip: &InterprocInfo,
    kinds: &mut BTreeMap<String, OwnedKind>,
    types: &mut BTreeMap<String, TypeExpr>,
    borrowed: &mut BTreeSet<String>,
    soa_ret: &mut BTreeSet<String>,
    initial_owned: Vec<Owner>,
    outer: &[Owner],
    flags: &BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    let mut pass = Pass {
        ip,
        counter: *counter,
        inserted: *inserted,
        moves_tracked: *moves_tracked,
    };
    let vars = Vars {
        kinds: kinds.clone(),
        types: types.clone(),
        borrowed: borrowed.clone(),
        soa_ret: soa_ret.clone(),
        flags: flags.clone(),
    };
    emit::process_block(
        &mut pass,
        blk,
        in_arena,
        is_value,
        vars,
        initial_owned,
        outer.to_vec(),
    );
    *counter = pass.counter;
    *inserted = pass.inserted;
    *moves_tracked = pass.moves_tracked;
}

impl Scope<'_, '_> {
    pub(super) fn hoist(&mut self, e: &mut Expr) {
        hoist_owned_temps_in_expr(
            e,
            self.in_arena,
            self.pass.ip,
            &mut self.vars.kinds,
            &mut self.vars.types,
            &mut self.vars.borrowed,
            &self.vars.soa_ret,
            &mut self.out,
            &mut self.temps,
            &mut self.owned,
            &mut self.outer,
            &mut self.vars.flags,
            &mut self.pass.counter,
            &mut self.pass.inserted,
            &mut self.pass.moves_tracked,
        );
    }

    pub(super) fn hoist_before(&mut self, key: &mut Expr, value: &Expr) {
        let ip = self.pass.ip;
        let will = expr_will_hoist_temp(
            value,
            &self.vars.types,
            &self.vars.borrowed,
            &self.vars.soa_ret,
            ip,
        );
        self.hoist(key);
        if will && should_bind_ord_prefix(key, ParamMode::Read, false, &self.vars.types, ip) {
            bind_ord_prefix_expr(
                key,
                false,
                self.in_arena,
                ip,
                &mut self.vars.kinds,
                &mut self.vars.types,
                &mut self.vars.borrowed,
                &self.vars.soa_ret,
                &mut self.out,
                &self.temps,
                &mut self.owned,
                &mut self.outer,
                &mut self.vars.flags,
                &mut self.pass.counter,
                &mut self.pass.inserted,
                &mut self.pass.moves_tracked,
            );
        }
    }
}
