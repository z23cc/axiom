//! The statements that one source statement became. A pass that writes several statements for one
//! tells the drop pass here, so that the temporaries in them live until the last one ends. A group
//! in which nothing can live longer than its own statement gets no markers, and then no other pass
//! has to know about it.

use super::*;
use crate::opt::operands::{is_constant, is_place, only_reads};
use crate::verify::expr_ty::VarTy;

const STATEMENT: &str = "$statement";
/// The part of a statement that is the expansion of a `for`.
const FOR: &str = "$statement_for";

/// What a group is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::opt) enum Group {
    /// The parts of a statement. What the variables own lives as long as the block.
    Statement,
    /// The parts of the value of a block, up to its end.
    Tail,
    /// The variables for the container of a `for`, then the loop. All that these variables own is a
    /// temporary of the `for`, and ends with it.
    For,
}

/// The types that the code around a group knows. A type that it does not know counts as one that
/// owns something.
#[derive(Clone, Copy)]
pub(in crate::opt) struct Known<'k> {
    pub(in crate::opt) types: &'k DeclaredTypes,
    pub(in crate::opt) vars: &'k dyn Fn(&str) -> VarTy,
}

/// Makes a group of the statements in `out` from `from` on. Returns the number of statements that it
/// put in front of them.
pub(in crate::opt) fn group(
    out: &mut Vec<Stmt>,
    from: usize,
    kind: Group,
    span: Span,
    known: Known,
) -> usize {
    let stmts = &out[from..];
    // The end of the group is also the end of its last statement.
    let before = match kind {
        Group::Tail => stmts,
        Group::Statement | Group::For => &stmts[..stmts.len().saturating_sub(1)],
    };
    // One group in another ends at the same place, but not in front of the value of a block.
    let is_grouped = kind != Group::Tail && is_one_group(stmts);
    if is_grouped || !can_outlive(before, kind == Group::For, known) {
        return 0;
    }
    let name = match kind {
        Group::For => FOR,
        Group::Statement | Group::Tail => STATEMENT,
    };
    out.insert(from, boundary(name, true, span));
    if kind != Group::Tail {
        out.push(boundary(name, false, span));
    }
    1
}

/// Makes `e` run `stmts` first, which a pass took out of it. They stay a part of the source
/// statement of `e`, so what they own ends with it. No pass writes them to the block around `e`.
pub(in crate::opt) fn run_before(mut stmts: Vec<Stmt>, e: &mut Expr, known: Known) {
    if stmts.is_empty() {
        return;
    }
    let span = e.span();
    let value = std::mem::replace(e, Expr::UnitLit(span));
    if can_outlive(&stmts, true, known) {
        stmts.insert(0, boundary(STATEMENT, true, span));
    }
    *e = value.in_block(stmts);
}

/// The parser evaluates tuple fields into temporaries before introducing the user's bindings. Only
/// the field evaluations share a group. The key and the value of a checked `v[key] += value` are the
/// same.
pub(in crate::opt) fn group_statement_parts(stmts: &mut Vec<Stmt>) {
    fn part(stmt: &Stmt) -> Option<(u64, Span)> {
        let Stmt::Let { name, span, .. } = stmt else {
            return None;
        };
        if crate::opt::shorthand::is_compound_part(name) {
            return Some((0, *span));
        }
        let (id, _) = name.strip_prefix("__tup_")?.rsplit_once('_')?;
        Some((id.parse().ok()?, *span))
    }
    let Some(first) = stmts.iter().position(|s| part(s).is_some()) else {
        return;
    };
    let mut rest = stmts.split_off(first).into_iter().peekable();
    while let Some(stmt) = rest.next() {
        let Some((id, span)) = part(&stmt) else {
            stmts.push(stmt);
            continue;
        };
        let from = stmts.len();
        stmts.push(stmt);
        while rest.peek().and_then(part) == Some((id, span)) {
            stmts.push(rest.next().unwrap());
        }
        group_untyped(stmts, from, Group::Statement, span);
    }
}

/// `group` for a pass that runs before the variables have types.
pub(in crate::opt) fn group_untyped(
    out: &mut Vec<Stmt>,
    from: usize,
    kind: Group,
    span: Span,
) -> usize {
    let known = Known {
        types: &DeclaredTypes::default(),
        vars: &|_| Some(None),
    };
    group(out, from, kind, span, known)
}

/// A binding is inert until drop insertion consumes it, even after copying or alpha renaming.
/// An open group at the end of a block includes its tail.
fn boundary(name: &str, start: bool, span: Span) -> Stmt {
    Stmt::Let {
        mutable: false,
        name: name.into(),
        ty: None,
        value: Expr::BoolLit(start, span),
        span,
    }
}

/// Whether `stmt` is the start or the end of a group.
pub(in crate::opt) fn marker(stmt: &Stmt) -> Option<bool> {
    match stmt {
        Stmt::Let {
            name,
            value: Expr::BoolLit(start, _),
            ..
        } if name.contains(STATEMENT) => Some(*start),
        _ => None,
    }
}

