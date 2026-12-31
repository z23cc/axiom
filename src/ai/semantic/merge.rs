//! Three-way merge for pure scalar bindings and disjoint branches.
use super::{Edit, Head, Item, PatchOp};
use crate::ast::{Expr, Stmt};
use crate::lexer::TokenKind;
use crate::parser::parse_block_with_tokens;
use std::collections::BTreeSet;

fn body<'a>(head: &'a Head, path: &str, name: &str) -> Option<&'a str> {
    let src = head.snapshot.files().get(path)?;
    let (module, ranges) = head.analysis.program.original(path, src)?;
    module
        .items
        .iter()
        .zip(ranges.iter())
        .find_map(|(item, range)| {
            let Item::Fn(f) = item else { return None };
            if f.name != name || !f.uses.is_empty() || !f.fails.is_empty() {
                return None;
            }
            src.get(f.body.span.start..range.end)
        })
}

pub(super) fn combine(base: &Head, current: &Head, key: &str, edits: &mut [Edit]) -> Option<()> {
    let (_, path) = base.snapshot.resolve(key)?;
    let name = key.rsplit("::").next()?;
    let edit = edits.iter_mut().find(|edit| {
        edit.path == path
            && matches!(&edit.op, PatchOp::ReplaceBody { fn_name, .. } if fn_name == name)
    })?;
    let PatchOp::ReplaceBody { body_src, .. } = &mut edit.op else {
        return None;
    };
    *body_src = merge(
        body(base, path, name)?,
        body(current, path, name)?,
        body_src.trim(),
    )?;
    Some(())
}

struct Slot<'a> {
    prefix: &'a str,
    value: &'a str,
    name: Option<String>,
    reads: BTreeSet<String>,
}

fn reads(expr: &Expr, names: &mut BTreeSet<String>) -> Option<()> {
    match expr {
        Expr::IntLit(..) | Expr::FloatLit(..) | Expr::BoolLit(..) => (),
        Expr::Var(name, _) => {
            names.insert(name.clone());
        }
        Expr::Unary { expr, .. } => reads(expr, names)?,
        Expr::Binary { lhs, rhs, .. } => {
            reads(lhs, names)?;
            reads(rhs, names)?;
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            reads(cond, names)?;
            for block in [then_blk, else_blk] {
                for stmt in &block.stmts {
                    let Stmt::Let {
                        mutable: false,
                        value,
                        ..
                    } = stmt
                    else {
                        return None;
                    };
                    reads(value, names)?;
                }
                reads(block.tail.as_deref()?, names)?;
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            reads(scrutinee, names)?;
            for arm in arms {
                if arm.guard.is_some() {
                    return None;
                }
                reads(&arm.body, names)?;
            }
        }
        _ => return None,
    }
    Some(())
}

// Nested branch blocks can contain their own statement terminators.
fn slots(src: &str) -> Option<Vec<Slot<'_>>> {
    let (block, tokens) = parse_block_with_tokens(src).ok()?;
    let closing = tokens.iter().rev().find(|t| t.kind != TokenKind::Eof)?;
    if !src.starts_with('{')
        || closing.kind != TokenKind::RBrace
        || closing.span.start + 1 != src.len()
    {
        return None;
    }
    let mut tokens = tokens.iter().skip(1);
    let mut names = BTreeSet::new();
    let mut out = Vec::new();
    let mut start = 0;
    for stmt in &block.stmts {
        let Stmt::Let {
            mutable: false,
            name,
            value,
            ..
        } = stmt
        else {
            return None;
        };
        if !names.insert(name) {
            return None;
        }
        let eq = tokens.find(|t| t.kind == TokenKind::Eq)?.span.start;
        let mut depth = 0usize;
        let end = tokens
            .find(|t| {
                match t.kind {
                    TokenKind::LBrace => depth += 1,
                    TokenKind::RBrace => depth = depth.saturating_sub(1),
                    TokenKind::Semi if depth == 0 => return true,
                    _ => (),
                }
                false
            })?
            .span
            .start;
        let mut deps = BTreeSet::new();
        reads(value, &mut deps)?;
        out.push(Slot {
            prefix: src.get(start..eq + 1)?,
            value: src.get(eq + 1..end)?,
            name: Some(name.clone()),
            reads: deps,
        });
        start = end;
    }
    let mut deps = BTreeSet::new();
    reads(block.tail.as_deref()?, &mut deps)?;
    out.push(Slot {
        prefix: src.get(start..start + 1)?,
        value: src.get(start + 1..src.len() - 1)?,
        name: None,
        reads: deps,
    });
    Some(out)
}

fn merge(base: &str, head: &str, draft: &str) -> Option<String> {
    let (base, head, draft) = (slots(base)?, slots(head)?, slots(draft)?);
    if base.len() != head.len() || base.len() != draft.len() {
        return None;
    }
    let mut out = String::new();
    // Propagate each side's influence through unchanged intermediate bindings.
    // Check both old and new reads, so dropping a dependency also conflicts.
    let mut affected = [BTreeSet::new(), BTreeSet::new()];
    let mut changed = [false; 2];
    for ((old, a), b) in base.into_iter().zip(head).zip(draft) {
        if old.prefix != a.prefix
            || old.prefix != b.prefix
            || old.name != a.name
            || old.name != b.name
        {
            return None;
        }
        let writes = [old.value != a.value, old.value != b.value];
        let depends = affected.each_ref().map(|names| {
            [&old, &a, &b]
                .iter()
                .any(|slot| !names.is_disjoint(&slot.reads))
        });
        if writes[0] && depends[1] || writes[1] && depends[0] {
            return None;
        }
        for i in 0..2 {
            changed[i] |= writes[i];
            if let Some(name) = &old.name {
                if writes[i] || depends[i] {
                    affected[i].insert(name.clone());
                }
            }
        }
        out.push_str(old.prefix);
        if writes == [true, true] {
            out.push_str(&merge_branches(old.value, a.value, b.value)?);
        } else {
            out.push_str(if writes[0] { a.value } else { b.value });
        }
    }
    out.push('}');
    (changed == [true, true]).then_some(out)
}

