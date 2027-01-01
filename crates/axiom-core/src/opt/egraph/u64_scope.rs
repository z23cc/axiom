//! Which variables in scope are certainly `u64`.
//!
//! `x / 2` is `x >> 1` only for unsigned `x`. An `i64` can reach a variable without any
//! annotation (a call, a field, a map read), so everything not proven `u64` here counts as
//! possibly signed.

use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
enum Known {
    U64,
    /// A `Vec` of `u64`.
    Vec,
    Other,
}

pub(super) struct U64Scope<'m> {
    u64_fns: &'m HashSet<String>,
    vars: HashMap<String, Known>,
    undo: Vec<(String, Option<Known>)>,
}

/// Functions declared to return `u64`.
pub(super) fn u64_fns(m: &Module) -> HashSet<String> {
    m.items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) if f.ret_ty == TypeExpr::U64 => Some(f.name.clone()),
            Item::ExternFn(f) if f.ret_ty == TypeExpr::U64 => Some(f.name.clone()),
            _ => None,
        })
        .collect()
}

impl<'m> U64Scope<'m> {
    pub(super) fn new(f: &FnDef, u64_fns: &'m HashSet<String>) -> Self {
        let mut scope = U64Scope {
            u64_fns,
            vars: HashMap::new(),
            undo: Vec::new(),
        };
        for p in &f.params {
            scope.bind(&p.name, known_ty(&p.ty));
        }
        scope
    }

    /// Marks the start of a block; pass the result to `leave`.
    pub(super) fn enter(&self) -> usize {
        self.undo.len()
    }

    pub(super) fn leave(&mut self, mark: usize) {
        for (name, shadowed) in self.undo.drain(mark..).rev() {
            match shadowed {
                Some(known) => self.vars.insert(name, known),
                None => self.vars.remove(&name),
            };
        }
    }

    pub(super) fn bind_let(&mut self, name: &str, ty: Option<&TypeExpr>, value: &Expr) {
        let known = match (ty, value) {
            (Some(ty), _) => known_ty(ty),
            (
                None,
                Expr::MethodCall {
                    receiver, method, ..
                },
            ) if receiver == "Vec" && method == "new" => Known::Vec,
            (None, value) if self.is_u64(value) => Known::U64,
            _ => Known::Other,
        };
        self.bind(name, known);
    }

    /// The variable of a range loop is always `u64`.
    pub(super) fn bind_range_var(&mut self, name: &str) {
        self.bind(name, Known::U64);
    }

    pub(super) fn is_u64(&self, e: &Expr) -> bool {
        match e {
            Expr::IntLit(n, _) => *n >= 0,
            Expr::Var(name, _) => self.vars.get(name) == Some(&Known::U64),
            Expr::Binary { op, lhs, rhs, .. } => {
                let is_int_op = !matches!(
                    op,
                    BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::And
                        | BinOp::Or
                );
                is_int_op && self.is_u64(lhs) && self.is_u64(rhs)
            }
            Expr::Call { callee, .. } => self.u64_fns.contains(callee),
            Expr::MethodCall {
                receiver, method, ..
            } => {
                self.vars.get(receiver) == Some(&Known::Vec)
                    && matches!(
                        method.as_str(),
                        "get" | "get_unchecked" | "len" | "pop" | "wrapping_sum"
                    )
            }
            _ => false,
        }
    }

    fn bind(&mut self, name: &str, known: Known) {
        let shadowed = self.vars.insert(name.to_string(), known);
        self.undo.push((name.to_string(), shadowed));
    }
}

fn known_ty(ty: &TypeExpr) -> Known {
    match ty {
        TypeExpr::U64 => Known::U64,
        TypeExpr::Named(n) if n == "Vec" || n == "Vec<u64>" => Known::Vec,
        _ => Known::Other,
    }
}
