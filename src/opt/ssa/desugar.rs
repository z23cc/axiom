use super::*;
use crate::opt::operands::{is_constant, move_out, operands, InOrder, Role};

/// Lexically alpha-rename shadowed or sibling block-scoped `let` bindings so functions
/// with multiple loops/branches reusing names (e.g. HeapSort) lower cleanly into Pruned SSA!
pub(super) fn alpha_rename_fn_body(f: &mut FnDef) {
    let mut seen: BTreeSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let mut scopes: Vec<HashMap<String, String>> = vec![HashMap::new()];
    let mut counter = 0usize;
    alpha_rename_block(&mut f.body, &mut scopes, &mut seen, &mut counter);
}

fn lookup_alpha(scopes: &[HashMap<String, String>], name: &str) -> Option<String> {
    for sc in scopes.iter().rev() {
        if let Some(mapped) = sc.get(name) {
            return Some(mapped.clone());
        }
    }
    None
}

fn alpha_rename_expr(e: &mut Expr, scopes: &[HashMap<String, String>]) {
    match e {
        Expr::Var(n, _) => {
            if let Some(m) = lookup_alpha(scopes, n) {
                *n = m;
            }
        }
        Expr::Unary { expr, .. } => alpha_rename_expr(expr, scopes),
        Expr::Binary { lhs, rhs, .. } => {
            alpha_rename_expr(lhs, scopes);
            alpha_rename_expr(rhs, scopes);
        }
        Expr::Call { args, .. } => {
            for a in args {
                alpha_rename_expr(&mut a.expr, scopes);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if let Some(m) = lookup_alpha(scopes, receiver) {
                *receiver = m;
            }
            for a in args {
                alpha_rename_expr(&mut a.expr, scopes);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            alpha_rename_expr(receiver, scopes);
            for a in args {
                alpha_rename_expr(&mut a.expr, scopes);
            }
        }
        Expr::FieldAccess { expr, .. } => alpha_rename_expr(expr, scopes),
        Expr::Sanitize { expr: inner, .. } | Expr::Declassify { expr: inner, .. } => {
            alpha_rename_expr(inner, scopes);
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                alpha_rename_expr(v, scopes);
            }
        }
        _ => {}
    }
}

fn alpha_rename_block(
    blk: &mut Block,
    scopes: &mut Vec<HashMap<String, String>>,
    seen: &mut BTreeSet<String>,
    counter: &mut usize,
) {
    scopes.push(HashMap::new());
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { name, value, .. } => {
                alpha_rename_expr(value, scopes);
                let new_name = if seen.contains(name.as_str()) {
                    *counter += 1;
                    let mut cand = format!("{}__s{}", name, *counter);
                    while seen.contains(&cand) {
                        *counter += 1;
                        cand = format!("{}__s{}", name, *counter);
                    }
                    cand
                } else {
                    name.clone()
                };
                seen.insert(new_name.clone());
                if new_name != *name {
                    scopes
                        .last_mut()
                        .unwrap()
                        .insert(name.clone(), new_name.clone());
                    *name = new_name;
                } else {
                    scopes
                        .last_mut()
                        .unwrap()
                        .insert(name.clone(), name.clone());
                }
            }
            Stmt::Assign { target, value, .. } => {
                alpha_rename_expr(value, scopes);
                match target {
                    LValue::Var(v, _) => {
                        if let Some(m) = lookup_alpha(scopes, v) {
                            *v = m;
                        }
                    }
                    LValue::Field { base, .. } => {
                        if let Some(m) = lookup_alpha(scopes, base) {
                            *base = m;
                        }
                    }
                    _ => {}
                }
            }
            Stmt::ExprStmt { expr, .. } => alpha_rename_expr(expr, scopes),
            Stmt::Return { value: Some(v), .. } => {
                alpha_rename_expr(v, scopes);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                alpha_rename_expr(cond, scopes);
                alpha_rename_block(then_blk, scopes, seen, counter);
                if let Some(eb) = else_blk {
                    alpha_rename_block(eb, scopes, seen, counter);
                }
            }
            Stmt::While { cond, body, .. } => {
                alpha_rename_expr(cond, scopes);
                alpha_rename_block(body, scopes, seen, counter);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                alpha_rename_expr(start, scopes);
                alpha_rename_expr(end, scopes);
                scopes.push(HashMap::new());
                let new_v = if seen.contains(var.as_str()) {
                    *counter += 1;
                    let mut cand = format!("{}__s{}", var, *counter);
                    while seen.contains(&cand) {
                        *counter += 1;
                        cand = format!("{}__s{}", var, *counter);
                    }
                    cand
                } else {
                    var.clone()
                };
                seen.insert(new_v.clone());
                scopes
                    .last_mut()
                    .unwrap()
                    .insert(var.clone(), new_v.clone());
                *var = new_v;
                alpha_rename_block(body, scopes, seen, counter);
                scopes.pop();
            }
            _ => {}
        }
    }
    if let Some(t) = blk.tail.as_deref_mut() {
        alpha_rename_expr(t, scopes);
    }
    scopes.pop();
}

