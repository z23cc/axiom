//! Escape, move, conditional-move, and variable collectors across blocks and expressions.

use super::*;

/// Collect variables that are moved inside a non-terminating sub-branch (`if`, `if-expr`, `match`,
/// or loop body) so the enclosing scope can allocate a dynamic drop flag (`__ax_live_*`) for them.
/// Returns `true` iff a `match` arm moves an owned payload field out of its `Pattern::Variant`
/// binding (either returning `b.<owned_field>` directly as the arm value, or packing `b.<owned_field>`
/// into a `VariantLit` inside a diverging early-return such as lowered `?`).
pub(super) fn arm_extracts_owned_variant_field(arm: &MatchArm, ip: &InterprocInfo) -> bool {
    let Pattern::Variant {
        typestate,
        variant,
        bind: Some(bname),
    } = &arm.pattern
    else {
        return false;
    };
    let Some(owned_flds) = ip
        .enum_owned_fields
        .get(&(typestate.clone(), variant.clone()))
    else {
        return false;
    };
    let is_owned_proj = |e: &Expr| -> bool {
        matches!(
            peel_transparent(e),
            Expr::FieldAccess { expr, field, .. }
                if owned_flds.contains(field)
                    && matches!(peel_transparent(expr), Expr::Var(v, _) if v == bname)
        )
    };
    let body = peel_transparent(&arm.body);
    if is_owned_proj(body) {
        return true;
    }
    // Check inline-wrapper `IfExpr` (from earlier wrapping) or diverging `?` early-return `IfExpr`.
    if let Expr::IfExpr {
        cond,
        then_blk,
        else_blk,
        ..
    } = body
    {
        if is_inline_wrapper_if(cond, else_blk) {
            if let Some(tail) = then_blk.tail.as_deref() {
                if is_owned_proj(tail) {
                    return true;
                }
            }
        }
        let block_moves_into_ret = |blk: &Block| -> bool {
            blk.stmts.iter().any(|s| {
                if let Stmt::Return {
                    value: Some(rv), ..
                } = s
                {
                    if let Expr::VariantLit { fields, .. } = peel_transparent(rv) {
                        return fields.iter().any(|(_, fv)| is_owned_proj(fv));
                    }
                    return is_owned_proj(rv);
                }
                false
            })
        };
        if block_moves_into_ret(then_blk) || block_moves_into_ret(else_blk) {
            return true;
        }
    }
    false
}

pub(super) fn collect_cond_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    in_branch: bool,
    is_value_branch: bool,
    out: &mut BTreeSet<String>,
) {
    let record_here = in_branch && !block_always_terminates(blk);
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if record_here {
                    if name.starts_with("__ax_cs_val_") {
                        if let Expr::Var(vn, _) = peel_transparent(value) {
                            out.insert(vn.clone());
                        }
                    }
                    collect_moved_in_expr(value, ip, var_types, out);
                }
                collect_cond_moved_in_expr(value, ip, var_types, out);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                if record_here {
                    collect_moved_in_expr(value, ip, var_types, out);
                }
                collect_cond_moved_in_expr(value, ip, var_types, out);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    if record_here {
                        collect_moved_in_expr(key, ip, var_types, out);
                    }
                    collect_cond_moved_in_expr(key, ip, var_types, out);
                }
                if record_here {
                    collect_moved_in_expr(value, ip, var_types, out);
                }
                collect_cond_moved_in_expr(value, ip, var_types, out);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_cond_moved_in_expr(v, ip, var_types, out);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if record_here {
                    collect_moved_in_expr(cond, ip, var_types, out);
                }
                collect_cond_moved_in_expr(cond, ip, var_types, out);
                collect_cond_moved_in_block(then_blk, ip, var_types, true, false, out);
                if let Some(eb) = else_blk {
                    collect_cond_moved_in_block(eb, ip, var_types, true, false, out);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                if record_here {
                    collect_moved_in_expr(cond, ip, var_types, out);
                }
                collect_cond_moved_in_expr(cond, ip, var_types, out);
                collect_cond_moved_in_block(body, ip, var_types, true, false, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                if record_here {
                    collect_moved_in_expr(start, ip, var_types, out);
                    collect_moved_in_expr(end, ip, var_types, out);
                }
                collect_cond_moved_in_expr(start, ip, var_types, out);
                collect_cond_moved_in_expr(end, ip, var_types, out);
                collect_cond_moved_in_block(body, ip, var_types, true, false, out);
            }
            Stmt::Spawn { body, .. } => {
                // Inside a branch, moving an owner into `spawn` makes the outer drop conditional.
                // At top level, `spawn` unconditionally transfers ownership to the worker thread,
                // which creates its own drop flag if the worker moves conditionally.
                if record_here {
                    collect_any_moved_in_block(body, ip, var_types, out);
                }
            }
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                collect_cond_moved_in_block(body, ip, var_types, in_branch, false, out);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(t) = &blk.tail {
        if record_here {
            collect_moved_in_expr(t, ip, var_types, out);
            if is_value_branch {
                if let Expr::Var(vn, _) = peel_transparent(t) {
                    out.insert(vn.clone());
                }
            }
        }
        collect_cond_moved_in_expr(t, ip, var_types, out);
    }
}

