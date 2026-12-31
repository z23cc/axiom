use super::{Draft, Edit, Head, PatchOp, Transaction};
use crate::ast::{Expr, Item};
use crate::parser::parse_module;
use crate::smt::index::{walk_block, Node};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

// Present only during a run of named fills. The value is the function version
// immediately before the run, including writes that restored identical bytes.
pub(super) type Barriers = Arc<BTreeMap<String, u64>>;

#[derive(Default)]
struct Holes {
    total: usize,
    named: BTreeMap<String, usize>,
}

fn holes(source: &str, function: &str) -> Option<Holes> {
    let module = parse_module(source).ok()?;
    let body = module.items.iter().find_map(|item| match item {
        Item::Fn(f) if f.name == function => Some(&f.body),
        _ => None,
    })?;
    let mut holes = Holes::default();
    walk_block(body, &mut |node| {
        if let Node::Expr(Expr::Hole { name, .. }) = node {
            holes.total += 1;
            if let Some(name) = name {
                *holes.named.entry(name.clone()).or_default() += 1;
            }
        }
    });
    Some(holes)
}

impl Transaction {
    pub(super) fn record_fills(
        &mut self,
        writes: &BTreeSet<String>,
        edits: &[Edit],
        draft: &Draft,
    ) {
        // Only body replacements can be batched. A strict edit stays strict
        // even if the transaction subsequently fills a named hole.
        let [Edit {
            path,
            op: PatchOp::FillHole {
                fn_name, hole_id, ..
            },
        }] = edits
        else {
            for key in writes {
                self.fills.remove(key);
            }
            return;
        };
        let key = writes.first().expect("a fill writes one function");
        if self.writes.contains(key) && !self.fills.contains_key(key) {
            return;
        }
        let positional = hole_id
            .strip_prefix("hole_")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        // A fill replaces exactly one expression. The count falls by one
        // precisely when the replacement itself contains no holes.
        let eligible = hole_id != "*"
            && !positional
            && holes(&self.files()[path], fn_name).is_some_and(|before| {
                before.named.get(hole_id) == Some(&1)
                    && holes(&draft.files[path], fn_name)
                        .is_some_and(|after| after.total + 1 == before.total)
            });
        if eligible {
            self.fills
                .entry(key.clone())
                .or_default()
                .insert(hole_id.clone());
        } else {
            self.fills.remove(key);
        }
    }

    pub(super) fn independent_fills(&self, current: &Head, key: &str) -> bool {
        let (Some(ids), Some(&barrier)) = (self.fills.get(key), current.barriers.get(key)) else {
            return false;
        };
        if barrier > self.base_revision() {
            return false;
        }
        let Some((_, path)) = current.snapshot.resolve(key) else {
            return false;
        };
        let local = key.rsplit("::").next().unwrap_or(key);
        holes(&current.snapshot.files()[path], local)
            .is_some_and(|remaining| ids.iter().all(|id| remaining.named.get(id) == Some(&1)))
    }

    pub(super) fn next_barriers(&self, current: &Head) -> Barriers {
        let mut barriers = current.barriers.clone();
        for key in &self.writes {
            if self.fills.contains_key(key) {
                if !barriers.contains_key(key) {
                    let version = current.snapshot.version(key).expect("known write target");
                    Arc::make_mut(&mut barriers).insert(key.clone(), version);
                }
            } else if barriers.contains_key(key) {
                Arc::make_mut(&mut barriers).remove(key);
            }
        }
        barriers
    }
}
