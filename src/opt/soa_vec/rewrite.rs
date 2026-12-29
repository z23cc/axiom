//! Leaf-path scalar-replacement analysis and AST field-chain rewriters for SoA lowering.

use super::*;

/// Extract a field access chain rooted at either a `Var(v)` or `TableIndex { table, key }`.
pub(super) enum FieldChainRoot<'a> {
    Var(&'a str),
    TableIndex(&'a str, &'a Expr),
}

pub(super) fn extract_field_chain(e: &Expr) -> Option<(FieldChainRoot<'_>, Vec<String>)> {
    let mut segs = Vec::new();
    let mut cur = e;
    while let Expr::FieldAccess { expr, field, .. } = cur {
        segs.push(field.clone());
        cur = expr;
    }
    if segs.is_empty() {
        return None;
    }
    segs.reverse();
    match cur {
        Expr::Var(v, _) => Some((FieldChainRoot::Var(v.as_str()), segs)),
        Expr::TableIndex { table, key, .. } => {
            Some((FieldChainRoot::TableIndex(table.as_str(), key), segs))
        }
        _ => None,
    }
}

/// Returns true iff every reference to `var` inside `blk` is a read-only leaf field projection
/// matching some column in `layout` (enabling zero-materialization SoA scalar replacement!).
pub(super) fn var_only_used_via_leaf_paths(
    blk: &Block,
    var: &str,
    layout: &SoaStructLayout,
) -> bool {
    for s in &blk.stmts {
        if !stmt_var_only_leaf_paths(s, var, layout) {
            return false;
        }
    }
    if let Some(t) = &blk.tail {
        if !expr_var_only_leaf_paths(t, var, layout) {
            return false;
        }
    }
    true
}

pub(super) fn stmt_var_only_leaf_paths(s: &Stmt, var: &str, layout: &SoaStructLayout) -> bool {
    match s {
        Stmt::Let { name, value, .. } => {
            name != var && expr_var_only_leaf_paths(value, var, layout)
        }
        Stmt::Assign { target, value, .. } => {
            let tgt_ok = match target {
                LValue::Var(v, _) => v != var,
                LValue::Field { base, .. } => base != var,
                LValue::TableField { table, key, .. } => {
                    table != var && expr_var_only_leaf_paths(key, var, layout)
                }
                LValue::Index { base, index, .. } => {
                    base != var && expr_var_only_leaf_paths(index, var, layout)
                }
            };
            tgt_ok && expr_var_only_leaf_paths(value, var, layout)
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => expr_var_only_leaf_paths(v, var, layout),
        Stmt::ExprStmt { expr, .. } => expr_var_only_leaf_paths(expr, var, layout),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_var_only_leaf_paths(cond, var, layout)
                && var_only_used_via_leaf_paths(then_blk, var, layout)
                && else_blk
                    .as_ref()
                    .is_none_or(|eb| var_only_used_via_leaf_paths(eb, var, layout))
        }
        Stmt::While { cond, body, .. } => {
            expr_var_only_leaf_paths(cond, var, layout)
                && var_only_used_via_leaf_paths(body, var, layout)
        }
        Stmt::ForRange {
            var: lv,
            start,
            end,
            body,
            ..
        }
        | Stmt::ParFor {
            var: lv,
            start,
            end,
            body,
            ..
        } => {
            lv != var
                && expr_var_only_leaf_paths(start, var, layout)
                && expr_var_only_leaf_paths(end, var, layout)
                && var_only_used_via_leaf_paths(body, var, layout)
        }
        Stmt::ForIn {
            var: lv,
            iter,
            body,
            ..
        } => {
            lv != var
                && expr_var_only_leaf_paths(iter, var, layout)
                && var_only_used_via_leaf_paths(body, var, layout)
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            var_only_used_via_leaf_paths(body, var, layout)
        }
        _ => true,
    }
}

