use crate::acp::{self, FullCheckReport};
use crate::ai::evidence::{TestRun, functions, proven_in};
use crate::ai::syntax_fix::{Respelled, respell_module};
use crate::ast::*;
use crate::check::Diagnostic;
use crate::frontend::fn_key::visit_strings;
use crate::frontend::namespaces::item_name;
use crate::frontend::workspace::{
    IndexedFile, ItemRanges, LoadedWorkspace, Origins, SOURCE, SharedWorkspace, SourceFile,
    Sources, parse_import_spec,
};
use crate::smt::{FnVerification, VerifyStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;

/// The program around a file that a tool writes again. The tool changes the text of this file only,
/// but nothing is known about that text without the files that it imports.
pub struct Program {
    path: PathBuf,
    sources: Sources,
}

/// A program with one text for the file that the tool writes.
pub(crate) struct Loaded {
    pub ws: LoadedWorkspace,
    origins: Origins,
    /// The module and the name in the source of each item, by its name in the joined module.
    names: BTreeMap<String, (String, String)>,
}

impl Program {
    pub(crate) fn draft(path: &str, files: &crate::ai::semantic::Files) -> Self {
        let mut sources = Sources::virtual_files(files.imports());
        for (name, text) in files.iter() {
            sources.insert(Path::new(name), text.as_ref().clone());
        }
        Self {
            path: path.into(),
            sources,
        }
    }

    /// A text without a file. It can import the standard library.
    pub fn alone() -> Self {
        Program {
            path: PathBuf::from(SOURCE),
            sources: Sources::default(),
        }
    }

    /// The file `path`, with its imports on the disk.
    pub fn at(path: &Path) -> Self {
        Program {
            path: path.to_path_buf(),
            sources: Sources::disk(),
        }
    }

    pub(crate) fn load(&self, text: &str) -> Result<Loaded, String> {
        let mut sources = self.sources.clone();
        sources.insert(&self.path, text.to_owned());
        let ws = sources.load(&self.path)?;
        let origins = if sources.is_virtual() {
            ws.origins_in(ws.root_dir.clone())
        } else {
            ws.origins()
        };
        Ok(Loaded::new(ws, origins))
    }

    #[cfg(test)]
    pub(crate) fn load_virtual(
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
    ) -> Result<Loaded, String> {
        let ws = Sources::load_virtual(entry, files)?;
        let origins = ws.origins_in(ws.root_dir.clone());
        Ok(Loaded::new(ws, origins))
    }

    /// The text with new spellings. A text that does not parse stays.
    pub(crate) fn respell(&self, text: &str) -> Option<Respelled> {
        let load = |text: &str| {
            let mut sources = self.sources.clone().with_old_syntax();
            sources.insert(&self.path, text.to_owned());
            sources.load(&self.path).ok()
        };
        let done = respell_module(text, load).ok()?;
        (!done.applied.is_empty()).then_some(done)
    }

    pub(crate) fn analyze(&self, text: &str) -> Result<FullCheckReport, String> {
        Ok(self.load(text)?.analyze())
    }

    /// Whether the function `name` of the file `text` is proven.
    pub(crate) fn proves(&self, text: &str, name: &str) -> bool {
        self.load(text).is_ok_and(|loaded| {
            let report = loaded.analyze();
            let found = loaded.verification(&report, name);
            found.is_some_and(|v| v.status == VerifyStatus::Proven)
        })
    }
}

impl Loaded {
    fn new(ws: LoadedWorkspace, origins: Origins) -> Self {
        let names = Self::linked_names(&ws.files, &ws.merged);
        Loaded { origins, names, ws }
    }

    fn linked_names<F: std::borrow::Borrow<SourceFile>>(
        files: &BTreeMap<String, F>,
        merged: &Module,
    ) -> BTreeMap<String, (String, String)> {
        let entry = &merged.name;
        let others = files.iter().filter(|(name, _)| *name != entry);
        let files = others.chain(files.get_key_value(entry));
        let items =
            files.flat_map(|(module, file)| file.borrow().2.items.iter().map(move |i| (module, i)));
        let mut names = BTreeMap::new();
        // The merge keeps the items of a file together and puts the entry last.
        for ((module, item), joined) in items.zip(&merged.items) {
            let (Some(name), Some(joined)) = (item_name(item), item_name(joined)) else {
                continue;
            };
            names.insert(joined.to_owned(), (module.clone(), name.to_owned()));
        }
        names
    }

    /// The entry before linking, with names as written in the source.
    pub(crate) fn own(&self) -> &Module {
        &self.ws.entry().2
    }

    /// The program, which is what a check, a proof, a test and a run need.
    pub(crate) fn whole(&self) -> &Module {
        &self.ws.merged
    }

    pub(crate) fn analyze(&self) -> FullCheckReport {
        let mut report = acp::analyze_module(self.whole());
        report.origins = self.origins.clone();
        report
    }

    /// The name in the file of its item that the joined module and the reports call `joined`.
    pub(crate) fn own_name(&self, joined: &str) -> Option<&str> {
        let (module, name) = self.names.get(joined)?;
        (*module == self.ws.entry_module).then_some(name)
    }

    /// The name in the joined module and in the reports of the item `own` of the file.
    pub(crate) fn joined_name<'a>(&'a self, own: &'a str) -> &'a str {
        let mut names = self.names.iter();
        let is_it =
            |(module, name): &(String, String)| *module == self.ws.entry_module && name == own;
        let found = names.find(|(_, item)| is_it(item));
        found.map_or(own, |(joined, _)| joined)
    }

    /// What `report` says about the proof of the function `name` of the file.
    pub fn verification<'r>(
        &self,
        report: &'r FullCheckReport,
        name: &str,
    ) -> Option<&'r FnVerification> {
        let joined = self.joined_name(name);
        report.tier1.iter().find(|v| v.fn_name == joined)
    }

    /// Whether `diag` can be about a place in the file.
    pub(crate) fn is_own(&self, diag: &Diagnostic) -> bool {
        let files = self.origins.files(&diag.symbol, diag.line, diag.col);
        files.is_empty() || files.iter().any(|file| *file == self.ws.entry().0)
    }

    /// Whether the file itself has the function or method `symbol` of a report.
    pub(crate) fn is_own_symbol(&self, symbol: &str) -> bool {
        let place = self.origins.place(symbol);
        place.is_some_and(|(file, _)| file == self.ws.entry().0)
    }

    /// The items of the file in the joined module, which has them last.
    pub(crate) fn own_items(&self) -> &[Item] {
        let items = &self.whole().items;
        &items[items.len() - self.own().items.len()..]
    }

    /// Whether the file itself has a function with a complete proof. A proof in an import says
    /// nothing about the file.
    pub(crate) fn has_own_proof(&self, report: &FullCheckReport) -> bool {
        let own = BTreeSet::from([self.ws.entry_module.clone()]);
        proven_in(self.whole(), report, &own)
    }

    /// The names in the joined module that `f`, a function or method of the file, does not have in
    /// the file, each with the one in the file. A name can have a module there.
    pub(crate) fn renamed_in(&self, f: &FnDef) -> BTreeMap<String, String> {
        let mut pairs = functions(self.own_items()).zip(functions(&self.own().items));
        let Some(((_, joined), (_, own))) = pairs.find(|(_, (_, own))| own.span == f.span) else {
            return BTreeMap::new();
        };
        let names = |f: &FnDef| {
            let mut names = Vec::new();
            visit_strings(f, |name| names.push(name.to_owned()));
            names
        };
        let (joined, own) = (names(joined), names(own));
        debug_assert_eq!(joined.len(), own.len());
        let pairs = joined.into_iter().zip(own);
        pairs.filter(|(joined, own)| joined != own).collect()
    }

    /// Whether a test of the file itself has passed in `run`, the tests of the joined module.
    pub(crate) fn has_own_test(&self, run: &TestRun) -> bool {
        let own = self.own_items().iter();
        let own = own.filter(|item| matches!(item, Item::Test(_))).count();
        run.order.iter().rev().take(own).any(|passed| *passed)
    }

    /// The function that a call of `callee` in the file runs.
    pub(crate) fn callee(&self, callee: &str) -> Option<&FnDef> {
        let owner = self.ws.names().owner(&self.ws.entry_module, callee)?;
        let name = callee.rsplit("::").next()?;
        let is_it = |(module, own): &(String, String)| module == owner && own == name;
        self.whole().items.iter().find_map(|item| match item {
            Item::Fn(f) if self.names.get(&f.name).is_some_and(is_it) => Some(f),
            _ => None,
        })
    }

    /// How the file writes the name `joined` of the joined module, if it can.
    pub fn source_name(&self, joined: &str) -> Option<String> {
        let entry = &self.ws.entry_module;
        let Some((module, name)) = self.names.get(joined) else {
            return Some(joined.to_owned());
        };
        if module == entry {
            return Some(name.clone());
        }
        let prefixes = self.own().imports.iter().map(|spec| {
            let (path, alias) = parse_import_spec(spec);
            alias.or(path.rsplit("::").next()).unwrap_or(path)
        });
        let mut texts = prefixes.map(|prefix| format!("{prefix}::{name}"));
        let names = self.ws.names();
        texts.find(|text| names.owner(entry, text) == Some(module.as_str()))
    }
}

