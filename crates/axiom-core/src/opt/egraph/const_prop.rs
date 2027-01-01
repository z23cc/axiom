//! AST copy/constant propagation, pure dead-let elimination, and recursion counters.

use super::*;
use crate::opt::operands::method_value_args;
use std::borrow::Cow;

// ============================================================================
// AST COPY / CONSTANT PROPAGATION + PURE DEAD-LET ELIMINATION
// ============================================================================

#[derive(Clone)]
struct PropagationEnv<'a> {
    tables: &'a BTreeSet<String>,
    values: HashMap<String, Expr>,
}

pub(super) fn propagate_copies_and_constants(
    f: &mut FnDef,
    tables: &BTreeSet<String>,
    stats: &mut OptStats,
) {
    if f.body.stmts.is_empty() {
        return;
    }
    let mut mutated: BTreeSet<String> = BTreeSet::new();
    let mut decl_counts: HashMap<String, usize> = HashMap::new();
    let mut scalar_vars: BTreeSet<String> = BTreeSet::new();

    for p in &f.params {
        *decl_counts.entry(p.name.clone()).or_insert(0) += 1;
        if p.mode != ParamMode::Read {
            mutated.insert(p.name.clone());
        }
        if matches!(
            p.ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
        ) {
            scalar_vars.insert(p.name.clone());
        }
    }
    collect_mutated_and_decls(&f.body, &mut mutated, &mut decl_counts, &mut scalar_vars);

    propagate_block(
        &mut f.body,
        &mutated,
        &decl_counts,
        &scalar_vars,
        &PropagationEnv {
            tables,
            values: HashMap::new(),
        },
        stats,
    );
}

fn collect_mutated_and_decls(
    blk: &Block,
    mutated: &mut BTreeSet<String>,
    decl_counts: &mut HashMap<String, usize>,
    scalar_vars: &mut BTreeSet<String>,
) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                ..
            } => {
                *decl_counts.entry(name.clone()).or_insert(0) += 1;
                if *mutable {
                    mutated.insert(name.clone());
                }
                if ty.as_ref().is_some_and(|t| {
                    matches!(
                        t,
                        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
                    )
                }) || matches!(
                    value,
                    Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _)
                ) {
                    scalar_vars.insert(name.clone());
                }
                collect_mutated_expr(value, mutated);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        mutated.insert(v.clone());
                    }
                    LValue::Field { base, .. } | LValue::Index { base, .. } => {
                        mutated.insert(base.clone());
                    }
                    LValue::TableField { key, .. } => {
                        collect_mutated_expr(key, mutated);
                    }
                }
                collect_mutated_expr(value, mutated);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_mutated_expr(cond, mutated);
                collect_mutated_and_decls(then_blk, mutated, decl_counts, scalar_vars);
                if let Some(eb) = else_blk {
                    collect_mutated_and_decls(eb, mutated, decl_counts, scalar_vars);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_mutated_expr(cond, mutated);
                collect_mutated_and_decls(body, mutated, decl_counts, scalar_vars);
            }
            Stmt::ForRange { var, body, .. }
            | Stmt::ParFor { var, body, .. }
            | Stmt::ForIn { var, body, .. } => {
                *decl_counts.entry(var.clone()).or_insert(0) += 1;
                mutated.insert(var.clone());
                collect_mutated_and_decls(body, mutated, decl_counts, scalar_vars);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_mutated_and_decls(body, mutated, decl_counts, scalar_vars);
            }
            Stmt::Return { value: Some(v), .. } | Stmt::ExprStmt { expr: v, .. } => {
                collect_mutated_expr(v, mutated);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_mutated_expr(t, mutated);
    }
}

