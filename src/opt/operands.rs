//! The order in which an expression runs its operands: from left to right.
//!
//! A pass that puts code for an operand in front of the statement moves it past the operands on
//! its left. `InOrder` gives these a variable first, so that they still run before it.

use crate::ast::*;
use crate::verify::builtins;
use std::collections::BTreeSet;

/// Table operations take column and kernel names before their evaluated arguments.
/// Those names are stored as `Expr::Var`, but never refer to local bindings.
pub(crate) fn method_value_args<'a>(
    tables: &BTreeSet<String>,
    receiver: &str,
    method: &str,
    args: &'a mut [CallArg],
) -> &'a mut [CallArg] {
    if tables.contains(receiver)
        && let Some(op) = builtins::lookup(builtins::TABLE, method, false)
    {
        let names = op
            .params
            .iter()
            .take_while(|p| matches!(**p, "Column" | "GpuFn"))
            .count();
        return args.get_mut(names..).unwrap_or_default();
    }
    args
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// It runs once and gives a value.
    Value,
    /// It names something that the expression can change. A copy of it would lose the change.
    Place,
    /// It does not run every time, or not where the expression stands. Nothing in it can move out.
    InPlace,
}

/// The operands of `e` in the order in which they run. The branches of an `if`, the arms of a
/// `match` or a `handle` and the body of a closure are code of their own, and not operands. The
/// receiver of a `MethodCall` is a name: a place without a slot, which is read before the arguments.
pub(crate) fn operands(e: &mut Expr) -> Vec<(&mut Expr, Role)> {
    fn values<'e>(es: impl IntoIterator<Item = &'e mut Expr>) -> Vec<(&'e mut Expr, Role)> {
        es.into_iter().map(|e| (e, Role::Value)).collect()
    }
    fn arg(a: &mut CallArg) -> (&mut Expr, Role) {
        let role = match a.mode {
            ParamMode::Mut if is_place(&a.expr) => Role::Place,
            _ => Role::Value,
        };
        (&mut a.expr, role)
    }
    match e {
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Match {
            scrutinee: expr, ..
        }
        | Expr::IfExpr { cond: expr, .. } => vec![(expr, Role::Value)],
        Expr::Binary { op, lhs, rhs, .. } => {
            let rhs_role = match op {
                BinOp::And | BinOp::Or => Role::InPlace,
                _ => Role::Value,
            };
            vec![(lhs, Role::Value), (rhs, rhs_role)]
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter_mut().map(arg).collect()
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            let role = if is_place(receiver) {
                Role::Place
            } else {
                Role::Value
            };
            let receiver = (receiver.as_mut(), role);
            [receiver]
                .into_iter()
                .chain(args.iter_mut().map(arg))
                .collect()
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            values(fields.iter_mut().map(|(_, e)| e))
        }
        Expr::VecLit { elems, .. } => values(elems),
        Expr::FormatStr { parts, .. } => values(parts.iter_mut().filter_map(|part| match part {
            FormatPart::Expr(e) => Some(e),
            FormatPart::Lit(_) => None,
        })),
        Expr::Handle { body, .. } => vec![(body, Role::InPlace)],
        Expr::Old(expr, _) | Expr::Comptime { expr, .. } => vec![(expr, Role::InPlace)],
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. }
        | Expr::Closure { .. }
        | Expr::TierRpc { .. } => Vec::new(),
    }
}

/// Whether `e` is a variable or a field path of one.
pub(crate) fn is_place(e: &Expr) -> bool {
    match e {
        Expr::Var(..) => true,
        Expr::FieldAccess { expr, .. } => is_place(expr),
        _ => false,
    }
}

pub(crate) fn is_constant(e: &Expr) -> bool {
    matches!(
        e,
        Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
    )
}

/// Whether `e` changes nothing. It can still fail. `is_container` tells whether a variable has a
/// container, because a method of another type can do anything.
pub(crate) fn only_reads(e: &Expr, is_container: &dyn Fn(&str) -> bool) -> bool {
    match e {
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => only_reads(expr, is_container),
        Expr::Binary { lhs, rhs, .. } => {
            only_reads(lhs, is_container) && only_reads(rhs, is_container)
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            matches!(method.as_str(), "get" | "get_unchecked" | "len")
                && is_container(receiver)
                && args.iter().all(|a| only_reads(&a.expr, is_container))
        }
        _ => cannot_fail(e),
    }
}

/// Whether `e` only reads variables and cannot fail. While these keep their values, it can run at
/// any time, and more than once.
pub(crate) fn cannot_fail(e: &Expr) -> bool {
    match e {
        Expr::Var(..) => true,
        Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Unary {
            op: UnaryOp::Not,
            expr,
            ..
        } => cannot_fail(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            let op_cannot_fail = match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => false,
                BinOp::Shl
                | BinOp::Shr
                | BinOp::WrapAdd
                | BinOp::WrapSub
                | BinOp::WrapMul
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => true,
            };
            op_cannot_fail && cannot_fail(lhs) && cannot_fail(rhs)
        }
        _ => is_constant(e),
    }
}

/// Collects operands from left to right, each with the statements that a pass moved out of it.
#[derive(Default)]
pub(crate) struct InOrder<'e> {
    /// The operands since the last one with statements.
    waiting: Vec<&'e mut Expr>,
}

impl<'e> InOrder<'e> {
    /// Adds the next operand. If `moved` has statements, `bind` first gives each operand on the
    /// left of it a variable in `out`.
    pub(crate) fn add(
        &mut self,
        (operand, role): (&'e mut Expr, Role),
        mut moved: Vec<Stmt>,
        out: &mut Vec<Stmt>,
        bind: impl FnMut(&mut Expr, &mut Vec<Stmt>),
    ) {
        if !moved.is_empty() {
            self.bind_all(out, bind);
            out.append(&mut moved);
        }
        if role == Role::Value {
            self.waiting.push(operand);
        }
    }

    /// Gives each operand that waits a variable in `out`.
    pub(crate) fn bind_all(
        &mut self,
        out: &mut Vec<Stmt>,
        mut bind: impl FnMut(&mut Expr, &mut Vec<Stmt>),
    ) {
        for operand in self.waiting.drain(..) {
            bind(operand, out);
        }
    }
}

/// Moves `e` into the variable `name`, which stands in its place.
pub(crate) fn move_out(e: &mut Expr, name: String, ty: Option<TypeExpr>, out: &mut Vec<Stmt>) {
    let span = e.span();
    let value = std::mem::replace(e, Expr::Var(name.clone(), span));
    out.push(Stmt::Let {
        mutable: false,
        name,
        ty,
        value,
        span,
    });
}