/// The linked declarations and source names used by patch validation.
pub(crate) trait LinkedProgram {
    fn whole(&self) -> &Module;
    fn own_items(&self) -> &[Item];
    fn own_name(&self, joined: &str) -> Option<&str>;
}

impl LinkedProgram for Loaded {
    fn whole(&self) -> &Module {
        self.whole()
    }
    fn own_items(&self) -> &[Item] {
        self.own_items()
    }
    fn own_name(&self, joined: &str) -> Option<&str> {
        self.own_name(joined)
    }
}

pub(crate) struct SessionProgram {
    ws: SharedWorkspace,
    names: BTreeMap<String, (String, String)>,
}

impl SessionProgram {
    pub(super) fn load(
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
        previous: Option<&Self>,
    ) -> Result<Self, String> {
        let ws = Sources::reload_virtual(entry, files, previous.map(|p| &p.ws))?;
        let names = Loaded::linked_names(&ws.files, &ws.merged);
        Ok(Self { ws, names })
    }

    pub(super) fn mapped(ws: SharedWorkspace) -> Self {
        let names = Loaded::linked_names(&ws.files, &ws.merged);
        Self { ws, names }
    }

    pub(super) fn shared(&self) -> &SharedWorkspace {
        &self.ws
    }

    pub(super) fn relink(
        &self,
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
        edits: &[IndexedFile],
    ) -> Result<Self, String> {
        let ws = Sources::reload_parsed(entry, files, Some(&self.ws), edits)?;
        let names = Loaded::linked_names(&ws.files, &ws.merged);
        Ok(Self { ws, names })
    }