// Keep the discriminant, patterns and delimiters fixed. Parsed offsets locate
// each arm even when a nested expression contains commas or arrows.
fn branches(src: &str) -> Option<Vec<(&str, &str)>> {
    let expr = crate::parser::parse_expr_str(src).ok()?;
    let tokens = crate::lexer::tokenize(src).ok()?;
    let mut ranges = Vec::new();
    match expr {
        Expr::Match { arms, .. } => {
            let close = tokens.iter().rev().find(|t| t.kind != TokenKind::Eof)?;
            if close.kind != TokenKind::RBrace {
                return None;
            }
            for (i, arm) in arms.iter().enumerate() {
                let start = tokens.partition_point(|t| t.span.start < arm.span.start);
                let arrow = tokens[start..]
                    .iter()
                    .find(|t| t.kind == TokenKind::FatArrow)?;
                let end = arms
                    .get(i + 1)
                    .map_or(close.span.start, |next| next.span.start);
                ranges.push(arrow.span.start + 2..end);
            }
        }
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            for block in [then_blk, else_blk] {
                let start = block.span.start;
                let mut depth = 0usize;
                for t in tokens.iter().filter(|t| t.span.start >= start) {
                    match t.kind {
                        TokenKind::LBrace => depth += 1,
                        TokenKind::RBrace => {
                            depth = depth.checked_sub(1)?;
                            if depth == 0 {
                                ranges.push(start..t.span.start + 1);
                                break;
                            }
                        }
                        _ => (),
                    }
                }
            }
        }
        _ => return None,
    }
    let mut offset = 0;
    let mut parts = Vec::new();
    for range in ranges {
        parts.push((src.get(offset..range.start)?, src.get(range.clone())?));
        offset = range.end;
    }
    parts.push((src.get(offset..)?, ""));
    Some(parts)
}

fn merge_branches(base: &str, head: &str, draft: &str) -> Option<String> {
    let (base, head, draft) = (branches(base)?, branches(head)?, branches(draft)?);
    if base.len() != head.len() || base.len() != draft.len() {
        return None;
    }
    let mut out = String::new();
    for (((prefix, old), (a, x)), (b, y)) in base.into_iter().zip(head).zip(draft) {
        if prefix != a || prefix != b || (old != x && old != y) {
            return None;
        }
        out.push_str(prefix);
        out.push_str(if old != x { x } else { y });
    }
    Some(out)
}

fn function<'a>(files: &'a super::Files, path: &str, name: &str) -> Option<&'a str> {
    let src = files.get(path)?;
    let (module, ranges) = crate::parser::parse_with_ranges(src).ok()?;
    module
        .items
        .iter()
        .zip(ranges)
        .find_map(|(it, range)| match it {
            Item::Fn(f) if f.name == name => src.get(f.body.span.start..range.end),
            _ => None,
        })
}

fn changed_slot(base: &str, head: &str, draft: &str) -> Option<String> {
    let (old, new, ours) = (slots(base)?, slots(head)?, slots(draft)?);
    let mut first = None;
    for ((a, b), c) in old.iter().zip(&new).zip(&ours) {
        if a.value == b.value {
            continue;
        }
        let label = a
            .name
            .as_ref()
            .map_or("tail".into(), |n| format!("let.{n}"));
        first.get_or_insert(label.clone());
        if a.value == c.value {
            continue;
        }
        if let (Some(x), Some(y), Some(z)) =
            (branches(a.value), branches(b.value), branches(c.value))
        {
            for (i, ((old, new), ours)) in x.iter().zip(y).zip(z).enumerate() {
                if old != &new && old != &ours {
                    let kind = if a.value.trim_start().starts_with("match") {
                        "match.arm"
                    } else {
                        "if.block"
                    };
                    return Some(format!("{label}.{kind}[{i}]"));
                }
            }
        }
        return Some(label);
    }
    first
}

pub(super) fn explain(
    base: &super::Snapshot,
    draft: &super::Files,
    current: &super::Snapshot,
    key: &str,
) -> (String, String) {
    let local = key.rsplit(':').next().unwrap_or(key);
    if let Some((_, path)) = current.resolve(key) {
        if base.version(key).is_none() {
            return (
                format!("added function {key}"),
                format!("declaration.{key}"),
            );
        }
        if base.version(key) != current.version(key) {
            let slot = function(base.files(), path, local)
                .zip(function(current.files(), path, local))
                .zip(function(draft, path, local))
                .and_then(|((a, b), c)| changed_slot(a, b, c))
                .unwrap_or_else(|| "body".into());
            return (format!("updated function {key} at {slot}"), slot);
        }
    }
    if let Some((path, _)) = current.other_writes().get(key) {
        if key.starts_with("type:") {
            return super::append::describe(base.files(), current.files(), draft, path, local);
        }
    }
    let names = current
        .changes_since(base.revision())
        .unwrap_or_default()
        .into_iter()
        .take(4)
        .map(|change| change.symbol)
        .collect::<Vec<_>>()
        .join(", ");
    (
        format!("changed declarations: {names}"),
        format!("declaration.{key}"),
    )
}
