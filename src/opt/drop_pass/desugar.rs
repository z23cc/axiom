//! Shadowed-binding alpha renaming and short-circuit boolean desugaring for deterministic drops.

use super::*;
use crate::opt::mono::merged_stage;

// ============================================================================
// PRE-PASS 1: Alpha-rename shadowed bindings so every local has a unique name.
// ============================================================================

pub(super) fn alpha_rename_block(
    blk: &mut Block,
    used: &mut BTreeSet<String>,
    outer_rename: &BTreeMap<String, String>,
    ip: &InterprocInfo,
    counter: &mut usize,
) {
    let mut rename = outer_rename.clone();
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { name, value, .. } => {
                alpha_rename_expr(value, used, &rename, ip, counter);
                if !used.insert(name.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, name);
                    used.insert(fresh.clone());
                    rename.insert(name.clone(), fresh.clone());
                    *name = fresh;
                }
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(n, _) => {
                        if let Some(r) = rename.get(n) {
                            *n = r.clone();
                        }
                    }
                    LValue::Field { base, .. } => {
                        if let Some(r) = rename.get(base) {
                            *base = r.clone();
                        }
                    }
                    LValue::TableField { key, .. } => {
                        alpha_rename_expr(key, used, &rename, ip, counter);
                    }
                    LValue::Index { base, index, .. } => {
                        if let Some(r) = rename.get(base) {
                            *base = r.clone();
                        }
                        alpha_rename_expr(index, used, &rename, ip, counter);
                    }
                }
                alpha_rename_expr(value, used, &rename, ip, counter);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                alpha_rename_expr(v, used, &rename, ip, counter);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                alpha_rename_expr(cond, used, &rename, ip, counter);
                alpha_rename_block(then_blk, used, &rename, ip, counter);
                if let Some(eb) = else_blk {
                    alpha_rename_block(eb, used, &rename, ip, counter);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                for e in std::iter::once(cond).chain(invariants).chain(decreases) {
                    alpha_rename_expr(e, used, &rename, ip, counter);
                }
                alpha_rename_block(body, used, &rename, ip, counter);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                alpha_rename_expr(iter, used, &rename, ip, counter);
                let mut inner = rename.clone();
                if !used.insert(var.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, var);
                    used.insert(fresh.clone());
                    inner.insert(var.clone(), fresh.clone());
                    *var = fresh;
                }
                alpha_rename_block(body, used, &inner, ip, counter);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                alpha_rename_expr(start, used, &rename, ip, counter);
                alpha_rename_expr(end, used, &rename, ip, counter);
                let mut inner = rename.clone();
                if !used.insert(var.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, var);
                    used.insert(fresh.clone());
                    inner.insert(var.clone(), fresh.clone());
                    *var = fresh;
                }
                alpha_rename_block(body, used, &inner, ip, counter);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                reduce,
                body,
                ..
            } => {
                alpha_rename_expr(start, used, &rename, ip, counter);
                alpha_rename_expr(end, used, &rename, ip, counter);
                if let Some((acc, _)) = reduce {
                    if let Some(rn) = rename.get(acc.as_str()) {
                        *acc = rn.clone();
                    }
                }
                let mut inner = rename.clone();
                if !used.insert(var.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, var);
                    used.insert(fresh.clone());
                    inner.insert(var.clone(), fresh.clone());
                    *var = fresh;
                }
                alpha_rename_block(body, used, &inner, ip, counter);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                alpha_rename_block(body, used, &rename, ip, counter);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        alpha_rename_expr(t, used, &rename, ip, counter);
    }
}

