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
    /// Find callers in the current draft without pinning the function or its callers.
    pub fn dependents(&self, name: &str) -> Result<Value, String> {
        let (key, path) = self.require_function(name)?;
        let base = &self.base.snapshot;
        let loaded = Program::load_virtual(base.entry(), self.files())?;
        let (direct, callers) = self.callers(&loaded, |symbol| symbol == key);
        Ok(json!({
            "name": key,
            "path": path,
            "symbol_id": base.symbol_id(key),
            "version": base.version(key),
            "base_revision": self.base_revision(),
            "conservative": true,
            "direct_callers": direct,
            "transitive_callers": callers,
        }))
    }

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
        let (direct, callers) = self.callers(&loaded, |name| self.writes.contains(name));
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

    fn callers(
        &self,
        loaded: &Loaded,
        is_root: impl Fn(&str) -> bool,
    ) -> (BTreeSet<&str>, BTreeSet<&str>) {
        let symbols = self.item_symbols(loaded);
        let mut reverse = vec![Vec::new(); symbols.len()];
        let mut seen = vec![false; symbols.len()];
        let mut stack = Vec::new();
        for (i, key) in item_keys(loaded.whole()).into_iter().enumerate() {
            for target in key.mentions {
                reverse[target].push(i);
            }
            if symbols[i].is_some_and(&is_root) {
                seen[i] = true;
                stack.push(i);
            }
        }

        // Mark all roots first so cycles cannot reintroduce a root as a dependent.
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

#[cfg(test)]
mod tests {
    use super::super::Workspace;
    use crate::patch::PatchOp;
    use serde_json::json;

    #[test]
    fn clean_draft_reports_sorted_callers_across_aliases_without_observing() {
        let files = [
            (
                "main.ax".into(),
                "module app
                import prices as p;
                fn subtotal() -> u64 { p::fee() }
                fn total() -> u64 { subtotal() }
                fn quote() -> u64 { p::fee() + p::fee() }"
                    .into(),
            ),
            (
                "prices.ax".into(),
                "module rates\npub fn fee() -> u64 { 1 }".into(),
            ),
        ];
        let ws = Workspace::from_files("main.ax".into(), files.into()).unwrap();
        let tx = ws.begin();
        assert!(tx.dependents("p::fee").is_err());
        assert_eq!(
            tx.dependents("rates::fee").unwrap(),
            json!({
                "name": "rates::fee",
                "path": "prices.ax",
                "symbol_id": ws.snapshot().symbol_id("rates::fee").unwrap(),
                "version": 0,
                "base_revision": 0,
                "conservative": true,
                "direct_callers": ["quote", "subtotal"],
                "transitive_callers": ["quote", "subtotal", "total"],
            })
        );
        assert_eq!(tx.dependents("app::subtotal").unwrap()["name"], "subtotal");
        assert!(tx.reads.is_empty());
    }

    #[test]
    fn draft_callers_include_edited_functions_but_exclude_the_root_in_a_cycle() {
        let ws = Workspace::new(
            "module demo
            fn leaf() -> u64 { mid() }
            fn mid() -> u64 { 1 }
            fn top() -> u64 { mid() }"
                .into(),
        )
        .unwrap();
        let mut tx = ws.begin();
        assert_eq!(
            tx.dependents("leaf").unwrap()["transitive_callers"],
            json!([])
        );
        tx.patch(PatchOp::ReplaceBody {
            fn_name: "mid".into(),
            body_src: "{ leaf() }".into(),
        })
        .unwrap();
        let query = tx.dependents("leaf").unwrap();
        assert_eq!(query["direct_callers"], json!(["mid"]));
        assert_eq!(query["transitive_callers"], json!(["mid", "top"]));
        assert_eq!(
            tx.impact().unwrap()["transitive_callers"],
            json!(["leaf", "top"])
        );
        assert!(tx.reads.is_empty());
    }
}
