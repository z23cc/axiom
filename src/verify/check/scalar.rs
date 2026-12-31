//! Session-only reuse for scalar expressions and direct calls under stable signatures.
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
// A scalar call observes its target's interface,
// not the implementation. Proof dependencies are still checked separately.
fn same_interface(a: &FnDef, b: &FnDef) -> bool {
    a.name == b.name
        && a.origin_module == b.origin_module
        && a.is_priv == b.is_priv
        && a.tier == b.tier
        && a.reactive == b.reactive
        && a.memo == b.memo
        && a.fast_math == b.fast_math
        && a.ret_ty == b.ret_ty
        && a.params.len() == b.params.len()
        && a.params
            .iter()
            .zip(&b.params)
            .all(|(x, y)| x.name == y.name && x.ty == y.ty)
        && plain(a)
        && plain(b)
}

pub(super) fn compatible(old: &Module, new: &Module) -> bool {
    old.items.len() == new.items.len()
        && old.items.iter().zip(&new.items).all(|(a, b)| match (a, b) {
            (Item::Fn(x), Item::Fn(y)) => {
                // Non-scalar declarations still reserve names, but neither they
                // nor their direct callers can skip checking.
                same_interface(x, y) || (x.name == y.name && !plain(x) && !plain(y))
            }
            _ => a == b,
        })
}

type Functions<'a> = BTreeMap<String, &'a FnDef>;

// A preceding edit can shift every span. Compare the supported syntax directly
// and leave anything else, including a changed argument, to the full checker.
fn same_expr(a: &Expr, b: &Expr, bound: &dyn Fn(&str) -> bool, functions: &Functions<'_>) -> bool {
    use Expr::*;
    let same = |x: &Expr, y: &Expr| same_expr(x, y, bound, functions);
    match (a, b) {
        (IntLit(x, _), IntLit(y, _)) => x == y,
        (BoolLit(x, _), BoolLit(y, _)) => x == y,
        (Var(x, _), Var(y, _)) => x == y && bound(x),
        (
            Unary { op, expr, .. },
            Unary {
                op: next,
                expr: other,
                ..
            },
        ) => op == next && same(expr, other),
        (
            Binary { op, lhs, rhs, .. },
            Binary {
                op: next,
                lhs: l,
                rhs: r,
                ..
            },
        ) => op == next && same(lhs, l) && same(rhs, r),
        (
            IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            },
            IfExpr {
                cond: next,
                then_blk: yes,
                else_blk: no,
                ..
            },
        ) => {
            same(cond, next)
                && compare_block(then_blk, yes, bound, functions) == Reuse::Whole
                && compare_block(else_blk, no, bound, functions) == Reuse::Whole
        }
        (
            Call { callee, args, .. },
            Call {
                callee: target,
                args: other,
                ..
            },
        ) => {
            callee == target
                && !names::BUILT_IN.contains(&callee.as_str())
                && functions.get(callee).is_some_and(|target| plain(target))
                && args.len() == other.len()
                && args.iter().zip(other).all(|(x, y)| {
                    x.mode == ParamMode::Read && y.mode == ParamMode::Read && same(&x.expr, &y.expr)
                })
        }
        _ => false,
    }
}

