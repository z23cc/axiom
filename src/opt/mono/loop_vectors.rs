//! Whether the body of `for x in v` can change an element of `v`. After `let w = v` both names
//! stand for one vector. So the body must leave alone each value that can be `v` or have `v` in it:
//! only the operations that `keeps_elements` knows do, and everything else counts as a change.

use super::captures::free_vars;
use super::*;
use crate::opt::egraph::{collect_loop_mutated_vars, MutatedVars};
use crate::opt::generic_fns::{lookup, Env};
use crate::opt::walk::{expr_parts, stmt_parts, Part};
use crate::verify::builtins::keeps_elements;
use crate::verify::expr_ty::{lowered_method_ty, vec_elem_ty, DeclaredTypes};

/// What a function does with its variables.
#[derive(Default)]
pub(in crate::opt) struct Names {
    made: BTreeSet<String>,
    /// The ones that are used as a value, which can give it another name.
    used: BTreeSet<String>,
}

impl Names {
    pub(in crate::opt) fn of(body: &mut Block) -> Self {
        let mut names = Self::default();
        names.block(body);
        names
    }

    fn block(&mut self, b: &mut Block) {
        for stmt in &mut b.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &mut b.tail {
            self.expr(tail);
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let { name, value, .. } if makes_vector(value) => {
                self.made.insert(name.clone());
            }
            Stmt::Assign {
                target: LValue::Var(name, _),
                value,
                ..
            } if !makes_vector(value) => {
                self.used.insert(name.clone());
            }
            Stmt::ForIn {
                iter: Expr::Var(..),
                body,
                ..
            } => return self.block(body),
            _ => {}
        }
        stmt_parts(stmt, &mut |part| self.part(part));
    }

    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b),
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Var(name, _) => {
                self.used.insert(name.clone());
            }
            Expr::MethodCall {
                receiver, method, ..
            } if !is_vector_method(method) => {
                self.used.insert(receiver.clone());
            }
            _ => {}
        }
        expr_parts(e, &mut |part| self.part(part));
    }

    /// Whether no other name can stand for the vector `name`.
    fn is_only_name(&self, name: &str) -> bool {
        self.made.contains(name) && !self.used.contains(name)
    }
}

fn is_vector_method(method: &str) -> bool {
    let mut vectors = ["Vec", "Vec<str>"].into_iter();
    vectors.any(|vector| lowered_method_ty(vector, method).is_some())
}

fn makes_vector(e: &Expr) -> bool {
    match e {
        Expr::VecLit { .. } => true,
        Expr::MethodCall {
            receiver, method, ..
        } => {
            vec_elem_ty(receiver).is_some()
                && (method.starts_with("new") || method.starts_with("with_capacity"))
        }
        _ => false,
    }
}

/// Whether a table has a container, so that a call can change one that the program does not give to
/// it.
pub(in crate::opt) fn calls_change(m: &Module, types: &DeclaredTypes) -> bool {
    let is_container = |ty: &TypeExpr| types.is_container(ty);
    m.items.iter().any(|item| match item {
        Item::Table(t) => (t.fields.iter()).any(|c| types.has_part(&c.ty, &is_container)),
        _ => false,
    })
}

/// The body of a loop over `vector`.
pub(in crate::opt) struct LoopBody<'a> {
    pub(in crate::opt) names: &'a Names,
    pub(in crate::opt) types: &'a DeclaredTypes,
    /// The variables of the function.
    pub(in crate::opt) vars: &'a Env,
    pub(in crate::opt) vector: &'a Expr,
    pub(in crate::opt) ty: Option<&'a TypeExpr>,
    /// Whether a call can change a vector that the program does not give to it: one in a table.
    pub(in crate::opt) calls_change: bool,
}