fn collect_mutated_expr(e: &Expr, mutated: &mut BTreeSet<String>) {
    match e {
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                if a.mode != ParamMode::Read {
                    let mut cur = &a.expr;
                    while let Expr::FieldAccess { expr, .. } = cur {
                        cur = expr;
                    }
                    if let Expr::Var(v, _) = cur {
                        mutated.insert(v.clone());
                    }
                }
                collect_mutated_expr(&a.expr, mutated);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            let mut cur = receiver.as_ref();
            while let Expr::FieldAccess { expr, .. } = cur {
                cur = expr;
            }
            if let Expr::Var(v, _) = cur {
                mutated.insert(v.clone());
            }
            collect_mutated_expr(receiver, mutated);
            for a in args {
                if a.mode != ParamMode::Read {
                    let mut ac = &a.expr;
                    while let Expr::FieldAccess { expr, .. } = ac {
                        ac = expr;
                    }
                    if let Expr::Var(v, _) = ac {
                        mutated.insert(v.clone());
                    }
                }
                collect_mutated_expr(&a.expr, mutated);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_mutated_expr(lhs, mutated);
            collect_mutated_expr(rhs, mutated);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Try { expr, .. } => collect_mutated_expr(expr, mutated),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_mutated_expr(cond, mutated);
            let mut dc = HashMap::new();
            let mut sv = BTreeSet::new();
            collect_mutated_and_decls(then_blk, mutated, &mut dc, &mut sv);
            collect_mutated_and_decls(else_blk, mutated, &mut dc, &mut sv);
        }
        _ => {}
    }
}

fn is_propagatable_rhs(
    ty: Option<&TypeExpr>,
    value: &Expr,
    mutated: &BTreeSet<String>,
    decl_counts: &HashMap<String, usize>,
    scalar_vars: &BTreeSet<String>,
) -> bool {
    if let Some(t) = ty
        && !matches!(
            t,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
        )
    {
        return false;
    }
    // Replacing the variable drops its declaration, so the value alone must have its type.
    // A literal >= 0 reads as `u64`, and the type of a copied variable is not known here.
    let keeps_i64 = matches!(value, Expr::IntLit(n, _) if *n < 0);
    if ty == Some(&TypeExpr::I64) && !keeps_i64 {
        return false;
    }
    match value {
        Expr::IntLit(_, _) => ty != Some(&TypeExpr::F64),
        Expr::FloatLit(_, _) | Expr::BoolLit(_, _) => true,
        Expr::Var(src, _) => {
            !mutated.contains(src)
                && decl_counts.get(src).copied().unwrap_or(0) <= 1
                && scalar_vars.contains(src)
        }
        _ => false,
    }
}

fn is_pure_dead_removable(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { op, expr, .. } => !op.can_fault(expr) && is_pure_dead_removable(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            // Even an unused binding evaluates its initializer. Keep checked
            // arithmetic unless a constant calculation rules out a trap.
            if matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
            ) {
                let (Expr::IntLit(x, _), Expr::IntLit(y, _)) = (&**lhs, &**rhs) else {
                    return false;
                };
                let (Ok(x), Ok(y)) = (u64::try_from(*x), u64::try_from(*y)) else {
                    return false;
                };
                return match op {
                    BinOp::Add => x.checked_add(y).is_some(),
                    BinOp::Sub => x.checked_sub(y).is_some(),
                    BinOp::Mul => x.checked_mul(y).is_some(),
                    BinOp::Div | BinOp::Mod => y != 0,
                    _ => unreachable!(),
                };
            }
            !op.can_fault(rhs) && is_pure_dead_removable(lhs) && is_pure_dead_removable(rhs)
        }
        _ => false,
    }
}

