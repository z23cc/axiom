//! Block-level E-Graph expression optimization, table auto-GPU offload, and kernel fusion.

use super::*;

/// `gpu_tables` are the tables that may become GPU kernels, `None` for a backend without kernels.
pub(super) fn optimize_block(
    blk: &mut Block,
    gpu_tables: Option<&BTreeSet<String>>,
    scope: &mut U64Scope<'_>,
    stats: &mut OptStats,
) {
    // Optimize expressions in each statement
    let mark = scope.enter();
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                opt_expr_recursive(value, gpu_tables, scope, stats);
                scope.bind_let(name, ty.as_ref(), value);
            }
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                opt_expr_recursive(value, gpu_tables, scope, stats)
            }
            Stmt::Return { value: Some(v), .. } => opt_expr_recursive(v, gpu_tables, scope, stats),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                opt_expr_recursive(cond, gpu_tables, scope, stats);
                optimize_block(then_blk, gpu_tables, scope, stats);
                if let Some(eb) = else_blk {
                    optimize_block(eb, gpu_tables, scope, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                opt_expr_recursive(cond, gpu_tables, scope, stats);
                optimize_block(body, gpu_tables, scope, stats);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                opt_expr_recursive(start, gpu_tables, scope, stats);
                opt_expr_recursive(end, gpu_tables, scope, stats);
                let outer = scope.enter();
                scope.bind_range_var(var);
                optimize_block(body, gpu_tables, scope, stats);
                scope.leave(outer);
            }
            _ => {}
        }
    }
    if let Some(ref mut tail) = blk.tail {
        opt_expr_recursive(tail, gpu_tables, scope, stats);
    }
    scope.leave(mark);

    if let Some(table_names) = gpu_tables {
        fuse_table_kernels(blk, table_names, stats);
    }

    // Z3-Proven Closed-Form Loop Synthesis (linear, quadratic, ForRange, AND nested O(n^2)->O(1)!):
    let mut stmts: Vec<Stmt> = Vec::with_capacity(blk.stmts.len());
    let mark = scope.enter();
    for stmt in blk.stmts.drain(..) {
        if let Stmt::Let {
            name, ty, value, ..
        } = &stmt
        {
            scope.bind_let(name, ty.as_ref(), value);
        }
        if let Some(synth_stmts) = try_synthesize_closed_form_loop(&stmt, &stmts, scope) {
            stmts.extend(synth_stmts);
            stats.closed_form_loops_synthesized += 1;
            stats.translation_validations_proven += 1;
        } else {
            stmts.push(stmt);
        }
    }
    scope.leave(mark);
    blk.stmts = stmts;
}

