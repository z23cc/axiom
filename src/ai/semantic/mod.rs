//! Immutable module revisions and optimistic, function-granularity editing.
//! Validation covers compiler obligations. Callers must pin any additional
//! implementation assumptions with Transaction::observe.

mod append;
mod checkpoint;
mod disk;
mod history;
mod holes;
mod impact;
mod items;
mod merge;
mod normalize;
pub(crate) use normalize::normalize;
pub(crate) mod policy;
pub mod protocol;
mod reads;
mod recovery;
mod rename;
#[cfg(unix)]
pub(crate) mod runner;
mod snapshot;
#[cfg(unix)]
mod storage;
mod symbols;
pub use snapshot::{Snapshot, SymbolWrite};

use crate::ai::program::SessionProgram;
use crate::ast::Item;
use crate::incremental::IncrementalDb;
use crate::patch::{apply_patch_op, validate_graph, PatchOp};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

pub struct Workspace {
    disk: Option<Mutex<disk::Disk>>,
    identity: Arc<()>,
    head: Mutex<Head>,
    retries: Mutex<()>,
}

// Keep the linked program and proof cache from the same successful validation.
struct Analysis {
    program: SessionProgram,
    cache: IncrementalDb,
    dependencies: std::sync::OnceLock<reads::Dependencies>,
}

impl Analysis {
    fn shared(program: SessionProgram, cache: IncrementalDb) -> Arc<Self> {
        Arc::new(Self {
            program,
            cache,
            dependencies: Default::default(),
        })
    }
}

#[derive(Clone)]
struct Head {
    snapshot: Snapshot,
    analysis: Arc<Analysis>,
    barriers: holes::Barriers,
    last_structure: u64,
}

/// Immutable source map. Cloning a revision shares both the map and its text.
/// Editing forks the map once and replaces only the touched buffers.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Files(
    Arc<BTreeMap<String, Arc<String>>>,
    #[serde(skip)] Option<Arc<disk::Graph>>,
);

impl From<BTreeMap<String, String>> for Files {
    fn from(files: BTreeMap<String, String>) -> Self {
        Self(
            Arc::new(
                files
                    .into_iter()
                    .map(|(path, text)| (path, Arc::new(text)))
                    .collect(),
            ),
            None,
        )
    }
}

impl std::ops::Deref for Files {
    type Target = BTreeMap<String, Arc<String>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::Index<&str> for Files {
    type Output = String;

    fn index(&self, path: &str) -> &String {
        &self.0[path]
    }
}

impl PartialEq<BTreeMap<String, String>> for Files {
    fn eq(&self, other: &BTreeMap<String, String>) -> bool {
        self.iter()
            .map(|(path, text)| (path, text.as_ref()))
            .eq(other)
    }
}

impl Files {
    fn editable(&mut self, path: &str) -> Result<&mut Arc<String>, String> {
        if self.1.as_ref().is_some_and(|g| g.read_only.contains(path)) {
            return Err(format!("read-only dependency '{path}'"));
        }
        Arc::make_mut(&mut self.0)
            .get_mut(path)
            .ok_or_else(|| format!("unknown file '{path}'"))
    }
}

#[derive(Clone)]
struct Edit {
    path: String,
    op: PatchOp,
}

#[derive(Clone)]
struct Draft {
    files: Files,
    analysis: Arc<Analysis>,
    cache_hits: usize,
    // The base and write set change only when a successful edit or replay replaces the draft.
    impact: std::sync::OnceLock<Arc<serde_json::Value>>,
}

impl Draft {
    fn new(files: Files, analysis: Arc<Analysis>, cache_hits: usize) -> Self {
        Self {
            files,
            analysis,
            cache_hits,
            impact: Default::default(),
        }
    }
}

struct Replay {
    draft: Draft,
    merged: Option<Vec<Edit>>,
}

#[derive(Clone)]
pub struct Transaction {
    owner: Arc<()>,
    base: Head,
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
    fills: BTreeMap<String, BTreeSet<String>>,
    declarations: BTreeMap<String, String>,
    appends: Vec<append::Append>,
    test_appends: Vec<Edit>,
    operations: Vec<Edit>,
    draft: Option<Draft>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommitError {
    Conflict { symbol: String },
    StaleHead { expected: u64, actual: u64 },
    Rejected(String),
    Storage(String),
    DigestMismatch { actual: String },
    Foreign,
    Empty,
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict { symbol } => write!(f, "conflict at '{symbol}' since begin"),
            Self::StaleHead { expected, actual } => {
                write!(f, "expected head revision {expected}, found {actual}")
            }
            Self::Rejected(reason) | Self::Storage(reason) => f.write_str(reason),
            Self::DigestMismatch { .. } => {
                f.write_str("candidate content differs from the reviewed digest")
            }
            Self::Foreign => f.write_str("transaction belongs to another workspace"),
            Self::Empty => f.write_str("transaction contains no edits"),
        }
    }
}

