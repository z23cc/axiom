//! 3-state ownership provenance analysis (`Owned` / `Borrowed` / `Mixed`) and drop-flag marking.

use super::*;
use crate::verify::expr_ty::vec_elem_ty;

pub(super) fn is_container_kind(kind: OwnedKind) -> bool {
    matches!(kind, OwnedKind::Vec | OwnedKind::Map | OwnedKind::StrMap)
}

pub(super) fn receiver_is_container(
    receiver: &str,
    var_types: &BTreeMap<String, TypeExpr>,
    ip: &InterprocInfo,
) -> bool {
    var_types
        .get(receiver)
        .and_then(|ty| ip.kind_from_type(ty))
        .is_some_and(is_container_kind)
}

/// Whether `method` of a container returns a value that stays in it. `get_or` can also return its
/// argument, which keeps its owner.
pub(super) fn reads_element(method: &str) -> bool {
    matches!(method, "get" | "get_unchecked" | "get_or")
}

/// Whether some receiver keeps an argument of `method`. Only then the type of the receiver matters,
/// which takes a walk through the whole chain of calls in it.
pub(super) fn can_store(method: &str) -> bool {
    matches!(method, "send" | "push" | "set" | "set_unchecked")
}

/// Whether a receiver of this type keeps the argument, so that the caller must not free it. The
/// receiver can be `None` for a method that no receiver `can_store` with.
pub(super) fn is_container_store_arg(
    receiver: Option<&TypeExpr>,
    method: &str,
    arg_idx: usize,
    ip: &InterprocInfo,
) -> bool {
    let kind = receiver.map(|ty| ip.kind_from_type(ty));
    // Whoever receives the message owns it. A type of the program can have a `send`, too.
    if method == "send" {
        return kind.is_none_or(|kind| kind == Some(OwnedKind::Channel));
    }
    if !kind.flatten().is_some_and(is_container_kind) {
        return false;
    }
    match method {
        "push" => arg_idx == 0,
        "set" | "set_unchecked" => arg_idx == 1,
        _ => false,
    }
}

