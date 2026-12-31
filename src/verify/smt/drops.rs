//! Writes each run of a `drop` into the program that is proven, with the passes that every engine
//! uses. A proof then follows it like any other call. What the passes write for the memory of the
//! containers goes out again, because no contract can see it.

use crate::ast::*;
use crate::opt::walk::{expr_parts, stmt_parts, Part};
use crate::verify::effects::collect_block_calls;
use crate::verify::expr_ty::base_name;
use std::collections::{BTreeMap, BTreeSet};

/// The `origin_module` of the functions that `write_drops` adds. No module has this name.
const ORIGIN: &str = "<drops>";

const GLUE: &str = "__ax_drop_glue_";

/// Whether the source has no such function, so that a report must not name it.
pub(crate) fn is_generated(f: &FnDef) -> bool {
    f.origin_module.as_deref() == Some(ORIGIN)
}

/// Only a function with the drop pass origin is an implicit call.
pub(super) fn display_callee(f: &FnDef) -> std::borrow::Cow<'_, str> {
    if !is_generated(f) {
        return f.name.as_str().into();
    }
    match f.name.strip_suffix("__drop") {
        Some(owner) => format!("{owner}.drop").into(),
        None => "implicit drop".into(),
    }
}

/// Whether the method `f` of the type `owner` only gives a handle back to foreign code. That has no
/// fault, and a proof cannot tell when it runs.
fn only_releases(f: &FnDef, owner: &str, m: &Module) -> bool {
    let foreign = |name: &str| {
        m.items.iter().find_map(|it| match it {
            Item::ExternFn(e) if e.name == name => Some(e),
            _ => None,
        })
    };
    let fields = m.items.iter().find_map(|it| match it {
        Item::Struct(s) if s.name == owner => Some(&s.fields),
        _ => None,
    });
    // A field has a value of its own type. As another type it might not fit.
    let is_field = |e: &Expr, ty: &TypeExpr| match e {
        Expr::FieldAccess { expr, field, .. } => {
            matches!(expr.as_ref(), Expr::Var(name, _) if name == "self")
                && (fields.into_iter().flatten()).any(|f| f.name == *field && f.ty == *ty)
        }
        _ => false,
    };
    let releases = |e: &Expr| match e {
        Expr::Call { callee, args, .. } => foreign(callee).is_some_and(|callee| {
            let mut args = args.iter().zip(&callee.params);
            args.all(|(a, p)| is_field(&a.expr, &p.ty))
        }),
        Expr::UnitLit(_) => true,
        _ => false,
    };
    let body = &f.body;
    let mut stmts = body.stmts.iter();
    f.requires.is_empty()
        && f.ensures.is_empty()
        && stmts.all(|s| matches!(s, Stmt::ExprStmt { expr, .. } if releases(expr)))
        && body.tail.as_deref().is_none_or(releases)
}

/// The types with a `drop` that a proof has to follow.
pub(crate) fn with_own_drop(m: &Module) -> BTreeSet<String> {
    let of_item = |item: &Item| match item {
        Item::Impl(i) if i.trait_name == "Drop" => {
            let owner = base_name(&i.target_ty);
            let is_seen = !i.methods.iter().all(|f| only_releases(f, owner, m));
            is_seen.then(|| i.target_ty.clone())
        }
        _ => None,
    };
    m.items.iter().filter_map(of_item).collect()
}

pub(super) fn has_drops(m: &Module) -> bool {
    !with_own_drop(m).is_empty()
}

/// Whether one of `names` occurs in `ty`, also as an argument: `S` in `Vec<S>`.
pub(super) fn mentions_any(ty: &TypeExpr, names: &BTreeSet<String>) -> bool {
    let text = ty.display();
    let is_part_of_name = |c: char| c.is_alphanumeric() || c == '_';
    // The compiler writes `$` between two names, and after the name of a type parameter.
    let words = text.split(|c| !is_part_of_name(c));
    let with_dollar = text.split(|c| !is_part_of_name(c) && c != '$');
    words.chain(with_dollar).any(|name| names.contains(name))
}

/// The types of `with_own_drop`, and those that hold a value of one.
pub(super) fn dropped_types(m: &Module) -> BTreeSet<String> {
    let mut types: BTreeSet<_> = with_own_drop(m)
        .iter()
        .map(|ty| base_name(ty).to_string())
        .collect();
    // Nothing holds such a value if there is none.
    while !types.is_empty() {
        let known = types.len();
        for item in &m.items {
            let (name, holds) = match item {
                Item::Struct(s) => (
                    &s.name,
                    s.fields.iter().any(|f| mentions_any(&f.ty, &types)),
                ),
                Item::Typestate(t) => {
                    let mut fields = t.variants.iter().flat_map(|v| &v.fields);
                    (&t.name, fields.any(|f| mentions_any(&f.ty, &types)))
                }
                Item::TypeAlias(t) => (&t.name, mentions_any(&t.base_ty, &types)),
                _ => continue,
            };
            if holds {
                types.insert(name.clone());
            }
        }
        if types.len() == known {
            break;
        }
    }
    types
}