impl std::error::Error for CommitError {}

// Replaying several accepted patches can touch the same function twice.
// Keep that order, and the order of fills and test appends, on the serial path.
fn independent_bodies(edits: &[Edit]) -> Option<BTreeMap<&str, BTreeMap<&str, &str>>> {
    if edits.is_empty() {
        return None;
    }
    let mut files = BTreeMap::<&str, BTreeMap<&str, &str>>::new();
    for edit in edits {
        let PatchOp::ReplaceBody { fn_name, body_src } = &edit.op else {
            return None;
        };
        if files
            .entry(&edit.path)
            .or_default()
            .insert(fn_name, body_src)
            .is_some()
        {
            return None;
        }
    }
    Some(files)
}

fn validated(
    entry: &str,
    sources: &Files,
    analysis: &Analysis,
    edits: &[Edit],
) -> Result<Draft, String> {
    let before = &analysis.program;
    let mut files = sources.clone();
    let mut parsed = Vec::new();
    if let Some(groups) = independent_bodies(edits) {
        for (path, bodies) in groups {
            let text = files.editable(path)?;
            let (original, ranges) = before
                .original(path, text)
                .ok_or("edit source does not match analysis")?;
            let (updated, module, next_ranges) = crate::patch::replace_parsed_bodies(
                text,
                original,
                ranges,
                bodies,
                edits.len() > 1,
            )?;
            parsed.push((
                Arc::new((path.into(), updated.clone(), module)),
                next_ranges,
            ));
            *text = Arc::new(updated);
        }
    } else {
        let mut added_tests = BTreeSet::new();
        for edit in edits {
            let text = files.editable(&edit.path)?;
            let (patched, name, _) = apply_patch_op(text, &edit.op)?;
            // The runner reports tests from the entire graph by unqualified name.
            // Repeat this check on replay so concurrent appends cannot collide.
            if matches!(edit.op, PatchOp::AddTest { .. })
                && (before
                    .whole()
                    .items
                    .iter()
                    .any(|item| matches!(item, Item::Test(test) if test.name == name))
                    || !added_tests.insert(name.clone()))
            {
                return Err(format!("duplicate test '{name}'"));
            }
            *text = Arc::new(patched);
        }
    }
    // Always link from the original root, even if a leaf was the only edit.
    let after = files.link(entry, Some(before), &parsed)?;
    let mut cache = analysis.cache.clone();
    // Each staged replacement already passed strict validation. On replay
    // a fill can renumber anonymous holes even in a mixed operation log.
    let fill = edits
        .iter()
        .any(|edit| matches!(edit.op, PatchOp::FillHole { .. }));
    let cache_hits = validate_graph(before, &after, &mut cache, fill, false)?;
    Ok(Draft::new(
        files,
        Analysis::shared(after, cache),
        cache_hits,
    ))
}

impl Workspace {
    pub fn new(source: String) -> Result<Self, String> {
        Self::open(Snapshot::initial(source)?)
    }

    /// Open one entry and exactly its reachable user modules, all supplied in memory.
    pub fn from_files(entry: String, files: BTreeMap<String, String>) -> Result<Self, String> {
        Self::open(Snapshot::from_files(entry, files.into())?)
    }

