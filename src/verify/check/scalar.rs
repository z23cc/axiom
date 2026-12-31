//! Session-only reuse. A scalar leaf has no calls, effects, holes, ownership
//! transfers or references outside its own parameters.
use super::*;

fn scalar(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool)
}

fn plain(f: &FnDef) -> bool {
    f.type_params.is_empty()
        && f.type_bounds.is_empty()
        && f.uses.is_empty()
        && f.fails.is_empty()
        && f.requires.is_empty()
        && f.ensures.is_empty()
        && f.ensures_bind.is_none()
        && f.decreases.is_none()
        && scalar(&f.ret_ty)
        && f.params
            .iter()
            .all(|p| p.mode == ParamMode::Read && scalar(&p.ty))
}

// Binding checks depend on declarations such as tables, effects and refinements.
// Restrict both sides to the same ordered set of ordinary scalar functions.
pub(super) fn compatible(old: &Module, new: &Module) -> bool {
    old.items.len() == new.items.len() && old.items.iter().zip(&new.items).all(|(a,b)| {
        matches!((a,b), (Item::Fn(x), Item::Fn(y)) if x.name == y.name && plain(x) && plain(y))
    })
}

fn closed(expr: &Expr, params: &[Param]) -> bool {
    match expr {
        Expr::IntLit(..) | Expr::BoolLit(..) => true,
        Expr::Var(name, _) => params.iter().any(|p| &p.name == name),
        Expr::Unary { expr, .. } => closed(expr, params),
        Expr::Binary { lhs, rhs, .. } => closed(lhs, params) && closed(rhs, params),
        _ => false,
    }
}

pub(super) fn reusable(old: &Module, index: usize, f: &FnDef) -> bool {
    matches!(old.items.get(index), Some(Item::Fn(previous)) if previous == f)
        && f.body.stmts.is_empty()
        && f.body.tail.as_deref().is_some_and(|e| closed(e, &f.params))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(code: &str) -> Module {
        crate::parser::parse_module(&format!("module app\n{code}")).unwrap()
    }

    #[test]
    fn only_unchanged_closed_leaves_qualify() {
        let old = module(
            "fn fee(x: u64) -> u64 { (x + 1) * x }
fn caller(x: u64) -> u64 { fee(x) }
fn pending() -> u64 { ?todo }
fn other() -> u64 { 1 }",
        );
        let mut new = old.clone();
        new.items[3] = module("fn other() -> u64 { 2 }").items.remove(0);
        assert!(compatible(&old, &new));
        let hits: Vec<_> = new
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let Item::Fn(f) = item else { unreachable!() };
                reusable(&old, i, f).then_some(f.name.as_str())
            })
            .collect();
        assert_eq!(hits, ["fee"]);
        new.items.swap(0, 1);
        assert!(!compatible(&old, &new));
        let contract = module("fn test_value() -> u64 ensures |r| { r == 1 } { 1 }");
        assert!(!compatible(&contract, &contract));
    }

    #[test]
    fn warm_checks_match_cold_diagnostics_and_hole_positions() {
        let source = |tail: &str| {
            module(&format!(
                "fn keep(x: u64) -> u64 {{ x + 1 }}
fn other(x: u64) -> u64 {{ {tail} }}
fn pending() -> u64 {{ ? }}"
            ))
        };
        let old = source("x");
        assert!(!check_module(&old).has_errors());
        for tail in [
            "x * 3",
            "true",
            "x + true",
            "missing(x)",
            "keep(x)",
            "?",
            "keep(true)",
        ] {
            let new = source(tail);
            let warm = check_edit(&new, Some(&old)).0;
            let cold = check_module(&new);
            assert_eq!(format!("{warm:?}"), format!("{cold:?}"), "{tail}");
        }
    }
}