pub(super) fn write_drops(m: &mut Module) -> BTreeMap<String, Block> {
    let own_drop = with_own_drop(m);
    // The passes must not write the drops that nobody sees.
    let hide = |m: &mut Module, from: &str, to: &str| {
        for item in &mut m.items {
            if let Item::Impl(i) = item {
                if i.trait_name == from && !own_drop.contains(&i.target_ty) {
                    i.trait_name = to.into();
                }
            }
        }
    };
    let written: BTreeSet<_> = functions(m).map(|f| f.name.clone()).collect();
    hide(m, "Drop", ORIGIN);
    crate::opt::unique_names::give_unique_names(m);
    let original = m.items.clone();
    crate::opt::drop_pass::insert_deterministic_drops(m);
    hide(m, ORIGIN, "Drop");

    let mut bodies = Vec::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) if !written.contains(&f.name) => f.origin_module = Some(ORIGIN.into()),
            Item::Impl(i) if own_drop.contains(&i.target_ty) && i.trait_name == "Drop" => {
                for f in i.methods.iter().filter(|_| i.type_params.is_empty()) {
                    let mut f = f.clone();
                    f.name = format!("{}__drop", i.target_ty);
                    f.origin_module = Some(ORIGIN.into());
                    if let Some(this) = f.params.first_mut() {
                        this.ty = TypeExpr::Named(i.target_ty.clone());
                    }
                    bodies.push(f);
                }
            }
            _ => {}
        }
    }
    let seen = seen_drops(m, &bodies);
    // The pass appends glue functions. Keep the source body when all its inserted
    // cleanups are invisible, including any move flags and assignment temporaries.
    let mut sources = BTreeMap::new();
    let mut restore = |name: String, f: &mut FnDef, source: FnDef| {
        let mut calls = BTreeSet::new();
        collect_block_calls(&f.body, &mut calls);
        if !calls
            .iter()
            .filter_map(|c| c.strip_prefix("fn:"))
            .any(|c| seen.contains(c))
        {
            f.body = source.body;
        } else {
            sources.insert(name, source.body);
        }
    };
    for (item, source) in m.items.iter_mut().zip(original) {
        match (item, source) {
            (Item::Fn(f), Item::Fn(old)) => restore(f.name.clone(), f, old),
            (Item::Impl(i), Item::Impl(old)) => {
                for (f, old) in i.methods.iter_mut().zip(old.methods) {
                    restore(format!("{}.{}", i.target_ty, f.name), f, old);
                }
            }
            _ => {}
        }
    }
    m.items.retain_mut(|item| match item {
        Item::Fn(f) if is_generated(f) => {
            forget_containers(&mut f.body);
            seen.contains(&f.name)
        }
        _ => true,
    });
    m.items.extend(bodies.into_iter().map(Item::Fn));
    for item in &mut m.items {
        match item {
            Item::Fn(f) => hide_memory(&mut f.body, &seen),
            Item::Impl(i) => {
                for f in &mut i.methods {
                    hide_memory(&mut f.body, &seen);
                }
            }
            _ => {}
        }
    }
    sources
}

fn functions(m: &Module) -> impl Iterator<Item = &FnDef> {
    m.items.iter().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    })
}

/// The names of the added functions that run one of `drops`.
fn seen_drops(m: &Module, drops: &[FnDef]) -> BTreeSet<String> {
    let mut seen: BTreeSet<_> = drops.iter().map(|f| f.name.clone()).collect();
    let calls = functions(m).filter(|f| is_generated(f)).map(|f| {
        let mut calls = BTreeSet::new();
        collect_block_calls(&f.body, &mut calls);
        let callee = |call: &String| call.strip_prefix("fn:").map(String::from);
        (&f.name, calls.iter().filter_map(callee).collect())
    });
    let calls: Vec<(_, BTreeSet<_>)> = calls.collect();
    loop {
        let known = seen.len();
        for (name, calls) in &calls {
            if !calls.is_disjoint(&seen) {
                seen.insert(name.to_string());
            }
        }
        if seen.len() == known {
            return seen;
        }
    }
}

/// A function that the passes write reads each container out of a value only to end it.
fn forget_containers(body: &mut Block) {
    let ended = |stmt: &Stmt| match stmt {
        Stmt::ExprStmt {
            expr: Expr::MethodCall {
                receiver, method, ..
            },
            ..
        } if method == "__drop" => Some(receiver.clone()),
        _ => None,
    };
    let ended: BTreeSet<_> = body.stmts.iter().filter_map(ended).collect();
    body.stmts
        .retain(|stmt| !matches!(stmt, Stmt::Let { name, .. } if ended.contains(name)));
    for stmt in &mut body.stmts {
        stmt_parts(stmt, &mut |part| forget_in_part(part));
    }
}

fn forget_in_part(part: Part<'_>) {
    match part {
        Part::Block(b) => forget_containers(b),
        Part::Expr(e) => expr_parts(e, &mut |part| forget_in_part(part)),
    }
}