pub(super) fn alpha_rename_expr(
    e: &mut Expr,
    used: &mut BTreeSet<String>,
    rename: &BTreeMap<String, String>,
    ip: &InterprocInfo,
    counter: &mut usize,
) {
    match e {
        Expr::Var(n, _) => {
            if let Some(r) = rename.get(n) {
                *n = r.clone();
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if !ip
                .static_methods
                .contains(&(receiver.clone(), method.clone()))
            {
                if let Some(r) = rename.get(receiver) {
                    *receiver = r.clone();
                }
            }
            for a in args {
                alpha_rename_expr(&mut a.expr, used, rename, ip, counter);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            alpha_rename_expr(receiver, used, rename, ip, counter);
            for a in args {
                alpha_rename_expr(&mut a.expr, used, rename, ip, counter);
            }
        }
        Expr::Call { callee, args, .. } => {
            if !ip.fn_names.contains(callee) {
                if let Some(r) = rename.get(callee) {
                    *callee = r.clone();
                }
            }
            for a in args {
                alpha_rename_expr(&mut a.expr, used, rename, ip, counter);
            }
        }
        Expr::TableIndex { table, key, .. } => {
            if !ip.table_names.contains(table) {
                if let Some(r) = rename.get(table) {
                    *table = r.clone();
                }
            }
            alpha_rename_expr(key, used, rename, ip, counter);
        }
        Expr::Binary { lhs, rhs, .. } => {
            alpha_rename_expr(lhs, used, rename, ip, counter);
            alpha_rename_expr(rhs, used, rename, ip, counter);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Old(x, _)
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => alpha_rename_expr(x, used, rename, ip, counter),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                alpha_rename_expr(v, used, rename, ip, counter);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                alpha_rename_expr(el, used, rename, ip, counter);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    alpha_rename_expr(ex, used, rename, ip, counter);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            alpha_rename_expr(cond, used, rename, ip, counter);
            alpha_rename_block(then_blk, used, rename, ip, counter);
            alpha_rename_block(else_blk, used, rename, ip, counter);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            alpha_rename_expr(scrutinee, used, rename, ip, counter);
            for arm in arms {
                let mut arm_rename = rename.clone();
                fn rename_pat(
                    pat: &mut Pattern,
                    used: &mut BTreeSet<String>,
                    arm_rename: &mut BTreeMap<String, String>,
                    counter: &mut usize,
                ) {
                    match pat {
                        Pattern::Bind(b) | Pattern::Variant { bind: Some(b), .. } => {
                            if !used.insert(b.clone()) {
                                *counter += 1;
                                let fresh = format!("__ax_sh_{}_{}", *counter, b);
                                used.insert(fresh.clone());
                                arm_rename.insert(b.clone(), fresh.clone());
                                *b = fresh;
                            }
                        }
                        Pattern::Tuple(ps) | Pattern::Or(ps) => {
                            for p in ps {
                                rename_pat(p, used, arm_rename, counter);
                            }
                        }
                        _ => {}
                    }
                }
                rename_pat(&mut arm.pattern, used, &mut arm_rename, counter);
                if let Some(g) = &mut arm.guard {
                    alpha_rename_expr(g, used, &arm_rename, ip, counter);
                }
                alpha_rename_expr(&mut arm.body, used, &arm_rename, ip, counter);
            }
        }
        Expr::Handle { body, arms, .. } => {
            alpha_rename_expr(body, used, rename, ip, counter);
            for arm in arms {
                let mut arm_rename = rename.clone();
                for p in &mut arm.params {
                    if !used.insert(p.clone()) {
                        *counter += 1;
                        let fresh = format!("__ax_sh_{}_{}", *counter, p);
                        used.insert(fresh.clone());
                        arm_rename.insert(p.clone(), fresh.clone());
                        *p = fresh;
                    }
                }
                alpha_rename_expr(&mut arm.body, used, &arm_rename, ip, counter);
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut c_rename = rename.clone();
            for p in params {
                if !used.insert(p.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, p);
                    used.insert(fresh.clone());
                    c_rename.insert(p.clone(), fresh.clone());
                    *p = fresh;
                }
            }
            alpha_rename_expr(body, used, &c_rename, ip, counter);
        }
        Expr::TierRpc { body, .. } => alpha_rename_block(body, used, rename, ip, counter),
        _ => {}
    }
}

/// Gives a place to the temporaries that a loop needs before it runs its body. What a `for` reads
/// goes into variables before the loop, and the condition of a `while` into a block of its own.
pub(super) fn bind_loop_inputs(
    stmts: Vec<Stmt>,
    ip: &InterprocInfo,
    counter: &mut usize,
) -> Vec<Stmt> {
    let mut out = Vec::with_capacity(stmts.len());
    let mut bind = |e: &mut Expr, out: &mut Vec<Stmt>| {
        *counter += 1;
        let name = format!("__ax_loop_{}", *counter);
        let span = e.span();
        out.push(Stmt::Let {
            mutable: false,
            name: name.clone(),
            ty: None,
            value: std::mem::replace(e, Expr::Var(name, span)),
            span,
        });
    };
    for mut stmt in stmts {
        match &mut stmt {
            Stmt::ForIn { iter, .. } if !matches!(iter, Expr::Var(_, _)) => bind(iter, &mut out),
            Stmt::ForRange { start, end, .. } | Stmt::ParFor { start, end, .. }
                if expr_may_produce_owned_temp(start, ip)
                    || expr_may_produce_owned_temp(end, ip) =>
            {
                bind(start, &mut out);
                bind(end, &mut out);
            }
            Stmt::While { cond, .. } if expr_may_produce_owned_temp(cond, ip) => {
                let unit = Expr::UnitLit(cond.span());
                *cond = std::mem::replace(cond, unit).in_block(Vec::new());
            }
            _ => {}
        }
        out.push(stmt);
    }
    out
}

// ============================================================================
// PRE-PASS 2: Lower short-circuit `&&` / `||` whose RHS moves an owner into
// explicit `if` branches so drop flags only clear when the RHS actually runs.
// ============================================================================

pub(super) fn expr_contains_ownership_move(e: &Expr, ip: &InterprocInfo) -> bool {
    let mut moved = BTreeSet::new();
    collect_moved_in_expr(e, ip, &BTreeMap::new(), &mut moved);
    if !moved.is_empty() {
        return true;
    }
    let mut cond_moved = BTreeSet::new();
    collect_cond_moved_in_expr(e, ip, &BTreeMap::new(), &mut cond_moved);
    !cond_moved.is_empty()
}

pub(super) fn block_may_produce_owned_temp(blk: &Block, ip: &InterprocInfo) -> bool {
    blk.stmts.iter().any(|s| match s {
        Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
            expr_may_produce_owned_temp(value, ip)
        }
        Stmt::Assign { target, value, .. } => {
            let key_hit = match target {
                LValue::TableField { key, .. } | LValue::Index { index: key, .. } => {
                    expr_may_produce_owned_temp(key, ip)
                }
                LValue::Var(_, _) | LValue::Field { .. } => false,
            };
            key_hit || expr_may_produce_owned_temp(value, ip)
        }
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => value
            .as_ref()
            .is_some_and(|v| expr_may_produce_owned_temp(v, ip)),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_may_produce_owned_temp(cond, ip)
                || block_may_produce_owned_temp(then_blk, ip)
                || else_blk
                    .as_ref()
                    .is_some_and(|eb| block_may_produce_owned_temp(eb, ip))
        }
        Stmt::While { cond, body, .. }
        | Stmt::ForIn {
            iter: cond, body, ..
        } => expr_may_produce_owned_temp(cond, ip) || block_may_produce_owned_temp(body, ip),
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            expr_may_produce_owned_temp(start, ip)
                || expr_may_produce_owned_temp(end, ip)
                || block_may_produce_owned_temp(body, ip)
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            block_may_produce_owned_temp(body, ip)
        }
        Stmt::Break(_) | Stmt::Continue(_) => false,
    }) || blk
        .tail
        .as_deref()
        .is_some_and(|t| expr_may_produce_owned_temp(t, ip))
}