pub(super) fn collect_cond_moved_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    out: &mut BTreeSet<String>,
) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => {}
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_cond_moved_in_expr(cond, ip, var_types, out);
            collect_cond_moved_in_block(then_blk, ip, var_types, true, true, out);
            collect_cond_moved_in_block(else_blk, ip, var_types, true, true, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_cond_moved_in_expr(scrutinee, ip, var_types, out);
            if let Expr::Var(sv, _) = peel_transparent(scrutinee) {
                if arms
                    .iter()
                    .any(|arm| arm_extracts_owned_variant_field(arm, ip))
                {
                    out.insert(sv.clone());
                }
            }
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_moved_in_expr(g, ip, var_types, out);
                    collect_cond_moved_in_expr(g, ip, var_types, out);
                }
                if let Expr::Var(vn, _) = peel_transparent(&arm.body) {
                    out.insert(vn.clone());
                }
                collect_moved_in_expr(&arm.body, ip, var_types, out);
                collect_cond_moved_in_expr(&arm.body, ip, var_types, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_cond_moved_in_expr(lhs, ip, var_types, out);
            collect_cond_moved_in_expr(rhs, ip, var_types, out);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_cond_moved_in_expr(x, ip, var_types, out),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                collect_cond_moved_in_expr(&a.expr, ip, var_types, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_cond_moved_in_expr(receiver, ip, var_types, out);
            for a in args {
                collect_cond_moved_in_expr(&a.expr, ip, var_types, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_cond_moved_in_expr(v, ip, var_types, out);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_cond_moved_in_expr(el, ip, var_types, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_cond_moved_in_expr(ex, ip, var_types, out);
                }
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_cond_moved_in_expr(body, ip, var_types, out);
            for arm in arms {
                collect_moved_in_expr(&arm.body, ip, var_types, out);
                collect_cond_moved_in_expr(&arm.body, ip, var_types, out);
            }
        }
        Expr::TierRpc { body, .. } => {
            collect_cond_moved_in_block(body, ip, var_types, false, false, out);
        }
    }
}

/// Collects variables that escape a block via raw aliasing, reassignment, variant packing,
/// or `parallel` blocks. Conditionally-moved owners are tracked via drop flags instead of escaping.
pub(super) fn collect_escaped_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    top_level: bool,
    cond_moved: &BTreeSet<String>,
    escaped: &mut BTreeSet<String>,
) {
    let top_level = top_level || block_always_terminates(blk);
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if let Expr::Var(v, _) = peel_transparent(value) {
                    if !name.starts_with("__ax_cs_val_") {
                        escaped.insert(v.clone());
                    }
                }
                collect_escaped_in_expr(value, ip, var_types, !top_level, cond_moved, escaped);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        escaped.insert(v.clone());
                    }
                    LValue::TableField { key, .. } | LValue::Index { index: key, .. } => {
                        collect_escaped_in_expr(
                            key, ip, var_types, !top_level, cond_moved, escaped,
                        );
                    }
                    LValue::Field { .. } => {}
                }
                if let Expr::Var(v, _) = peel_transparent(value) {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(value, ip, var_types, !top_level, cond_moved, escaped);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_escaped_in_expr(v, ip, var_types, false, cond_moved, escaped);
                }
            }
            Stmt::ExprStmt { expr, .. } => {
                collect_escaped_in_expr(expr, ip, var_types, !top_level, cond_moved, escaped);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_escaped_in_expr(cond, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(then_blk, ip, var_types, false, cond_moved, escaped);
                if let Some(eb) = else_blk {
                    collect_escaped_in_block(eb, ip, var_types, false, cond_moved, escaped);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_escaped_in_expr(cond, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_escaped_in_expr(start, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_expr(end, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_escaped_in_expr(iter, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::Parallel { body, .. } => {
                collect_all_vars_in_block(body, escaped);
            }
            Stmt::Spawn { .. } => {}
            Stmt::Arena { body, .. } => {
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(t) = &blk.tail {
        if !top_level {
            if let Expr::Var(vn, _) = peel_transparent(t) {
                if !cond_moved.contains(vn) {
                    escaped.insert(vn.clone());
                }
            }
        }
        collect_escaped_in_expr(t, ip, var_types, !top_level, cond_moved, escaped);
    }
}

pub(super) fn collect_escaped_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    in_conditional_subblock: bool,
    cond_moved: &BTreeSet<String>,
    escaped: &mut BTreeSet<String>,
) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. } => {}
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if method == "__drop" {
                escaped.insert(receiver.clone());
            }
            let takes = ip.method_take_params(receiver, method, var_types);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take && in_conditional_subblock {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        if !cond_moved.contains(v) {
                            escaped.insert(v.clone());
                        }
                    }
                }
                collect_escaped_in_expr(
                    &a.expr,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_escaped_in_expr(
                receiver,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
            for a in args {
                if a.mode == ParamMode::Take && in_conditional_subblock {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        if !cond_moved.contains(v) {
                            escaped.insert(v.clone());
                        }
                    }
                }
                collect_escaped_in_expr(
                    &a.expr,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                if let Some(CallArg { expr, .. }) = args.first() {
                    if let Expr::Var(n, _) = peel_transparent(expr) {
                        escaped.insert(n.clone());
                    }
                }
            }
            let takes = ip.fn_take_params.get(callee);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take && in_conditional_subblock {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        if !cond_moved.contains(v) {
                            escaped.insert(v.clone());
                        }
                    }
                }
                collect_escaped_in_expr(
                    &a.expr,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_escaped_in_expr(
                lhs,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
            collect_escaped_in_expr(
                rhs,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => {
            collect_escaped_in_expr(
                x,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_escaped_in_expr(cond, ip, var_types, true, cond_moved, escaped);
            collect_escaped_in_block(then_blk, ip, var_types, false, cond_moved, escaped);
            collect_escaped_in_block(else_blk, ip, var_types, false, cond_moved, escaped);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_escaped_in_expr(scrutinee, ip, var_types, true, cond_moved, escaped);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_escaped_in_expr(g, ip, var_types, true, cond_moved, escaped);
                }
                if let Expr::Var(v, _) = peel_transparent(&a.body) {
                    if !cond_moved.contains(v) {
                        escaped.insert(v.clone());
                    }
                }
                collect_escaped_in_expr(&a.body, ip, var_types, true, cond_moved, escaped);
            }
        }
        Expr::StructLit { name, fields, .. } => {
            let owned_fields = ip.struct_owned_fields.get(name);
            for (fname, v) in fields {
                if let Expr::Var(vn, _) = peel_transparent(v) {
                    // Only escape if this struct field will NOT drop `vn` (e.g. non-owned packing).
                    if owned_fields.is_none_or(|of| !of.contains(fname)) {
                        escaped.insert(vn.clone());
                    }
                }
                collect_escaped_in_expr(
                    v,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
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
            for (fname, v) in fields {
                if let Expr::Var(vn, _) = peel_transparent(v) {
                    if owned_fields.is_none_or(|of| !of.contains(fname)) {
                        escaped.insert(vn.clone());
                    }
                }
                collect_escaped_in_expr(
                    v,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_escaped_in_expr(
                    el,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_escaped_in_expr(
                        ex,
                        ip,
                        var_types,
                        in_conditional_subblock,
                        cond_moved,
                        escaped,
                    );
                }
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_escaped_in_expr(
                body,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
            for arm in arms {
                collect_escaped_in_expr(&arm.body, ip, var_types, true, cond_moved, escaped);
            }
        }
        Expr::Closure { body, .. } => {
            collect_all_vars_in_expr(body, escaped);
        }
        Expr::TierRpc { body, .. } => {
            collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
        }
    }
}

/// Collect variables unconditionally moved via `take v` or moved into owned struct fields
/// inside an expression (does NOT descend into conditional `IfExpr`/`Match` branches).
pub(super) fn collect_moved_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => {}
        Expr::Call { callee, args, .. } => {
            let takes = ip.fn_take_params.get(callee);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, var_types, moved);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let takes = ip.method_take_params(receiver, method, var_types);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, var_types, moved);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_moved_in_expr(receiver, ip, var_types, moved);
            for a in args {
                if a.mode == ParamMode::Take {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, var_types, moved);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_moved_in_expr(lhs, ip, var_types, moved);
            collect_moved_in_expr(rhs, ip, var_types, moved);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_moved_in_expr(x, ip, var_types, moved),
        Expr::StructLit { name, fields, .. } => {
            let owned_fields = ip.struct_owned_fields.get(name);
            for (fname, v) in fields {
                if owned_fields.is_some_and(|of| of.contains(fname)) {
                    if let Expr::Var(vn, _) = peel_transparent(v) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(v, ip, var_types, moved);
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
            for (fname, v) in fields {
                if owned_fields.is_some_and(|of| of.contains(fname)) {
                    if let Expr::Var(vn, _) = peel_transparent(v) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(v, ip, var_types, moved);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_moved_in_expr(el, ip, var_types, moved);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_moved_in_expr(ex, ip, var_types, moved);
                }
            }
        }
        Expr::IfExpr { cond, .. } => {
            collect_moved_in_expr(cond, ip, var_types, moved);
        }
        Expr::Match { scrutinee, .. } => {
            collect_moved_in_expr(scrutinee, ip, var_types, moved);
        }
        Expr::Handle { body, .. } => {
            collect_moved_in_expr(body, ip, var_types, moved);
        }
        Expr::TierRpc { body, .. } => {
            collect_uncond_moved_in_block(body, ip, var_types, moved);
        }
    }
}

pub(super) fn collect_all_vars_in_block(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                collect_all_vars_in_expr(value, out)
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        out.insert(v.clone());
                    }
                    LValue::Field { base, .. } => {
                        out.insert(base.clone());
                    }
                    LValue::TableField { key, .. } => collect_all_vars_in_expr(key, out),
                    LValue::Index { base, index, .. } => {
                        out.insert(base.clone());
                        collect_all_vars_in_expr(index, out);
                    }
                }
                collect_all_vars_in_expr(value, out);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_all_vars_in_expr(v, out);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_all_vars_in_expr(cond, out);
                collect_all_vars_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_all_vars_in_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                collect_all_vars_in_expr(cond, out);
                collect_all_vars_in_block(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_all_vars_in_expr(start, out);
                collect_all_vars_in_expr(end, out);
                collect_all_vars_in_block(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_all_vars_in_block(body, out);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_all_vars_in_expr(t, out);
    }
}

pub(super) fn collect_all_vars_in_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Hole { .. } => {}
        Expr::Var(v, _) => {
            out.insert(v.clone());
        }
        Expr::MethodCall { receiver, args, .. } => {
            out.insert(receiver.clone());
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_all_vars_in_expr(receiver, out);
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_all_vars_in_expr(lhs, out);
            collect_all_vars_in_expr(rhs, out);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Old(x, _)
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_all_vars_in_expr(x, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_vars_in_expr(cond, out);
            collect_all_vars_in_block(then_blk, out);
            collect_all_vars_in_block(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_all_vars_in_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_all_vars_in_expr(g, out);
                }
                collect_all_vars_in_expr(&a.body, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_all_vars_in_expr(ex, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_all_vars_in_expr(el, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_all_vars_in_expr(v, out);
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_all_vars_in_expr(body, out);
            for arm in arms {
                collect_all_vars_in_expr(&arm.body, out);
            }
        }
        Expr::Closure { body, .. } => collect_all_vars_in_expr(body, out),
        Expr::TierRpc { body, .. } => collect_all_vars_in_block(body, out),
    }
}

/// Collect variables moved anywhere inside `blk` (including inside conditional branches/expressions).
pub(super) fn collect_any_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    collect_moved_in_block(blk, ip, var_types, moved);
    collect_cond_moved_in_block(blk, ip, var_types, false, false, moved);
}

/// Collect only unconditional top-level moves in `blk` (does NOT descend into `If`/loops/branches).
pub(super) fn collect_uncond_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if name.starts_with("__ax_cs_val_") {
                    if let Expr::Var(vn, _) = peel_transparent(value) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    collect_moved_in_expr(key, ip, var_types, moved);
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_moved_in_expr(v, ip, var_types, moved);
                }
            }
            Stmt::If { cond, .. } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
            }
            Stmt::While { cond, .. } | Stmt::ForIn { iter: cond, .. } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
            }
            Stmt::ForRange { start, end, .. } | Stmt::ParFor { start, end, .. } => {
                collect_moved_in_expr(start, ip, var_types, moved);
                collect_moved_in_expr(end, ip, var_types, moved);
            }
            Stmt::Spawn { body, .. } => {
                collect_any_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                collect_uncond_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_moved_in_expr(t, ip, var_types, moved);
    }
}

pub(super) fn collect_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if name.starts_with("__ax_cs_val_") {
                    if let Expr::Var(vn, _) = peel_transparent(value) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    collect_moved_in_expr(key, ip, var_types, moved);
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_moved_in_expr(v, ip, var_types, moved);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
                collect_moved_in_block(then_blk, ip, var_types, moved);
                if let Some(eb) = else_blk {
                    collect_moved_in_block(eb, ip, var_types, moved);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
                collect_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_moved_in_expr(start, ip, var_types, moved);
                collect_moved_in_expr(end, ip, var_types, moved);
                collect_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_moved_in_expr(t, ip, var_types, moved);
    }
}