fn propagate_block(
    blk: &mut Block,
    mutated: &BTreeSet<String>,
    decl_counts: &HashMap<String, usize>,
    scalar_vars: &BTreeSet<String>,
    env: &PropagationEnv<'_>,
    stats: &mut OptStats,
) {
    let mut local_env = Cow::Borrowed(env);
    let mut has_immutable_let = false;
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                ..
            } => {
                has_immutable_let |= !*mutable;
                substitute_propagated_expr(value, &local_env, stats);
                if !*mutable
                    && !mutated.contains(name)
                    && decl_counts.get(name).copied().unwrap_or(0) == 1
                    && is_propagatable_rhs(ty.as_ref(), value, mutated, decl_counts, scalar_vars)
                {
                    local_env
                        .to_mut()
                        .values
                        .insert(name.clone(), value.clone());
                }
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => {
                        substitute_propagated_expr(key, &local_env, stats);
                    }
                    LValue::Index { index, .. } => {
                        substitute_propagated_expr(index, &local_env, stats);
                    }
                    _ => {}
                }
                substitute_propagated_expr(value, &local_env, stats);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                substitute_propagated_expr(v, &local_env, stats);
            }
            Stmt::ExprStmt { expr, .. } => {
                substitute_propagated_expr(expr, &local_env, stats);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                substitute_propagated_expr(cond, &local_env, stats);
                propagate_block(
                    then_blk,
                    mutated,
                    decl_counts,
                    scalar_vars,
                    &local_env,
                    stats,
                );
                if let Some(eb) = else_blk {
                    propagate_block(eb, mutated, decl_counts, scalar_vars, &local_env, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                substitute_propagated_expr(cond, &local_env, stats);
                propagate_block(body, mutated, decl_counts, scalar_vars, &local_env, stats);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                substitute_propagated_expr(start, &local_env, stats);
                substitute_propagated_expr(end, &local_env, stats);
                propagate_block(body, mutated, decl_counts, scalar_vars, &local_env, stats);
            }
            Stmt::ForIn { iter, body, .. } => {
                substitute_propagated_expr(iter, &local_env, stats);
                propagate_block(body, mutated, decl_counts, scalar_vars, &local_env, stats);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                propagate_block(body, mutated, decl_counts, scalar_vars, &local_env, stats);
            }
            _ => {}
        }
    }
    if let Some(ref mut t) = blk.tail {
        substitute_propagated_expr(t, &local_env, stats);
    }

    if !has_immutable_let {
        return;
    }

    // Pure dead-let elimination pass inside this block (backward liveness sweep).
    let mut live_after: BTreeSet<String> = BTreeSet::new();
    if let Some(ref t) = blk.tail {
        collect_all_var_refs_expr(t, &mut live_after);
    }
    let mut keep = vec![true; blk.stmts.len()];
    for i in (0..blk.stmts.len()).rev() {
        let s = &blk.stmts[i];
        if let Stmt::Let {
            mutable: false,
            name,
            ty,
            value,
            ..
        } = s
        {
            let scalar_ty_ok = ty.as_ref().is_none_or(|t| {
                matches!(
                    t,
                    TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
                )
            });
            if scalar_ty_ok && !live_after.contains(name) && is_pure_dead_removable(value) {
                keep[i] = false;
                stats.dead_lets_eliminated += 1;
                continue;
            }
        }
        collect_all_var_refs_stmt(s, &mut live_after);
    }
    if keep.iter().any(|&k| !k) {
        let mut idx = 0usize;
        blk.stmts.retain(|_| {
            let k = keep[idx];
            idx += 1;
            k
        });
    }
}

fn substitute_propagated_expr(e: &mut Expr, env: &PropagationEnv<'_>, stats: &mut OptStats) {
    if env.values.is_empty() {
        return;
    }
    match e {
        Expr::Var(n, _) => {
            if let Some(rep) = env.values.get(n) {
                *e = rep.clone();
                stats.copies_propagated += 1;
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            substitute_propagated_expr(lhs, env, stats);
            substitute_propagated_expr(rhs, env, stats);
        }
        Expr::Unary { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Try { expr, .. } => substitute_propagated_expr(expr, env, stats),
        Expr::TableIndex { key, .. } => substitute_propagated_expr(key, env, stats),
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let args = method_value_args(env.tables, receiver, method, args);
            substitute_args(args, env, stats);
        }
        Expr::Call { args, .. } => substitute_args(args, env, stats),
        Expr::MethodCallExpr { receiver, args, .. } => {
            substitute_propagated_expr(receiver, env, stats);
            substitute_args(args, env, stats);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                substitute_propagated_expr(v, env, stats);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    substitute_propagated_expr(ex, env, stats);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                substitute_propagated_expr(el, env, stats);
            }
        }
        _ => {}
    }
}

fn substitute_args(args: &mut [CallArg], env: &PropagationEnv<'_>, stats: &mut OptStats) {
    for a in args {
        if a.mode == ParamMode::Read {
            substitute_propagated_expr(&mut a.expr, env, stats);
        }
    }
}

