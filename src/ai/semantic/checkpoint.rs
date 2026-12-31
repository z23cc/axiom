use super::{snapshot::Receipts, Files, Snapshot, Workspace};
use crate::sha256::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const FORMAT: u64 = 1;

pub(super) fn valid_receipt_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    payload: Payload,
    checksum: String,
}

// Field order and sorted map keys define the compact JSON hashed for format 1.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    format: u64,
    inline: bool,
    entry: String,
    files: Files,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    graph: Option<std::sync::Arc<super::disk::Graph>>,
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    test_revision: Option<u64>,
    versions: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    receipts: Receipts,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    other: BTreeMap<String, (String, u64)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    births: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history: super::history::History,
}

impl Payload {
    fn checksum(&self) -> String {
        sha256_hex(&serde_json::to_vec(self).expect("JSON-compatible checkpoint payload"))
    }
}

impl Snapshot {
    pub(super) fn checkpoint(&self) -> Value {
        let versions = self.canonical_versions();
        let revision = self.revision();
        // Test-only commits advance the head without stamping a function.
        let test_revision = (revision
            > versions
                .values()
                .chain(self.other_writes().values().map(|(_, rev)| rev))
                .copied()
                .max()
                .unwrap_or(0))
        .then_some(revision);
        let payload = Payload {
            format: FORMAT,
            inline: self.is_inline(),
            entry: self.entry().to_owned(),
            files: self.files().clone(),
            graph: self.files().1.clone(),
            revision,
            test_revision,
            versions,
            receipts: self.receipts().clone(),
            other: self.other_writes().clone(),
            births: self.canonical_births(),
            history: self.history().to_vec(),
        };
        serde_json::to_value(Checkpoint {
            checksum: payload.checksum(),
            payload,
        })
        .expect("JSON-compatible checkpoint")
    }
}

impl Workspace {
    /// Capture one committed head, excluding transactions and compiler state.
    pub fn checkpoint(&self) -> Value {
        self.snapshot().checkpoint()
    }

    /// Recompile a checkpoint into a fresh workspace. The checksum detects
    /// corruption but does not authenticate the supplied source or history.
    pub fn restore(checkpoint: Value) -> Result<Self, String> {
        // Serde also accepts positional arrays for structs.
        if !checkpoint["payload"].is_object() {
            return Err("expected a checkpoint with a payload object".into());
        }
        if let Some(receipts) = checkpoint["payload"]["receipts"].as_object() {
            if receipts.values().any(|receipt| !receipt.is_object()) {
                return Err("expected checkpoint receipt objects".into());
            }
        }
        if let Some(records) = checkpoint["payload"]["history"].as_array() {
            for record in records {
                if !record.is_object()
                    || record["writes"].as_array().is_some_and(|writes| {
                        writes
                            .iter()
                            .any(|w| !w.is_object() || w.get("symbol_id").is_none())
                    })
                {
                    return Err("expected history records and writes as objects".into());
                }
            }
        }
        let Checkpoint {
            mut payload,
            checksum,
        } = serde_json::from_value(checkpoint).map_err(|e| e.to_string())?;
        if payload.format != FORMAT {
            return Err("unsupported checkpoint format".into());
        }
        if payload.checksum() != checksum {
            return Err("checkpoint checksum mismatch".into());
        }
        if payload.inline && payload.graph.is_some() {
            return Err("inline checkpoint cannot contain a package graph".into());
        }
        payload.files.1 = payload.graph;
        let snapshot = Snapshot::from_checkpoint(
            payload.entry,
            payload.files,
            payload.inline,
            payload.revision,
            payload.test_revision,
            payload.versions,
            payload.other,
        )?;
        let mut snapshot = snapshot.restore_metadata(payload.receipts, payload.births)?;
        super::history::validate(&snapshot, &payload.history)?;
        snapshot.set_history(payload.history);
        Self::open(snapshot)
    }
}