pub(super) fn expr_may_produce_owned_temp(e: &Expr, ip: &InterprocInfo) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => false,
        Expr::StructLit { name, fields, .. } => {
            ip.custom_kind(name).is_some()
                || fields
                    .iter()
                    .any(|(_, v)| expr_may_produce_owned_temp(v, ip))
        }
        Expr::VariantLit {
            typestate, fields, ..
        } => {
            ip.custom_kind(typestate).is_some()
                || fields
                    .iter()
                    .any(|(_, v)| expr_may_produce_owned_temp(v, ip))
        }
        Expr::Call { callee, args, .. } => {
            if callee.starts_with("__ax_vec_map_")
                || callee.starts_with("__ax_vec_filter_")
                || ip
                    .fn_ret_types
                    .get(callee)
                    .and_then(|rt| ip.kind_from_type(rt))
                    .is_some()
            {
                return true;
            }
            args.iter()
                .any(|a| expr_may_produce_owned_temp(&a.expr, ip))
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            let owned_ret = ip
                .impl_method_ret_types
                .iter()
                .any(|((_, m), rt)| m == method && ip.kind_from_type(rt).is_some());
            owned_ret
                || matches!(merged_stage(method).0, "map" | "filter" | "slice")
                || expr_may_produce_owned_temp(receiver, ip)
                || args
                    .iter()
                    .any(|a| expr_may_produce_owned_temp(&a.expr, ip))
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let static_owned = (matches!(method.as_str(), "new" | "with_capacity")
                && (matches!(
                    receiver.as_str(),
                    "Vec" | "Map" | "StrMap" | "Channel" | "StrBuf"
                ) || receiver.starts_with("Vec<")
                    || receiver.starts_with("Map<")
                    || receiver.starts_with("Channel<")))
                || matches!(
                    (receiver.as_str(), method.as_str()),
                    (
                        "Vec",
                        "new_f64"
                            | "new_str"
                            | "new_u8"
                            | "new_f32"
                            | "with_capacity_f64"
                            | "with_capacity_str"
                            | "with_capacity_u8"
                            | "with_capacity_f32"
                    ) | ("Map", "new_str" | "with_capacity_str")
                        | ("Tensor", "zeros" | "fill" | "arange" | "load_gguf")
                )
                || matches!(
                    merged_stage(method).0,
                    "map"
                        | "filter"
                        | "slice"
                        | "add"
                        | "matmul"
                        | "gelu"
                        | "softmax"
                        | "rmsnorm"
                        | "backward_mse"
                        | "linear_backward_w"
                        | "quantize_q4"
                        | "matmul_q4"
                        | "transpose"
                        | "silu"
                        | "rope"
                );
            if static_owned
                || method == "recv"
                || ip
                    .impl_method_ret_types
                    .iter()
                    .any(|((_, m), rt)| m == method && ip.kind_from_type(rt).is_some())
            {
                return true;
            }
            args.iter()
                .any(|a| expr_may_produce_owned_temp(&a.expr, ip))
        }
        Expr::Binary { lhs, rhs, .. } => {
            expr_may_produce_owned_temp(lhs, ip) || expr_may_produce_owned_temp(rhs, ip)
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::Old(x, _) => expr_may_produce_owned_temp(x, ip),
        Expr::VecLit { .. } => true,
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => expr_may_produce_owned_temp(ex, ip),
            FormatPart::Lit(_) => false,
        }),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_may_produce_owned_temp(cond, ip)
                || block_may_produce_owned_temp(then_blk, ip)
                || block_may_produce_owned_temp(else_blk, ip)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_may_produce_owned_temp(scrutinee, ip)
                || arms.iter().any(|arm| {
                    arm.guard
                        .as_ref()
                        .is_some_and(|g| expr_may_produce_owned_temp(g, ip))
                        || expr_may_produce_owned_temp(&arm.body, ip)
                })
        }
        Expr::Handle { body, arms, .. } => {
            expr_may_produce_owned_temp(body, ip)
                || arms
                    .iter()
                    .any(|arm| expr_may_produce_owned_temp(&arm.body, ip))
        }
        Expr::TierRpc { body, .. } => block_may_produce_owned_temp(body, ip),
    }
}