fn default_zero_for_ty(ty: Option<&TypeExpr>, span: Span) -> Expr {
    match ty {
        Some(TypeExpr::F64) => Expr::FloatLit(0.0f64.to_bits(), span),
        Some(TypeExpr::Bool) => Expr::BoolLit(false, span),
        _ => Expr::IntLit(0, span),
    }
}

fn block_has_early_exit(blk: &Block) -> bool {
    blk.stmts.iter().any(|s| match s {
        Stmt::Return { .. } | Stmt::Fail { .. } | Stmt::Break(_) | Stmt::Continue(_) => true,
        Stmt::If {
            then_blk, else_blk, ..
        } => block_has_early_exit(then_blk) || else_blk.as_ref().is_some_and(block_has_early_exit),
        Stmt::While { body, .. }
        | Stmt::ForRange { body, .. }
        | Stmt::ForIn { body, .. }
        | Stmt::ParFor { body, .. }
        | Stmt::Parallel { body, .. }
        | Stmt::Spawn { body, .. }
        | Stmt::Arena { body, .. } => block_has_early_exit(body),
        _ => false,
    })
}

fn infer_simple_if_expr_ty(
    e: &Expr,
    var_tys: &BTreeMap<String, TypeExpr>,
    fallback: Option<&TypeExpr>,
) -> Option<TypeExpr> {
    match e {
        Expr::FloatLit(_, _) => Some(TypeExpr::F64),
        Expr::BoolLit(_, _) => Some(TypeExpr::Bool),
        Expr::Var(n, _) => var_tys.get(n).cloned().or_else(|| fallback.cloned()),
        Expr::Unary {
            op: UnaryOp::Not, ..
        } => Some(TypeExpr::Bool),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => infer_simple_if_expr_ty(expr, var_tys, fallback).or(Some(TypeExpr::I64)),
        Expr::Binary { op, lhs, rhs, .. } => match op {
            BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Some(TypeExpr::Bool),
            _ => infer_simple_if_expr_ty(lhs, var_tys, None)
                .or_else(|| infer_simple_if_expr_ty(rhs, var_tys, None))
                .or_else(|| fallback.cloned()),
        },
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => then_blk
            .tail
            .as_deref()
            .and_then(|t| infer_simple_if_expr_ty(t, var_tys, None))
            .or_else(|| {
                else_blk
                    .tail
                    .as_deref()
                    .and_then(|t| infer_simple_if_expr_ty(t, var_tys, None))
            })
            .or_else(|| fallback.cloned()),
        _ => fallback.cloned(),
    }
}

fn has_if_operand(e: &mut Expr) -> bool {
    matches!(e, Expr::IfExpr { .. }) || operands(e).into_iter().any(|(e, _)| has_if_operand(e))
}

