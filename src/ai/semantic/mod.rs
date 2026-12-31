//! Immutable module revisions and optimistic, function-granularity editing.
//! Validation covers compiler obligations. Callers must pin any additional
//! implementation assumptions with Transaction::observe.

pub mod protocol;
mod snapshot;
pub use snapshot::Snapshot;

use crate::patch::{apply_transactional_patch, PatchOp};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex};

pub struct Workspace {
    identity: Arc<()>,
    head: Mutex<Snapshot>,
}

pub struct Transaction {
    owner: Arc<()>,
    base: Snapshot,
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
    operations: Vec<PatchOp>,
    draft: Option<String>,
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

fn validated(source: &str, op: &PatchOp) -> Result<String, String> {
    let outcome = apply_transactional_patch(source, op)?;
    if outcome.committed {
        Ok(outcome.patched_source)
    } else {
        Err(outcome.summary)
    }
}

impl Workspace {
    pub fn new(source: String) -> Result<Self, String> {
        let base = Snapshot::initial(source)?;
        if !crate::acp::analyze_source(base.source())?.allows_codegen() {
            return Err("initial module failed verification".into());
        }
        Ok(Self {
            identity: Arc::new(()),
            head: Mutex::new(base),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.head.lock().expect("workspace lock poisoned").clone()
    }

    pub fn begin(&self) -> Transaction {
        Transaction {
            owner: self.identity.clone(),
            base: self.snapshot(),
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
                .next(draft, &tx.writes)
                .map_err(CommitError::Rejected)?;
            {
                let mut head = self.head.lock().expect("workspace lock poisoned");
                if head.revision() == current.revision() {
                    *head = next.clone();
                    return Ok(next);
                }
                current = head.clone();
            }
            for symbol in tx.writes.union(&tx.reads) {
                if current.version(symbol) != tx.base.version(symbol) {
                    return Err(CommitError::Conflict {
                        symbol: symbol.clone(),
                    });
                }
            }
            // Re-resolve ranges against the new text and check the combination,
            // including callers outside the explicitly observed set.
            draft = validated(current.source(), &batch).map_err(CommitError::Rejected)?;
        }
    }
}

impl Transaction {
    pub fn base_revision(&self) -> u64 {
        self.base.revision()
    }

    pub fn source(&self) -> &str {
        self.draft.as_deref().unwrap_or_else(|| self.base.source())
    }

    fn require_function(&self, name: &str) -> Result<(), String> {
        self.base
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
        let source = validated(self.source(), &op)?;
        self.writes.insert(name.clone());
        self.operations.push(op);
        self.draft = Some(source);
        Ok(())
    }
}
