use super::{Snapshot, Transaction};
use crate::{ast::Item, parser::parse_module, patch::PatchOp};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const CAPACITY: usize = 128;
pub(super) type History = Vec<Record>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    revision: u64,
    parent_digest: String,
    digest: String,
    writes: Vec<Write>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    symbol: String,
    path: String,
    action: Action,
    symbol_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Add,
    Write,
    Remove,
}

fn test_prefix(path: &str) -> String {
    format!("test:{}:{path}:", path.len())
}

fn tests(snapshot: &Snapshot, path: &str) -> BTreeSet<String> {
    let prefix = test_prefix(path);
    parse_module(&snapshot.files()[path])
        .expect("validated snapshot")
        .items
        .into_iter()
        .filter_map(|item| match item {
            Item::Test(test) => Some(format!("{prefix}{}", test.name)),
            _ => None,
        })
        .collect()
}

pub(super) fn append(parent: &Snapshot, next: &Snapshot, tx: &Transaction) -> History {
    let mut writes = Vec::new();
    let mut test_writes = BTreeMap::<String, BTreeSet<String>>::new();
    for change in next
        .changes_since(parent.revision())
        .expect("parent revision")
    {
        let symbol = change.symbol;
        let path = change.path;
        let (action, owner) = match (parent.version(&symbol), next.version(&symbol)) {
            (None, Some(_)) => (Action::Add, next),
            (Some(_), Some(_)) => (Action::Write, next),
            (Some(_), None) => (Action::Remove, parent),
            (None, None) if symbol.starts_with("type:") => {
                let is_add = tx
                    .appends
                    .iter()
                    .any(|a| a.key == symbol && a.members.is_empty());
                (if is_add { Action::Add } else { Action::Write }, next)
            }
            (None, None) => {
                test_writes.entry(path).or_default().insert(symbol);
                continue;
            }
        };
        writes.push(Write {
            symbol_id: owner.symbol_id(&symbol),
            symbol,
            path,
            action,
        });
    }

    // Legacy AddTest appends have no version slot. Compare the winning
    // snapshots so a replay never claims a competing transaction's tests.
    for edit in &tx.operations {
        if matches!(edit.op, PatchOp::AddTest { .. }) {
            test_writes.entry(edit.path.clone()).or_default();
        }
    }
    for (path, mut symbols) in test_writes {
        let after = tests(next, &path);
        symbols.extend(after.difference(&tests(parent, &path)).cloned());
        for symbol in symbols {
            writes.push(Write {
                action: if after.contains(&symbol) {
                    Action::Add
                } else {
                    Action::Remove
                },
                symbol,
                path: path.clone(),
                symbol_id: None,
            });
        }
    }
    writes.sort_by(|a, b| a.symbol.cmp(&b.symbol));

    let previous = parent.history();
    let mut history = previous[previous.len().saturating_sub(CAPACITY - 1)..].to_vec();
    history.push(Record {
        revision: next.revision(),
        parent_digest: parent.content_digest().to_owned(),
        digest: next.content_digest().to_owned(),
        writes,
    });
    history
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Write {
    fn valid(&self, head: &Snapshot) -> bool {
        if self.symbol.is_empty() || !head.files().contains_key(&self.path) {
            return false;
        }
        if self
            .symbol
            .starts_with(&format!("type:{}:{}:", self.path.len(), self.path))
        {
            return self.symbol_id.is_none()
                && !matches!(self.action, Action::Remove)
                && head
                    .other_writes()
                    .get(&self.symbol)
                    .is_some_and(|(path, _)| path == &self.path);
        }
        if self.symbol.starts_with(&test_prefix(&self.path)) {
            return self.symbol_id.is_none() && !matches!(self.action, Action::Write);
        }
        if !self.symbol_id.as_deref().is_some_and(valid_digest) {
            return false;
        }
        // A removed function's canonical name and file survive as a tombstone.
        match head.resolve(&self.symbol) {
            Some((name, path)) => name == self.symbol && path == self.path,
            None => head
                .other_writes()
                .get(&self.symbol)
                .is_some_and(|(path, _)| path == &self.path),
        }
    }
}

pub(super) fn validate(head: &Snapshot, history: &[Record]) -> Result<(), String> {
    if history.len() > CAPACITY {
        return Err("too many history records".into());
    }
    let mut revision = head.revision();
    let mut digest = head.content_digest();
    for record in history.iter().rev() {
        if revision == 0 || record.revision != revision {
            return Err("history must be a contiguous suffix of the head".into());
        }
        if record.digest != digest || !valid_digest(&record.parent_digest) {
            return Err("invalid history digest chain".into());
        }
        if record.writes.is_empty()
            || record
                .writes
                .windows(2)
                .any(|pair| pair[0].symbol >= pair[1].symbol)
            || !record.writes.iter().all(|write| write.valid(head))
        {
            return Err("invalid history writes".into());
        }
        digest = &record.parent_digest;
        revision -= 1;
    }
    Ok(())
}

pub(super) fn page(head: &Snapshot, since: Option<u64>, limit: usize) -> Result<Value, Value> {
    let error = |code: &str, message: &str| json!({"ok": false, "error": {"code": code, "message": message}});
    if !(1..=CAPACITY).contains(&limit) {
        return Err(error(
            "invalid_request",
            "history limit must be between 1 and 128",
        ));
    }
    let history = head.history();
    let revision = head.revision();
    let floor = revision - history.len() as u64;
    let since = since.unwrap_or(floor);
    if since > revision {
        return Err(error(
            "invalid_revision",
            "history cursor exceeds the head revision",
        ));
    }
    if since < floor {
        let mut response = error("history_pruned", "history cursor predates retained entries");
        response["error"]["floor"] = json!(floor);
        return Err(response);
    }
    let remaining = &history[(since - floor) as usize..];
    let entries = &remaining[..limit.min(remaining.len())];
    Ok(json!({
        "ok": true,
        "head_revision": revision,
        "floor": floor,
        "entries": entries,
        "next_since": entries.last().map_or(since, |record| record.revision),
        "has_more": entries.len() < remaining.len(),
    }))
}