/// `hoist_if_exprs_in_expr` for each of `operands`, which run in this order. Each has the type to
/// take for an `if` that does not show its own.
fn hoist_if_exprs_in_operands<'e>(
    operands: impl IntoIterator<Item = ((&'e mut Expr, Role), Option<TypeExpr>)>,
    out_stmts: &mut Vec<Stmt>,
    var_tys: &mut BTreeMap<String, TypeExpr>,
    counter: &mut usize,
) {
    let mut order = InOrder::default();
    for ((e, role), hint) in operands {
        let mut moved = Vec::new();
        if role != Role::InPlace {
            hoist_if_exprs_in_expr(e, &mut moved, var_tys, hint.as_ref(), counter);
        }
        order.add((e, role), moved, out_stmts, |e, out| {
            if !is_constant(e) {
                *counter += 1;
                let name = format!("$if_operand_{counter}");
                let ty = infer_simple_if_expr_ty(e, var_tys, None);
                var_tys.extend(ty.map(|ty| (name.clone(), ty)));
                move_out(e, name, None, out);
            }
        });
    }
}

fn hoist_if_exprs_in_expr(
    e: &mut Expr,
    out_stmts: &mut Vec<Stmt>,
    var_tys: &mut BTreeMap<String, TypeExpr>,
    fallback_ty: Option<&TypeExpr>,
    counter: &mut usize,
) {
    match e {
        Expr::Unary { expr, .. } | Expr::Sanitize { expr, .. } | Expr::Declassify { expr, .. } => {
            hoist_if_exprs_in_expr(expr, out_stmts, var_tys, fallback_ty, counter);
        }
        Expr::Binary {
            op: op @ (BinOp::And | BinOp::Or),
            lhs,
            rhs,
            span,
        } => {
            // The right side runs only for one value of the left side, and so do its branches.
            if !has_if_operand(rhs) {
                hoist_if_exprs_in_expr(lhs, out_stmts, var_tys, Some(&TypeExpr::Bool), counter);
                return;
            }
            let span = *span;
            let take = |e: &mut Expr| std::mem::replace(e, Expr::UnitLit(span));
            let (cond, rhs) = (Box::new(take(lhs)), take(rhs));
            let known = Expr::BoolLit(*op == BinOp::Or, span);
            let (then_tail, else_tail) = match op {
                BinOp::And => (rhs, known),
                _ => (known, rhs),
            };
            let block = |tail| Block {
                stmts: Vec::new(),
                tail: Some(Box::new(tail)),
                span,
            };
            *e = Expr::IfExpr {
                cond,
                then_blk: block(then_tail),
                else_blk: block(else_tail),
                span,
            };
            hoist_if_exprs_in_expr(e, out_stmts, var_tys, Some(&TypeExpr::Bool), counter);
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let hints = match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    [None, None]
                }
                _ => [&*rhs, &*lhs].map(|e| infer_simple_if_expr_ty(e, var_tys, fallback_ty)),
            };
            hoist_if_exprs_in_operands(
                operands(e).into_iter().zip(hints),
                out_stmts,
                var_tys,
                counter,
            );
        }
        Expr::Call { .. } | Expr::MethodCall { .. } | Expr::MethodCallExpr { .. } => {
            let operands = operands(e).into_iter().map(|operand| (operand, None));
            hoist_if_exprs_in_operands(operands, out_stmts, var_tys, counter);
        }
        Expr::IfExpr { .. } => {
            if let Expr::IfExpr {
                then_blk, else_blk, ..
            } = e
            {
                if block_has_early_exit(then_blk) || block_has_early_exit(else_blk) {
                    return;
                }
            }
            let inferred = infer_simple_if_expr_ty(e, var_tys, fallback_ty);
            let taken = std::mem::replace(
                e,
                Expr::IntLit(
                    0,
                    Span {
                        line: 0,
                        col: 0,
                        start: 0,
                        end: 0,
                    },
                ),
            );
            if let Expr::IfExpr {
                mut cond,
                mut then_blk,
                mut else_blk,
                span: ispan,
            } = taken
            {
                hoist_if_exprs_in_expr(
                    &mut cond,
                    out_stmts,
                    var_tys,
                    Some(&TypeExpr::Bool),
                    counter,
                );
                let branch_ty = inferred.clone().unwrap_or(TypeExpr::U64);
                let mut then_tys = var_tys.clone();
                let mut else_tys = var_tys.clone();
                desugar_if_exprs_block(&mut then_blk, &branch_ty, &mut then_tys, counter);
                desugar_if_exprs_block(&mut else_blk, &branch_ty, &mut else_tys, counter);
                if let (Some(tt), Some(et)) = (then_blk.tail.take(), else_blk.tail.take()) {
                    *counter += 1;
                    let tmp = format!("$if_expr_{}", *counter);
                    let init_v = default_zero_for_ty(inferred.as_ref(), ispan);
                    out_stmts.push(Stmt::Let {
                        mutable: true,
                        name: tmp.clone(),
                        ty: inferred,
                        value: init_v,
                        span: ispan,
                    });
                    then_blk.stmts.push(Stmt::Assign {
                        target: LValue::Var(tmp.clone(), ispan),
                        op: AssignOp::Assign,
                        value: *tt,
                        span: ispan,
                    });
                    else_blk.stmts.push(Stmt::Assign {
                        target: LValue::Var(tmp.clone(), ispan),
                        op: AssignOp::Assign,
                        value: *et,
                        span: ispan,
                    });
                    out_stmts.push(Stmt::If {
                        cond: *cond,
                        then_blk,
                        else_blk: Some(else_blk),
                        span: ispan,
                    });
                    *e = Expr::Var(tmp, ispan);
                    return;
                }
                *e = Expr::IfExpr {
                    cond,
                    then_blk,
                    else_blk,
                    span: ispan,
                };
            }
        }
        _ => {}
    }
}

