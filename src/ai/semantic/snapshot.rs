use super::Files;
use crate::{ast::Item, fmt::item_name, parser::parse_module, sha256::sha256_hex};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const INLINE_ENTRY: &str = "main.ax";

/// An immutable view of one committed workspace revision.
#[derive(Clone, Debug)]
pub struct Snapshot(Arc<State>, Arc<Receipts>, Arc<super::history::History>);

pub(super) type Receipts = BTreeMap<String, Receipt>;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    revision: u64,
    digest: String,
}

/// The last write to a canonical function in a snapshot.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct SymbolWrite {
    pub symbol: String,
    pub path: String,
    pub revision: u64,
}

#[derive(Debug)]
struct State {
    files: Files,
    digest: String,
    revision: u64,
    index: Arc<Index>,
    versions: Vec<u64>,
    other: Arc<BTreeMap<String, (String, u64)>>,
}

// Body edits preserve module names, function locations and version slots.
#[derive(Debug)]
struct Index {
    entry: String,
    entry_module: String,
    inline: bool,
    functions: BTreeMap<String, Function>,
}

#[derive(Debug)]
struct Function {
    path: Arc<str>,
    slot: usize,
    birth: u64,
}

impl Index {
    fn canonical<'a>(&self, name: &'a str) -> &'a str {
        match name.rsplit_once("::") {
            Some((owner, function)) if owner == self.entry_module => function,
            _ => name,
        }
    }

    fn lookup(&self, name: &str) -> Option<(&str, &Function)> {
        self.functions
            .get_key_value(self.canonical(name))
            .map(|(k, f)| (k.as_str(), f))
    }

    fn digest(&self, files: &Files) -> String {
        if self.inline {
            return format!("{:x}", Sha256::digest(files[&self.entry].as_bytes()));
        }

        // Separate file maps from UTF-8 inline sources, then frame each byte string.
        let mut hash = Sha256::new();
        hash.update([0xff]);
        let mut append = |s: &str| {
            hash.update((s.len() as u64).to_be_bytes());
            hash.update(s.as_bytes());
        };
        if let Some(graph) = &files.1 {
            append("package graph");
            append(&serde_json::to_string(graph).expect("serializable package graph"));
        }
        append(&self.entry);
        for (path, source) in files.iter() {
            append(path);
            append(source);
        }
        format!("{:x}", hash.finalize())
    }
}

impl Snapshot {
    pub(super) fn initial(source: String) -> Result<Self, String> {
        let entry = String::from(INLINE_ENTRY);
        Self::build(
            entry.clone(),
            BTreeMap::from([(entry, source)]).into(),
            true,
        )
    }

    /// The caller validates the user files and their imports with Program.
    pub(super) fn from_files(entry: String, files: Files) -> Result<Self, String> {
        Self::build(entry, files, false)
    }

    pub(super) fn history(&self) -> &[super::history::Record] {
        &self.2
    }

    pub(super) fn set_history(&mut self, records: super::history::History) {
        self.2 = Arc::new(records);
    }

    pub(super) fn receipts(&self) -> &Receipts {
        &self.1
    }

    pub(super) fn receipt(&self, id: &str) -> Option<(u64, String)> {
        self.receipts()
            .get(id)
            .map(|r| (r.revision, r.digest.clone()))
    }

    pub(super) fn with_receipt(&self, id: &str) -> Self {
        let mut receipts = self.receipts().clone();
        receipts.insert(
            id.to_owned(),
            Receipt {
                revision: self.revision(),
                digest: self.content_digest().to_owned(),
            },
        );
        Self(Arc::clone(&self.0), Arc::new(receipts), Arc::clone(&self.2))
    }

    pub(super) fn restore_metadata(
        mut self,
        receipts: Receipts,
        births: BTreeMap<String, u64>,
    ) -> Result<Self, String> {
        let state = Arc::get_mut(&mut self.0).expect("fresh snapshot");
        let index = Arc::get_mut(&mut state.index).expect("fresh index");
        for (name, birth) in births {
            let function = index
                .functions
                .get_mut(&name)
                .ok_or("unknown canonical function in checkpoint births")?;
            if birth == 0 || birth > state.versions[function.slot] {
                return Err("invalid checkpoint function birth revision".into());
            }
            function.birth = birth;
        }
        let mut revisions = BTreeSet::new();
        for (id, receipt) in &receipts {
            if !super::checkpoint::valid_receipt_id(id) {
                return Err("invalid checkpoint receipt ID".into());
            }
            if !(1..=self.revision()).contains(&receipt.revision)
                || !revisions.insert(receipt.revision)
            {
                return Err("invalid or duplicate checkpoint receipt revision".into());
            }
            if receipt.digest.len() != 64
                || !receipt
                    .digest
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                || (receipt.revision == self.revision() && receipt.digest != self.content_digest())
            {
                return Err("invalid checkpoint receipt digest".into());
            }
        }
        self.1 = Arc::new(receipts);
        Ok(self)
    }

    pub(super) fn is_inline(&self) -> bool {
        self.0.index.inline
    }

