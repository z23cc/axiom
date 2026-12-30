//! Preconditions, checked where a call arrives.
//!
//! A proof of a function assumes its preconditions, and not every caller is proven to meet them. So
//! each engine checks them at the entry of the function, whoever calls it.

use crate::ast::*;
use crate::opt::drop_pass::rename_free;
use crate::opt::generic_types::unlabelled;
use std::collections::BTreeMap;

/// Turns the preconditions of each function into assertions at the start of its body.
pub(crate) fn check_at_entry(m: &mut Module) {
    require_refinements(m);
    each_fn(m, |f, _| {
        let mut checks = Vec::new();
        for condition in std::mem::take(&mut f.requires) {
            assert_parts(condition, &mut checks);
        }
        f.body.stmts.splice(0..0, checks);
    });
}

/// Asserts `a && b` as `a`, then `b`. The direct backends compute both sides of an `&&`, so they
/// refuse one where `b` can fault.
fn assert_parts(condition: Expr, checks: &mut Vec<Stmt>) {
    if let Expr::Binary {
        op: BinOp::And,
        lhs,
        rhs,
        ..
    } = condition
    {
        assert_parts(*lhs, checks);
        assert_parts(*rhs, checks);
        return;
    }
    let span = condition.span();
    let expr = Expr::Call {
        callee: "assert".into(),
        args: vec![CallArg::read(condition)],
        span,
    };
    checks.push(Stmt::ExprStmt { expr, span });
}

/// Makes the condition of a refined parameter type a `requires` of the function: `i: Idx` with
/// `type Idx = u64 where self < 4` requires `i < 4`.
pub(crate) fn require_refinements(m: &mut Module) {
    let aliases: BTreeMap<_, _> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::TypeAlias(td) => Some((td.name.clone(), td.clone())),
            _ => None,
        })
        .collect();
    if aliases.is_empty() {
        return;
    }
    each_fn(m, |f, type_params| {
        let mut conditions = Vec::new();
        for p in &f.params {
            let mut ty = unlabelled(&p.ty);
            // A type parameter hides the alias with its name here, but not where another alias uses it.
            let is_type_param = |n| type_params.contains(n) || f.type_params.contains(n);
            if matches!(&ty, TypeExpr::Named(name) if is_type_param(name)) {
                continue;
            }
            // The condition of `type B = A where ...` can rely on the one of `A`.
            let first = conditions.len();
            // The checker refuses a cycle of names, but the interpreter also runs unchecked modules.
            for _ in 0..aliases.len() {
                let TypeExpr::Named(name) = &ty else { break };
                let Some(alias) = aliases.get(name) else {
                    break;
                };
                if !matches!(alias.predicate, Expr::BoolLit(true, _)) {
                    let mut condition = alias.predicate.clone();
                    rename_free(&mut condition, "self", &p.name);
                    conditions.insert(first, condition);
                }
                ty = unlabelled(&alias.base_ty);
            }
        }
        f.requires.splice(0..0, conditions);
    });
}

/// Visits functions and methods, with the type parameters of the `impl` around a method.
fn each_fn(m: &mut Module, mut visit: impl FnMut(&mut FnDef, &[String])) {
    for item in &mut m.items {
        match item {
            Item::Fn(f) => visit(f, &[]),
            Item::Impl(i) => {
                for f in &mut i.methods {
                    visit(f, &i.type_params);
                }
            }
            _ => {}
        }
    }
}
