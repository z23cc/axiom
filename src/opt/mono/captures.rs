//! What a closure captures. It takes the values of its variables where it is made, but the lowered
//! code reads them where it runs. So a variable that something changes until then gets a second
//! variable for the closure, with the value from before.

use super::closures::CLOSURE_HELPER;
use super::*;
use crate::opt::concurrent::collect_free_vars_expr;
use crate::opt::drop_pass::rename_free;
use crate::opt::egraph::{
    collect_expr_mutated_vars, collect_loop_mutated_vars, collect_stmt_mutated_vars, MutatedVars,
};
use crate::opt::walk::{each_expr, expr_parts, Part};
use crate::verify::expr_ty::{DeclaredTypes, VarTy};

/// The parameters and the body of a closure, and where it stands.
pub(super) type ClosureParts<'c> = (&'c [String], &'c mut Expr, Span);

/// The names that the closure with these `params` and this `body` uses. What it calls can be a
/// variable that holds one of several closures.
pub(super) fn free_vars(params: &[String], body: &Expr) -> BTreeSet<String> {
    let bound = params.iter().cloned().collect();
    let mut used = BTreeSet::new();
    collect_free_vars_expr(body, &bound, &mut used);
    let plain = |name: String| match name.strip_prefix("fn:") {
        Some(callee) => callee.to_string(),
        None => name,
    };
    used.into_iter().map(plain).collect()
}

/// The last statement of a block that changes each variable, for a block that makes closures. The
/// tail of the block comes after the statements.
#[derive(Default)]
pub(super) struct LastChanges {
    at: usize,
    rebound: BTreeMap<String, usize>,
    in_place: BTreeMap<String, usize>,
}

impl LastChanges {
    pub(super) fn of(blk: &Block) -> Self {
        let mut changes = LastChanges::default();
        let makes_closure = |stmt: &Stmt| {
            matches!(
                stmt,
                Stmt::Let {
                    value: Expr::Closure { .. },
                    ..
                }
            )
        };
        if blk.stmts.iter().any(makes_closure) {
            for stmt in &blk.stmts {
                collect_stmt_mutated_vars(stmt, &mut changes);
                changes.at += 1;
            }
            if let Some(tail) = &blk.tail {
                collect_expr_mutated_vars(tail, &mut changes);
            }
        }
        changes
    }

    /// The changes that `code` makes after a closure.
    pub(super) fn later<'e>(code: impl IntoIterator<Item = &'e Expr>) -> Self {
        let mut changes = LastChanges {
            at: 1,
            ..LastChanges::default()
        };
        for e in code {
            collect_expr_mutated_vars(e, &mut changes);
        }
        changes
    }

    /// Whether one of these changes gives another value to the variable of `param`.
    pub(super) fn rebinds(&self, param: &Param) -> bool {
        self.rebound.contains_key(&param.name)
    }

    /// Whether `code` changes a value in place, such as a vector.
    pub(super) fn has_change_in_place(code: &Expr) -> bool {
        !Self::later([code]).in_place.is_empty()
    }

    /// The changes in the body of a loop.
    pub(super) fn in_loop(body: &Block) -> Self {
        let mut changes = LastChanges {
            at: 1,
            ..LastChanges::default()
        };
        collect_loop_mutated_vars(body, &mut changes);
        changes
    }

    /// Whether a statement after `at` gives another value to the variable `name` of type `ty`. A
    /// container that changes in place is the same value.
    fn change(&self, at: usize, name: &str, ty: Option<&TypeExpr>, types: &DeclaredTypes) -> bool {
        let is_after = |last: &BTreeMap<String, usize>| last.get(name).is_some_and(|&n| n > at);
        let is_value = !ty.is_some_and(|ty| types.is_container(ty));
        is_after(&self.rebound) || (is_value && is_after(&self.in_place))
    }

    /// Whether these changes, which come after a closure, give another value to `name`.
    pub(super) fn after_all(
        &self,
        name: &str,
        types: &DeclaredTypes,
        vars: &dyn Fn(&str) -> VarTy,
    ) -> bool {
        vars(name).is_some_and(|ty| self.change(0, name, ty.as_ref(), types))
    }
}

impl MutatedVars for LastChanges {
    fn rebound(&mut self, name: &str) {
        self.rebound.insert(name.to_string(), self.at);
    }

    fn changed_in_place(&mut self, name: &str) {
        self.in_place.insert(name.to_string(), self.at);
    }
}

