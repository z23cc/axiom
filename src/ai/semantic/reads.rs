use super::Transaction;
use crate::ai::program::Program;
use crate::ast::Item;
use crate::frontend::fn_key::item_keys;

impl Transaction {
    /// Pin the root and all workspace functions reachable in the current draft.
    /// The compiler's conservative graph includes mentions in contracts and types.
    /// Returns the canonical names for this observation in sorted order.
    pub fn observe_transitive(&mut self, name: &str) -> Result<Vec<String>, String> {
        let (root, _) = self.require_function(name)?;
        let snapshot = &self.base.snapshot;
        let loaded = Program::load_virtual(snapshot.entry(), self.files())?;
        let module = loaded.whole();
        let symbols: Vec<_> = module
            .items
            .iter()
            .map(|item| {
                let Item::Fn(f) = item else { return None };
                let qualified = loaded.qualified_name(&f.name)?;
                snapshot.resolve(&qualified).map(|(key, _)| key)
            })
            .collect();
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
