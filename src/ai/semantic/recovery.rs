use super::{Transaction, Workspace};
use crate::ast::{FnDef, Item};
use crate::fmt::same_meaning;
use crate::parser::parse_with_ranges;
use crate::patch::PatchOp;
use serde_json::Value;

fn declaration<'a>(source: &'a str, name: &str) -> Result<(FnDef, bool, &'a str), String> {
    let (module, ranges) = parse_with_ranges(source).map_err(|e| e.message)?;
    let public = module.public_symbols.contains(name);
    for (item, range) in module.items.into_iter().zip(ranges) {
        if let Item::Fn(f) = item {
            if f.name == name {
                let body = &source[f.body.span.start..range.end];
                return Ok((f, public, body));
            }
        }
    }
    Err(format!("unknown function '{name}'"))
}

impl Transaction {
    /// Stage one function body from a trusted older checkpoint of this workspace.
    pub fn restore_body(&mut self, name: &str, checkpoint: Value) -> Result<(), String> {
        let (key, path) = self.require_function(name)?;
        let id = self
            .base
            .snapshot
            .symbol_id(key)
            .ok_or("function has no base identity")?;
        let history = Workspace::restore(checkpoint)?.snapshot();
        if history.revision() >= self.base_revision() {
            return Err("checkpoint must be older than the transaction base".into());
        }
        if history.symbol_id(key) != Some(id) {
            return Err(format!("checkpoint function identity mismatch for '{key}'"));
        }

        let local = key.rsplit_once("::").map_or(key, |(_, local)| local);
        let (mut old, was_public, body) = declaration(&history.files()[path], local)?;
        let (current, public, _) = declaration(&self.files()[path], local)?;
        // Compare the parsed declarations independently of body text and source positions.
        old.body = current.body.clone();
        if was_public != public || !same_meaning(&old, &current) {
            return Err(format!("signature or contract changed for '{key}'"));
        }
        self.patch(PatchOp::ReplaceBody {
            fn_name: key.to_owned(),
            body_src: body.to_owned(),
        })
    }
}