/// Whether a marker is one of a `Group::For`.
pub(super) fn is_for_marker(stmt: &Stmt) -> bool {
    matches!(stmt, Stmt::Let { name, .. } if name.contains(FOR))
}

/// Whether the first marker in `stmts` starts a group that the last one ends.
fn is_one_group(stmts: &[Stmt]) -> bool {
    let mut open = 0usize;
    for (nth, stmt) in stmts.iter().enumerate() {
        match marker(stmt) {
            Some(true) => open += 1,
            Some(false) => open = open.saturating_sub(1),
            None => {}
        }
        if open == 0 {
            return nth > 0 && nth + 1 == stmts.len();
        }
    }
    false
}

/// Whether one of `stmts` can make something that has to stay alive after it: a temporary, or with
/// `variables` also what a variable owns.
fn can_outlive(stmts: &[Stmt], variables: bool, known: Known) -> bool {
    let made: Env = (stmts.iter())
        .filter_map(|stmt| match stmt {
            Stmt::Let { name, ty, .. } => Some((name.clone(), ty.clone())),
            _ => None,
        })
        .collect();
    let vars = |name: &str| made.get(name).cloned().or_else(|| (known.vars)(name));
    let is_number = |ty: &TypeExpr| {
        matches!(
            known.types.resolve(ty),
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
        )
    };
    let gives_number = |e: &Expr| {
        is_constant(e) || (known.types.expr_ty(e, &vars)).is_some_and(|ty| is_number(&ty))
    };
    let is_container =
        |name: &str| matches!(vars(name), Some(Some(ty)) if known.types.is_container(&ty));
    let reads = |e: &Expr| only_reads(e, &is_container);
    // A call that gets only numbers has no temporary. Its result belongs to who reads it.
    let has_no_temp = |e: &Expr| {
        let is_plain = |e: &Expr| gives_number(e) && reads(e);
        reads(e)
            || match e {
                Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                    (args.iter()).all(|arg| arg.mode == ParamMode::Read && is_plain(&arg.expr))
                }
                Expr::MethodCallExpr { receiver, args, .. } => {
                    is_place(receiver)
                        && (args.iter())
                            .all(|arg| arg.mode == ParamMode::Read && is_plain(&arg.expr))
                }
                Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                    fields.iter().all(|(_, e)| is_plain(e))
                }
                _ => false,
            }
    };
    !stmts.iter().all(|stmt| match stmt {
        Stmt::Let { ty, value, .. } => {
            marker(stmt).is_some()
                || has_no_temp(value)
                    && (!variables
                        || ty.as_ref().map_or_else(|| gives_number(value), is_number))
        }
        Stmt::ExprStmt { expr, .. } => has_no_temp(expr),
        Stmt::Assign {
            target: LValue::Var(..),
            value,
            ..
        } => reads(value),
        // These end what they make themselves: a condition and a range before the blocks, and a
        // block at its end.
        Stmt::If { .. } | Stmt::While { .. } | Stmt::ForIn { .. } | Stmt::ForRange { .. } => true,
        _ => false,
    })
}

#[test]
fn only_a_group_with_something_to_keep_has_markers() {
    let markers = |kind, body: &str| {
        let source = format!(
            "struct R {{ id: u64 }}
             fn mk(n: u64) -> R {{ new R {{ id: n }} }}
             fn look(r: R) -> u64 {{ r.id }}
             fn f(n: u64, v: Vec<u64>, rows: Vec<Vec<u64>>) {{ {body} }}"
        );
        let module = crate::parser::parse_module(&source).unwrap();
        let types = DeclaredTypes::of(&module);
        let Some(Item::Fn(f)) = module.items.last() else {
            panic!("expected a function")
        };
        let params: BTreeMap<_, _> = f.params.iter().map(|p| (&p.name[..], &p.ty)).collect();
        let vars = |name: &str| params.get(name).map(|ty| Some((*ty).clone()));
        let mut stmts = f.body.stmts.clone();
        let known = Known {
            types: &types,
            vars: &vars,
        };
        group(&mut stmts, 0, kind, f.span, known);
        // A second one around the same statements adds nothing.
        group(&mut stmts, 0, Group::Statement, f.span, known);
        stmts.iter().filter(|stmt| marker(stmt).is_some()).count()
    };
    let numbers = "let a: u64 = v.get(n) + 1; let b: u64 = f(n); v.push(a); let c = a;";
    let last = "let a = n; v.push(look(mk(1)));";
    let temporary = "let a = look(mk(1)); let b = a;";
    let variable = "let a = rows; let b = n;";
    for (body, statement, tail, of_for) in [
        (numbers, 0, 0, 0),
        (last, 0, 1, 0),
        (temporary, 2, 1, 2),
        (variable, 0, 0, 2),
    ] {
        assert_eq!(markers(Group::Statement, body), statement, "{body}");
        assert_eq!(markers(Group::For, body), of_for, "{body}");
        assert_eq!(markers(Group::Tail, body).min(1), tail, "{body}");
    }
}
