use super::Transaction;
use crate::ai::program::{Loaded, Program};
use crate::frontend::fn_key::item_keys;
use crate::incremental::IncrementalDb;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

struct Proof {
    status: &'static str,
    input: String,
}

impl Transaction {
    /// Conservative reverse references from the draft's write set, relative to
    /// its base. This does not observe functions or replay against a newer head.
    pub fn impact(&self) -> Result<Value, String> {
        let base = &self.base.snapshot;
        let writes: Vec<_> = self
            .writes
            .iter()
            .map(String::as_str)
            .filter(|name| base.resolve(name).is_some() || self.require_function(name).is_ok())
            .collect();
        let mut reply = json!({
            "base_revision": self.base_revision(),
            "writes": writes,
            "conservative": true,
            "direct_callers": [],
            "transitive_callers": [],
            "proofs": {},
        });
        if writes.is_empty() {
            return Ok(reply);
        }
        let draft = self.draft.as_ref().ok_or("missing draft")?;
        let loaded = Program::load_virtual(base.entry(), &draft.files)?;
        let (direct, callers) = self.callers(&loaded);
        let original = Program::load_virtual(base.entry(), base.files())?;
        let before = self.proofs(&original, &self.base.cache);
        let after = self.proofs(&loaded, &draft.cache);
        for name in writes.into_iter().chain(callers.iter().copied()) {
            let old = before.get(name);
            let new = after.get(name);
            reply["proofs"][name] = json!({
                "before": old.map(|p| p.status),
                "after": new.map(|p| p.status),
                "inputs_changed": old.map(|p| &p.input) != new.map(|p| &p.input),
            });
        }
        reply["direct_callers"] = json!(direct);
        reply["transitive_callers"] = json!(callers);
        Ok(reply)
    }

    fn callers(&self, loaded: &Loaded) -> (BTreeSet<&str>, BTreeSet<&str>) {
        let symbols = self.item_symbols(loaded);
        let mut reverse = vec![Vec::new(); symbols.len()];
        let mut seen = vec![false; symbols.len()];
        let mut stack = Vec::new();
        for (i, key) in item_keys(loaded.whole()).into_iter().enumerate() {
            for target in key.mentions {
                reverse[target].push(i);
            }
            if symbols[i].is_some_and(|name| self.writes.contains(name)) {
                seen[i] = true;
                stack.push(i);
            }
        }

        // Mark all roots first. A cycle or another edited caller must not
        // reintroduce a write as its own dependent.
        let direct = stack
            .iter()
            .flat_map(|&root| &reverse[root])
            .filter(|&&i| !seen[i])
            .filter_map(|&i| symbols[i])
            .collect();
        let mut callers = BTreeSet::new();
        while let Some(i) = stack.pop() {
            for &next in &reverse[i] {
                if !seen[next] {
                    seen[next] = true;
                    stack.push(next);
                    if let Some(name) = symbols[next] {
                        callers.insert(name);
                    }
                }
            }
        }
        (direct, callers)
    }

    fn proofs(&self, loaded: &Loaded, cache: &IncrementalDb) -> BTreeMap<&str, Proof> {
        // Non-cacheable results can require verification again. Keep all
        // resulting cache entries and last-seen proof keys private to this read.
        let mut check = cache.clone().check_incremental(loaded.whole());
        check
            .verifications
            .into_iter()
            .filter_map(|v| {
                // A removed function can only be resolved in the base snapshot.
                let name = self.workspace_name(loaded, &v.fn_name).or_else(|| {
                    let base = &self.base.snapshot;
                    let qualified = loaded.qualified_name(&v.fn_name)?;
                    base.resolve(base.canonical(&qualified)).map(|(key, _)| key)
                })?;
                let input = check.full_hashes.remove(&v.fn_name)?;
                Some((
                    name,
                    Proof {
                        status: v.status.as_str(),
                        input,
                    },
                ))
            })
            .collect()
    }
}
