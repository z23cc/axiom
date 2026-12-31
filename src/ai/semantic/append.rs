//! Replay recipes for additive declaration edits. Keep both source versions
//! so replay can distinguish draft comments from pre-existing trivia.
use super::*;
use crate::ast::Item;
use crate::fmt::item_name;
use crate::lexer::{tokenize, TokenKind};
use crate::parser::parse_with_ranges;

#[derive(Clone)]
pub(super) struct Append {
    pub key: String,
    pub path: String,
    pub name: String,
    pub code: String,
    pub members: Vec<String>,
    pub original: Option<String>,
}

fn members(item: &Item, enumeration: bool) -> Option<Vec<String>> {
    match item {
        Item::Struct(s) if !enumeration => Some(s.fields.iter().map(|f| f.name.clone()).collect()),
        Item::Typestate(e) if enumeration && !e.is_linear => {
            Some(e.variants.iter().map(|v| v.name.clone()).collect())
        }
        _ => None,
    }
}

fn content(src: &str) -> Result<Vec<crate::lexer::Token>, String> {
    let mut tokens = tokenize(src).map_err(|e| e.message)?;
    tokens.pop(); // EOF
    if !matches!(tokens.pop().map(|t| t.kind), Some(TokenKind::RBrace)) {
        return Err("expected declaration closing brace".into());
    }
    if tokens.last().is_some_and(|t| t.kind == TokenKind::Comma) {
        tokens.pop();
    }
    Ok(tokens)
}

impl Append {
    pub fn stage_type(
        path: String,
        name: String,
        code: String,
        enumeration: bool,
        replace: bool,
        text: &mut Arc<String>,
    ) -> Result<Self, String> {
        let (module, ranges) = parse_with_ranges(text).map_err(|e| e.message)?;
        let found = module
            .items
            .iter()
            .zip(ranges)
            .find(|(it, _)| item_name(it) == Some(&name));
        let (parsed, spans) = parse_with_ranges(&code).map_err(|e| e.message)?;
        let [item] = parsed.items.as_slice() else {
            return Err("expected one type declaration".into());
        };
        if item_name(item) != Some(&name) || code.trim() != &code[spans[0].clone()] {
            return Err("expected exactly the named declaration".into());
        }
        let names = members(item, enumeration).ok_or("wrong type declaration kind")?;
        let mut recipe = Self {
            key: format!("type:{}:{path}:{name}", path.len()),
            path,
            name,
            code,
            members: vec![],
            original: None,
        };
        match (found, replace) {
            (None, false) => Arc::make_mut(text).push_str(&format!("\n{}\n", recipe.code)),
            (Some((old, span)), true) => {
                let before = members(old, enumeration).ok_or("wrong type declaration kind")?;
                let original = content(&text[span.clone()])?;
                let new = content(&recipe.code)?;
                if names.len() <= before.len()
                    || !names.starts_with(&before)
                    || !new
                        .iter()
                        .map(|t| &t.kind)
                        .take(original.len())
                        .eq(original.iter().map(|t| &t.kind))
                {
                    return Err("only member appends are supported".into());
                }
                if !before.is_empty()
                    && new.get(original.len()).map(|t| &t.kind) != Some(&TokenKind::Comma)
                {
                    return Err("existing member changed".into());
                }
                recipe.original = Some(text[span.clone()].to_owned());
                Arc::make_mut(text).replace_range(span, &recipe.code);
                recipe.members = names[before.len()..].to_vec();
            }
            (Some(_), false) => return Err("duplicate declaration".into()),
            (None, true) => return Err("unknown type declaration".into()),
        }
        Ok(recipe)
    }

    fn apply(&self, text: &mut Arc<String>) -> Result<(), CommitError> {
        let conflict = || CommitError::Conflict {
            symbol: self.key.clone(),
        };
        let (module, ranges) = parse_with_ranges(text).map_err(|_| conflict())?;
        let found = module
            .items
            .iter()
            .zip(ranges)
            .find(|(it, _)| item_name(it) == Some(&self.name));
        if self.members.is_empty() {
            if found.is_some() {
                return Err(conflict());
            }
            Arc::make_mut(text).push_str(&format!("\n{}\n", self.code));
        } else {
            let (item, range) = found.ok_or_else(conflict)?;
            let names = members(item, matches!(item, Item::Typestate(_))).ok_or_else(conflict)?;
            if self.members.iter().any(|n| names.contains(n)) {
                return Err(conflict());
            }
            let original = self.original.as_deref().ok_or_else(conflict)?;
            let head = &text[range.clone()];
            if head == original {
                Arc::make_mut(text).replace_range(range, &self.code);
            } else {
                let combined =
                    append_suffix(original, head, self.code.trim()).ok_or_else(conflict)?;
                Arc::make_mut(text).replace_range(range, &combined);
            }
        }
        Ok(())
    }
}

