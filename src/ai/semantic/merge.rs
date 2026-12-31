//! A narrow three-way merge for straight-line scalar bodies.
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
        _ => return None,
    }
    Some(())
}

// Use the parser for eligibility and the lexer for byte boundaries. In this
// grammar only let declarations contain '=' or ';', even with comments.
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
        let end = tokens.find(|t| t.kind == TokenKind::Semi)?.span.start;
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
        if writes == [true, true] || writes[0] && depends[1] || writes[1] && depends[0] {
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
        out.push_str(if writes[0] { a.value } else { b.value });
    }
    out.push('}');
    (changed == [true, true]).then_some(out)
}
