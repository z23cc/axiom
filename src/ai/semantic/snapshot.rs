use crate::{ast::Item, fmt::item_name, parser::parse_module, sha256::sha256_hex};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// An immutable view of one committed revision of an inline module.
#[derive(Clone, Debug)]
pub struct Snapshot(Arc<State>);

#[derive(Debug)]
struct State {
    source: String,
    digest: String,
    revision: u64,
    // Body edits preserve declarations. Each function keeps its slot across revisions.
    functions: Arc<BTreeMap<String, usize>>,
    versions: Vec<u64>,
}

impl Snapshot {
    pub(super) fn initial(source: String) -> Result<Self, String> {
        let module = parse_module(&source).map_err(|e| {
            format!(
                "source parse error at {}:{}: {}",
                e.span.line, e.span.col, e.message
            )
        })?;
        if !module.imports.is_empty() {
            return Err("semantic workspaces do not support imports".into());
        }

        let mut names = BTreeSet::new();
        let mut functions = BTreeMap::new();
        for item in &module.items {
            if let Some(name) = item_name(item) {
                if !names.insert(name) {
                    return Err(format!("duplicate definition of '{name}'"));
                }
            }
            if let Item::Fn(f) = item {
                functions.insert(f.name.clone(), functions.len());
            }
        }

        Ok(Self(Arc::new(State {
            digest: sha256_hex(source.as_bytes()),
            source,
            revision: 0,
            versions: vec![0; functions.len()],
            functions: Arc::new(functions),
        })))
    }

    /// Advance from the published head after the caller validates the body edits.
    pub(super) fn next(&self, source: String, writes: &BTreeSet<String>) -> Result<Self, String> {
        let revision = self.revision().checked_add(1).ok_or("revision overflow")?;
        let mut versions = self.0.versions.clone();
        // A write counts even if it restores earlier source bytes.
        for name in writes {
            let &slot = self
                .0
                .functions
                .get(name)
                .ok_or_else(|| format!("unknown function '{name}'"))?;
            versions[slot] = revision;
        }
        Ok(Self(Arc::new(State {
            digest: sha256_hex(source.as_bytes()),
            source,
            revision,
            functions: Arc::clone(&self.0.functions),
            versions,
        })))
    }

    /// The exact source text, including comments and whitespace.
    pub fn source(&self) -> &str {
        &self.0.source
    }

    /// Lowercase hexadecimal SHA-256 of the exact source bytes.
    pub fn content_digest(&self) -> &str {
        &self.0.digest
    }

    /// The initial revision is zero.
    pub fn revision(&self) -> u64 {
        self.0.revision
    }

    /// Last revision to write this top-level function, or zero if untouched.
    pub fn version(&self, name: &str) -> Option<u64> {
        let &slot = self.0.functions.get(name)?;
        Some(self.0.versions[slot])
    }
}