fn binding(stmt: &Stmt) -> Option<(&str, Option<&TypeExpr>, &Expr)> {
    match stmt {
        Stmt::Let {
            mutable: false,
            name,
            ty,
            value,
            ..
        } if ty.as_ref().is_none_or(scalar) => Some((name, ty.as_ref(), value)),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reuse {
    Whole,
    Prefix(usize),
}

fn compare_block(
    a: &Block,
    b: &Block,
    outer: &dyn Fn(&str) -> bool,
    functions: &Functions<'_>,
) -> Reuse {
    // An inferred binding can qualify for whole-body reuse, but its type
    // isn't available to rebuild the environment for a changed suffix.
    let mut prefix = 0;
    let mut locals = BTreeSet::new();
    for (i, (left, right)) in a.stmts.iter().zip(&b.stmts).enumerate() {
        let (Some((name, ty, value)), Some((other, annotation, init))) =
            (binding(left), binding(right))
        else {
            return Reuse::Prefix(prefix);
        };
        // A binding enters scope only after its initializer. Each branch
        // inherits the enclosing names without sharing its own declarations.
        let bound = |key: &str| locals.contains(key) || outer(key);
        if name != other || ty != annotation || !same_expr(value, init, &bound, functions) {
            return Reuse::Prefix(prefix);
        }
        if i == prefix && ty.is_some() {
            prefix += 1;
        }
        locals.insert(name);
    }
    if a.stmts.len() == b.stmts.len()
        && a.tail
            .as_deref()
            .zip(b.tail.as_deref())
            .is_some_and(|(x, y)| {
                same_expr(x, y, &|key| locals.contains(key) || outer(key), functions)
            })
    {
        Reuse::Whole
    } else {
        Reuse::Prefix(prefix)
    }
}

pub(super) fn reusable(old: &Module, index: usize, f: &FnDef, functions: &Functions<'_>) -> Reuse {
    let Some(Item::Fn(previous)) = old.items.get(index) else {
        return Reuse::Prefix(0);
    };
    if !plain(f) {
        return Reuse::Prefix(0);
    }
    compare_block(
        &previous.body,
        &f.body,
        &|name| f.params.iter().any(|p| p.name == name),
        functions,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(code: &str) -> Module {
        crate::parser::parse_module(&format!("module app\n{code}")).unwrap()
    }

    fn hits(old: &Module, new: &Module) -> Vec<String> {
        assert!(compatible(old, new));
        let functions: Functions<'_> = new
            .items
            .iter()
            .filter_map(|item| {
                let Item::Fn(f) = item else { return None };
                Some((f.name.clone(), f))
            })
            .collect();
        new.items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let Item::Fn(f) = item else { return None };
                (reusable(old, i, f, &functions) == Reuse::Whole).then(|| f.name.clone())
            })
            .collect()
    }

    #[test]
    fn shifted_callers_reuse_only_identical_calls_and_arguments() {
        let graph = |value: &str, call: &str| {
            module(&format!(
                "fn fee(x: u64) -> u64 {{ {value} }}
fn caller(x: u64) -> u64 {{ {call} }}
fn top(x: u64) -> u64 {{ caller(x) }}
fn pending() -> u64 {{ ?todo }}"
            ))
        };
        let old = graph("x", "fee(fee(x + 1))");
        assert!(!check_module(&old).has_errors());
        for (call, unchanged) in [
            ("fee(fee(x + 1))", true),
            ("fee(fee(x - 1))", false),
            ("fee(fee(x + 2))", false),
            ("fee(fee(true))", false),
            ("fee(fee())", false),
            ("fee(other(x))", false),
            ("let y = missing(); fee(fee(x + 1))", false),
        ] {
            let new = graph("x * 10", call);
            let expected = if unchanged {
                vec!["caller", "top"]
            } else {
                vec!["top"]
            };
            assert_eq!(hits(&old, &new), expected, "{call}");
            let warm = check_edit(&new, Some(&old)).0;
            assert_eq!(
                format!("{warm:?}"),
                format!("{:?}", check_module(&new)),
                "{call}"
            );
        }
    }

    #[test]
    fn callee_interface_changes_recheck_unchanged_callers() {
        let graph = |decl: &str| module(&format!("fn caller() -> u64 {{ fee(1) }}\n{decl}"));
        let old = graph("fn fee(x: u64) -> u64 { x }");
        assert!(!check_module(&old).has_errors());
        for decl in [
            "fn fee(x: bool) -> u64 { 1 }",
            "fn fee(x: u64) -> bool { true }",
            "fn fee() -> u64 { 1 }",
            "fn renamed(x: u64) -> u64 { x }",
        ] {
            let new = graph(decl);
            assert!(!compatible(&old, &new));
            let warm = check_edit(&new, Some(&old)).0;
            assert!(warm.has_errors(), "{decl}");
            assert_eq!(format!("{warm:?}"), format!("{:?}", check_module(&new)));
        }
        let new = graph("fn fee(x: u64) -> u64 ensures |r| { r == x } { x }");
        assert!(!compatible(&old, &new));
    }

    #[test]
    fn scalar_leaves_and_callers_qualify_but_holes_and_edits_do_not() {
        let old = module(
            "fn fee(x: u64) -> u64 { (x + 1) * x }
fn caller(x: u64) -> u64 { fee(x) }
fn pending() -> u64 { ?todo }
fn other() -> u64 { 1 }",
        );
        let mut new = old.clone();
        new.items[3] = module("fn other() -> u64 { 2 }").items.remove(0);
        assert!(compatible(&old, &new));
        assert_eq!(hits(&old, &new), ["fee", "caller"]);
        new.items.swap(0, 1);
        assert!(!compatible(&old, &new));
        let contract = module("fn test_value() -> u64 ensures |r| { r == 1 } { 1 }");
        assert!(hits(&contract, &contract).is_empty());
    }

    #[test]
    fn mixed_modules_recheck_non_scalar_targets_even_in_nested_arguments() {
        let graph = |value: &str| {
            module(&format!(
                r#"struct Price {{ amount: u64 }}
test "keep" {{ assert_eq(keep(1), 1); }}
fn fee(x: u64) -> u64 {{ {value} }}
fn keep(x: u64) -> u64 ensures |r| {{ r == x }} {{ x }}
fn id<T>(x: T) -> T {{ x }}
fn quote(x: u64) -> u64 {{ fee(fee(x)) }}
fn constrained(x: u64) -> u64 {{ fee(keep(x)) }}
fn generic(x: u64) -> u64 {{ id(x) }}
fn pending() -> u64 {{ ?todo }}"#
            ))
        };
        let old = graph("x");
        assert!(!check_module(&old).has_errors());
        for value in ["x + 100", "true", "keep(false)"] {
            let new = graph(value);
            assert_eq!(hits(&old, &new), ["quote"]);
            let warm = check_edit(&new, Some(&old)).0;
            assert_eq!(format!("{warm:?}"), format!("{:?}", check_module(&new)));
        }
    }

    #[test]
    fn refinement_changes_can_reserve_an_unchanged_parameter() {
        let graph = |predicate: &str| {
            module(&format!(
                "type A = u64 where {predicate};
fn g(x: u64) -> bool {{ x > 0 }}
fn f(g: u64) -> u64 {{ g }}"
            ))
        };
        let old = graph("true");
        let new = graph("g(self)");
        assert!(!check_module(&old).has_errors());
        assert!(!compatible(&old, &new));
        let warm = check_edit(&new, Some(&old)).0;
        assert!(
            warm.diagnostics
                .iter()
                .any(|d| d.code.ends_with("RESERVED_SYMBOL"))
        );
        assert_eq!(format!("{warm:?}"), format!("{:?}", check_module(&new)));
    }

    #[test]
    fn shifted_blocks_reuse_only_identical_scoped_bindings_and_branches() {
        let graph = |fee: &str, body: &str| {
            module(&format!(
                "fn fee(x: u64) -> u64 {{ {fee} }}
fn quote(x: u64) -> u64 {{ {body} }}
fn pending() -> u64 {{ ? }}"
            ))
        };
        let body = "let a: u64 = fee(x); let b = if a > 1 { let c = a + 1; c } else { let c = x; c }; if b > x { fee(b) } else { x }";
        let old = graph("x", body);
        assert!(!check_module(&old).has_errors());
        let shifted = graph("x + 1234", body);
        assert_eq!(hits(&old, &shifted), ["quote"]);
        for (from, to) in [
            ("a: u64", "a: bool"),
            ("a: u64", "a"),
            ("fee(x)", "fee(true)"),
            ("a > 1", "a"),
            ("a + 1", "a + 2"),
            ("let c = x; c", "c"),
            ("let c = x; c", "let d = x; d"),
            ("fee(b)", "false"),
            ("else { x }", "else { ? }"),
        ] {
            let new = graph("x + 1234", &body.replace(from, to));
            assert!(hits(&old, &new).is_empty(), "{to}");
            let warm = check_edit(&new, Some(&old)).0;
            assert_eq!(
                format!("{warm:?}"),
                format!("{:?}", check_module(&new)),
                "{to}"
            );
        }
    }

    #[test]
    fn unsupported_subtrees_never_qualify_even_when_unchanged() {
        for body in [
            "let mut a = x; a",
            "let a = ?named; x",
            "let a = keep(x); a",
            "if x > 0 { x } else { keep(x) }",
            "if keep(x) > 0 { x } else { x }",
            "if x > 0 { let a = ?named; x } else { x }",
        ] {
            let m = module(&format!(
                "fn keep(x: u64) -> u64 ensures |r| {{ r == x }} {{ x }}
fn quote(x: u64) -> u64 {{ {body} }}"
            ));
            assert!(hits(&m, &m).is_empty(), "{body}");
        }
    }

    #[test]
    fn typed_prefix_stops_at_the_first_change_and_replays_scope() {
        let source = |body: &str| module(&format!("fn total(n: u64) -> u64 {{ {body} }}"));
        let old = source("let a: u64 = n + 1; let b: u64 = a + 2; b");
        assert!(!check_module(&old).has_errors());
        for (body, count) in [
            ("let a: u64 = n + 1; let b: u64 = a + 2; b + true", 2),
            ("let a: u64 = n + 1; let b: u64 = a + 2; let c = b; c", 2),
            ("let a: u64 = n + 1; let b: u64 = a + 2; ?", 2),
            ("let a: u64 = n + 1; let b: u64 = a + true; b", 1),
            ("let a: u64 = n + 1; let b: bool = a + 2; b", 1),
            ("let a: u64 = n + 1; b", 1),
            ("let a: u64 = n + 1; a = 4; a", 1),
            ("let a: u64 = n + 2; let b: u64 = a + 2; b", 0),
        ] {
            let new = source(&format!("\n    {body}"));
            let Item::Fn(f) = &new.items[0] else {
                unreachable!()
            };
            assert_eq!(
                reusable(&old, 0, f, &Functions::new()),
                Reuse::Prefix(count),
                "{body}"
            );
            let warm = check_edit(&new, Some(&old)).0;
            let cold = check_module(&new);
            assert_eq!(format!("{warm:?}"), format!("{cold:?}"), "{body}");
        }
        let old = source("let a = n; let b: u64 = a; b");
        let new = source("let a = n; let b: u64 = a; b + 1");
        let Item::Fn(f) = &new.items[0] else {
            unreachable!()
        };
        assert_eq!(reusable(&old, 0, f, &Functions::new()), Reuse::Prefix(0));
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