pub(super) fn desugar_if_exprs_block(
    blk: &mut Block,
    tail_ty: &TypeExpr,
    var_tys: &mut BTreeMap<String, TypeExpr>,
    counter: &mut usize,
) {
    let mut new_stmts = Vec::with_capacity(blk.stmts.len());
    for mut s in std::mem::take(&mut blk.stmts) {
        match s {
            Stmt::Let {
                mutable,
                name,
                ty,
                mut value,
                span,
            } => {
                let effective_ty = ty
                    .clone()
                    .or_else(|| infer_simple_if_expr_ty(&value, var_tys, None));
                hoist_if_exprs_in_expr(
                    &mut value,
                    &mut new_stmts,
                    var_tys,
                    effective_ty.as_ref(),
                    counter,
                );
                if let Some(ref et) = effective_ty {
                    var_tys.insert(name.clone(), et.clone());
                }
                new_stmts.push(Stmt::Let {
                    mutable,
                    name,
                    ty,
                    value,
                    span,
                });
            }
            Stmt::Assign {
                target,
                op,
                mut value,
                span,
            } => {
                let target_ty = match &target {
                    LValue::Var(v, _) => var_tys.get(v).cloned(),
                    _ => None,
                };
                hoist_if_exprs_in_expr(
                    &mut value,
                    &mut new_stmts,
                    var_tys,
                    target_ty.as_ref(),
                    counter,
                );
                new_stmts.push(Stmt::Assign {
                    target,
                    op,
                    value,
                    span,
                });
            }
            Stmt::Return { mut value, span } => {
                if let Some(ref mut v) = value {
                    hoist_if_exprs_in_expr(v, &mut new_stmts, var_tys, Some(tail_ty), counter);
                }
                new_stmts.push(Stmt::Return { value, span });
            }
            Stmt::ExprStmt { mut expr, span } => {
                hoist_if_exprs_in_expr(&mut expr, &mut new_stmts, var_tys, None, counter);
                new_stmts.push(Stmt::ExprStmt { expr, span });
            }
            Stmt::If {
                mut cond,
                mut then_blk,
                mut else_blk,
                span,
            } => {
                hoist_if_exprs_in_expr(
                    &mut cond,
                    &mut new_stmts,
                    var_tys,
                    Some(&TypeExpr::Bool),
                    counter,
                );
                let mut then_tys = var_tys.clone();
                desugar_if_exprs_block(&mut then_blk, &TypeExpr::Unit, &mut then_tys, counter);
                if let Some(ref mut eb) = else_blk {
                    let mut else_tys = var_tys.clone();
                    desugar_if_exprs_block(eb, &TypeExpr::Unit, &mut else_tys, counter);
                }
                new_stmts.push(Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    span,
                });
            }
            Stmt::While { ref mut body, .. } | Stmt::ForRange { ref mut body, .. } => {
                let mut body_tys = var_tys.clone();
                desugar_if_exprs_block(body, &TypeExpr::Unit, &mut body_tys, counter);
                new_stmts.push(s);
            }
            other => new_stmts.push(other),
        }
    }
    if let Some(mut tail_box) = blk.tail.take() {
        hoist_if_exprs_in_expr(
            &mut tail_box,
            &mut new_stmts,
            var_tys,
            Some(tail_ty),
            counter,
        );
        blk.tail = Some(tail_box);
    }
    blk.stmts = new_stmts;
}