// Split after the old final token, never at the new member's name.
// Comments on either side of the separator belong to the submitted edit.
fn append_suffix(original: &str, head: &str, draft: &str) -> Option<String> {
    let old = content(original).ok()?;
    let last = old.last()?;
    let prefix = original.get(..last.span.end)?;
    let suffix = draft.strip_prefix(prefix)?.strip_suffix('}')?;
    // A comment in the old closing trivia cannot be attributed to either
    // writer unambiguously. Do not duplicate or discard it on a stale replay.
    if !original[last.span.end..]
        .trim_end_matches('}')
        .trim()
        .trim_matches(',')
        .trim()
        .is_empty()
    {
        return None;
    }
    let mut out = head.strip_suffix('}')?.to_owned();
    let tokens = tokenize(&out).ok()?;
    let end = tokens.iter().rev().find(|t| t.kind != TokenKind::Eof)?;
    let separator = if last.kind == TokenKind::LBrace {
        None
    } else {
        let tokens = tokenize(suffix).ok()?;
        let comma = tokens.first()?;
        if comma.kind != TokenKind::Comma {
            return None;
        }
        Some(comma.span)
    };
    if end.kind != TokenKind::Comma {
        out.insert(end.span.end, ',');
    }
    if let Some(span) = separator {
        out.push_str(&suffix[..span.start]);
        out.push_str(&suffix[span.end..]);
    } else {
        out.push_str(suffix);
    }
    out.push('}');
    Some(out)
}

impl Transaction {
    pub(super) fn only_appends(&self) -> bool {
        !self.appends.is_empty()
            && self.operations.is_empty()
            && self.appends.len() == self.declarations.len()
            && self.writes.iter().eq(self.declarations.keys())
    }

    // Neither independently validated side could have referenced a function
    // introduced only by its peer. A new cross-edge means name capture.
    fn check_append_bindings(
        &self,
        head: &Snapshot,
        merged: &SessionProgram,
    ) -> Result<(), CommitError> {
        if !self.appends.iter().any(|a| !a.key.starts_with("type:")) {
            return Ok(());
        }
        let keys: Vec<_> = merged
            .whole()
            .items
            .iter()
            .map(|item| {
                let Item::Fn(f) = item else { return None };
                let qualified = merged.qualified_name(&f.name)?;
                Some(head.entry_key(&qualified).to_owned())
            })
            .collect();
        for (i, edges) in merged.resolved_edges().iter().enumerate() {
            let Some(caller) = &keys[i] else { continue };
            for &target in edges {
                let Some(callee) = &keys[target] else {
                    continue;
                };
                let ours = self.declarations.contains_key(caller);
                let captured = if ours {
                    head.version(callee).is_some() && self.base.snapshot.version(callee).is_none()
                } else {
                    self.declarations.contains_key(callee)
                        && head
                            .version(caller)
                            .is_some_and(|v| v > self.base_revision())
                };
                if captured {
                    return Err(CommitError::Conflict {
                        symbol: if ours { callee.clone() } else { caller.clone() },
                    });
                }
            }
        }
        Ok(())
    }

    pub(super) fn replay_appends(&self, current: &Head) -> Result<Draft, CommitError> {
        let mut files = current.snapshot.files().clone();
        for edit in &self.appends {
            edit.apply(files.editable(&edit.path).map_err(CommitError::Rejected)?)?;
        }
        let before = &current.analysis.program;
        let after = files
            .link(current.snapshot.entry(), Some(before), &[])
            .map_err(CommitError::Rejected)?;
        self.check_append_bindings(&current.snapshot, &after)?;
        let mut cache = IncrementalDb::new();
        let hits = validate_graph(before, &after, &mut cache, false, true)
            .map_err(CommitError::Rejected)?;
        Ok(Draft::new(files, Analysis::shared(after, cache), hits))
    }
}

pub(super) fn describe(
    base: &Files,
    head: &Files,
    draft: &Files,
    path: &str,
    name: &str,
) -> (String, String) {
    let names = |files: &Files| {
        crate::parser::parse_module(&files[path])
            .ok()
            .and_then(|module| {
                module
                    .items
                    .iter()
                    .find(|i| item_name(i) == Some(name))
                    .and_then(|i| members(i, matches!(i, Item::Typestate(_))))
            })
    };
    if let (Some(old), Some(new), Some(ours)) = (names(base), names(head), names(draft)) {
        if let Some(field) = new.iter().find(|n| !old.contains(n) && ours.contains(n)) {
            return (
                format!("appended {field} to {name}"),
                format!("{name}.{field}"),
            );
        }
    }
    (
        format!("changed type {name}"),
        format!("declaration.{name}"),
    )
}
