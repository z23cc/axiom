//! Gives each variable of a function a name of its own, and each vector of a `for` a variable.

use super::*;
use crate::opt::generic_fns::lookup;
use crate::opt::mono::loop_vectors::LoopBody;

/// Renames the free variable `from` of `e` to `to`. What `e` itself binds under one of these names
/// gets a new name, so it cannot hide the variable.
pub(crate) fn rename_free(e: &mut Expr, from: &str, to: &str) {
    let mut used = BTreeSet::from([from.to_string(), to.to_string()]);
    let rename = BTreeMap::from([(from.to_string(), to.to_string())]);
    alpha_rename_expr(e, &mut used, &rename, &InterprocInfo::default(), &mut 0);
}

/// Gives a new name to a binding whose name is in use already, and adds it to `rename`.
fn bind(
    name: &mut String,
    used: &mut BTreeSet<String>,
    rename: &mut BTreeMap<String, String>,
    counter: &mut usize,
) {
    if used.insert(name.clone()) {
        return;
    }
    let fresh = loop {
        *counter += 1;
        let fresh = format!("__ax_sh_{counter}_{name}");
        if used.insert(fresh.clone()) {
            break fresh;
        }
    };
    rename.insert(std::mem::replace(name, fresh.clone()), fresh);
}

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
                bind(name, used, &mut rename, counter);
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
                bind(var, used, &mut inner, counter);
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
                bind(var, used, &mut inner, counter);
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
                bind(var, used, &mut inner, counter);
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
                // The alternatives of a pattern share their names.
                let mut names = BTreeMap::new();
                fn rename_pat(
                    pat: &mut Pattern,
                    used: &mut BTreeSet<String>,
                    names: &mut BTreeMap<String, String>,
                    counter: &mut usize,
                ) {
                    match pat {
                        Pattern::Bind(b) | Pattern::Variant { bind: Some(b), .. } => {
                            if let Some(name) = names.get(b) {
                                *b = name.clone();
                                return;
                            }
                            let name = b.clone();
                            bind(b, used, names, counter);
                            names.insert(name, b.clone());
                        }
                        Pattern::Tuple(ps) | Pattern::Or(ps) => {
                            for p in ps {
                                rename_pat(p, used, names, counter);
                            }
                        }
                        _ => {}
                    }
                }
                rename_pat(&mut arm.pattern, used, &mut names, counter);
                let mut arm_rename = rename.clone();
                arm_rename.extend(names);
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
                    bind(p, used, &mut arm_rename, counter);
                }
                alpha_rename_expr(&mut arm.body, used, &arm_rename, ip, counter);
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut c_rename = rename.clone();
            for p in params {
                bind(p, used, &mut c_rename, counter);
            }
            alpha_rename_expr(body, used, &c_rename, ip, counter);
        }
        Expr::TierRpc { body, .. } => alpha_rename_block(body, used, rename, ip, counter),
        _ => {}
    }
}

/// Gives the vector of each `for` a variable in front of the loop, which owns it until the loop
/// ends. If the body can change an element, the loop runs over a copy that has a share of each one,
/// as in compiled code.
pub(super) fn bind_loop_vecs(
    stmts: Vec<Stmt>,
    ip: &InterprocInfo,
    counter: &mut usize,
) -> Vec<Stmt> {
    let mut out = Vec::with_capacity(stmts.len());
    for mut stmt in stmts {
        let mut made = Vec::new();
        if let Stmt::ForIn {
            iter, body, span, ..
        } = &mut stmt
        {
            let vars = &ip.handles.variables;
            let ty = ip.declared_types.expr_ty(iter, &lookup(vars));
            let copies = ip.copies_loop_vecs
                && ty.as_ref().is_some_and(|ty| ip.owned_element(ty).is_some())
                && LoopBody {
                    names: &ip.handles.names,
                    types: &ip.declared_types,
                    vars,
                    vector: iter,
                    ty: ty.as_ref(),
                    calls_change: ip.calls_change,
                }
                .changes_vector(body);
            if !matches!(iter, Expr::Var(name, _) if !ip.handles.replaced.contains(name)) {
                made.push(bind_loop_input(iter, counter));
            }
            if copies {
                *counter += 1;
                let name = format!("{LOOP_SNAPSHOT}{counter}");
                let of = std::mem::replace(iter, Expr::Var(name.clone(), *span));
                made.push(copy_all(name, ty, of, *span));
            }
        }
        if made.is_empty() {
            out.push(stmt);
            continue;
        }
        let span = *stmt.span_mut();
        let from = out.len();
        out.append(&mut made);
        out.push(stmt);
        let known = Known {
            types: &ip.declared_types,
            vars: &lookup(&ip.handles.variables),
        };
        group(&mut out, from, Group::For, span, known);
    }
    out
}