impl LoopBody<'_> {
    /// Whether `body` can change or remove an element of the vector.
    pub(in crate::opt) fn changes_vector(&self, body: &mut Block) -> bool {
        self.in_part(Part::Block(body))
    }

    fn in_part(&self, part: Part<'_>) -> bool {
        let mut found = false;
        match part {
            Part::Expr(e) => {
                found = self.changed_by(e);
                expr_parts(e, &mut |part| found = found || self.in_part(part));
            }
            Part::Block(b) => {
                for stmt in &mut b.stmts {
                    stmt_parts(stmt, &mut |part| found = found || self.in_part(part));
                }
                if let Some(tail) = &mut b.tail {
                    found = found || self.in_part(Part::Expr(tail));
                }
            }
        }
        found
    }

    /// Whether the call `e` can change an element. Its operands are not in the answer.
    fn changed_by(&self, e: &Expr) -> bool {
        let gets_vector = |args: &[CallArg]| args.iter().any(|a| self.is_changed_as(a));
        match e {
            Expr::Call { args, .. } => self.calls_change || gets_vector(args),
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => match self.vars.get(receiver) {
                Some(ty) => {
                    let receiver = Expr::Var(receiver.clone(), *span);
                    self.changed_by_method((&receiver, ty.as_ref()), method, args)
                }
                None => self.calls_change || gets_vector(args),
            },
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let ty = self.types.expr_ty(receiver, &lookup(self.vars));
                self.changed_by_method((receiver, ty.as_ref()), method, args)
            }
            _ => false,
        }
    }

    fn changed_by_method(
        &self,
        (receiver, ty): (&Expr, Option<&TypeExpr>),
        method: &str,
        args: &[CallArg],
    ) -> bool {
        // A container keeps its arguments, and changes nothing in them.
        if let Some(TypeExpr::Named(owner)) = ty
            .filter(|ty| self.types.is_container(ty))
            .map(|ty| self.types.resolve(ty))
        {
            return !keeps_elements(owner, method) && self.can_be(receiver);
        }
        let is_scalar = ty.is_some_and(|ty| self.is_scalar(ty));
        !is_scalar && (self.calls_change || self.can_be(receiver))
            || args.iter().any(|a| self.is_changed_as(a))
    }

    /// Whether the callee can change the vector through `arg`. It can also give a `mut` place
    /// another value, which changes everything that the place is in.
    fn is_changed_as(&self, arg: &CallArg) -> bool {
        self.can_be(&arg.expr) || arg.mode == ParamMode::Mut && self.has_place(&arg.expr)
    }

    fn has_place(&self, place: &Expr) -> bool {
        let is_in = |around: &Expr| self.can_be(around) || self.has_place(around);
        match place {
            Expr::Var(..) => false,
            Expr::FieldAccess { expr, .. } => is_in(expr),
            Expr::MethodCallExpr { receiver, .. } => is_in(receiver),
            Expr::MethodCall { receiver, span, .. }
            | Expr::TableIndex {
                table: receiver,
                span,
                ..
            } => is_in(&Expr::Var(receiver.clone(), *span)),
            _ => true,
        }
    }

    /// Whether the value of `e` can be the vector, or can have it in itself.
    fn can_be(&self, e: &Expr) -> bool {
        if let Expr::Var(name, _) = self.vector {
            if self.names.is_only_name(name) {
                return free_vars(&[], e).contains(name);
            }
        }
        let ty = self.types.expr_ty(e, &lookup(self.vars));
        let (Some(ty), Some(vector)) = (ty, self.ty) else {
            return true;
        };
        let TypeExpr::Named(vector) = self.types.resolve(vector) else {
            return true;
        };
        let elem = vec_elem_ty(vector);
        self.types.has_part(&ty, &|part| match part {
            TypeExpr::Fn { .. } => true,
            TypeExpr::Named(name) => match vec_elem_ty(name) {
                Some(held) => {
                    let is_same = |elem: &TypeExpr| self.word(elem) == self.word(&held);
                    elem.as_ref().is_none_or(is_same) || !self.is_scalar(&held)
                }
                None => name.contains('<') && self.types.is_container(part),
            },
            _ => false,
        })
    }

    fn is_scalar(&self, ty: &TypeExpr) -> bool {
        matches!(
            self.types.resolve(ty),
            TypeExpr::U64
                | TypeExpr::I64
                | TypeExpr::F64
                | TypeExpr::Bool
                | TypeExpr::Str
                | TypeExpr::Unit
        )
    }

    /// `ty`, with one type for both kinds of integers: a bare `Vec` can hold either.
    fn word<'t>(&'t self, ty: &'t TypeExpr) -> &'t TypeExpr {
        match self.types.resolve(ty) {
            TypeExpr::I64 => &TypeExpr::U64,
            ty => ty,
        }
    }
}

/// Whether `body` gives the variable `name` another value.
pub(super) fn gives_new_value(body: &Block, name: &str) -> bool {
    struct Rebound<'a>(&'a str, bool);

    impl MutatedVars for Rebound<'_> {
        fn rebound(&mut self, name: &str) {
            self.1 |= name == self.0;
        }

        fn changed_in_place(&mut self, _name: &str) {}
    }

    let mut rebound = Rebound(name, false);
    collect_loop_mutated_vars(body, &mut rebound);
    rebound.1
}