pub(super) fn desugar_short_circuit_block(blk: &mut Block, ip: &InterprocInfo) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt { expr: value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Fail {
                message: Some(value),
                ..
            } => desugar_short_circuit_expr(value, ip),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    desugar_short_circuit_expr(key, ip);
                }
                desugar_short_circuit_expr(value, ip);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                desugar_short_circuit_expr(cond, ip);
                desugar_short_circuit_block(then_blk, ip);
                if let Some(eb) = else_blk {
                    desugar_short_circuit_block(eb, ip);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                desugar_short_circuit_expr(cond, ip);
                desugar_short_circuit_block(body, ip);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                desugar_short_circuit_expr(start, ip);
                desugar_short_circuit_expr(end, ip);
                desugar_short_circuit_block(body, ip);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                desugar_short_circuit_block(body, ip);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        desugar_short_circuit_expr(t, ip);
    }
}

pub(super) fn desugar_short_circuit_expr(e: &mut Expr, ip: &InterprocInfo) {
    match e {
        Expr::Binary { op, lhs, rhs, span } => {
            desugar_short_circuit_expr(lhs, ip);
            desugar_short_circuit_expr(rhs, ip);
            if matches!(op, BinOp::And | BinOp::Or)
                && (expr_contains_ownership_move(rhs, ip) || expr_may_produce_owned_temp(rhs, ip))
            {
                let sp = *span;
                let cond = lhs.clone();
                let rhs_owned = rhs.clone();
                let (then_tail, else_tail) = if *op == BinOp::And {
                    (rhs_owned, Box::new(Expr::BoolLit(false, sp)))
                } else {
                    (Box::new(Expr::BoolLit(true, sp)), rhs_owned)
                };
                *e = Expr::IfExpr {
                    cond,
                    then_blk: Block {
                        stmts: Vec::new(),
                        tail: Some(then_tail),
                        span: sp,
                    },
                    else_blk: Block {
                        stmts: Vec::new(),
                        tail: Some(else_tail),
                        span: sp,
                    },
                    span: sp,
                };
            }
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => desugar_short_circuit_expr(x, ip),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                desugar_short_circuit_expr(&mut a.expr, ip);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                desugar_short_circuit_expr(v, ip);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                desugar_short_circuit_expr(el, ip);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    desugar_short_circuit_expr(ex, ip);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            desugar_short_circuit_expr(cond, ip);
            desugar_short_circuit_block(then_blk, ip);
            desugar_short_circuit_block(else_blk, ip);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            desugar_short_circuit_expr(scrutinee, ip);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    desugar_short_circuit_expr(g, ip);
                }
                desugar_short_circuit_expr(&mut arm.body, ip);
            }
        }
        Expr::Handle { body, arms, .. } => {
            desugar_short_circuit_expr(body, ip);
            for arm in arms {
                desugar_short_circuit_expr(&mut arm.body, ip);
            }
        }
        Expr::TierRpc { body, .. } => desugar_short_circuit_block(body, ip),
        _ => {}
    }
}
