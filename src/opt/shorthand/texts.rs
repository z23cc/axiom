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

/// What an operation of `Str` demands of one argument.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Demand {
    /// Argument `.0` is a text that is not empty.
    Pattern(usize),
    /// Argument `.0` is a byte.
    Byte(usize),
}

/// The demand of `Str.<name>`. The text is argument 0, also of the method.
pub(crate) fn demand(name: &str) -> Option<Demand> {
    Some(match name {
        "split" | "replace" => Demand::Pattern(1),
        "find_byte" => Demand::Byte(1),
        _ => return None,
    })
}

/// Whether `e` is an operation of `Str` that demands something of an argument.
pub(crate) fn is_demanding(e: &Expr) -> bool {
    matches!(e, Expr::MethodCall { receiver, method, .. }
        if receiver == "Str" && demand(method).is_some())
}

/// The functions of `std_result` that read something outside that can be missing, each with the
/// module and the name that a program calls.
const OUTSIDE: [(&str, &str, &str); 4] = [
    ("__axiom_fs_read_text", "Fs", "read_text"),
    ("__axiom_io_env", "Io", "env"),
    ("__axiom_io_arg", "Io", "arg"),
    ("__axiom_io_read_file", "Io", "read_file"),
];

/// What a program calls for the function `callee` of `OUTSIDE`.
pub(crate) fn outside_source(callee: &str) -> Option<String> {
    let found = OUTSIDE.iter().find(|(name, ..)| *name == callee)?;
    Some(format!("{}.{}", found.1, found.2))
}

/// The function of `OUTSIDE` for the call `e`.
pub(crate) fn outside_read(e: &Expr) -> Option<&'static str> {
    let Expr::MethodCall {
        receiver, method, ..
    } = e
    else {
        return None;
    };
    let is_it = |of: &&(&str, &str, &str)| (of.1, of.2) == (receiver, method);
    OUTSIDE.iter().find(is_it).map(|found| found.0)
}

/// The function of `std_result` that a text method of the name `method` needs.
pub(crate) fn helper_of(method: &str) -> Option<&'static str> {
    match target(method)? {
        Target::Helper(name) => Some(name),
        Target::Op(..) => None,
    }
}

/// What is wrong with a search for the byte `n`, and what to write.
pub(crate) fn no_byte(n: i128) -> Option<(String, String)> {
    (!(0..=255).contains(&n)).then(|| {
        (
            format!("a byte is 0 to 255, found {n}"),
            "give the value of one byte, such as 44 for a comma".into(),
        )
    })
}

impl Desugar<'_> {
    /// Reports an argument of the operation `name` of `Str` that is written out and wrong.
    fn check_literal(&mut self, name: &str, args: &[CallArg]) {
        let Some(demand) = demand(name) else { return };
        let (Demand::Pattern(nth) | Demand::Byte(nth)) = demand;
        match (demand, args.get(nth).map(|arg| &arg.expr)) {
            (Demand::Pattern(_), Some(Expr::StrLit(text, span))) if text.is_empty() => self.error(
                "EMPTY_PATTERN",
                *span,
                format!("`{name}` needs a text that is not empty"),
                "give the text to look for".into(),
            ),
            (Demand::Byte(_), Some(Expr::IntLit(n, span))) => {
                if let Some((message, suggestion)) = no_byte(*n) {
                    self.error("BYTE_RANGE", *span, message, suggestion);
                }
            }
            _ => {}
        }
    }

    /// `check_literal` for the call `e`, if it is an operation of `Str` as the program wrote it.
    pub(super) fn check_text_operation(&mut self, e: &Expr) {
        if let Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } = e
            && receiver == "Str"
        {
            self.check_literal(method, args);
        }
    }

    /// Replaces the call `e` of `outside_read`. The checker reports a wrong number of arguments of
    /// the call as it is written.
    pub(super) fn read_outside(&mut self, e: &mut Expr) {
        let Some(callee) = outside_read(e).filter(|name| self.decls.fns.contains_key(*name)) else {
            return;
        };
        if let Expr::MethodCall {
            receiver,
            args,
            span,
            ..
        } = e
            && args.len() == 1
            && self.in_scope(receiver).is_none()
        {
            *e = Expr::Call {
                callee: callee.into(),
                args: std::mem::take(args),
                span: *span,
            };
        }
    }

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
        match found {
            Target::Op(_, name) => self.check_literal(name, &rest),
            Target::Helper("find_byte_opt") => self.check_literal("find_byte", &rest),
            Target::Helper(_) => {}
        }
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