    fn open(snapshot: Snapshot) -> Result<Self, String> {
        let mut cache = IncrementalDb::new();
        let loaded = snapshot.files().link(snapshot.entry(), None, &[])?;
        if !cache
            .check_candidate(loaded.whole(), None)
            .is_ok_and(|report| crate::acp::allows_codegen(&report.tier0, &report.verifications))
        {
            return Err("initial module failed verification".into());
        }
        Ok(Self {
            disk: None,
            identity: Arc::new(()),
            retries: Mutex::new(()),
            head: Mutex::new(Head {
                snapshot,
                analysis: Analysis::shared(loaded, cache),
                barriers: Default::default(),
                last_structure: 0,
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
        let base = self.head.lock().expect("workspace lock poisoned").clone();
        Transaction::at(self.identity.clone(), base)
    }
}

impl Transaction {
    fn at(owner: Arc<()>, base: Head) -> Self {
        Self {
            owner,
            base,
            reads: BTreeSet::new(),
            writes: BTreeSet::new(),
            fills: BTreeMap::new(),
            declarations: BTreeMap::new(),
            appends: Vec::new(),
            test_appends: Vec::new(),
            operations: Vec::new(),
            draft: None,
        }
    }
}

impl Workspace {
    /// Prepare the next revision on a captured head without publishing or consuming the draft.
    /// Pass the returned revision minus one to commit_if_head to pin that head.
    pub fn preview(&self, tx: &Transaction) -> Result<Snapshot, CommitError> {
        let current = self.capture(tx, None)?;
        Ok(tx.prepare(&current, None)?.snapshot)
    }

    /// Refresh the draft against one captured head without publishing it.
    /// A failed replay leaves the transaction unchanged.
    pub fn rebase(&self, tx: &mut Transaction) -> Result<(), CommitError> {
        let current = self.capture(tx, None)?;
        if let Some(Replay { draft, merged }) = tx.replay_if_stale(&current)? {
            // A later replay must retain the edits incorporated from this head.
            if let Some(operations) = merged {
                tx.operations = operations;
            }
            tx.base = current;
            tx.draft = Some(draft);
        }
        Ok(())
    }

    /// Replay against newer heads until publication succeeds or an edit conflicts.
    pub fn commit(&self, tx: Transaction) -> Result<Snapshot, CommitError> {
        self.publish(tx, None, |_| Ok(()))
    }

    /// Publish only if the workspace is still at the expected revision.
    pub fn commit_if_head(&self, tx: Transaction, expected: u64) -> Result<Snapshot, CommitError> {
        self.publish(tx, Some(expected), |_| Ok(()))
    }

    fn capture(&self, tx: &Transaction, expected: Option<u64>) -> Result<Head, CommitError> {
        if !Arc::ptr_eq(&self.identity, &tx.owner) {
            return Err(CommitError::Foreign);
        }
        let current = self.head.lock().expect("workspace lock poisoned").clone();
        if let Some(expected) = expected {
            let actual = current.snapshot.revision();
            if expected != actual {
                return Err(CommitError::StaleHead { expected, actual });
            }
        }
        if tx.draft.is_none() {
            return Err(CommitError::Empty);
        }
        Ok(current)
    }

    // Both ordinary and tested commits arrive here with their parent locked.
    fn install(
        head: &mut Head,
        mut candidate: Head,
        tx: &Transaction,
        persist: impl FnOnce(&mut Snapshot) -> Result<(), CommitError>,
    ) -> Result<Snapshot, CommitError> {
        let records = history::append(&head.snapshot, &candidate.snapshot, tx);
        candidate.snapshot.set_history(records);
        persist(&mut candidate.snapshot)?;
        *head = candidate;
        Ok(head.snapshot.clone())
    }

    fn publish(
        &self,
        mut tx: Transaction,
        expected: Option<u64>,
        persist: impl FnOnce(&mut Snapshot) -> Result<(), CommitError>,
    ) -> Result<Snapshot, CommitError> {
        let mut current = self.capture(&tx, expected)?;
        let mut retry = None;
        loop {
            let draft = tx.draft.take();
            let candidate = tx.prepare(&current, draft)?;
            let mut head = self.head.lock().expect("workspace lock poisoned");
            let actual = head.snapshot.revision();
            if actual == current.snapshot.revision() {
                return Self::install(&mut head, candidate, &tx, persist);
            }
            if let Some(expected) = expected {
                return Err(CommitError::StaleHead { expected, actual });
            }
            // Only serialize retries after losing a publication race. First
            // attempts, including conflicting or rejected edits, run independently.
            if retry.is_none() {
                drop(head);
                retry = Some(self.retries.lock().unwrap_or_else(|e| e.into_inner()));
                head = self.head.lock().expect("workspace lock poisoned");
            }
            current = head.clone();
        }
    }
}

impl Transaction {
    fn adds_function(&self) -> bool {
        self.operations
            .first()
            .is_some_and(|edit| matches!(edit.op, PatchOp::AddFn { .. }))
    }

    // Every write must be covered by the append log. Mixed batches and
    // removals have no complete replay recipe and retain the structural barrier.
    fn only_test_appends(&self) -> bool {
        !self.test_appends.is_empty()
            && self.operations.is_empty()
            && self.test_appends.len() == self.declarations.len()
            && self.writes.iter().eq(self.declarations.keys())
    }

    fn replay_if_stale(&self, current: &Head) -> Result<Option<Replay>, CommitError> {
        if current.snapshot.revision() == self.base_revision() {
            return Ok(None);
        }
        // A declaration can change name resolution even for untouched bodies.
        let replay = self.replay_edits(current)?;
        self.check_replay_bindings(current, &replay.draft.analysis.program)?;
        Ok(Some(replay))
    }

    fn replay_edits(&self, current: &Head) -> Result<Replay, CommitError> {
        let append_only = self.only_test_appends();
        if (!self.declarations.is_empty() && !append_only && !self.only_appends())
            || current.last_structure > self.base_revision()
        {
            return Err(CommitError::Conflict {
                symbol: self
                    .declarations
                    .keys()
                    .next()
                    .or_else(|| self.writes.first())
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        // New declarations can change name resolution even for untouched callers.
        if !self.adds_function()
            && !self.only_appends()
            && !self.base.snapshot.same_namespace(&current.snapshot)
        {
            return Err(CommitError::StaleHead {
                expected: self.base_revision(),
                actual: current.snapshot.revision(),
            });
        }
        if append_only {
            for key in self.declarations.keys() {
                if current
                    .snapshot
                    .other_writes()
                    .get(key)
                    .is_some_and(|(_, revision)| *revision > self.base_revision())
                {
                    return Err(CommitError::Conflict {
                        symbol: key.clone(),
                    });
                }
            }
        }
        let mut merged = None;
        for symbol in self.writes.union(&self.reads) {
            if current.snapshot.version(symbol) == self.base.snapshot.version(symbol) {
                continue;
            }
            let conflict = || CommitError::Conflict {
                symbol: symbol.clone(),
            };
            if self.reads.contains(symbol) {
                return Err(conflict());
            }
            if self.independent_fills(current, symbol) {
                continue;
            }
            if merged.is_none() {
                independent_bodies(&self.operations).ok_or_else(conflict)?;
            }
            merge::combine(
                &self.base,
                current,
                symbol,
                merged.get_or_insert_with(|| self.operations.clone()),
            )
            .ok_or_else(conflict)?;
        }
        if self.only_appends() {
            return self.replay_appends(current).map(|draft| Replay {
                draft,
                merged: None,
            });
        }
        if self.adds_function() {
            return self.replay_addition(current).map(|draft| Replay {
                draft,
                merged: None,
            });
        }
        // Re-resolve ranges against the new text and check the combination,
        // including callers outside the explicitly observed set.
        validated(
            current.snapshot.entry(),
            current.snapshot.files(),
            &current.analysis,
            if append_only {
                &self.test_appends
            } else {
                merged.as_deref().unwrap_or(&self.operations)
            },
        )
        .map(|draft| Replay { draft, merged })
        .map_err(CommitError::Rejected)
    }

    fn prepare(&self, current: &Head, draft: Option<Draft>) -> Result<Head, CommitError> {
        // Publication moves the draft. Only a preview needs its own copy of the files.
        let draft = self
            .replay_if_stale(current)?
            .map(|replay| replay.draft)
            .or(draft)
            .or_else(|| self.draft.clone())
            .ok_or(CommitError::Empty)?;
        let snapshot = current
            .snapshot
            .next(
                draft.files,
                &self.writes,
                self.adds_function(),
                &self.declarations,
            )
            .map_err(CommitError::Rejected)?;
        Ok(Head {
            last_structure: if self.declarations.is_empty()
                || self.only_test_appends()
                || self.only_appends()
            {
                current.last_structure
            } else {
                snapshot.revision()
            },
            snapshot,
            analysis: draft.analysis,
            barriers: self.next_barriers(current),
        })
    }

    fn analysis(&self) -> &Analysis {
        self.draft
            .as_ref()
            .map_or(&self.base.analysis, |draft| &draft.analysis)
    }

    pub(crate) fn entry_path(&self) -> &str {
        self.base.snapshot.entry()
    }

    pub(crate) fn linked_workspace(&self) -> crate::frontend::workspace::LoadedWorkspace {
        self.analysis().program.workspace()
    }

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
        let snapshot = &self.base.snapshot;
        if self.adds_function() {
            if let Some(key) = self.writes.get(snapshot.entry_key(name)) {
                return Ok((key.as_str(), snapshot.entry()));
            }
        }
        let key = snapshot.canonical(name);
        // A declaration can change only once per draft, so its presence
        // toggles whether the base function exists.
        let base = snapshot.resolve(key);
        match (base, self.declarations.get_key_value(key)) {
            (None, Some((key, path))) if !key.starts_with("test:") && !key.starts_with("type:") => {
                Ok((key, path))
            }
            (Some(found), None) => Ok(found),
            _ => Err(format!("unknown function '{name}'")),
        }
    }

    /// Pin the named implementation, including edits that restore its original text.
    pub fn observe(&mut self, name: &str) -> Result<(), String> {
        let (key, _) = self.require_function(name)?;
        self.reads.insert(key.to_owned());
        Ok(())
    }

    fn replay_addition(&self, head: &Head) -> Result<Draft, CommitError> {
        let current = &head.snapshot;
        let base = &self.base.snapshot;
        let stale = || CommitError::StaleHead {
            expected: base.revision(),
            actual: current.revision(),
        };
        let op = &self.operations[0].op;
        let PatchOp::AddFn { fn_src } = op else {
            unreachable!()
        };
        let name = self.writes.first().expect("exclusive addition");
        let suffix = current
            .source()
            .strip_prefix(base.source())
            .ok_or_else(stale)?;
        let added = current.entry_additions_since(base).ok_or_else(stale)?;

        // Neither declaration may change the binding of a name used by the other.
        let mentions = |text: &str, names: &BTreeSet<&str>| {
            // Both inputs are already parsed. Include interpolation expressions
            // but ignore words in ordinary strings and comments.
            let tokens = crate::ai::evidence::code_tokens(text);
            tokens.is_empty() || tokens.iter().any(|token| {
                matches!(&token.kind, crate::lexer::TokenKind::Ident(word) if names.contains(word.as_str()))
            })
        };
        if mentions(suffix, &BTreeSet::from([name.as_str()])) || mentions(fn_src, &added) {
            return Err(stale());
        }
        let (_, draft) = Self::checked_addition(head, op).map_err(CommitError::Rejected)?;
        Ok(draft)
    }

    fn checked_addition(head: &Head, op: &PatchOp) -> Result<(String, Draft), String> {
        let base = &head.snapshot;
        let (source, name, _) = apply_patch_op(base.source(), op)?;
        let before = &head.analysis.program;
        if before.in_scope(&name) {
            return Err(format!("definition '{name}' already in scope"));
        }
        let mut files = base.files().clone();
        *files.editable(base.entry())? = Arc::new(source);
        let after = files.link(base.entry(), Some(before), &[])?;
        let mut cache = IncrementalDb::new();
        let cache_hits = validate_graph(before, &after, &mut cache, false, false)?;
        Ok((
            name,
            Draft::new(files, Analysis::shared(after, cache), cache_hits),
        ))
    }

    fn add_function(&mut self, op: PatchOp) -> Result<(), String> {
        let base = &self.base.snapshot;
        let (name, draft) = Self::checked_addition(&self.base, &op)?;
        let path = base.entry().to_owned();
        self.draft = Some(draft);
        self.writes.insert(name);
        self.operations.push(Edit { path, op });
        Ok(())
    }

    /// Check a single edit or a batch of distinct body replacements as one draft.
    /// Adding a function to the entry must be the only edit in its transaction.
    /// Failed operations leave the draft, write set and replay log unchanged.
    pub fn patch(&mut self, op: PatchOp) -> Result<(), String> {
        if self.adds_function()
            || matches!(op, PatchOp::AddFn { .. })
                && (!self.operations.is_empty() || !self.declarations.is_empty())
        {
            return Err("AddFn must be the only edit in a transaction".into());
        }
        let (ops, batch) = match op {
            PatchOp::AddFn { .. } => return self.add_function(op),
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
                PatchOp::AddTest { .. } => {
                    edits.push(Edit {
                        path: self.base.snapshot.entry().to_owned(),
                        op,
                    });
                    continue;
                }
                _ => return Err("expected ReplaceBody, FillHole, AddTest or AddFn".into()),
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
        let draft = validated(
            self.base.snapshot.entry(),
            self.files(),
            self.analysis(),
            &edits,
        )?;
        // A change to an earlier function can retarget an ordinal. Pin
        // the file for numbered requests only, after the edit is accepted.
        for edit in &edits {
            if matches!(&edit.op, PatchOp::FillHole { hole_id, .. } if crate::patch::numbered_hole(hole_id))
            {
                let snapshot = &self.base.snapshot;
                self.reads
                    .extend(snapshot.canonical_versions().into_keys().filter(|key| {
                        snapshot
                            .resolve(key)
                            .is_some_and(|(_, path)| path == edit.path)
                    }));
            }
        }
        self.record_fills(&writes, &edits, &draft);
        self.writes.extend(writes);
        self.operations.extend(edits);
        self.draft = Some(draft);
        Ok(())
    }
}
