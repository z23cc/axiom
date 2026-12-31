//! Immutable module revisions and optimistic, function-granularity editing.
//! Validation covers compiler obligations. Callers must pin any additional
//! implementation assumptions with Transaction::observe.

pub mod protocol;
mod snapshot;
pub use snapshot::Snapshot;

use crate::ai::program::Program;
use crate::incremental::IncrementalDb;
use crate::patch::{apply_patch_op, validate_graph, PatchOp};
use std::collections::{BTreeMap, BTreeSet};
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

type Files = BTreeMap<String, String>;

struct Edit {
    path: String,
    op: PatchOp,
}

struct Draft {
    files: Files,
    cache: IncrementalDb,
    cache_hits: usize,
}

pub struct Transaction {
    owner: Arc<()>,
    base: Head,
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
    operations: Vec<Edit>,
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

fn validated(
    entry: &str,
    sources: &Files,
    cache: &IncrementalDb,
    edits: &[Edit],
) -> Result<Draft, String> {
    let before = Program::load_virtual(entry, sources)?;
    let mut files = sources.clone();
    for edit in edits {
        let text = files.get_mut(&edit.path).ok_or("missing edit target")?;
        *text = apply_patch_op(text, &edit.op)?.0;
    }
    // Always link from the original root, even if a leaf was the only edit.
    let after = Program::load_virtual(entry, &files)?;
    let mut cache = cache.clone();
    let fill = matches!(
        edits,
        [Edit {
            op: PatchOp::FillHole { .. },
            ..
        }]
    );
    let cache_hits = validate_graph(&before, &after, &mut cache, fill)?;
    Ok(Draft {
        files,
        cache,
        cache_hits,
    })
}

impl Workspace {
    pub fn new(source: String) -> Result<Self, String> {
        Self::open(Snapshot::initial(source)?)
    }

    /// Open one entry and exactly its reachable user modules, all supplied in memory.
    pub fn from_files(entry: String, files: Files) -> Result<Self, String> {
        Self::open(Snapshot::from_files(entry, files)?)
    }

    fn open(snapshot: Snapshot) -> Result<Self, String> {
        let mut cache = IncrementalDb::new();
        let loaded = Program::load_virtual(snapshot.entry(), snapshot.files())?;
        let (report, ..) = crate::acp::analyze_module_incremental(&mut cache, loaded.whole());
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
        let mut current = tx.base.clone();
        loop {
            let next = current
                .snapshot
                .next(draft.files, &tx.writes)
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
            draft = validated(
                current.snapshot.entry(),
                current.snapshot.files(),
                &current.cache,
                &tx.operations,
            )
            .map_err(CommitError::Rejected)?;
        }
    }
}

impl Transaction {
    pub fn base_revision(&self) -> u64 {
        self.base.snapshot.revision()
    }

    pub fn source(&self) -> &str {
        &self.files()[self.base.snapshot.entry()]
    }

    pub fn files(&self) -> &Files {
        self.draft
            .as_ref()
            .map_or_else(|| self.base.snapshot.files(), |draft| &draft.files)
    }

    /// Reused function results (including Unchecked) in the last accepted
    /// draft check, or zero before the first successful edit.
    pub fn cache_hits(&self) -> usize {
        self.draft.as_ref().map_or(0, |draft| draft.cache_hits)
    }

    fn require_function(&self, name: &str) -> Result<(&str, &str), String> {
        self.base
            .snapshot
            .resolve(name)
            .ok_or_else(|| format!("unknown function '{name}'"))
    }

    /// Pin the named implementation, including edits that restore its original text.
    pub fn observe(&mut self, name: &str) -> Result<(), String> {
        let (key, _) = self.require_function(name)?;
        self.reads.insert(key.to_owned());
        Ok(())
    }

    /// Check a single edit or a batch of distinct body replacements as one draft.
    /// Failed operations leave the draft, write set and replay log unchanged.
    pub fn patch(&mut self, op: PatchOp) -> Result<(), String> {
        let (ops, batch) = match op {
            PatchOp::Batch(ops) if ops.is_empty() => return Err("empty batch".into()),
            PatchOp::Batch(ops) => (ops, true),
            op => (vec![op], false),
        };
        let mut writes = BTreeSet::new();
        let mut edits = Vec::with_capacity(ops.len());
        for mut op in ops {
            let name = match &mut op {
                PatchOp::ReplaceBody { fn_name, .. } => fn_name,
                _ if batch => return Err("batch accepts only ReplaceBody".into()),
                PatchOp::FillHole { fn_name, .. } => fn_name,
                _ => return Err("expected ReplaceBody or FillHole".into()),
            };
            let (key, path) = self.require_function(name)?;
            if !writes.insert(key.to_owned()) {
                return Err(format!("duplicate batch target '{key}'"));
            }
            if let Some((_, local)) = name.rsplit_once("::") {
                *name = local.to_owned();
            }
            edits.push(Edit {
                path: path.to_owned(),
                op,
            });
        }
        let cache = self
            .draft
            .as_ref()
            .map_or(self.base.cache.as_ref(), |draft| &draft.cache);
        let draft = validated(self.base.snapshot.entry(), self.files(), cache, &edits)?;
        self.writes.extend(writes);
        self.operations.extend(edits);
        self.draft = Some(draft);
        Ok(())
    }
}