    pub(super) fn canonical_versions(&self) -> BTreeMap<String, u64> {
        self.0
            .index
            .functions
            .iter()
            .map(|(name, function)| (name.clone(), self.0.versions[function.slot]))
            .collect()
    }

    pub(super) fn canonical_births(&self) -> BTreeMap<String, u64> {
        self.0
            .index
            .functions
            .iter()
            .filter(|(_, function)| function.birth != 0)
            .map(|(name, function)| (name.clone(), function.birth))
            .collect()
    }

    pub(super) fn other_writes(&self) -> &BTreeMap<String, (String, u64)> {
        &self.0.other
    }

    pub(super) fn from_checkpoint(
        entry: String,
        files: Files,
        inline: bool,
        revision: u64,
        test_revision: Option<u64>,
        versions: BTreeMap<String, u64>,
        other: BTreeMap<String, (String, u64)>,
    ) -> Result<Self, String> {
        if inline && (entry != INLINE_ENTRY || files.len() != 1) {
            return Err("invalid inline checkpoint file set".into());
        }
        if other.iter().any(|(key, (path, rev))| {
            versions.contains_key(key) || !files.contains_key(path) || *rev == 0 || *rev > revision
        }) {
            return Err("invalid declaration history".into());
        }
        let last_write = versions
            .values()
            .chain(other.values().map(|(_, rev)| rev))
            .copied()
            .max()
            .unwrap_or(0);
        if last_write > revision || test_revision != (revision > last_write).then_some(revision) {
            return Err("checkpoint versions do not match revision".into());
        }
        let mut snapshot = Self::build(entry, files, inline)?;
        if test_revision.is_some() {
            let module = crate::patch::parse_source(snapshot.source())?;
            if !matches!(module.items.last(), Some(Item::Test(_))) {
                return Err("test-only revision must append an entry test".into());
            }
        }
        let state = Arc::get_mut(&mut snapshot.0).expect("fresh snapshot");
        let functions = &state.index.functions;
        if !functions.keys().eq(versions.keys()) {
            return Err("checkpoint must name exactly the canonical functions".into());
        }
        // Canonical key order can differ from source declaration order.
        for (function, version) in functions.values().zip(versions.into_values()) {
            *state
                .versions
                .get_mut(function.slot)
                .ok_or("invalid function slot")? = version;
        }
        state.revision = revision;
        state.other = Arc::new(other);
        Ok(snapshot)
    }

    fn build(entry: String, files: Files, inline: bool) -> Result<Self, String> {
        let mut functions = BTreeMap::new();
        let mut entry_module = None;
        for (path, source) in files.iter() {
            let module = parse_module(source).map_err(|e| {
                format!(
                    "source parse error at {}:{}: {}",
                    e.span.line, e.span.col, e.message
                )
            })?;
            if inline && !module.imports.is_empty() {
                return Err("inline semantic workspaces do not support imports".into());
            }

            let is_entry = path == &entry;
            let path: Arc<str> = Arc::from(path.as_str());
            let mut names = BTreeSet::new();
            for item in &module.items {
                if let Some(name) = item_name(item) {
                    if !names.insert(name) {
                        return Err(format!("duplicate definition of '{name}'"));
                    }
                }
                if let Item::Fn(f) = item {
                    let key = if is_entry {
                        f.name.clone()
                    } else {
                        format!("{}::{}", module.name, f.name)
                    };
                    let slot = functions.len();
                    functions.insert(
                        key,
                        Function {
                            path: Arc::clone(&path),
                            slot,
                            birth: 0,
                        },
                    );
                }
            }
            if is_entry {
                entry_module = Some(module.name);
            }
        }

        let index = Index {
            entry_module: entry_module.ok_or_else(|| format!("missing entry file '{entry}'"))?,
            entry,
            inline,
            functions,
        };
        let state = State {
            digest: index.digest(&files),
            files,
            revision: 0,
            other: Default::default(),
            versions: vec![0; index.functions.len()],
            index: Arc::new(index),
        };
        Ok(Self(Arc::new(state), Arc::default(), Arc::default()))
    }

