//! Whether the body of `for x in v` can change an element of `v`. After `let w = v` both names
//! stand for one vector. So the body must leave alone each value that can be `v` or have `v` in it:
//! only the methods in `keeps_elements` do, and everything else counts as a change.

use super::closures::free_vars;
use super::*;
use crate::opt::egraph::{collect_loop_mutated_vars, MutatedVars};
use crate::opt::generic_fns::{lookup, Env};
use crate::opt::walk::{expr_parts, stmt_parts, Part};
use crate::verify::expr_ty::{container_method_ty, vec_elem_ty, DeclaredTypes};

/// What a function does with its variables.
#[derive(Default)]
pub(super) struct Names {
    made: BTreeSet<String>,
    /// The ones that are used as a value, which can give it another name.
    used: BTreeSet<String>,
    /// Whether a closure or a handler does more than read variables.
    pub(super) closures_act: bool,
}

impl Names {
    pub(super) fn of(body: &mut Block) -> Self {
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
            Expr::Closure { body, .. } => self.closures_act |= acts(body),
            Expr::Handle { arms, .. } => {
                self.closures_act |= arms.iter_mut().any(|arm| acts(&mut arm.body));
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

/// Whether `e` has a call.
fn acts(e: &mut Expr) -> bool {
    let mut found = matches!(
        e,
        Expr::Call { .. } | Expr::MethodCall { .. } | Expr::MethodCallExpr { .. }
    );
    fn in_part(part: Part<'_>) -> bool {
        let mut found = false;
        match part {
            Part::Expr(e) => return acts(e),
            Part::Block(b) => {
                for stmt in &mut b.stmts {
                    stmt_parts(stmt, &mut |part| found |= in_part(part));
                }
                if let Some(tail) = &mut b.tail {
                    found |= acts(tail);
                }
            }
        }
        found
    }
    expr_parts(e, &mut |part| found |= in_part(part));
    found
}

fn is_vector_method(method: &str) -> bool {
    let mut vectors = ["Vec", "Vec<str>"].into_iter();
    vectors.any(|vector| container_method_ty(vector, method).is_some())
}

/// Whether `method` of a container keeps the elements that it has.
fn keeps_elements(method: &str) -> bool {
    matches!(
        method,
        "get"
            | "get_unchecked"
            | "get_or"
            | "len"
            | "contains"
            | "has"
            | "slice"
            | "keys"
            | "values"
            | "sum"
            | "bytes"
            | "push"
            | "send"
            | "recv"
    )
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

/// The body of a loop over `vector`.
pub(super) struct LoopBody<'a> {
    pub(super) names: &'a Names,
    pub(super) types: &'a DeclaredTypes,
    /// The variables of the function.
    pub(super) vars: &'a Env,
    pub(super) vector: &'a Expr,
    pub(super) ty: Option<&'a TypeExpr>,
    /// Whether a call can change a vector that the program does not give to it: one in a table, or
    /// one that a closure captured.
    pub(super) calls_change: bool,
}

impl LoopBody<'_> {
    /// Whether `body` can change or remove an element of the vector.
    pub(super) fn changes_vector(&self, body: &mut Block) -> bool {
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
        let gets_vector = |args: &[CallArg]| args.iter().any(|a| self.can_be(&a.expr));
        match e {
            Expr::Call { callee, args, .. } => {
                self.calls_change || self.vars.contains_key(callee) || gets_vector(args)
            }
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
        if ty.is_some_and(|ty| self.types.is_container(ty)) {
            return !keeps_elements(method) && self.can_be(receiver);
        }
        let is_scalar = ty.is_some_and(|ty| self.is_scalar(ty));
        !is_scalar && (self.calls_change || self.can_be(receiver))
            || args.iter().any(|a| self.can_be(&a.expr))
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
            TypeExpr::Named(name) => match vec_elem_ty(name) {
                Some(held) => {
                    let is_same = |elem: &TypeExpr| self.word(elem) == self.word(&held);
                    elem.as_ref().is_none_or(is_same) || !self.is_scalar(&held)
                }
                None => {
                    part.parse_fn_type().is_some()
                        || name.contains('<') && self.types.is_container(part)
                }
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
