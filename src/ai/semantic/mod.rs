//! Immutable module revisions and optimistic, function-granularity editing.
//! Validation covers compiler obligations. Callers must pin any additional
//! implementation assumptions with Transaction::observe.

pub mod protocol;
mod snapshot;
pub use snapshot::Snapshot;

use crate::ai::program::Program;
use crate::incremental::IncrementalDb;
use crate::patch::{apply_patch_with_cache, parse_source, PatchOp};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex};

pub struct Workspace {
    identity: Arc<()>,
    head: Mutex<Head>,
}

#[derive(Clone)]
struct Head {
    snapshot: Snapshot,
    cache: Arc<IncrementalDb>,
}

struct Draft {
    source: String,
    cache: IncrementalDb,
    cache_hits: usize,
}

pub struct Transaction {
    owner: Arc<()>,
    base: Head,
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
    operations: Vec<PatchOp>,
    draft: Option<Draft>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommitError {
    Conflict { symbol: String },
    Rejected(String),
    Foreign,
    Empty,
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict { symbol } => write!(f, "function '{symbol}' changed since begin"),
            Self::Rejected(reason) => f.write_str(reason),
            Self::Foreign => f.write_str("transaction belongs to another workspace"),
            Self::Empty => f.write_str("transaction contains no edits"),
        }
    }
}

impl std::error::Error for CommitError {}

fn validated(source: &str, cache: &IncrementalDb, op: &PatchOp) -> Result<Draft, String> {
    // A rejected check can still cache results for some functions.
    let mut cache = cache.clone();
    let (outcome, cache_hits) =
        apply_patch_with_cache(&Program::alone(), source, op, Some(&mut cache))?;
    if !outcome.committed {
        return Err(outcome.summary);
    }
    Ok(Draft {
        source: outcome.patched_source,
        cache,
        cache_hits,
    })
}

impl Workspace {
    pub fn new(source: String) -> Result<Self, String> {
        let snapshot = Snapshot::initial(source)?;
        let mut cache = IncrementalDb::new();
        let module = parse_source(snapshot.source())?;
        let (report, ..) = crate::acp::analyze_module_incremental(&mut cache, &module);
        if !report.allows_codegen() {
            return Err("initial module failed verification".into());
        }
        Ok(Self {
            identity: Arc::new(()),
            head: Mutex::new(Head {
                snapshot,
                cache: Arc::new(cache),
            }),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.head
            .lock()
            .expect("workspace lock poisoned")
            .snapshot
            .clone()
    }

    pub fn begin(&self) -> Transaction {
        Transaction {
            owner: self.identity.clone(),
            base: self.head.lock().expect("workspace lock poisoned").clone(),
            reads: BTreeSet::new(),
            writes: BTreeSet::new(),
            operations: Vec::new(),
            draft: None,
        }
    }

    /// Consume a transaction. Only the final revision comparison and publish
    /// hold the head lock. A racing publication invalidates the candidate.
    pub fn commit(&self, tx: Transaction) -> Result<Snapshot, CommitError> {
        if !Arc::ptr_eq(&self.identity, &tx.owner) {
            return Err(CommitError::Foreign);
        }
        let mut draft = tx.draft.ok_or(CommitError::Empty)?;
        let batch = PatchOp::Batch(tx.operations);
        let mut current = tx.base.clone();
        loop {
            let next = current
                .snapshot
                .next(draft.source, &tx.writes)
                .map_err(CommitError::Rejected)?;
            let candidate = Head {
                snapshot: next.clone(),
                cache: Arc::new(draft.cache),
            };
            current = {
                let mut head = self.head.lock().expect("workspace lock poisoned");
                if head.snapshot.revision() == current.snapshot.revision() {
                    *head = candidate;
                    return Ok(next);
                }
                head.clone()
            };
            for symbol in tx.writes.union(&tx.reads) {
                if current.snapshot.version(symbol) != tx.base.snapshot.version(symbol) {
                    return Err(CommitError::Conflict {
                        symbol: symbol.clone(),
                    });
                }
            }
            // Re-resolve ranges against the new text and check the combination,
            // including callers outside the explicitly observed set.
            draft = validated(current.snapshot.source(), &current.cache, &batch)
                .map_err(CommitError::Rejected)?;
        }
    }
}

impl Transaction {
    pub fn base_revision(&self) -> u64 {
        self.base.snapshot.revision()
    }

    pub fn source(&self) -> &str {
        self.draft
            .as_ref()
            .map_or_else(|| self.base.snapshot.source(), |draft| &draft.source)
    }

    /// Reused function results (including Unchecked) in the last accepted
    /// draft check, or zero before the first successful edit.
    pub fn cache_hits(&self) -> usize {
        self.draft.as_ref().map_or(0, |draft| draft.cache_hits)
    }

    fn require_function(&self, name: &str) -> Result<(), String> {
        self.base
            .snapshot
            .version(name)
            .map(|_| ())
            .ok_or_else(|| format!("unknown function '{name}'"))
    }

    /// Pin the named implementation, including edits that restore its original text.
    pub fn observe(&mut self, name: &str) -> Result<(), String> {
        self.require_function(name)?;
        self.reads.insert(name.to_owned());
        Ok(())
    }

    /// Failed operations leave both the draft and the write set unchanged.
    pub fn patch(&mut self, op: PatchOp) -> Result<(), String> {
        let name = match &op {
            PatchOp::ReplaceBody { fn_name, .. } | PatchOp::FillHole { fn_name, .. } => fn_name,
            _ => return Err("expected ReplaceBody or FillHole".into()),
        };
        self.require_function(name)?;
        let cache = self
            .draft
            .as_ref()
            .map_or(self.base.cache.as_ref(), |draft| &draft.cache);
        let draft = validated(self.source(), cache, &op)?;
        self.writes.insert(name.clone());
        self.operations.push(op);
        self.draft = Some(draft);
        Ok(())
    }
}