    pub(super) fn entry_key<'a>(&self, name: &'a str) -> &'a str {
        match name.rsplit_once("::") {
            Some((owner, key)) if owner == self.0.index.entry_module => key,
            _ => name,
        }
    }

    pub(super) fn same_namespace(&self, other: &Self) -> bool {
        // Other declaration edits are rejected by the structural barrier first.
        self.0.index.functions.len() == other.0.index.functions.len()
    }

    // Require evidence of an entry append in every intervening revision.
    // Multiple declarations in one batch count as one publication.
    pub(super) fn entry_additions_since(&self, base: &Self) -> Option<BTreeSet<&str>> {
        let count = usize::try_from(self.revision().checked_sub(base.revision())?).ok()?;
        let mut revisions = BTreeSet::new();
        let mut added = BTreeSet::new();
        for (key, f) in &self.0.index.functions {
            if f.birth > base.revision() && f.path.as_ref() == self.entry() {
                revisions.insert(f.birth);
                added.insert(key.as_str());
            }
        }
        for (key, (path, rev)) in self.other_writes() {
            if *rev > base.revision() && path == self.entry() && key.starts_with("type:") {
                revisions.insert(*rev);
                added.insert(key.rsplit(':').next()?);
            }
        }
        (revisions.len() == count).then_some(added)
    }

    /// Advance from the published head after the caller validates the edits.
    pub(super) fn next(
        &self,
        files: Files,
        writes: &BTreeSet<String>,
        adds_function: bool,

        declarations: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        if !self.files().keys().eq(files.keys()) {
            return Err("edits cannot change the workspace file set".into());
        }
        let revision = self.revision().checked_add(1).ok_or("revision overflow")?;
        if adds_function || !declarations.is_empty() {
            let mut next = Self::build(self.entry().into(), files, self.is_inline())?;
            let state = Arc::get_mut(&mut next.0).expect("fresh snapshot");
            state.revision = revision;
            let mut other = self.other_writes().clone();
            other.retain(|key, _| !state.index.functions.contains_key(key));
            for (key, path) in declarations {
                if state.index.functions.contains_key(key) {
                    other.remove(key);
                } else {
                    other.insert(key.clone(), (path.clone(), revision));
                }
            }
            let index = Arc::get_mut(&mut state.index).expect("fresh index");
            for (key, function) in &mut index.functions {
                // Structural edits can move slots. Only a live predecessor keeps its identity.
                let previous = self.0.index.functions.get(key);
                function.birth = previous.map_or(revision, |old| old.birth);
                state.versions[function.slot] = if writes.contains(key) {
                    revision
                } else {
                    self.0.versions[previous.ok_or("unexpected new function")?.slot]
                };
            }
            state.other = Arc::new(other);
            next.1 = Arc::clone(&self.1);
            return Ok(next);
        }
        let mut versions = self.0.versions.clone();
        // A write counts even if it restores earlier source bytes.
        for name in writes {
            let (_, function) = self
                .0
                .index
                .lookup(name)
                .ok_or_else(|| format!("unknown function '{name}'"))?;
            versions[function.slot] = revision;
        }
        let state = State {
            digest: self.0.index.digest(&files),
            files,
            revision,
            index: Arc::clone(&self.0.index),
            other: self.0.other.clone(),
            versions,
        };
        Ok(Self(Arc::new(state), Arc::clone(&self.1), Arc::default()))
    }

    /// The exact user sources, keyed by workspace-relative path.
    pub fn files(&self) -> &Files {
        &self.0.files
    }

    /// The path of the entry module, or `main.ax` for inline source.
    pub fn entry(&self) -> &str {
        &self.0.index.entry
    }

    /// The exact entry source text, including comments and whitespace.
    pub fn source(&self) -> &str {
        &self.files()[self.entry()]
    }

    /// Lowercase hexadecimal SHA-256 of the inline source or framed workspace.
    pub fn content_digest(&self) -> &str {
        &self.0.digest
    }

    /// The initial revision is zero.
    pub fn revision(&self) -> u64 {
        self.0.revision
    }

    /// Last revision to write this top-level function, or zero if untouched.
    pub fn version(&self, name: &str) -> Option<u64> {
        let (_, function) = self.0.index.lookup(name)?;
        Some(self.0.versions[function.slot])
    }

    /// Identity within a workspace lineage, stable until the function is removed.
    /// Initial functions and those restored without birth metadata have birth zero.
    pub fn symbol_id(&self, name: &str) -> Option<String> {
        let (key, function) = self.0.index.lookup(name)?;
        let mut bytes = Vec::new();
        for part in [function.path.as_ref(), key] {
            bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
            bytes.extend_from_slice(part.as_bytes());
        }
        bytes.extend_from_slice(&function.birth.to_be_bytes());
        Some(sha256_hex(&bytes))
    }

    /// Return the latest write per function strictly after `since`, in canonical
    /// symbol order. Writes count even when the source is unchanged or restored.
    /// Appending tests advances the revision without writing any functions.
    pub fn changes_since(&self, since: u64) -> Result<Vec<SymbolWrite>, String> {
        let current = self.revision();
        if since > current {
            return Err(format!(
                "revision {since} exceeds snapshot revision {current}"
            ));
        }
        if since == current {
            return Ok(Vec::new());
        }

        let mut changes = Vec::new();
        for (symbol, function) in &self.0.index.functions {
            let revision = self.0.versions[function.slot];
            if revision > since {
                changes.push(SymbolWrite {
                    symbol: symbol.clone(),
                    path: function.path.to_string(),
                    revision,
                });
            }
        }
        for (symbol, (path, revision)) in self.other_writes() {
            if *revision > since {
                changes.push(SymbolWrite {
                    symbol: symbol.clone(),
                    path: path.clone(),
                    revision: *revision,
                });
            }
        }
        changes.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        Ok(changes)
    }

    pub(super) fn canonical<'a>(&self, name: &'a str) -> &'a str {
        self.0.index.canonical(name)
    }

    /// Canonical function key and owning file path.
    pub(super) fn resolve(&self, name: &str) -> Option<(&str, &str)> {
        let (key, function) = self.0.index.lookup(name)?;
        Some((key, &function.path))
    }
}