/// Takes the calls that only count the owners of a container out of `body`, and gives a method that
/// also ends what it takes out of a container its name in the source back.
fn hide_memory(body: &mut Block, seen: &BTreeSet<String>) {
    for stmt in &mut body.stmts {
        stmt_parts(stmt, &mut |part| hide_in_part(part, seen));
    }
    if let Some(tail) = &mut body.tail {
        hide_in_part(Part::Expr(tail), seen);
    }
    let does_nothing = |stmt: &Stmt| {
        matches!(
            stmt,
            Stmt::ExprStmt {
                expr: Expr::UnitLit(_),
                ..
            }
        )
    };
    body.stmts.retain(|stmt| !does_nothing(stmt));
}

fn hide_in_part(part: Part<'_>, seen: &BTreeSet<String>) {
    let e = match part {
        Part::Block(b) => return hide_memory(b, seen),
        Part::Expr(e) => e,
    };
    expr_parts(e, &mut |part| hide_in_part(part, seen));
    let counts_owners = |method: &str| matches!(method, "__drop" | "__retain");
    match e {
        Expr::MethodCall { method, span, .. } | Expr::MethodCallExpr { method, span, .. }
            if counts_owners(method) =>
        {
            *e = Expr::UnitLit(*span);
        }
        Expr::Call { callee, args, span } if !seen.contains(callee) => {
            let Some(rest) = callee.strip_prefix(GLUE) else {
                return;
            };
            let span = *span;
            let is_number = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
            let method = match rest.split_once('_') {
                Some((nth, method)) if is_number(nth) && method != "end" => method.to_string(),
                _ => {
                    *e = Expr::UnitLit(span);
                    return;
                }
            };
            let mut args = std::mem::take(args);
            let receiver = args.remove(0).expr;
            *e = match receiver {
                Expr::Var(receiver, _) => Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    span,
                },
                receiver => Expr::MethodCallExpr {
                    receiver: Box::new(receiver),
                    method,
                    args,
                    span,
                },
            };
        }
        _ => {}
    }
}

/// `text` with the names that the variables have in the source.
pub(crate) fn with_source_names(text: &str) -> String {
    let is_part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    if !text.contains("$local_") {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    let mut escaped = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if !quoted && rest.starts_with("$local_") {
            let end = rest.find(|c| !is_part_of_name(c)).unwrap_or(rest.len());
            let name = &rest[..end];
            out.push_str(crate::opt::unique_names::source_name(name));
            rest = &rest[end..];
            continue;
        }
        if !escaped && c == '"' {
            quoted = !quoted;
        }
        escaped = quoted && !escaped && c == '\\';
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The drop pass keeps the span of an operand it hoists and of a short circuit it
/// turns into an if. Several subexpressions can start at the same token.
pub(crate) fn original_expr<'a>(body: &'a Block, lowered: &Expr) -> Option<&'a Expr> {
    use super::index::{walk_block, Node};
    let mut exact = None;
    let mut matching = None;
    let mut hoisted = None;
    walk_block(body, &mut |node| {
        let Node::Expr(e) = node else { return };
        if e.span() != lowered.span() || exact.is_some() {
            return;
        }
        if e == lowered {
            exact = Some(e);
            return;
        }
        // A left-associative chain shares the first token. The right operand
        // identifies the operation, even if a temporary replaced the left one.
        let same = match (lowered, e) {
            (
                Expr::Binary { op, rhs, .. },
                Expr::Binary {
                    op: source_op,
                    rhs: source_rhs,
                    ..
                },
            ) => op == source_op && rhs.span() == source_rhs.span(),
            (Expr::FieldAccess { field, .. }, Expr::FieldAccess { field: source, .. }) => {
                field == source
            }
            (
                Expr::IfExpr { .. },
                Expr::Binary {
                    op: BinOp::And | BinOp::Or,
                    ..
                },
            ) => true,
            (Expr::Var(..), _) => {
                hoisted = Some(e);
                false
            }
            _ => std::mem::discriminant(e) == std::mem::discriminant(lowered),
        };
        if same && matching.is_none() {
            matching = Some(e);
        }
    });
    exact.or(matching).or(hoisted)
}

/// Distinct reads can have the same source spelling after a reassignment.
/// Keep every model value, qualifying repeated expressions by source location.
pub(super) fn source_values(
    model: BTreeMap<String, String>,
    labels: &BTreeMap<String, (String, Span)>,
) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let mut counts = BTreeMap::new();
    for (key, value) in model {
        let mapped = labels.get(&key);
        let name = with_source_names(mapped.map_or(&key, |(text, _)| text));
        let count = counts.entry(name.clone()).or_insert(0);
        *count += 1;
        let mut shown = name.clone();
        if *count > 1 {
            shown = match mapped {
                Some((_, span)) => format!("{name} at {}:{}", span.line, span.col),
                None => format!("{name} [{count}]"),
            };
            if values.contains_key(&shown) {
                shown = format!("{name} [{count}]");
            }
        }
        values.insert(shown, value);
    }
    values
}
