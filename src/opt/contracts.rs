//! Preconditions, checked where a call arrives, and the conditions of types, checked where a value
//! gets into a place.
//!
//! A proof of a function assumes its preconditions, and not every caller is proven to meet them. So
//! each engine checks them at the entry of the function, whoever calls it. A proof also takes the
//! condition of a type as a fact about each value of that type, so each engine checks it too.

use crate::ast::*;
use crate::opt::drop_pass::rename_free;
use crate::opt::generic_types::unlabelled;
use crate::opt::shorthand::check_places;
use crate::verify::check::Diagnostic;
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
pub(super) fn assert_parts(condition: Expr, checks: &mut Vec<Stmt>) {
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

/// The types with a condition, by name.
pub(crate) struct Refinements {
    aliases: BTreeMap<String, RefinementTypeDef>,
    /// Whether the checks are for a proof, which has its own obligations for the most places.
    pub(super) in_proof: bool,
}

impl Refinements {
    /// `None` if no type of `m` has a condition.
    fn of(m: &Module) -> Option<Self> {
        let aliases: BTreeMap<_, _> = m
            .items
            .iter()
            .filter_map(|item| match item {
                Item::TypeAlias(td) => Some((td.name.clone(), td.clone())),
                _ => None,
            })
            .collect();
        let has_condition =
            |td: &RefinementTypeDef| !matches!(td.predicate, Expr::BoolLit(true, _));
        aliases.values().any(has_condition).then_some(Refinements {
            aliases,
            in_proof: false,
        })
    }

    /// What the variable `name` of type `ty` satisfies. The condition of `type B = A where ...` can
    /// rely on the one of `A`, which comes first. A type parameter hides the alias with its name in
    /// `ty`, but not where another alias uses it.
    pub(super) fn conditions(
        &self,
        ty: &TypeExpr,
        name: &str,
        is_type_param: impl Fn(&String) -> bool,
    ) -> Vec<Expr> {
        let mut conditions = Vec::new();
        let mut ty = unlabelled(ty);
        if matches!(&ty, TypeExpr::Named(name) if is_type_param(name)) {
            return conditions;
        }
        // The checker refuses a cycle of names, but the interpreter also runs unchecked modules.
        for _ in 0..self.aliases.len() {
            let TypeExpr::Named(alias) = &ty else { break };
            let Some(alias) = self.aliases.get(alias) else {
                break;
            };
            if !matches!(alias.predicate, Expr::BoolLit(true, _)) {
                let mut condition = alias.predicate.clone();
                rename_free(&mut condition, "self", name);
                conditions.insert(0, condition);
            }
            ty = unlabelled(&alias.base_ty);
        }
        conditions
    }
}

/// Makes the condition of a refined parameter type a `requires` of the function: `i: Idx` with
/// `type Idx = u64 where self < 4` requires `i < 4`. A value that gets into another place with a
/// condition is checked there.
pub(crate) fn require_refinements(m: &mut Module) {
    let Some(refinements) = Refinements::of(m) else {
        return;
    };
    check_places(m, &refinements);
    each_fn(m, |f, type_params| {
        let is_type_param = |n: &String| type_params.contains(n) || f.type_params.contains(n);
        let conditions = f
            .params
            .iter()
            .flat_map(|p| refinements.conditions(&p.ty, &p.name, is_type_param))
            .collect::<Vec<_>>();
        f.requires.splice(0..0, conditions);
    });
}

/// `m` with a variable of the refined type at each place that `require_refinements` checks and that
/// a proof has no obligation for: an element of a `Vec<Pct>` or the value in an `Option<Pct>`.
pub(crate) fn with_places_for_proof(m: &Module) -> Option<Module> {
    Some(places_for_proof(m)?.0)
}

/// The places of `m` where a container gets elements with other conditions.
pub(crate) fn changed_elements(m: &Module) -> Vec<Diagnostic> {
    places_for_proof(m).map_or(Vec::new(), |(_, diagnostics)| diagnostics)
}

fn places_for_proof(m: &Module) -> Option<(Module, Vec<Diagnostic>)> {
    let refinements = Refinements {
        in_proof: true,
        ..Refinements::of(m)?
    };
    let mut m = m.clone();
    let diagnostics = check_places(&mut m, &refinements);
    Some((m, diagnostics))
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
