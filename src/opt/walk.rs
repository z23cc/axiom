//! The parts of a statement and of an expression. Both lists are complete, so that a new kind of
//! syntax cannot hide from a pass that uses them.

use crate::ast::*;

pub(crate) enum Part<'a> {
    Expr(&'a mut Expr),
    Block(&'a mut Block),
}

/// Calls `visit` for each expression in `body`, from the outside in. It goes on into the parts of
/// those for which `visit` returns true.
pub(crate) fn each_expr(body: &mut Block, visit: &mut dyn FnMut(&mut Expr) -> bool) {
    fn part(of: Part<'_>, visit: &mut dyn FnMut(&mut Expr) -> bool) {
        match of {
            Part::Expr(e) => {
                if visit(e) {
                    expr_parts(e, &mut |inner| part(inner, visit));
                }
            }
            Part::Block(b) => each_expr(b, visit),
        }
    }
    for stmt in &mut body.stmts {
        stmt_parts(stmt, &mut |inner| part(inner, visit));
    }
    if let Some(tail) = &mut body.tail {
        part(Part::Expr(tail), visit);
    }
}

pub(crate) fn stmt_parts(stmt: &mut Stmt, visit: &mut dyn FnMut(Part<'_>)) {
    match stmt {
        Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => visit(Part::Expr(value)),
        Stmt::Assign { target, value, .. } => {
            visit(Part::Expr(value));
            match target {
                LValue::TableField { key: index, .. } | LValue::Index { index, .. } => {
                    visit(Part::Expr(index))
                }
                LValue::Var(..) | LValue::Field { .. } => {}
            }
        }
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
            if let Some(value) = value {
                visit(Part::Expr(value));
            }
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            visit(Part::Expr(cond));
            visit(Part::Block(then_blk));
            if let Some(else_blk) = else_blk {
                visit(Part::Block(else_blk));
            }
        }
        Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            ..
        } => {
            visit(Part::Expr(cond));
            for clause in invariants.iter_mut().chain(decreases) {
                visit(Part::Expr(clause));
            }
            visit(Part::Block(body));
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            visit(Part::Expr(start));
            visit(Part::Expr(end));
            visit(Part::Block(body));
        }
        Stmt::ForIn { iter, body, .. } => {
            visit(Part::Expr(iter));
            visit(Part::Block(body));
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            visit(Part::Block(body))
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

pub(crate) fn expr_parts(expr: &mut Expr, visit: &mut dyn FnMut(Part<'_>)) {
    match expr {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
        Expr::Old(inner, _)
        | Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::TableIndex { key: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Closure { body: inner, .. } => visit(Part::Expr(inner)),
        Expr::Binary { lhs, rhs, .. } => {
            visit(Part::Expr(lhs));
            visit(Part::Expr(rhs));
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, value) in fields {
                visit(Part::Expr(value));
            }
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for arg in args {
                visit(Part::Expr(&mut arg.expr));
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            visit(Part::Expr(receiver));
            for arg in args {
                visit(Part::Expr(&mut arg.expr));
            }
        }
        Expr::TierRpc { body, .. } => visit(Part::Block(body)),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            visit(Part::Expr(scrutinee));
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    visit(Part::Expr(guard));
                }
                visit(Part::Expr(&mut arm.body));
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            visit(Part::Expr(cond));
            visit(Part::Block(then_blk));
            visit(Part::Block(else_blk));
        }
        Expr::Handle { body, arms, .. } => {
            visit(Part::Expr(body));
            for arm in arms {
                visit(Part::Expr(&mut arm.body));
            }
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(value) = part {
                    visit(Part::Expr(value));
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for elem in elems {
                visit(Part::Expr(elem));
            }
        }
    }
}

/// Visits the name of the enum of each variant in `pattern`.
pub(crate) fn each_enum(pattern: &mut Pattern, visit: &mut impl FnMut(&mut String)) {
    match pattern {
        Pattern::Variant { typestate, .. } => visit(typestate),
        Pattern::Tuple(parts) | Pattern::Or(parts) => {
            for part in parts {
                each_enum(part, visit);
            }
        }
        Pattern::Bind(_)
        | Pattern::Wildcard
        | Pattern::Int(_)
        | Pattern::Range { .. }
        | Pattern::Bool(_)
        | Pattern::Str(_) => {}
    }
}