/// `let name: ty = of.slice(0, of.len())`
fn copy_all(name: String, ty: Option<TypeExpr>, of: Expr, span: Span) -> Stmt {
    let call = |method: &str, args: Vec<Expr>| Expr::MethodCallExpr {
        receiver: Box::new(of.clone()),
        method: method.into(),
        args: args.into_iter().map(CallArg::read).collect(),
        span,
    };
    Stmt::Let {
        mutable: false,
        name,
        ty,
        value: call("slice", vec![Expr::IntLit(0, span), call("len", vec![])]),
        span,
    }
}

/// Replaces `e` by a variable, and returns the statement that gives it the value of `e`.
pub(super) fn bind_loop_input(e: &mut Expr, counter: &mut usize) -> Stmt {
    *counter += 1;
    let name = format!("__ax_loop_{counter}");
    let span = e.span();
    Stmt::Let {
        mutable: false,
        name: name.clone(),
        ty: None,
        value: std::mem::replace(e, Expr::Var(name, span)),
        span,
    }
}

/// Whether a block that gives the value of `e` has statements, so that it can own something. What
/// always leaves gives no value, and can move what a pattern binds.
fn has_statements(e: &Expr) -> bool {
    let in_block = |b: &Block| !b.stmts.is_empty() || b.tail.as_deref().is_some_and(has_statements);
    !expr_always_terminates(e)
        && match e {
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => in_block(then_blk) || in_block(else_blk),
            Expr::Match { arms, .. } => arms.iter().any(|arm| has_statements(&arm.body)),
            _ => false,
        }
}

/// Nobody reads the value of an expression statement. If it is an `if` or a `match`, nobody reads
/// the values of its blocks either, so each of them ends in its own block.
pub(super) fn end_unused(stmt: &mut Stmt) {
    let Stmt::ExprStmt { expr, span } = stmt else {
        return;
    };
    if let Some(block) = expr.own_block() {
        let is_group = block.stmts.first().and_then(marker).is_some();
        if is_group || !block.tail.as_deref().is_some_and(has_statements) {
            return;
        }
    }
    match expr {
        Expr::IfExpr { .. } => {
            let Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                span,
            } = std::mem::replace(expr, Expr::UnitLit(*span))
            else {
                unreachable!()
            };
            *stmt = Stmt::If {
                cond: *cond,
                then_blk,
                else_blk: Some(else_blk),
                span,
            };
        }
        // The prover follows an arm whose blocks have no statements, so those stay as they are.
        // Otherwise all arms with a value change, because they have one type.
        Expr::Match { arms, .. } if arms.iter().any(|arm| has_statements(&arm.body)) => {
            for arm in arms {
                if !expr_always_terminates(&arm.body) {
                    let span = arm.body.span();
                    let expr = std::mem::replace(&mut arm.body, Expr::UnitLit(span));
                    arm.body = Expr::UnitLit(span).in_block(vec![Stmt::ExprStmt { expr, span }]);
                }
            }
        }
        _ => {}
    }
}