    // File names need not match declared module names. Never edit the
    // linked tree: its identifiers and positions can belong to other files.
    pub(super) fn original(&self, path: &str, text: &str) -> Option<(&Module, &ItemRanges)> {
        let ranges = self.ws.item_ranges.get(Path::new(path))?;
        self.ws.files.values().find_map(|file| {
            let (name, source, module) = file.as_ref();
            (name == Path::new(path) && source == text).then_some((module, ranges))
        })
    }

    pub(super) fn whole(&self) -> &Module {
        &self.ws.merged
    }

    pub(super) fn resolved_edges(&self) -> Vec<Vec<usize>> {
        crate::frontend::namespaces::resolved_edges(&self.ws)
    }

    fn owned_files(&self) -> BTreeMap<String, SourceFile> {
        self.ws
            .files
            .iter()
            .map(|(name, file)| (name.clone(), file.as_ref().clone()))
            .collect()
    }

    pub(super) fn in_scope(&self, name: &str) -> bool {
        crate::frontend::namespaces::Names::from_files(
            &self.ws.merged.name,
            &self.ws.files,
            &self.ws.aliases,
        )
        .owner(&self.ws.merged.name, name)
        .is_some()
    }

    pub(super) fn workspace(&self) -> LoadedWorkspace {
        LoadedWorkspace {
            root_dir: PathBuf::new(),
            entry_module: self.ws.merged.name.clone(),
            files: self.owned_files(),
            aliases: self.ws.aliases.clone(),
            merged: self.ws.merged.clone(),
        }
    }

