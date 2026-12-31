//! A vector allocated in an explicit arena normally lives until the whole
//! arena exits. Reuse the runtime's cached slab after each iteration when
//! only numbers can leave the iteration. Keep the original constructor in
//! place, including when a loop runs zero times or changes size each time.

use super::*;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    Scalar,
    Vector,
}

type Vars<'a> = BTreeMap<&'a str, Kind>;

fn vector_ctor(value: &Expr) -> bool {
    matches!(value, Expr::MethodCall { receiver, method, .. }
        if receiver == "Vec" && matches!(method.as_str(),
            "new" | "with_capacity" | "new_u8" | "with_capacity_u8"
            | "new_f32" | "with_capacity_f32" | "new_f64" | "with_capacity_f64"))
}

pub(super) fn is_scratch_iteration(
    body: &Block,
    outer: &BTreeMap<String, Option<TypeExpr>>,
    index: Option<&str>,
) -> bool {
    // Only the loop directly containing a constructor can reclaim it.
    if !body
        .stmts
        .iter()
        .any(|s| matches!(s, Stmt::Let { value, .. } if vector_ctor(value)))
    {
        return false;
    }
    let mut vars: Vars = outer
        .iter()
        .filter(|(_, ty)| ty.as_ref().is_some_and(is_scalar_type))
        .map(|(v, _)| (v.as_str(), Kind::Scalar))
        .collect();
    if let Some(var) = index {
        vars.insert(var, Kind::Scalar);
    }
    check_block(body, &mut vars)
}

fn scalar(e: &Expr, vars: &Vars<'_>) -> bool {
    match e {
        Expr::IntLit(..) | Expr::FloatLit(..) | Expr::BoolLit(..) => true,
        Expr::Var(v, _) => vars.get(v.as_str()) == Some(&Kind::Scalar),
        Expr::Binary { lhs, rhs, .. } => scalar(lhs, vars) && scalar(rhs, vars),
        Expr::Unary { expr, .. } => scalar(expr, vars),
        // Guarded preallocation passes an if-expression to with_capacity.
        // A branch containing statements could store a reference outside the loop.
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scalar(cond, vars)
                && [then_blk, else_blk].iter().all(|b| {
                    b.stmts.is_empty() && b.tail.as_deref().is_some_and(|e| scalar(e, vars))
                })
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            vars.get(receiver.as_str()) == Some(&Kind::Vector)
                && matches!(method.as_str(), "get" | "get_unchecked" | "len" | "sum")
                && scalar_args(args, vars)
        }
        _ => false,
    }
}

fn scalar_args(args: &[CallArg], vars: &Vars<'_>) -> bool {
    args.iter()
        .all(|a| a.mode == ParamMode::Read && scalar(&a.expr, vars))
}

// No general calls, aliasing, moves, or stores through outer references.
// Branches and nested fill loops use their own lexical scope.
fn check_block<'a>(body: &'a Block, vars: &mut Vars<'a>) -> bool {
    if body.tail.is_some() {
        return false;
    }
    body.stmts.iter().all(|s| match s {
        Stmt::Let { name, value, .. } => {
            let kind = match value {
                Expr::MethodCall { args, .. } if vector_ctor(value) && scalar_args(args, vars) => {
                    Kind::Vector
                }
                _ if scalar(value, vars) => Kind::Scalar,
                _ => return false,
            };
            name != "Vec" && vars.insert(name, kind).is_none()
        }
        Stmt::Assign {
            target: LValue::Var(v, _),
            value,
            ..
        } => vars.get(v.as_str()) == Some(&Kind::Scalar) && scalar(value, vars),
        Stmt::ExprStmt {
            expr:
                Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    ..
                },
            ..
        } => {
            vars.get(receiver.as_str()) == Some(&Kind::Vector)
                && matches!(
                    method.as_str(),
                    "push" | "set" | "set_unchecked" | "clear" | "reserve" | "__drop"
                )
                && scalar_args(args, vars)
        }
        Stmt::While { cond, body, .. } => {
            scalar(cond, vars) && check_block(body, &mut vars.clone())
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        } => {
            let mut inner = vars.clone();
            scalar(start, vars)
                && scalar(end, vars)
                && inner.insert(var, Kind::Scalar).is_none()
                && check_block(body, &mut inner)
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scalar(cond, vars)
                && check_block(then_blk, &mut vars.clone())
                && else_blk
                    .as_ref()
                    .is_none_or(|b| check_block(b, &mut vars.clone()))
        }
        _ => false,
    })
}