/// Whether the call moves the variable that is this argument. A container that another one stores
/// does not move: it gets one more owner. A vector does not run the `drop` of its elements so far.
/// So the variable keeps an element with a `drop`, on every engine: the native ones split a vector
/// of such structs into one vector for each field, which has no value to move.
pub(super) fn moves_into_container(
    receiver: Option<&TypeExpr>,
    method: &str,
    (arg_idx, arg): (usize, &Expr),
    var_types: &BTreeMap<String, TypeExpr>,
    ip: &InterprocInfo,
) -> bool {
    let is_shared = || match peel_transparent(arg) {
        Expr::Var(name, _) => var_types.get(name).is_some_and(|ty| ip.counts_owners(ty)),
        _ => false,
    };
    let elem = receiver.and_then(|ty| match ip.resolve_ty(ty) {
        TypeExpr::Named(name) => vec_elem_ty(name),
        _ => None,
    });
    let has_drop = |ty: &TypeExpr| match ty {
        TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => ip.user_drops.contains(name),
        _ => false,
    };
    is_container_store_arg(receiver, method, arg_idx, ip)
        && (method == "send" || !is_shared())
        && !elem.is_some_and(|elem| ip.declared_types.has_part(&elem, &has_drop))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Provenance {
    /// Definitely a freshly constructed / transferred owner that must be dropped.
    Owned,
    /// Definitely borrowed (container `.get`, `__soa_read_*`, read param, or non-SoA field read).
    Borrowed,
    /// Branch expression (`if`/`match`) mixing owned and borrowed arms; needs a dynamic drop flag.
    Mixed,
}

pub(super) fn combine_provenance(acc: Option<Provenance>, next: Provenance) -> Option<Provenance> {
    match (acc, next) {
        (None, p) => Some(p),
        (Some(Provenance::Mixed), _) | (_, Provenance::Mixed) => Some(Provenance::Mixed),
        (Some(a), b) if a == b => Some(a),
        _ => Some(Provenance::Mixed),
    }
}

pub(super) fn is_inline_wrapper_if(cond: &Expr, else_blk: &Block) -> bool {
    matches!(cond, Expr::BoolLit(true, _)) && else_blk.stmts.is_empty() && else_blk.tail.is_none()
}

pub(super) fn is_soa_read_binding(name: &str) -> bool {
    name.starts_with("__soa_read_") || name.contains("__soa_read_")
}

/// Whether a variable of this type holds the columns of a returned vector of structs.
pub(super) fn is_returned_soa_vec(ty: Option<&TypeExpr>) -> bool {
    matches!(ty, Some(TypeExpr::Named(name)) if name.starts_with("__SoaVec_"))
}

pub(super) fn block_tail_provenance(
    blk: &Block,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<Provenance> {
    if block_always_terminates(blk) {
        return None;
    }
    let tail = blk.tail.as_deref()?;
    let mut local_tys = var_types.clone();
    let mut local_borrowed = borrowed_vars.clone();
    let mut local_mixed: BTreeSet<String> = BTreeSet::new();
    let mut local_soa = soa_ret_vars.clone();
    for st in &blk.stmts {
        if let Stmt::Let {
            name, ty, value, ..
        } = st
        {
            if is_returned_soa_vec(ty.as_ref()) {
                local_soa.insert(name.clone());
            }
            if let Some(t) = ty
                .clone()
                .or_else(|| infer_expr_type(value, None, &local_tys, &local_soa, ip))
            {
                local_tys.insert(name.clone(), t);
            } else {
                local_tys.remove(name);
            }
            if is_soa_read_binding(name) {
                local_borrowed.insert(name.clone());
                local_mixed.remove(name);
            } else if ip.takes_share(name, local_tys.get(name), value, &local_tys) {
                local_borrowed.remove(name);
                local_mixed.remove(name);
            } else {
                match expr_provenance_inner(
                    value,
                    &local_tys,
                    &local_borrowed,
                    &local_mixed,
                    &local_soa,
                    ip,
                ) {
                    Provenance::Borrowed => {
                        local_borrowed.insert(name.clone());
                        local_mixed.remove(name);
                    }
                    Provenance::Mixed => {
                        local_borrowed.remove(name);
                        local_mixed.insert(name.clone());
                    }
                    Provenance::Owned => {
                        local_borrowed.remove(name);
                        local_mixed.remove(name);
                    }
                }
            }
        }
    }
    Some(expr_provenance_inner(
        tail,
        &local_tys,
        &local_borrowed,
        &local_mixed,
        &local_soa,
        ip,
    ))
}

pub(super) fn expr_provenance_inner(
    val: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    mixed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Provenance {
    match peel_transparent(val) {
        Expr::Var(vn, _) => {
            if is_soa_read_binding(vn) || borrowed_vars.contains(vn) {
                Provenance::Borrowed
            } else if mixed_vars.contains(vn) {
                Provenance::Mixed
            } else {
                Provenance::Owned
            }
        }
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if reads_element(method) && receiver_is_container(receiver, var_types, ip) {
                Provenance::Borrowed
            } else {
                Provenance::Owned
            }
        }
        Expr::MethodCallExpr { method, .. } => {
            if matches!(method.as_str(), "get" | "get_unchecked")
                || ip.reads_owned_element(val, var_types)
            {
                Provenance::Borrowed
            } else {
                Provenance::Owned
            }
        }
        Expr::StructLit { .. }
        | Expr::VariantLit { .. }
        | Expr::VecLit { .. }
        | Expr::Call { .. } => Provenance::Owned,
        Expr::FieldAccess { expr, .. } => {
            if matches!(peel_transparent(expr), Expr::Var(b, _) if soa_ret_vars.contains(b)) {
                Provenance::Owned
            } else {
                Provenance::Borrowed
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            if is_inline_wrapper_if(cond, else_blk) {
                return block_tail_provenance(then_blk, var_types, borrowed_vars, soa_ret_vars, ip)
                    .unwrap_or(Provenance::Borrowed);
            }
            let mut acc = None;
            if let Some(p) =
                block_tail_provenance(then_blk, var_types, borrowed_vars, soa_ret_vars, ip)
            {
                acc = combine_provenance(acc, p);
            }
            if let Some(p) =
                block_tail_provenance(else_blk, var_types, borrowed_vars, soa_ret_vars, ip)
            {
                acc = combine_provenance(acc, p);
            }
            acc.unwrap_or(Provenance::Borrowed)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let scrut_prov = expr_provenance_inner(
                scrutinee,
                var_types,
                borrowed_vars,
                mixed_vars,
                soa_ret_vars,
                ip,
            );
            let mut acc = None;
            for arm in arms {
                if expr_always_terminates(&arm.body) {
                    continue;
                }
                let mut arm_tys = var_types.clone();
                let mut arm_borrowed = borrowed_vars.clone();
                let mut arm_soa = soa_ret_vars.clone();
                bind_pattern(&arm.pattern, scrutinee, &mut arm_tys, &mut arm_borrowed, ip);
                if let Pattern::Variant { bind: Some(b), .. } = &arm.pattern {
                    // Extracting an owned payload field out of an owned enum transfers ownership!
                    if scrut_prov == Provenance::Owned && arm_extracts_owned_variant_field(arm, ip)
                    {
                        arm_soa.insert(b.clone());
                    }
                }
                let p = expr_provenance_inner(
                    &arm.body,
                    &arm_tys,
                    &arm_borrowed,
                    mixed_vars,
                    &arm_soa,
                    ip,
                );
                acc = combine_provenance(acc, p);
            }
            acc.unwrap_or(Provenance::Borrowed)
        }
        _ => Provenance::Borrowed,
    }
}

/// Adds the names that `pattern` binds in a `match` on `scrutinee`. They stand for the value of the
/// scrutinee, which keeps its owner.
pub(super) fn bind_pattern(
    pattern: &Pattern,
    scrutinee: &Expr,
    types: &mut BTreeMap<String, TypeExpr>,
    borrowed: &mut BTreeSet<String>,
    ip: &InterprocInfo,
) {
    let outer = |name: &str| types.get(name).cloned().map(Some);
    let bound = (ip.declared_types).pattern_vars(pattern, scrutinee, &outer);
    let bound: Vec<_> = bound
        .into_iter()
        .filter_map(|(name, ty)| Some((name.to_string(), ty?)))
        .collect();
    for (name, ty) in bound {
        let is_payload = matches!(ty, TypeExpr::Typestate(..));
        if !is_payload && ip.kind_from_type(&ty).is_some() {
            borrowed.insert(name.clone());
        }
        types.insert(name, ty);
    }
}

pub(super) fn expr_provenance(
    val: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Provenance {
    expr_provenance_inner(
        val,
        var_types,
        borrowed_vars,
        &BTreeSet::new(),
        soa_ret_vars,
        ip,
    )
}

pub(super) fn make_set_flag_stmt(flag_name: &str, span: Span) -> Stmt {
    Stmt::Assign {
        target: LValue::Var(flag_name.to_string(), span),
        op: AssignOp::Assign,
        value: Expr::BoolLit(true, span),
        span,
    }
}

/// For a `Provenance::Mixed` branch expression (`if`/`match`), instrument every non-diverging
/// arm that yields an `Owned` value to set `flag_name = true` right before yielding, leaving
/// borrowed arms (`false`) untouched so the enclosing scope only drops freshly owned results.
pub(super) fn mark_owned_arms_set_flag_block(
    blk: &mut Block,
    flag_name: &str,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) {
    if block_always_terminates(blk) {
        return;
    }
    let mut local_tys = var_types.clone();
    let mut local_borrowed = borrowed_vars.clone();
    let mut local_soa = soa_ret_vars.clone();
    for st in &blk.stmts {
        if let Stmt::Let {
            name, ty, value, ..
        } = st
        {
            if is_returned_soa_vec(ty.as_ref()) {
                local_soa.insert(name.clone());
            }
            if let Some(t) = ty
                .clone()
                .or_else(|| infer_expr_type(value, None, &local_tys, &local_soa, ip))
            {
                local_tys.insert(name.clone(), t);
            } else {
                local_tys.remove(name);
            }
            let is_borrowed = || {
                expr_provenance(value, &local_tys, &local_borrowed, &local_soa, ip)
                    == Provenance::Borrowed
            };
            if is_soa_read_binding(name)
                || (!ip.takes_share(name, local_tys.get(name), value, &local_tys) && is_borrowed())
            {
                local_borrowed.insert(name.clone());
            } else {
                local_borrowed.remove(name);
            }
        }
    }
    let Some(tail) = blk.tail.as_mut() else {
        return;
    };
    let tsp = tail.span();
    match expr_provenance(tail, &local_tys, &local_borrowed, &local_soa, ip) {
        Provenance::Owned => {
            blk.stmts.push(make_set_flag_stmt(flag_name, tsp));
        }
        Provenance::Mixed => {
            mark_owned_arms_set_flag_expr(
                tail,
                flag_name,
                &local_tys,
                &local_borrowed,
                &local_soa,
                ip,
            );
        }
        Provenance::Borrowed => {}
    }
}

pub(super) fn mark_owned_arms_set_flag_expr(
    e: &mut Expr,
    flag_name: &str,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) {
    match e {
        Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. } => mark_owned_arms_set_flag_expr(
            expr,
            flag_name,
            var_types,
            borrowed_vars,
            soa_ret_vars,
            ip,
        ),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            if is_inline_wrapper_if(cond, else_blk) {
                mark_owned_arms_set_flag_block(
                    then_blk,
                    flag_name,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    ip,
                );
            } else {
                mark_owned_arms_set_flag_block(
                    then_blk,
                    flag_name,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    ip,
                );
                mark_owned_arms_set_flag_block(
                    else_blk,
                    flag_name,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    ip,
                );
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            for arm in arms {
                if expr_always_terminates(&arm.body) {
                    continue;
                }
                let mut arm_tys = var_types.clone();
                let mut arm_borrowed = borrowed_vars.clone();
                bind_pattern(&arm.pattern, scrutinee, &mut arm_tys, &mut arm_borrowed, ip);
                let asp = arm.body.span();
                match expr_provenance(&arm.body, &arm_tys, &arm_borrowed, soa_ret_vars, ip) {
                    Provenance::Owned => {
                        let orig = std::mem::replace(&mut arm.body, Expr::UnitLit(asp));
                        arm.body = Expr::IfExpr {
                            cond: Box::new(Expr::BoolLit(true, asp)),
                            then_blk: Block {
                                stmts: vec![make_set_flag_stmt(flag_name, asp)],
                                tail: Some(Box::new(orig)),
                                span: asp,
                            },
                            else_blk: Block {
                                stmts: Vec::new(),
                                tail: None,
                                span: asp,
                            },
                            span: asp,
                        };
                    }
                    Provenance::Mixed => {
                        mark_owned_arms_set_flag_expr(
                            &mut arm.body,
                            flag_name,
                            &arm_tys,
                            &arm_borrowed,
                            soa_ret_vars,
                            ip,
                        );
                    }
                    Provenance::Borrowed => {}
                }
            }
        }
        _ => {}
    }
}

pub(super) fn infer_owned_ctor(
    val: &Expr,
    ty_hint: Option<&TypeExpr>,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<(TypeExpr, OwnedKind, Provenance)> {
    // A bare variable reference is never a fresh owner constructor (aliasing/borrowing is checked
    // separately at the statement/branch level).
    if matches!(peel_transparent(val), Expr::Var(_, _)) {
        return None;
    }
    let prov = expr_provenance(val, var_types, borrowed_vars, soa_ret_vars, ip);
    if prov == Provenance::Borrowed {
        return None;
    }
    let ty =
        infer_expr_type(val, ty_hint, var_types, soa_ret_vars, ip).or_else(|| ty_hint.cloned())?;
    let kind = ip.kind_from_type(&ty)?;
    Some((ty, kind, prov))
}