    /// The declared module and item name, independent of import aliases and linker renames.
    pub(super) fn qualified_name(&self, joined: &str) -> Option<String> {
        let (module, name) = self.names.get(joined)?;
        Some(format!("{module}::{name}"))
    }
}

impl LinkedProgram for SessionProgram {
    fn whole(&self) -> &Module {
        &self.ws.merged
    }
    fn own_items(&self) -> &[Item] {
        let items = &self.ws.merged.items;
        &items[items.len() - self.ws.files[&self.ws.merged.name].2.items.len()..]
    }
    fn own_name(&self, joined: &str) -> Option<&str> {
        let (module, name) = self.names.get(joined)?;
        (*module == self.ws.merged.name).then_some(name)
    }
}

#[cfg(test)]
mod session_files {
    use super::*;

    #[test]
    fn only_unchanged_source_files_share_storage() {
        let mut files: BTreeMap<String, String> = BTreeMap::from([
            (
                "app.ax".into(),
                "module app\nimport std_bytes;\nimport cost;\nfn f() -> u64 { cost::fee() }".into(),
            ),
            (
                "cost.ax".into(),
                "module cost\npub fn fee() -> u64 { 1 }".into(),
            ),
        ]);
        let base = SessionProgram::load("app.ax", &files, None).unwrap();
        files.insert(
            "cost.ax".into(),
            "module cost\npub fn fee() -> u64 { 2 }".into(),
        );
        let next = SessionProgram::load("app.ax", &files, Some(&base)).unwrap();
        assert!(Arc::ptr_eq(&base.ws.files["app"], &next.ws.files["app"]));
        assert!(Arc::ptr_eq(
            &base.ws.files["std_bytes"],
            &next.ws.files["std_bytes"]
        ));
        assert!(!Arc::ptr_eq(&base.ws.files["cost"], &next.ws.files["cost"]));
        assert_ne!(base.whole(), next.whole());
        let cold = Program::load_virtual("app.ax", &files).unwrap();
        assert_eq!(next.whole(), cold.whole());
        assert_eq!(next.names, cold.names);
        assert_eq!(next.workspace().files, cold.ws.files);
    }
}

#[cfg(test)]
mod relinking {
    use super::*;

    #[test]
    fn successive_edits_match_cold_resolution_even_when_an_import_reserves_an_entry_name() {
        let mut files: BTreeMap<String, String> = BTreeMap::from([
            ("app.ax".into(), "module app\nimport cost as c;\nimport other;\nfn extra() -> u64 { 0 }\nfn total() -> u64 { c::fee() + other::tax() }".into()),
            ("cost.ax".into(), "module rates\npub fn fee() -> u64 { 1 }".into()),
            ("other.ax".into(), "module other\npub fn tax() -> u64 { 2 }".into()),
        ]);
        let mut last = SessionProgram::load("app.ax", &files, None).unwrap();
        for (path, source) in [
            ("cost.ax", "module rates\npub fn fee() -> u64 { 3 }"),
            ("cost.ax", "module rates\npub fn fee() -> u64 { extra() }"),
            ("other.ax", "module other\npub fn tax() -> u64 { 4 }"),
            ("cost.ax", "module rates\npub fn fee() -> u64 { 5 }"),
            (
                "cost.ax",
                "module rates\npub fn helper() -> u64 { 6 }\nfn fee() -> u64 { helper() }",
            ),
            (
                "cost.ax",
                "module rates\npub fn helper() -> u64 { 6 }\npub fn fee() -> u64 { helper() }",
            ),
            (
                "app.ax",
                "module app\nimport cost as r;\nimport other;\nfn total() -> u64 { r::fee() + other::tax() }",
            ),
        ] {
            files.insert(path.into(), source.into());
            let next = SessionProgram::load("app.ax", &files, Some(&last)).unwrap();
            let cold = Program::load_virtual("app.ax", &files).unwrap();
            assert_eq!(next.whole(), cold.whole(), "{source}");
            assert_eq!(next.names, cold.names);
            if source.contains("extra() }") {
                assert_ne!(next.qualified_name("extra").as_deref(), Some("app::extra"));
            }
            if source.contains("helper() ->") {
                assert_eq!(
                    next.whole().visibility_violations.is_empty(),
                    source.contains("pub fn fee")
                );
            }
            last = next;
        }
    }
}
