use super::Transaction;
use crate::ai::program::SessionProgram;
use crate::ast::Item;
use crate::frontend::fn_key::item_mentions;

pub(super) struct Dependencies {
    pub(super) symbols: Vec<Option<String>>,
    forward: Vec<Vec<usize>>,
    pub(super) reverse: Vec<Vec<usize>>,
}

impl Transaction {
    pub(super) fn workspace_name(&self, loaded: &SessionProgram, joined: &str) -> Option<&str> {
        let qualified = loaded.qualified_name(joined)?;
        self.require_function(&qualified).ok().map(|(key, _)| key)
    }

    pub(super) fn dependencies(&self) -> &Dependencies {
        let analysis = self.analysis();
        analysis.dependencies.get_or_init(|| {
            let loaded = &analysis.program;
            let module = loaded.whole();
            let symbols = module
                .items
                .iter()
                .map(|item| match item {
                    Item::Fn(f) => self.workspace_name(loaded, &f.name).map(str::to_owned),
                    _ => None,
                })
                .collect();
            let forward = item_mentions(module);
            let mut reverse = vec![Vec::new(); forward.len()];
            for (i, edges) in forward.iter().enumerate() {
                for &target in edges {
                    reverse[target].push(i);
                }
            }
            Dependencies {
                symbols,
                forward,
                reverse,
            }
        })
    }

    /// Pin the root and all workspace functions reachable in the current draft.
    /// The compiler's conservative graph includes mentions in contracts and types.
    /// Returns the canonical names for this observation in sorted order.
    pub fn observe_transitive(&mut self, name: &str) -> Result<Vec<String>, String> {
        let (root, _) = self.require_function(name)?;
        let dependencies = self.dependencies();
        let symbols = &dependencies.symbols;
        let start = symbols
            .iter()
            .position(|key| key.as_deref() == Some(root))
            .ok_or_else(|| format!("unknown function '{name}'"))?;

        // Traverse even unversioned items (e.g. impls), but pin only workspace functions.
        let keys = &dependencies.forward;
        let mut seen = vec![false; keys.len()];
        let mut stack = vec![start];
        seen[start] = true;
        let mut reads = Vec::new();
        while let Some(i) = stack.pop() {
            if let Some(key) = &symbols[i] {
                reads.push(key.to_owned());
            }
            for &next in &keys[i] {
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

#[cfg(test)]
mod tests {
    use super::super::{PatchOp, Workspace};

    #[test]
    fn dependency_index_follows_the_validated_program() {
        let ws =
            Workspace::new("module m\nfn f() -> u64 { 1 }\nfn g() -> u64 { f() }".into()).unwrap();
        let mut tx = ws.begin();
        let sibling = ws.begin();
        assert!(tx.analysis().dependencies.get().is_none());
        tx.dependents("f").unwrap();
        let shared = sibling.analysis().dependencies.get().unwrap();
        let edit = |code: &str| PatchOp::ReplaceBody {
            fn_name: "g".into(),
            body_src: code.into(),
        };
        assert!(tx.patch(edit("{ false }")).is_err());
        assert!(std::ptr::eq(shared, tx.dependencies()));
        tx.patch(edit("{ 2 }")).unwrap();
        assert!(tx.analysis().dependencies.get().is_none());
        assert_eq!(tx.observe_transitive("g").unwrap(), ["g"]);
        assert!(!std::ptr::eq(shared, tx.dependencies()));
        ws.commit(tx).unwrap();
        assert!(ws.begin().analysis().dependencies.get().is_some());
    }
}
