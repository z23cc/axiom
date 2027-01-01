//! The methods of a text, and `join` of a list of texts.
//!
//! Each one becomes the operation that the proof and the engines know: a function of `Str`, one of
//! `TEXT`, or a function of `std_result` if the result is an `Option`.

use super::*;
use crate::verify::builtins::TEXT;

enum Target {
    /// An operation of a built-in module.
    Op(&'static str, &'static str),
    /// `__axiom_str_<name>`.
    Helper(&'static str),
}

fn target(method: &str) -> Option<Target> {
    use Target::{Helper, Op};
    Some(match method {
        "contains" => Op("Str", "contains"),
        "starts_with" => Op("Str", "starts_with"),
        "ends_with" => Op("Str", "ends_with"),
        "count_byte" => Op("Str", "count_byte"),
        "slice" => Op("Str", "slice"),
        "replace" => Op("Str", "replace"),
        "split" => Op("Str", "split"),
        "join" => Op("Str", "join"),
        "trim_ascii" => Op("Str", "trim"),
        "to_ascii_lowercase" => Op("Str", "to_lower"),
        "to_ascii_uppercase" => Op("Str", "to_upper"),
        "byte_at" => Op(TEXT, "byte_at"),
        "byte_at_or" => Op(TEXT, "byte_at_or"),
        "slice_eq" => Op(TEXT, "slice_eq"),
        "slices_eq" => Op(TEXT, "slices_eq"),
        "find_byte" => Helper("find_byte_opt"),
        "parse_u64" => Helper("parse_u64"),
        "parse_u64_at" => Helper("parse_u64_at"),
        _ => return None,
    })
}

/// The method that a program calls for the function `Str.<name>` with the same arguments.
pub(crate) fn method_of(name: &str) -> Option<&str> {
    Some(match name {
        "trim" => "trim_ascii",
        "to_lower" => "to_ascii_lowercase",
        "to_upper" => "to_ascii_uppercase",
        "len" => name,
        _ if matches!(target(name), Some(Target::Op("Str", _))) => name,
        _ => return None,
    })
}

/// Whether `e` can be a call of a method that this file replaces. Only the type of the receiver
/// tells.
pub(crate) fn is_text_call(e: &Expr) -> bool {
    match e {
        Expr::MethodCall {
            receiver, method, ..
        } => target(method).is_some() && !is_module(receiver),
        Expr::MethodCallExpr { method, .. } => target(method).is_some(),
        _ => false,
    }
}

/// The function of `std_result` that a text method of the name `method` needs.
pub(crate) fn helper_of(method: &str) -> Option<&'static str> {
    match target(method)? {
        Target::Helper(name) => Some(name),
        Target::Op(..) => None,
    }
}

impl Desugar<'_> {
    /// Replaces the method call `e` if its receiver, which has the type `receiver`, is a text or a
    /// list of texts. The result is the type of the call.
    pub(super) fn text_call(
        &mut self,
        e: &mut Expr,
        receiver: Option<&TypeExpr>,
    ) -> Option<TypeExpr> {
        let span = e.span();
        let (Expr::MethodCall { method, args, .. } | Expr::MethodCallExpr { method, args, .. }) = e
        else {
            return None;
        };
        let found = target(method)?;
        let (owner, _) = self.follow(receiver?);
        let owner = self.decls.types.resolve(&self.known(&owner)).clone();
        let text = match &owner {
            TypeExpr::Tainted(inner) => self.decls.types.resolve(inner),
            ty => ty,
        };
        let op = match text {
            TypeExpr::Str => lookup("str", method, false)?,
            TypeExpr::Named(name) => lookup(name, method, false).filter(|_| method == "join")?,
            _ => return None,
        };
        // The checker reports a wrong number of arguments of the method as it is written.
        if !op.accepts(args.len(), 0) {
            return None;
        }
        let callee = match found {
            Target::Helper(name) => {
                let callee = format!("__axiom_str_{name}");
                // A program with an `Option` of its own does not have it.
                self.decls.fns.get(&callee)?;
                Some(callee)
            }
            Target::Op(..) => None,
        };
        let params: Vec<_> = (0..args.len()).map_while(|nth| op.param_ty(nth)).collect();
        let mut gets = vec![owner.clone()];
        gets.extend(
            self.args(args, &params, Callee::Reader)
                .into_iter()
                .flatten(),
        );

        let (object, mut rest) = match std::mem::replace(e, Expr::UnitLit(span)) {
            Expr::MethodCall { receiver, args, .. } => (Expr::Var(receiver, span), args),
            Expr::MethodCallExpr { receiver, args, .. } => (*receiver, args),
            _ => unreachable!(),
        };
        rest.insert(0, CallArg::read(object));
        *e = match (found, callee) {
            (Target::Op(module, name), _) => Expr::MethodCall {
                receiver: module.into(),
                method: name.into(),
                args: rest,
                span,
            },
            (Target::Helper(_), callee) => Expr::Call {
                callee: callee.expect("looked up"),
                args: rest,
                span,
            },
        };
        let gets: Vec<_> = gets.iter().map(|ty| self.known(ty)).collect();
        Some(self.decls.types.text_result(op.result("str"), &gets))
    }
}
