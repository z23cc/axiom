use super::{deprecation, Package};
use crate::doc::Symbol;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn structure(symbol: &Symbol) -> Value {
    json!({
        "kind": symbol.kind,
        "parent": symbol.parent,
        "signature": symbol.signature,
        "metadata": symbol.metadata,
    })
}

pub(super) fn compare(old: &Package, new: &Package) -> Value {
    // An impl's anchor uses its first method and its outline lists methods in source
    // order. Individual method IDs already distinguish traits at the same path.
    let mut entries = BTreeMap::new();
    for (side, package) in [old, new].into_iter().enumerate() {
        for symbol in &package.index.symbols {
            if symbol.visibility == "public" && symbol.kind != "impl" {
                let key = (&symbol.path, &symbol.id);
                entries.entry(key).or_insert([None, None])[side] = Some(symbol);
            }
        }
    }

    let mut compatible = true;
    let mut changes = Vec::new();
    for ((path, id), pair) in entries {
        match pair {
            [None, Some(_)] => changes.push(json!({"path": path, "id": id, "kind": "added"})),
            [Some(_), None] => {
                compatible = false;
                changes.push(json!({"path": path, "id": id, "kind": "removed"}));
            }
            [Some(before), Some(after)] => {
                let from = structure(before);
                let to = structure(after);
                if from != to {
                    compatible = false;
                    changes.push(json!({
                        "path": path, "id": id, "kind": "changed", "old": from, "new": to
                    }));
                }

                let previous = deprecation::reason(&before.docs);
                let current = deprecation::reason(&after.docs);
                if previous != current {
                    let kind = if current.is_some() {
                        "deprecated"
                    } else {
                        "undeprecated"
                    };
                    changes.push(json!({
                        "path": path, "id": id, "kind": kind, "reason": current,
                        "previous_reason": previous
                    }));
                }
            }
            [None, None] => unreachable!("each entry comes from at least one package"),
        }
    }
    json!({"compatible": compatible, "changes": changes})
}