pub(super) fn expr_var_only_leaf_paths(e: &Expr, var: &str, layout: &SoaStructLayout) -> bool {
    if let Some((FieldChainRoot::Var(base), path)) = extract_field_chain(e) {
        if base == var {
            return layout.columns.iter().any(|c| c.path == path);
        }
    }
    match e {
        Expr::Var(n, _) => n != var,
        Expr::Binary { lhs, rhs, .. } => {
            expr_var_only_leaf_paths(lhs, var, layout) && expr_var_only_leaf_paths(rhs, var, layout)
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => expr_var_only_leaf_paths(expr, var, layout),
        Expr::TableIndex { table, key, .. } => {
            table != var && expr_var_only_leaf_paths(key, var, layout)
        }
        Expr::Call { args, .. } => args
            .iter()
            .all(|a| expr_var_only_leaf_paths(&a.expr, var, layout)),
        Expr::MethodCall { receiver, args, .. } => {
            receiver != var
                && args
                    .iter()
                    .all(|a| expr_var_only_leaf_paths(&a.expr, var, layout))
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .all(|(_, v)| expr_var_only_leaf_paths(v, var, layout)),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_var_only_leaf_paths(cond, var, layout)
                && var_only_used_via_leaf_paths(then_blk, var, layout)
                && var_only_used_via_leaf_paths(else_blk, var, layout)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_var_only_leaf_paths(scrutinee, var, layout)
                && arms.iter().all(|a| {
                    a.guard
                        .as_ref()
                        .is_none_or(|g| expr_var_only_leaf_paths(g, var, layout))
                        && expr_var_only_leaf_paths(&a.body, var, layout)
                })
        }
        Expr::FormatStr { parts, .. } => parts.iter().all(|p| match p {
            FormatPart::Expr(ex) => expr_var_only_leaf_paths(ex, var, layout),
            FormatPart::Lit(_) => true,
        }),
        Expr::VecLit { elems, .. } => elems
            .iter()
            .all(|el| expr_var_only_leaf_paths(el, var, layout)),
        _ => true,
    }
}

pub(super) fn replace_leaf_paths_block(
    blk: &mut Block,
    var: &str,
    vname: &str,
    idx_name: &str,
    layout: &SoaStructLayout,
) {
    for s in &mut blk.stmts {
        replace_leaf_paths_stmt(s, var, vname, idx_name, layout);
    }
    if let Some(t) = &mut blk.tail {
        replace_leaf_paths_expr(t, var, vname, idx_name, layout);
    }
}

pub(super) fn replace_leaf_paths_stmt(
    s: &mut Stmt,
    var: &str,
    vname: &str,
    idx_name: &str,
    layout: &SoaStructLayout,
) {
    match s {
        Stmt::Let { value, .. } => replace_leaf_paths_expr(value, var, vname, idx_name, layout),
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::TableField { key, .. } => {
                    replace_leaf_paths_expr(key, var, vname, idx_name, layout)
                }
                LValue::Index { index, .. } => {
                    replace_leaf_paths_expr(index, var, vname, idx_name, layout)
                }
                _ => {}
            }
            replace_leaf_paths_expr(value, var, vname, idx_name, layout);
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => {
            replace_leaf_paths_expr(v, var, vname, idx_name, layout);
        }
        Stmt::ExprStmt { expr, .. } => replace_leaf_paths_expr(expr, var, vname, idx_name, layout),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_leaf_paths_expr(cond, var, vname, idx_name, layout);
            replace_leaf_paths_block(then_blk, var, vname, idx_name, layout);
            if let Some(eb) = else_blk {
                replace_leaf_paths_block(eb, var, vname, idx_name, layout);
            }
        }
        Stmt::While { cond, body, .. } => {
            replace_leaf_paths_expr(cond, var, vname, idx_name, layout);
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            replace_leaf_paths_expr(start, var, vname, idx_name, layout);
            replace_leaf_paths_expr(end, var, vname, idx_name, layout);
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        Stmt::ForIn { iter, body, .. } => {
            replace_leaf_paths_expr(iter, var, vname, idx_name, layout);
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        _ => {}
    }
}

pub(super) fn replace_leaf_paths_expr(
    e: &mut Expr,
    var: &str,
    vname: &str,
    idx_name: &str,
    layout: &SoaStructLayout,
) {
    if let Some((FieldChainRoot::Var(base), path)) = extract_field_chain(e) {
        if base == var {
            if let Some(col) = layout.columns.iter().find(|c| c.path == path) {
                let s = e.span();
                let get_call = Expr::MethodCall {
                    receiver: col_var_name(vname, &col.col_suffix),
                    method: "get_unchecked".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var(idx_name.to_string(), s),
                        span: s,
                    }],
                    span: s,
                };
                *e = decode_field_from_col(&col.leaf_ty, get_call, s);
                return;
            }
        }
    }
    match e {
        Expr::Binary { lhs, rhs, .. } => {
            replace_leaf_paths_expr(lhs, var, vname, idx_name, layout);
            replace_leaf_paths_expr(rhs, var, vname, idx_name, layout);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => replace_leaf_paths_expr(expr, var, vname, idx_name, layout),
        Expr::TableIndex { key, .. } => replace_leaf_paths_expr(key, var, vname, idx_name, layout),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                replace_leaf_paths_expr(&mut a.expr, var, vname, idx_name, layout);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                replace_leaf_paths_expr(v, var, vname, idx_name, layout);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_leaf_paths_expr(cond, var, vname, idx_name, layout);
            replace_leaf_paths_block(then_blk, var, vname, idx_name, layout);
            replace_leaf_paths_block(else_blk, var, vname, idx_name, layout);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            replace_leaf_paths_expr(scrutinee, var, vname, idx_name, layout);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    replace_leaf_paths_expr(g, var, vname, idx_name, layout);
                }
                replace_leaf_paths_expr(&mut a.body, var, vname, idx_name, layout);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    replace_leaf_paths_expr(ex, var, vname, idx_name, layout);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                replace_leaf_paths_expr(el, var, vname, idx_name, layout);
            }
        }
        _ => {}
    }
}