fn collect_all_var_refs_stmt(s: &Stmt, out: &mut BTreeSet<String>) {
    match s {
        Stmt::Let { value, .. } => collect_all_var_refs_expr(value, out),
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::Var(v, _) => {
                    out.insert(v.clone());
                }
                LValue::Field { base, .. } => {
                    out.insert(base.clone());
                }
                LValue::TableField { table, key, .. } => {
                    out.insert(table.clone());
                    collect_all_var_refs_expr(key, out);
                }
                LValue::Index { base, index, .. } => {
                    out.insert(base.clone());
                    collect_all_var_refs_expr(index, out);
                }
            }
            collect_all_var_refs_expr(value, out);
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => {
            collect_all_var_refs_expr(v, out);
        }
        Stmt::ExprStmt { expr, .. } => collect_all_var_refs_expr(expr, out),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_var_refs_expr(cond, out);
            collect_all_var_refs_block(then_blk, out);
            if let Some(eb) = else_blk {
                collect_all_var_refs_block(eb, out);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_all_var_refs_expr(cond, out);
            collect_all_var_refs_block(body, out);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            collect_all_var_refs_expr(start, out);
            collect_all_var_refs_expr(end, out);
            collect_all_var_refs_block(body, out);
        }
        Stmt::ForIn { iter, body, .. } => {
            collect_all_var_refs_expr(iter, out);
            collect_all_var_refs_block(body, out);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            collect_all_var_refs_block(body, out);
        }
        _ => {}
    }
}

fn collect_all_var_refs_block(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        collect_all_var_refs_stmt(s, out);
    }
    if let Some(t) = &blk.tail {
        collect_all_var_refs_expr(t, out);
    }
}

fn collect_all_var_refs_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(n, _) => {
            out.insert(n.clone());
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_all_var_refs_expr(lhs, out);
            collect_all_var_refs_expr(rhs, out);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => collect_all_var_refs_expr(expr, out),
        Expr::TableIndex { table, key, .. } => {
            out.insert(table.clone());
            collect_all_var_refs_expr(key, out);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_all_var_refs_expr(v, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_all_var_refs_expr(&a.expr, out);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            out.insert(receiver.clone());
            for a in args {
                collect_all_var_refs_expr(&a.expr, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_all_var_refs_expr(receiver, out);
            for a in args {
                collect_all_var_refs_expr(&a.expr, out);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_all_var_refs_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_all_var_refs_expr(g, out);
                }
                collect_all_var_refs_expr(&a.body, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_var_refs_expr(cond, out);
            collect_all_var_refs_block(then_blk, out);
            collect_all_var_refs_block(else_blk, out);
        }
        Expr::TierRpc { body, .. } => collect_all_var_refs_block(body, out),
        Expr::Handle { body, arms, .. } => {
            collect_all_var_refs_expr(body, out);
            for a in arms {
                collect_all_var_refs_expr(&a.body, out);
            }
        }
        Expr::Closure { body, .. } => collect_all_var_refs_expr(body, out),
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_all_var_refs_expr(ex, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_all_var_refs_expr(el, out);
            }
        }
        _ => {}
    }
}

fn count_self_calls_in_expr(e: &Expr, fn_name: &str) -> usize {
    match e {
        Expr::Call { callee, args, .. } => {
            let self_hit = usize::from(callee == fn_name);
            self_hit
                + args
                    .iter()
                    .map(|a| count_self_calls_in_expr(&a.expr, fn_name))
                    .sum::<usize>()
        }
        Expr::Binary { lhs, rhs, .. } => {
            count_self_calls_in_expr(lhs, fn_name) + count_self_calls_in_expr(rhs, fn_name)
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => count_self_calls_in_expr(expr, fn_name),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            count_self_calls_in_expr(cond, fn_name)
                + count_self_calls_in_block(then_blk, fn_name)
                + count_self_calls_in_block(else_blk, fn_name)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            count_self_calls_in_expr(scrutinee, fn_name)
                + arms
                    .iter()
                    .map(|a| count_self_calls_in_expr(&a.body, fn_name))
                    .sum::<usize>()
        }
        _ => 0,
    }
}

pub(super) fn count_self_calls_in_block(blk: &Block, fn_name: &str) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                n += count_self_calls_in_expr(value, fn_name);
            }
            Stmt::Return { value: Some(v), .. } => n += count_self_calls_in_expr(v, fn_name),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_self_calls_in_expr(cond, fn_name)
                    + count_self_calls_in_block(then_blk, fn_name)
                    + else_blk
                        .as_ref()
                        .map_or(0, |eb| count_self_calls_in_block(eb, fn_name));
            }
            Stmt::While { cond, body, .. } => {
                n += count_self_calls_in_expr(cond, fn_name)
                    + count_self_calls_in_block(body, fn_name);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                n += count_self_calls_in_expr(start, fn_name)
                    + count_self_calls_in_expr(end, fn_name)
                    + count_self_calls_in_block(body, fn_name);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_self_calls_in_expr(t, fn_name);
    }
    n
}
