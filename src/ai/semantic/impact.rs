use super::{Analysis, Transaction};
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
        let (direct, callers) = self.callers(|symbol| symbol == key);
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
        if let Some(cached) = self.draft.as_ref().and_then(|draft| draft.impact.get()) {
            return Ok(cached.as_ref().clone());
        }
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
        let (direct, callers) = self.callers(|name| self.writes.contains(name));
        let before = self.proofs(&self.base.analysis);
        let after = self.proofs(&draft.analysis);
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
        // Inconclusive checks must be retried, even if the retry in proofs succeeded.
        if self.base.analysis.cache.current_proofs().is_some()
            && draft.analysis.cache.current_proofs().is_some()
        {
            let _ = draft.impact.set(std::sync::Arc::new(reply.clone()));
        }
        Ok(reply)
    }

    fn callers(&self, is_root: impl Fn(&str) -> bool) -> (BTreeSet<&str>, BTreeSet<&str>) {
        let dependencies = self.dependencies();
        let symbols = &dependencies.symbols;
        let reverse = &dependencies.reverse;
        let mut seen = vec![false; symbols.len()];
        let mut stack = Vec::new();
        for (i, key) in symbols.iter().enumerate() {
            if key.as_deref().is_some_and(&is_root) {
                seen[i] = true;
                stack.push(i);
            }
        }

        // Mark all roots first so cycles cannot reintroduce a root as a dependent.
        let direct = stack
            .iter()
            .flat_map(|&root| &reverse[root])
            .filter(|&&i| !seen[i])
            .filter_map(|&i| symbols[i].as_deref())
            .collect();
        let mut callers = BTreeSet::new();
        while let Some(i) = stack.pop() {
            for &next in &reverse[i] {
                if !seen[next] {
                    seen[next] = true;
                    stack.push(next);
                    if let Some(name) = symbols[next].as_deref() {
                        callers.insert(name);
                    }
                }
            }
        }
        (direct, callers)
    }

    fn proofs(&self, analysis: &Analysis) -> BTreeMap<&str, Proof> {
        let loaded = &analysis.program;
        let resolve = |joined: &str| {
            self.workspace_name(loaded, joined).or_else(|| {
                // A removed function can only be resolved in the base snapshot.
                let base = &self.base.snapshot;
                let qualified = loaded.qualified_name(joined)?;
                base.resolve(base.canonical(&qualified)).map(|(key, _)| key)
            })
        };
        if let Some(current) = analysis.cache.current_proofs() {
            return current
                .filter_map(|(joined, proof)| {
                    Some((
                        resolve(joined)?,
                        Proof {
                            status: proof.status.as_str(),
                            input: proof.full_hash.clone(),
                        },
                    ))
                })
                .collect();
        }
        // Retry inconclusive results without changing the draft's cache.
        let mut check = analysis.cache.clone().check_incremental(loaded.whole());
        check
            .verifications
            .into_iter()
            .filter_map(|v| {
                Some((
                    resolve(&v.fn_name)?,
                    Proof {
                        status: v.status.as_str(),
                        input: check.full_hashes.remove(&v.fn_name)?,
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
    fn cached_impact_is_private_and_replaced_only_on_success() {
        let ws = Workspace::new(
            "module app\nfn cost() -> u64 { 1 }\nfn total() -> u64 { cost() }".into(),
        )
        .unwrap();
        let mut tx = ws.begin();
        let edit = |body: &str| PatchOp::ReplaceBody {
            fn_name: "cost".into(),
            body_src: body.into(),
        };
        tx.patch(edit("{ 2 }")).unwrap();
        let first = tx.impact().unwrap();
        assert_eq!(
            tx.draft.as_ref().unwrap().impact.get().map(|v| v.as_ref()),
            Some(&first)
        );
        assert_eq!(first["proofs"]["cost"]["inputs_changed"], true);
        let mut copy = tx.impact().unwrap();
        copy["proofs"] = json!({});
        assert_ne!(copy, first);
        assert!(tx.patch(edit("{ missing() }")).is_err());
        assert_eq!(tx.impact().unwrap(), first);
        tx.patch(edit("{ 1 }")).unwrap();
        assert!(tx.draft.as_ref().unwrap().impact.get().is_none());
        assert_eq!(
            tx.impact().unwrap()["proofs"]["cost"]["inputs_changed"],
            false
        );
    }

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
