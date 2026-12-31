use super::Transaction;
use crate::ai::program::{Loaded, Program};
use crate::ast::Item;
use crate::frontend::fn_key::item_keys;

impl Transaction {
    pub(super) fn workspace_name(&self, loaded: &Loaded, joined: &str) -> Option<&str> {
        let qualified = loaded.qualified_name(joined)?;
        self.require_function(&qualified).ok().map(|(key, _)| key)
    }

    pub(super) fn item_symbols(&self, loaded: &Loaded) -> Vec<Option<&str>> {
        loaded
            .whole()
            .items
            .iter()
            .map(|item| match item {
                Item::Fn(f) => self.workspace_name(loaded, &f.name),
                _ => None,
            })
            .collect()
    }

    /// Pin the root and all workspace functions reachable in the current draft.
    /// The compiler's conservative graph includes mentions in contracts and types.
    /// Returns the canonical names for this observation in sorted order.
    pub fn observe_transitive(&mut self, name: &str) -> Result<Vec<String>, String> {
        let (root, _) = self.require_function(name)?;
        let loaded = Program::load_virtual(self.base.snapshot.entry(), self.files())?;
        let module = loaded.whole();
        let symbols = self.item_symbols(&loaded);
        let start = symbols
            .iter()
            .position(|&key| key == Some(root))
            .ok_or_else(|| format!("unknown function '{name}'"))?;

        // Traverse even unversioned items (e.g. impls), but pin only workspace functions.
        let keys = item_keys(module);
        let mut seen = vec![false; keys.len()];
        let mut stack = vec![start];
        seen[start] = true;
        let mut reads = Vec::new();
        while let Some(i) = stack.pop() {
            if let Some(key) = symbols[i] {
                reads.push(key.to_owned());
            }
            for &next in &keys[i].mentions {
                if !seen[next] {
                    seen[next] = true;
                    stack.push(next);
                }
            }
        }
        reads.sort_unstable();
        self.reads.extend(reads.iter().cloned());
        Ok(reads)
    }
}
