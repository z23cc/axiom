//! Replay recipes for additive declaration edits. A member recipe owns only
//! the suffix, so rebasing twice never reintroduces a competing member.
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
                let index = original.len() + usize::from(!before.is_empty());
                if !before.is_empty()
                    && new.get(original.len()).map(|t| &t.kind) != Some(&TokenKind::Comma)
                {
                    return Err("existing member changed".into());
                }
                let start = new.get(index).ok_or("missing appended member")?.span.start;
                let end = new.last().ok_or("empty declaration")?.span.end;
                Arc::make_mut(text).replace_range(span, &recipe.code);
                recipe.members = names[before.len()..].to_vec();
                recipe.code = recipe.code[start..end].to_owned();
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
            let tokens = content(&text[range.clone()]).map_err(|_| conflict())?;
            let offset = range.start + tokens.last().ok_or_else(conflict)?.span.end;
            let separator = if names.is_empty() { "" } else { ", " };
            Arc::make_mut(text).insert_str(offset, &format!("{separator}{}", self.code));
        }
        Ok(())
    }
}

impl Transaction {
    pub(super) fn only_appends(&self) -> bool {
        !self.appends.is_empty()
            && self.operations.is_empty()
            && self.appends.len() == self.declarations.len()
            && self.writes.iter().eq(self.declarations.keys())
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