/// Makes the variables that the closure needs for what `changes` can change after statement `at`,
/// and lets its body read these. Everyone sees a change in place of a container, so a container
/// needs one only if its variable gets another container.
pub(super) fn keep_values(
    (params, body, span): ClosureParts<'_>,
    (at, changes): (usize, &LastChanges),
    types: &DeclaredTypes,
    vars: &dyn Fn(&str) -> VarTy,
) -> Vec<Stmt> {
    let mut kept = Vec::new();
    for name in free_vars(params, body) {
        let Some(ty) = vars(&name) else { continue };
        if !changes.change(at, &name, ty.as_ref(), types) {
            continue;
        }
        let own_name = |of: &str| format!("$captured_{}_{of}", span.start);
        let mut keep = |name: String, ty: Option<TypeExpr>, value: Expr| {
            kept.push(Stmt::Let {
                mutable: false,
                name,
                ty,
                value,
                span,
            });
        };
        let mut read = body.clone();
        let parts = take_parts(&mut read, &name, types, vars, &own_name);
        if free_vars(params, &read).contains(&name) {
            rename_free(body, &name, &own_name(&name));
            keep(own_name(&name), ty, Expr::Var(name.clone(), span));
        } else {
            *body = read;
            for (name, (ty, part)) in parts {
                keep(name, Some(ty), part);
            }
        }
    }
    kept
}

/// Replaces the fields of `name` that `body` reads and that are plain values by variables. A second
/// name for all of `name` would keep it alive, if it owns something.
fn take_parts(
    body: &mut Expr,
    name: &str,
    types: &DeclaredTypes,
    vars: &dyn Fn(&str) -> VarTy,
    own_name: &dyn Fn(&str) -> String,
) -> BTreeMap<String, (TypeExpr, Expr)> {
    fn path(e: &Expr, of: &str) -> Option<String> {
        match e {
            Expr::Var(name, _) if name == of => Some(name.clone()),
            Expr::FieldAccess { expr, field, .. } => Some(format!("{}${field}", path(expr, of)?)),
            _ => None,
        }
    }
    let mut parts = BTreeMap::new();
    let mut take = |e: &mut Expr| {
        let Some(path) = path(e, name) else {
            return true;
        };
        let plain = |ty: &TypeExpr| match types.resolve(ty) {
            TypeExpr::Named(_)
            | TypeExpr::Typestate(..)
            | TypeExpr::Union(_)
            | TypeExpr::Fn { .. } => None,
            plain => Some(plain.clone()),
        };
        let ty = types.expr_ty(e, vars).as_ref().and_then(plain);
        if let (Some(ty), Expr::FieldAccess { span, .. }) = (ty, &*e) {
            let part = Expr::Var(own_name(&path), *span);
            parts.insert(own_name(&path), (ty, std::mem::replace(e, part)));
        }
        false
    };
    let unit = Expr::UnitLit(body.span());
    let mut block = Block {
        stmts: Vec::new(),
        span: body.span(),
        tail: Some(Box::new(std::mem::replace(body, unit))),
    };
    each_expr(&mut block, &mut take);
    if let Some(tail) = block.tail {
        *body = *tail;
    }
    parts
}

/// Whether the closure with these `params` and this `body` cannot run in the place of a call: it
/// has a `return` of its own, or gives another value to its copy of a variable.
pub(super) fn needs_function(
    params: &[String],
    body: &Expr,
    types: &DeclaredTypes,
    vars: &dyn Fn(&str) -> VarTy,
) -> bool {
    // This function has its own copies already.
    if matches!(body, Expr::Call { callee, .. } if callee.starts_with(CLOSURE_HELPER)) {
        return false;
    }
    let mut block = Block {
        stmts: Vec::new(),
        tail: Some(Box::new(body.clone())),
        span: body.span(),
    };
    let changes = LastChanges::in_loop(&block);
    let mut captured = free_vars(params, body).into_iter();
    if captured.any(|name| changes.after_all(&name, types, vars)) {
        return true;
    }
    has_return(&mut block)
}

fn has_return(b: &mut Block) -> bool {
    let mut found = false;
    for stmt in &mut b.stmts {
        found |= matches!(stmt, Stmt::Return { .. });
        crate::opt::walk::stmt_parts(stmt, &mut |part| found |= returns(part));
    }
    if let Some(tail) = &mut b.tail {
        found |= returns(Part::Expr(tail));
    }
    found
}

fn returns(part: Part<'_>) -> bool {
    match part {
        Part::Block(b) => has_return(b),
        Part::Expr(Expr::Closure { .. }) => false,
        Part::Expr(e) => {
            let mut found = false;
            expr_parts(e, &mut |part| found |= returns(part));
            found
        }
    }
}