/// Turn the table loops and table calls of one block into GPU kernels.
fn fuse_table_kernels(blk: &mut Block, table_names: &BTreeSet<String>, stats: &mut OptStats) {
    // 1. Auto-offload plain table `for i in 0..T.len()` loops into GPU primitives before fusion!
    for stmt in &mut blk.stmts {
        if let Some(gpu_stmt) = try_auto_offload_table_for_loop(stmt, table_names) {
            *stmt = gpu_stmt;
            stats.auto_gpu_loops_offloaded += 1;
        }
    }

    // 2. Algebraic SoA/GPU Kernel Fusion pass on consecutive statements!
    // Normalize `T.add_all(col, d)` -> `T.map_gpu(col, 1, d)` and fuse consecutive `map_gpu` calls:
    //   map_gpu(col, m1, a1); map_gpu(col, m2, a2) => map_gpu(col, m1*m2, a1*m2 + a2)
    let mut fused_stmts: Vec<Stmt> = Vec::with_capacity(blk.stmts.len());
    for stmt in blk.stmts.drain(..) {
        if let Some((tbl2, col2, m2, a2, span2)) = extract_const_gpu_map(&stmt) {
            if let Some(prev) = fused_stmts.last_mut() {
                if let Some((tbl1, col1, m1, a1, span1)) = extract_const_gpu_map(prev) {
                    if tbl1 == tbl2 && col1 == col2 {
                        if let (Some(new_m), Some(prod_a)) =
                            (m1.checked_mul(m2), a1.checked_mul(m2))
                        {
                            if let Some(new_a) = prod_a.checked_add(a2) {
                                if verify_gpu_fusion_z3(m1, a1, m2, a2, new_m, new_a) {
                                    *prev = make_gpu_map_stmt(&tbl1, &col1, new_m, new_a, span1);
                                    stats.gpu_kernels_fused += 1;
                                    stats.translation_validations_proven += 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            let _ = span2;
            fused_stmts.push(stmt);
        } else if let Some((let_mut, let_name, let_ty, tbl_s, col_s, lspan)) =
            extract_let_table_sum(&stmt)
        {
            // Fused Map-Reduce: `T.map_gpu(col, m, a); let total = T.sum(col);`
            // -> `let total = T.map_reduce_sum_gpu(col, m, a);` (single GPU pass!)
            let can_fuse = fused_stmts
                .last()
                .and_then(extract_const_gpu_map)
                .map(|(t, c, _, _, _)| t == tbl_s && c == col_s)
                .unwrap_or(false);
            if can_fuse {
                let prev = fused_stmts.pop().unwrap();
                let (t, c, m, a, _) = extract_const_gpu_map(&prev).unwrap();
                fused_stmts.push(Stmt::Let {
                    mutable: let_mut,
                    name: let_name,
                    ty: let_ty,
                    value: make_map_reduce_expr(&t, &c, m, a, lspan),
                    span: lspan,
                });
                stats.map_reduce_fusions += 1;
                continue;
            }
            fused_stmts.push(stmt);
        } else if let Some((acc_var, tbl_s, col_s, aspan)) = extract_added_table_sum(&stmt) {
            // Also fuse `T.map_gpu(col, m, a); let mut acc = 0; acc += T.sum(col);`!
            let len = fused_stmts.len();
            let can_fuse_after_zero = len >= 2
                && matches!(
                    &fused_stmts[len - 1],
                    Stmt::Let {
                        name,
                        value: Expr::IntLit(0, _),
                        ..
                    } if name == &acc_var
                )
                && extract_const_gpu_map(&fused_stmts[len - 2])
                    .map(|(t, c, _, _, _)| t == tbl_s && c == col_s)
                    .unwrap_or(false);
            if can_fuse_after_zero {
                let let_stmt = fused_stmts.pop().unwrap();
                let prev = fused_stmts.pop().unwrap();
                let (t, c, m, a, _) = extract_const_gpu_map(&prev).unwrap();
                if let Stmt::Let {
                    mutable,
                    name,
                    ty,
                    span,
                    ..
                } = let_stmt
                {
                    fused_stmts.push(Stmt::Let {
                        mutable,
                        name,
                        ty,
                        value: make_map_reduce_expr(&t, &c, m, a, aspan),
                        span,
                    });
                    stats.map_reduce_fusions += 1;
                    continue;
                }
            }
            fused_stmts.push(stmt);
        } else {
            fused_stmts.push(stmt);
        }
    }

    // Also fuse trailing `T.map_gpu(col, m, a);` + tail `T.sum(col)`!
    if let Some(ref tail) = blk.tail {
        if let Some((tbl_s, col_s, tspan)) = extract_table_sum_expr(tail) {
            let can_fuse = fused_stmts
                .last()
                .and_then(extract_const_gpu_map)
                .map(|(t, c, _, _, _)| t == tbl_s && c == col_s)
                .unwrap_or(false);
            if can_fuse {
                let prev = fused_stmts.pop().unwrap();
                let (t, c, m, a, _) = extract_const_gpu_map(&prev).unwrap();
                blk.tail = Some(Box::new(make_map_reduce_expr(&t, &c, m, a, tspan)));
                stats.map_reduce_fusions += 1;
            }
        }
    }

    blk.stmts = fused_stmts;
}

fn opt_expr_recursive(
    expr: &mut Expr,
    gpu_tables: Option<&BTreeSet<String>>,
    scope: &mut U64Scope<'_>,
    stats: &mut OptStats,
) {
    if let Some((better, before, after)) = optimize_int_expr(expr, || scope.is_u64(expr)) {
        *expr = better;
        stats.exprs_optimized += 1;
        stats.cost_before += before;
        stats.cost_after += after;
        stats.translation_validations_proven += 1;
        return;
    }
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            opt_expr_recursive(lhs, gpu_tables, scope, stats);
            opt_expr_recursive(rhs, gpu_tables, scope, stats);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. } => opt_expr_recursive(x, gpu_tables, scope, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                opt_expr_recursive(&mut a.expr, gpu_tables, scope, stats);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            opt_expr_recursive(cond, gpu_tables, scope, stats);
            optimize_block(then_blk, gpu_tables, scope, stats);
            optimize_block(else_blk, gpu_tables, scope, stats);
        }
        _ => {}
    }
}

/// Auto-offload plain table `for i in 0..T.len()` loops into declarative Metal 3 GPU / SIMD ops!
/// These wrap around, so the loop must use wrapping operators:
/// - `for i in 0..T.len() { T[i].col = T[i].col *% m +% a; }` -> `T.map_gpu(col, m, a)`
/// - `for i in 0..T.len() { acc = acc +% T[i].col; }` -> `acc = acc +% T.sum(col)`
fn try_auto_offload_table_for_loop(stmt: &Stmt, table_names: &BTreeSet<String>) -> Option<Stmt> {
    let Stmt::ForRange {
        var,
        start: Expr::IntLit(0, _),
        end:
            Expr::MethodCall {
                receiver: tbl,
                method,
                args,
                ..
            },
        body,
        span,
    } = stmt
    else {
        return None;
    };
    if method != "len" || !args.is_empty() || !table_names.contains(tbl) {
        return None;
    }
    if body.tail.is_some() || body.stmts.len() != 1 {
        return None;
    }
    let s = *span;
    match &body.stmts[0] {
        Stmt::Assign {
            target:
                LValue::TableField {
                    table,
                    key,
                    field: col,
                    ..
                },
            op: AssignOp::Assign,
            value,
            ..
        } if table == tbl && matches!(key.as_ref(), Expr::Var(v, _) if v == var) => {
            let (m, a) = match_table_affine_expr(value, tbl, var, col)?;
            Some(make_gpu_map_stmt(tbl, col, m, a, s))
        }
        Stmt::Assign {
            target: LValue::Var(acc_var, _),
            op: AssignOp::Assign,
            value:
                Expr::Binary {
                    op: BinOp::WrapAdd,
                    lhs,
                    rhs,
                    ..
                },
            ..
        } if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_var) => {
            let (t_in, col_in) = match_table_field_read(rhs, var)?;
            if t_in != tbl || acc_var == var {
                return None;
            }
            let sum = Expr::MethodCall {
                receiver: tbl.clone(),
                method: "sum".to_string(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(col_in.to_string(), s),
                    span: s,
                }],
                span: s,
            };
            Some(Stmt::Assign {
                target: LValue::Var(acc_var.clone(), s),
                op: AssignOp::Assign,
                value: Expr::Binary {
                    op: BinOp::WrapAdd,
                    lhs: lhs.clone(),
                    rhs: Box::new(sum),
                    span: s,
                },
                span: s,
            })
        }
        _ => None,
    }
}

fn match_table_field_read<'a>(e: &'a Expr, idx_var: &str) -> Option<(&'a str, &'a str)> {
    let Expr::FieldAccess { expr, field, .. } = e else {
        return None;
    };
    let Expr::TableIndex { table, key, .. } = expr.as_ref() else {
        return None;
    };
    if matches!(key.as_ref(), Expr::Var(v, _) if v == idx_var) {
        Some((table.as_str(), field.as_str()))
    } else {
        None
    }
}

fn match_table_affine_expr(e: &Expr, tbl: &str, idx_var: &str, col: &str) -> Option<(i128, i128)> {
    if let Some((t, c)) = match_table_field_read(e, idx_var) {
        if t == tbl && c == col {
            return Some((1, 0));
        }
    }
    match e {
        Expr::IntLit(c, _) => Some((0, *c)),
        Expr::Binary {
            op: BinOp::WrapMul,
            lhs,
            rhs,
            ..
        } => match (
            match_table_field_read(lhs, idx_var),
            lhs.as_ref(),
            match_table_field_read(rhs, idx_var),
            rhs.as_ref(),
        ) {
            (Some((t, c)), _, _, Expr::IntLit(k, _)) | (_, Expr::IntLit(k, _), Some((t, c)), _)
                if t == tbl && c == col =>
            {
                Some((*k, 0))
            }
            _ => None,
        },
        Expr::Binary {
            op: BinOp::Shl,
            lhs,
            rhs,
            ..
        } => {
            let (t, c) = match_table_field_read(lhs, idx_var)?;
            if t == tbl && c == col {
                if let Expr::IntLit(sh, _) = rhs.as_ref() {
                    if (0..=30).contains(sh) {
                        return Some((1i128 << (*sh as u32), 0));
                    }
                }
            }
            None
        }
        Expr::Binary {
            op: BinOp::WrapAdd,
            lhs,
            rhs,
            ..
        } => {
            let (m1, a1) = match_table_affine_expr(lhs, tbl, idx_var, col)?;
            let (m2, a2) = match_table_affine_expr(rhs, tbl, idx_var, col)?;
            let low = |n: i128| i128::from(n as u64);
            Some((low(m1 + m2), low(a1 + a2)))
        }
        _ => None,
    }
}

/// `acc += T.sum(col)` or `acc = acc +% T.sum(col)`
fn extract_added_table_sum(stmt: &Stmt) -> Option<(String, String, String, Span)> {
    let Stmt::Assign {
        target: LValue::Var(acc_var, _),
        op,
        value,
        span,
    } = stmt
    else {
        return None;
    };
    let added = match (op, value) {
        (AssignOp::AddAssign, sum) => sum,
        (
            AssignOp::Assign,
            Expr::Binary {
                op: BinOp::WrapAdd,
                lhs,
                rhs,
                ..
            },
        ) if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_var) => rhs,
        _ => return None,
    };
    let (tbl, col, _) = extract_table_sum_expr(added)?;
    Some((acc_var.clone(), tbl, col, *span))
}

