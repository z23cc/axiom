use super::{items::Replacement, symbols, Item, Program, Transaction};
use crate::{ai::lsp::virtual_rename, parser::parse_module, rewrite::Edits};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

impl Transaction {
    pub fn plan_rename(&self, name: &str, new_name: &str) -> Result<Value, String> {
        if self.draft.is_some() {
            return Err("rename planning requires an unedited draft".into());
        }
        let base = &self.base.snapshot;
        let (key, path) = self.require_function(name)?;
        let old = key.rsplit("::").next().unwrap();
        let id = base.symbol_id(key).ok_or("missing function identity")?;
        let graph = Program::load_virtual(base.entry(), base.files())?;
        let changed = virtual_rename(&graph.ws, Path::new(path), old, new_name, |p| {
            p.to_str().is_some_and(|s| base.files().contains_key(s))
        })?;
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
