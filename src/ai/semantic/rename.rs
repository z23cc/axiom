use super::{items::Replacement, symbols, Item, Program, Transaction};
use crate::{ai::lsp::virtual_rename, parser::parse_module, rewrite::Edits};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

impl Transaction {
    pub fn plan_rename(&self, name: &str, new_name: &str) -> Result<Value, String> {
        self.plan_interface(name, new_name, None)
    }

    pub fn plan_add_param(
        &self,
        name: &str,
        new_name: &str,
        param: &str,
        default_value: u64,
    ) -> Result<Value, String> {
        self.plan_interface(name, new_name, Some((param, default_value)))
    }

    fn plan_interface(
        &self,
        name: &str,
        new_name: &str,
        parameter: Option<(&str, u64)>,
    ) -> Result<Value, String> {
        if self.draft.is_some() {
            return Err("rename planning requires an unedited draft".into());
        }
        let base = &self.base.snapshot;
        let (key, path) = self.require_function(name)?;
        let old = key.rsplit("::").next().unwrap();
        let id = base.symbol_id(key).ok_or("missing function identity")?;
        let graph = Program::load_virtual(base.entry(), base.files())?;
        let mut changed = virtual_rename(&graph.ws, Path::new(path), old, new_name, |p| {
            p.to_str().is_some_and(|s| base.files().contains_key(s))
        })?;
        if let Some((param, value)) = parameter {
            let declaration = symbols::declaration(&base.files()[path], old)?;
            if param == new_name || !crate::ai::lsp::fresh_parameter(declaration, param)? {
                return Err("expected a fresh parameter name".into());
            }
            for source in changed.values_mut() {
                append_argument(source, new_name, param, value)?;
            }
        }
        let text = changed
            .get(Path::new(path))
            .ok_or("could not resolve declaration")?;
        let code = symbols::declaration(text, new_name)?;
        let mut bodies = BTreeMap::new();
        for (file, source, original) in graph.ws.files.values() {
            let Some(updated) = changed.get(file) else {
                continue;
            };
            let after = parse_module(updated).map_err(|e| e.message)?;
            let before_ranges = Edits::of(source)?;
            let after_ranges = Edits::of(updated)?;
            for (a, b) in original.items.iter().zip(&after.items) {
                let (Item::Fn(a), Item::Fn(b)) = (a, b) else {
                    continue;
                };
                if a.name != b.name {
                    continue;
                }
                let body = &updated[after_ranges.block_range(&b.body)?];
                if &source[before_ranges.block_range(&a.body)?] != body {
                    let caller = if file == Path::new(base.entry()) {
                        a.name.clone()
                    } else {
                        format!("{}::{}", original.name, a.name)
                    };
                    bodies.insert(caller, body);
                }
            }
        }
        // Validate the exact public migration payload, not the editor's in-place rewrite.
        let mut trial = Self::at(self.owner.clone(), self.base.clone());
        let callers = bodies
            .iter()
            .map(|(name, body)| Replacement::Body {
                fn_name: name.clone(),
                code: body.to_string(),
            })
            .collect();
        trial.migrate_fn(key, &id, code.to_owned(), callers)?;
        let draft = trial.draft.take();
        let candidate = trial
            .prepare(&trial.base, draft)
            .map_err(|e| e.to_string())?;
        let callers: Vec<_> = bodies
            .into_iter()
            .map(|(fn_name, code)| json!({"fn_name":fn_name,"code":code}))
            .collect();
        Ok(
            json!({"ok":true,"name":key,"new_name":new_name,"base_revision":base.revision(),
        "symbol_id":id,"code":code,"callers":callers,"digest":candidate.snapshot.content_digest()}),
        )
    }
}

// virtual_rename requires a globally fresh identifier, so every token with
// this spelling came from a resolved reference. Match parentheses once,
// including nested calls, and apply insertions in descending byte order.
fn append_argument(source: &mut String, name: &str, param: &str, value: u64) -> Result<(), String> {
    use crate::lexer::{tokenize, TokenKind::*};
    let tokens = tokenize(source).map_err(|e| e.message)?;
    let mut stack = Vec::new();
    let mut insertions = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match &token.kind {
            Ident(word) if word == name => {
                if !matches!(tokens.get(i + 1).map(|t| &t.kind), Some(LParen)) {
                    return Err(
                        "parameter migration requires direct calls and a non-generic declaration"
                            .into(),
                    );
                }
            }
            LParen => stack.push(i),
            RParen => {
                let open = stack.pop().ok_or("unmatched parenthesis")?;
                if open == 0 || !matches!(&tokens[open-1].kind, Ident(word) if word==name) {
                    continue;
                }
                let declaration = open >= 2 && tokens[open - 2].kind == Fn;
                let suffix = if declaration {
                    format!("{param}: u64")
                } else {
                    value.to_string()
                };
                let separator = match tokens[i - 1].kind {
                    LParen => "",
                    Comma => " ",
                    _ => ", ",
                };
                insertions.push((token.span.start, format!("{separator}{suffix}")));
            }
            _ => {}
        }
    }
    // Interpolation expressions have no standalone token spans in this stream.
    if crate::ai::evidence::code_tokens(source)
        .iter()
        .filter(|t| matches!(&t.kind,Ident(word) if word==name))
        .count()
        != insertions.len()
    {
        return Err("expected direct calls outside interpolated strings".into());
    }
    for (offset, text) in insertions.into_iter().rev() {
        source.insert_str(offset, &text);
    }
    Ok(())
}