fn extract_const_gpu_map(stmt: &Stmt) -> Option<(String, String, i128, i128, Span)> {
    let Stmt::ExprStmt { expr, span } = stmt else {
        return None;
    };
    let Expr::MethodCall {
        receiver,
        method,
        args,
        ..
    } = expr
    else {
        return None;
    };
    match method.as_str() {
        "add_all" if args.len() == 2 => {
            let Expr::Var(col, _) = &args[0].expr else {
                return None;
            };
            let Expr::IntLit(delta, _) = &args[1].expr else {
                return None;
            };
            Some((receiver.clone(), col.clone(), 1, *delta, *span))
        }
        "map_gpu" if args.len() == 3 => {
            let Expr::Var(col, _) = &args[0].expr else {
                return None;
            };
            let Expr::IntLit(mul, _) = &args[1].expr else {
                return None;
            };
            let Expr::IntLit(add, _) = &args[2].expr else {
                return None;
            };
            Some((receiver.clone(), col.clone(), *mul, *add, *span))
        }
        _ => None,
    }
}

fn extract_table_sum_expr(expr: &Expr) -> Option<(String, String, Span)> {
    let Expr::MethodCall {
        receiver,
        method,
        args,
        span,
    } = expr
    else {
        return None;
    };
    if method == "sum" && args.len() == 1 {
        if let Expr::Var(col, _) = &args[0].expr {
            return Some((receiver.clone(), col.clone(), *span));
        }
    }
    None
}

fn extract_let_table_sum(
    stmt: &Stmt,
) -> Option<(bool, String, Option<TypeExpr>, String, String, Span)> {
    let Stmt::Let {
        mutable,
        name,
        ty,
        value,
        span,
    } = stmt
    else {
        return None;
    };
    let (tbl, col, _) = extract_table_sum_expr(value)?;
    Some((*mutable, name.clone(), ty.clone(), tbl, col, *span))
}

fn make_gpu_map_stmt(tbl: &str, col: &str, mul: i128, add: i128, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: tbl.to_string(),
            method: "map_gpu".to_string(),
            args: vec![
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(col.to_string(), span),
                    span,
                },
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::IntLit(mul, span),
                    span,
                },
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::IntLit(add, span),
                    span,
                },
            ],
            span,
        },
        span,
    }
}

fn make_map_reduce_expr(tbl: &str, col: &str, mul: i128, add: i128, span: Span) -> Expr {
    Expr::MethodCall {
        receiver: tbl.to_string(),
        method: "map_reduce_sum_gpu".to_string(),
        args: vec![
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::Var(col.to_string(), span),
                span,
            },
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::IntLit(mul, span),
                span,
            },
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::IntLit(add, span),
                span,
            },
        ],
        span,
    }
}
