//! Whether the body of `for x in v` can change an element of `v`. After `let w = v` both names
//! stand for one vector, so a change through any name that can stand for `v` counts.

use super::closures::free_vars;
use super::*;
use crate::opt::egraph::{collect_expr_mutated_vars, collect_loop_mutated_vars, MutatedVars};
use crate::opt::generic_fns::Env;
use crate::opt::walk::{expr_parts, stmt_parts, Part};
use crate::verify::expr_ty::{vec_elem_ty, DeclaredTypes};

/// What a function does with its variables.
#[derive(Default)]
pub(super) struct Names {
    made: BTreeSet<String>,
    /// The ones that are used as a value, which can give it another name.
    used: BTreeSet<String>,
    /// What the closures use that change anything in place.
    in_closures: BTreeSet<String>,
    pub(super) closures_change: bool,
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
            Expr::Closure { params, body, .. } => {
                let mut changes = Changes::default();
                collect_expr_mutated_vars(body, &mut changes);
                if changes.in_place {
                    self.closures_change = true;
                    self.in_closures.extend(free_vars(params, body));
                }
            }
            _ => {}
        }
        expr_parts(e, &mut |part| self.part(part));
    }

    /// Whether no other name can stand for the vector `name`.
    fn is_only_name(&self, name: &str) -> bool {
        self.made.contains(name) && !self.used.contains(name)
    }

    /// Whether `body` can change or remove an element of `vector`, which has the type `ty`. `vars`
    /// has the variables of the function.
    pub(super) fn can_replace(
        &self,
        (body, closures_change): (&Block, bool),
        (vector, ty): (&Expr, Option<&TypeExpr>),
        vars: &Env,
        types: &DeclaredTypes,
    ) -> bool {
        let mut changes = Changes::default();
        collect_loop_mutated_vars(body, &mut changes);
        changes.elements.extend(self.in_closures.iter().cloned());
        if !changes.elements.is_disjoint(&free_vars(&[], vector)) {
            return true;
        }
        if matches!(vector, Expr::Var(name, _) if self.is_only_name(name)) {
            return false;
        }
        // A function that gets the vector can give it another name and change it.
        let mut others = changes.elements.iter().chain(&changes.used);
        others.any(|name| {
            !self.is_only_name(name)
                && (vars.get(name)).is_some_and(|held| can_hold(held.as_ref(), ty, types))
        }) || closures_change && changes.called.iter().any(|name| vars.contains_key(name))
    }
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

/// Whether a value of the type `ty` can be a `vector`, or can have one in it.
fn can_hold(ty: Option<&TypeExpr>, vector: Option<&TypeExpr>, types: &DeclaredTypes) -> bool {
    let (Some(ty), Some(TypeExpr::Named(vector))) = (ty, vector.map(|ty| types.resolve(ty))) else {
        return true;
    };
    let is_scalar = |ty: &TypeExpr| {
        matches!(
            types.resolve(ty),
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str
        )
    };
    types.has_part(ty, &|part| match part {
        TypeExpr::Named(name) => match vec_elem_ty(name) {
            Some(elem) => vec_elem_ty(vector).is_none_or(|e| e == elem) || !is_scalar(&elem),
            None => name.contains('<') && types.is_container(part),
        },
        _ => false,
    })
}

#[derive(Default)]
struct Changes {
    in_place: bool,
    /// The variables that can lose an element or get another value for one.
    elements: BTreeSet<String>,
    used: BTreeSet<String>,
    called: BTreeSet<String>,
}

impl MutatedVars for Changes {
    fn rebound(&mut self, _name: &str) {}

    fn changed_in_place(&mut self, name: &str) {
        self.in_place = true;
        self.elements.insert(name.to_string());
    }

    fn pushed(&mut self, _name: &str) {
        self.in_place = true;
    }

    fn called(&mut self, callee: &str, _args: &[CallArg]) {
        self.called.insert(callee.to_string());
    }

    fn used(&mut self, name: &str) {
        self.used.insert(name.to_string());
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
