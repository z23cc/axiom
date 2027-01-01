use crate::ast::*;
use crate::frontend::manifest::Manifest;
use crate::frontend::namespaces::{Names, merge_files};
use crate::frontend::resolve::{Resolution, replay};
use crate::lexer::{TokenKind, tokenize};
use crate::opt::shorthand::Sites;
use crate::parser::{Reading, parse_module};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use std::sync::Arc;

pub type SourceFile = (PathBuf, String, Module);
pub type ItemRanges = Arc<[std::ops::Range<usize>]>;
pub type IndexedFile = (Arc<SourceFile>, ItemRanges);
pub type ImportMap = BTreeMap<String, BTreeMap<String, String>>;
type Files = BTreeMap<String, SourceFile>;

#[derive(Debug)]
pub struct SharedWorkspace {
    pub item_ranges: BTreeMap<PathBuf, ItemRanges>,
    pub files: BTreeMap<String, Arc<SourceFile>>,
    pub aliases: BTreeMap<(String, String), String>,
    pub merged: Module,
    single_pass: bool,
}

impl SharedWorkspace {
    fn into_owned(self, root: &Path) -> LoadedWorkspace {
        LoadedWorkspace {
            root_dir: root.to_path_buf(),
            entry_module: self.merged.name.clone(),
            files: self
                .files
                .into_iter()
                .map(|(name, file)| (name, Arc::unwrap_or_clone(file)))
                .collect(),
            aliases: self.aliases,
            merged: self.merged,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadedWorkspace {
    pub root_dir: PathBuf,
    pub entry_module: String,
    pub files: Files,
    /// What each name before `::` means, by the module that uses it.
    pub aliases: BTreeMap<(String, String), String>,
    pub merged: Module,
}

/// Why a workspace has no module, and where. `message` alone is complete.
#[derive(Debug, Clone)]
pub struct LoadError {
    pub quick_fix: Option<Box<crate::parser::QuickFix>>,
    pub code: &'static str,
    pub message: String,
    pub file: Option<PathBuf>,
    pub span: Span,
}

impl From<LoadError> for String {
    fn from(e: LoadError) -> String {
        e.message
    }
}

impl From<String> for LoadError {
    fn from(message: String) -> Self {
        LoadError {
            quick_fix: None,
            code: "LOAD_ERROR",
            message,
            file: None,
            span: Span::default(),
        }
    }
}

/// The file name of a text that came without one.
pub const SOURCE: &str = "<source>";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    #[default]
    Open,
    Disk,
    /// Only supplied files, with lexical names independent of the host filesystem.
    Virtual,
}

/// Open documents, optionally backed by disk, or a closed virtual file set.
#[derive(Debug, Default, Clone)]
pub struct SourceSet<'src> {
    open: BTreeMap<PathBuf, Cow<'src, str>>,
    mode: SourceMode,
    imports: Option<Arc<ImportMap>>,
    /// Whether old spellings are fine, for the tool that replaces them.
    old_syntax: bool,
}

/// One name for a file, also for one that is not saved yet.
pub fn canonical(path: &Path) -> PathBuf {
    let in_parent = || {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let parent = fs::canonicalize(parent.unwrap_or(Path::new("."))).ok()?;
        Some(parent.join(path.file_name()?))
    };
    fs::canonicalize(path)
        .ok()
        .or_else(in_parent)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Disk and editor sources own their text. Virtual reloads borrow it for one load.
pub type Sources = SourceSet<'static>;

impl SourceSet<'_> {
    pub fn is_virtual(&self) -> bool {
        self.mode == SourceMode::Virtual
    }

    pub fn virtual_files(imports: Option<&ImportMap>) -> Self {
        Self {
            open: BTreeMap::new(),
            mode: SourceMode::Virtual,
            imports: imports.cloned().map(Arc::new),
            old_syntax: false,
        }
    }

    pub fn disk() -> Self {
        Sources {
            open: BTreeMap::new(),
            mode: SourceMode::Disk,
            imports: None,
            old_syntax: false,
        }
    }

    /// The same files, which can have old spellings.
    pub fn with_old_syntax(mut self) -> Self {
        self.old_syntax = true;
        self
    }

    fn key(&self, path: &Path) -> PathBuf {
        if self.mode == SourceMode::Virtual {
            // Keep the supplied slash spelling even when Path::join uses a host separator.
            self.open
                .get_key_value(path)
                .map_or_else(|| path.to_path_buf(), |(key, _)| key.clone())
        } else {
            canonical(path)
        }
    }

    pub fn insert(&mut self, path: &Path, text: String) {
        self.open.insert(self.key(path), Cow::Owned(text));
    }

    pub fn is_file(&self, path: &Path) -> bool {
        self.open.contains_key(&self.key(path)) || self.mode == SourceMode::Disk && path.is_file()
    }

    pub fn read(&self, path: &Path) -> Result<String, String> {
        if let Some(text) = self.open.get(&self.key(path)) {
            return Ok(text.as_ref().to_owned());
        }
        if self.mode != SourceMode::Disk {
            return Err(format!("no source for '{}'", path.display()));
        }
        fs::read_to_string(path).map_err(|e| format!("error reading '{}': {}", path.display(), e))
    }

    /// The module `text` with its imports of the standard library. Reads no file.
    pub fn link_text(text: &str) -> Result<LoadedWorkspace, LoadError> {
        let entry = Path::new(SOURCE);
        let mut sources = Sources::default();
        sources.insert(entry, text.to_owned());
        sources.load(entry)
    }

    pub fn load_virtual(
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
    ) -> Result<LoadedWorkspace, String> {
        Ok(Self::reload_virtual(entry, files, None)?.into_owned(Path::new("")))
    }

    pub fn reload_virtual(
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
        previous: Option<&SharedWorkspace>,
    ) -> Result<SharedWorkspace, String> {
        Self::reload_parsed(entry, files, previous, &[])
    }

    pub fn reload_parsed(
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
        previous: Option<&SharedWorkspace>,
        edits: &[IndexedFile],
    ) -> Result<SharedWorkspace, String> {
        Self::reload_mapped(entry, files, previous, edits, None)
    }

    pub fn reload_mapped(
        entry: &str,
        files: &BTreeMap<String, impl std::borrow::Borrow<String>>,
        previous: Option<&SharedWorkspace>,
        edits: &[IndexedFile],
        imports: Option<&ImportMap>,
    ) -> Result<SharedWorkspace, String> {
        validate_virtual_path(entry)?;
        if !files.contains_key(entry) {
            return Err(format!("virtual entry '{entry}' is missing"));
        }
        let mut sources = SourceSet::virtual_files(None);
        for (path, text) in files {
            validate_virtual_path(path)?;
            sources
                .open
                .insert(PathBuf::from(path), Cow::Borrowed(text.borrow().as_str()));
        }
        let mut loader = Loader::new(&sources, true);
        loader.imports = imports;
        // Only the unlinked syntax belongs to a single file. Resolve imports
        // and rebuild the joined module even when the importer is unchanged.
        if let Some(ws) = previous {
            for file in ws.files.values() {
                let (path, text, _) = file.as_ref();
                if sources.open.get(path).map(Cow::as_ref) == Some(text.as_str())
                    || path.starts_with("<stdlib>")
                {
                    loader.parsed.insert(path, file);
                    if let Some(ranges) = ws.item_ranges.get(path) {
                        loader.item_ranges.insert(path.clone(), Arc::clone(ranges));
                    }
                }
            }
        }
        // The edited files supply unlinked syntax only. Import resolution,
        // module names and reachability are still checked from the root.
        for (file, ranges) in edits {
            let (path, text, _) = file.as_ref();
            if sources.open.get(path).map(Cow::as_ref) == Some(text.as_str()) {
                loader.parsed.insert(path, file);
                loader.item_ranges.insert(path.clone(), Arc::clone(ranges));
            }
        }
        let name = loader.file(Path::new(entry))?;
        for path in sources.open.keys() {
            if !loader.visited.contains_key(path) {
                return Err(format!(
                    "'{}' is unreachable from '{entry}'",
                    path.display()
                ));
            }
        }
        Ok(loader.link(name, previous)?)
    }

    /// Capture the resolver's choices once. A session only edits items, never imports.
    pub fn session(root: &Path) -> Result<(LoadedWorkspace, BTreeSet<PathBuf>), String> {
        let sources = Sources::disk();
        let resolution = replay(root)?;
        let manifest = sources.manifest(root)?.unwrap_or_default();
        let entry = sources
            .package_entry(root, &manifest)?
            .ok_or("missing workspace entry")?;
        let mut loader = Loader::new(&sources, false);
        loader.resolution = resolution.as_ref();
        loader.session_root = Some(root);
        let name = loader.file(&entry)?;
        let dependencies = std::mem::take(&mut loader.dependencies);
        Ok((loader.finish(root, name)?, dependencies))
    }

    /// Load either a single `.ax` file (recursively resolving `import foo::bar [as alias];`
    /// from sibling paths, `src/`, `axiom.toml` `[dependencies]`, or embedded stdlib)
    /// or a package/directory containing `axiom.toml` or `.ax` modules.
    pub fn load(&self, path: &Path) -> Result<LoadedWorkspace, LoadError> {
        // Editors and other implicit disk loads only replay an existing, verified graph.
        let resolution = if self.mode == SourceMode::Disk {
            replay(&canonical(path))?
        } else {
            None
        };
        self.load_resolved(path, resolution.as_ref())
    }

    pub fn load_resolved(
        &self,
        path: &Path,
        resolution: Option<&Resolution>,
    ) -> Result<LoadedWorkspace, LoadError> {
        let ws = self.link_path(path, resolution)?;
        match ws.old_syntax() {
            Some(e) if !self.old_syntax => Err(e),
            _ => Ok(ws),
        }
    }

    fn link_path(
        &self,
        path: &Path,
        resolution: Option<&Resolution>,
    ) -> Result<LoadedWorkspace, LoadError> {
        let one_file = !(self.mode == SourceMode::Disk && path.is_dir()
            || self.is_file(&path.join("axiom.toml")));
        let mut loader = Loader::new(self, one_file);
        loader.resolution = resolution;
        if one_file {
            let entry = loader.file(path)?;
            let root = path.parent().unwrap_or(Path::new("."));
            return loader.finish(root, entry);
        }
        if let Some(manifest) = self.manifest(path)?
            && let Some(file) = self.package_entry(path, &manifest)?
        {
            let entry = loader.file(&file)?;
            return loader.finish(path, entry);
        }
        let mut ax_files: Vec<PathBuf> = fs::read_dir(path)
            .map_err(|e| format!("failed reading dir '{}': {}", path.display(), e))?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| is_ax(p))
            .collect();
        ax_files.sort();
        let mut entry = None;
        for file in ax_files {
            let name = loader.file(&file)?;
            if entry.is_none() || name == "main" {
                entry = Some(name);
            }
        }
        let entry = entry.ok_or_else(|| format!("no .ax files found in '{}'", path.display()))?;
        loader.finish(path, entry)
    }

    fn manifest(&self, dir: &Path) -> Result<Option<Manifest>, LoadError> {
        let path = dir.join("axiom.toml");
        if !self.is_file(&path) {
            return Ok(None);
        }
        Manifest::parse(&self.read(&path)?)
            .map(Some)
            .map_err(|e| format!("error in '{}': {e}", path.display()).into())
    }

    fn package_entry(&self, dir: &Path, manifest: &Manifest) -> Result<Option<PathBuf>, LoadError> {
        if let Some(entry) = &manifest.package.entry {
            let file = entry.as_str().map(|e| dir.join(e));
            return match file.filter(|f| self.is_file(f)) {
                Some(file) => Ok(Some(file)),
                None => Err(format!(
                    "the `entry` of `[package]` in '{}' is not a file",
                    dir.join("axiom.toml").display()
                )
                .into()),
            };
        }
        Ok(["src/main.ax", "main.ax", "src/lib.ax", "lib.ax"]
            .iter()
            .map(|f| dir.join(f))
            .find(|f| self.is_file(f)))
    }

    fn module_in(&self, base: &Path, segs: &[&str]) -> Option<PathBuf> {
        let (last, parents) = segs.split_last()?;
        let dir = parents
            .iter()
            .fold(base.to_path_buf(), |dir, p| dir.join(p));
        [
            dir.join(format!("{last}.ax")),
            dir.join(last).join("mod.ax"),
        ]
        .into_iter()
        .find(|f| self.is_file(f))
    }
}

fn validate_virtual_path(path: &str) -> Result<(), String> {
    let file = Path::new(path);
    if !is_ax(file)
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|part| matches!(part, "" | "." | ".." | "<stdlib>"))
    {
        return Err(format!(
            "invalid virtual path '{path}': expected a canonical relative .ax path"
        ));
    }
    let stem = if file.file_name().is_some_and(|name| name == "mod.ax") {
        file.parent().and_then(Path::file_name)
    } else {
        file.file_stem()
    };
    if stem
        .and_then(|s| s.to_str())
        .and_then(crate::stdlib::module_source)
        .is_some()
    {
        return Err(format!(
            "virtual path '{path}' is reserved for the standard library"
        ));
    }
    Ok(())
}

/// Resolve a declared edge in the selected graph, or a local path in an unlocked project.
pub fn dependency_path(
    resolution: Option<&Resolution>,
    dir: &Path,
    manifest: &Manifest,
    name: &str,
) -> Result<Option<PathBuf>, String> {
    let Some(dep) = manifest.dependencies.get(name) else {
        return Ok(None);
    };
    if let Some(resolved) = resolution.and_then(|r| r.dependency(dir, name)) {
        return Ok(Some(resolved));
    }
    if dep.path().is_none() {
        return Err(format!(
            "unresolved dependency '{name}' in '{}'; run axiom pkg resolve",
            dir.display()
        ));
    }
    match dep.path().map(|p| dir.join(p)).filter(|p| p.exists()) {
        Some(path) => Ok(Some(path)),
        None => Err(format!(
            "the dependency '{name}' in '{}' has no `path` that exists",
            dir.join("axiom.toml").display()
        )),
    }
}

/// Parse an import spec string (`"foo"`, `"pkg::submod"`, or `"pkg::submod as alias"`)
/// into `(import_path, optional_alias)`.
pub fn parse_import_spec(spec: &str) -> (&str, Option<&str>) {
    match spec.split_once(" as ") {
        Some((path, alias)) => (path.trim(), Some(alias.trim())),
        None => (spec.trim(), None),
    }
}

/// Load the workspace of `path` from the disk.
pub fn load_workspace(path: &Path) -> Result<LoadedWorkspace, String> {
    Ok(Sources::disk().load(path)?)
}

// Only function implementations and signatures may differ. The resolver uses
// a function's name and generic family across modules, never its body or types.
fn same_namespace(old: &Module, new: &Module) -> bool {
    old.name == new.name
        && old.imports == new.imports
        && old.public_symbols == new.public_symbols
        && old.private_symbols == new.private_symbols
        && old.pure_modules == new.pure_modules
        && old.items.len() == new.items.len()
        && old.items.iter().zip(&new.items).all(|(a, b)| match (a, b) {
            (Item::Fn(a), Item::Fn(b)) => {
                a.name == b.name && a.type_params == b.type_params && a.is_priv == b.is_priv
            }
            _ => a == b,
        })
}

struct Loader<'a> {
    imports: Option<&'a ImportMap>,
    session_root: Option<&'a Path>,
    in_dependency: bool,
    dependencies: BTreeSet<PathBuf>,
    resolution: Option<&'a Resolution>,
    item_ranges: BTreeMap<PathBuf, ItemRanges>,
    sources: &'a SourceSet<'a>,
    parsed: BTreeMap<&'a Path, &'a Arc<SourceFile>>,
    /// The program was named by its entry file. That file can be a new version of a standard module.
    one_file: bool,
    /// The declared name of each file, before its imports are followed, for import cycles.
    visited: BTreeMap<PathBuf, String>,
    /// The canonical package root owning the first file that claimed each module name.
    module_packages: BTreeMap<String, Option<PathBuf>>,
    files: BTreeMap<String, Arc<SourceFile>>,
    aliases: BTreeMap<(String, String), String>,
}

impl<'a> Loader<'a> {
    fn new(sources: &'a SourceSet<'a>, one_file: bool) -> Self {
        Self {
            sources,
            imports: sources.imports.as_deref(),
            session_root: None,
            in_dependency: false,
            dependencies: BTreeSet::new(),
            resolution: None,
            one_file,
            parsed: BTreeMap::new(),
            item_ranges: BTreeMap::new(),
            visited: BTreeMap::new(),
            module_packages: BTreeMap::new(),
            files: BTreeMap::new(),
            aliases: BTreeMap::new(),
        }
    }

    fn finish(self, root: &Path, entry: String) -> Result<LoadedWorkspace, LoadError> {
        Ok(self.link(entry, None)?.into_owned(root))
    }

    fn link(
        self,
        entry: String,
        previous: Option<&SharedWorkspace>,
    ) -> Result<SharedWorkspace, LoadError> {
        let reusable = previous.filter(|old| {
            self.files.len() > 1
                && old.single_pass
                && old.merged.visibility_violations.is_empty()
                && old.merged.name == entry
                && old.aliases == self.aliases
                && old.files.len() == self.files.len()
                && self.files.iter().all(|(name, file)| {
                    old.files.get(name).is_some_and(|prior| {
                        Arc::ptr_eq(prior, file)
                            || (prior.0 == file.0 && same_namespace(&prior.2, &file.2))
                    })
                })
        });
        let (mut merged, mut single_pass) =
            merge_files(&entry, &self.files, &self.aliases, reusable);
        if self.files.len() > 1 && merged.items.iter().any(crate::parser::arrays::generated) {
            // Importers can only infer array types once qualified calls are resolved.
            // A signature edit can change lowering even in an unchanged importer.
            single_pass = false;
            let types = crate::verify::expr_ty::DeclaredTypes::of(&merged);
            let mut items = merged.items.as_mut_slice();
            let others = self.files.iter().filter(|(name, _)| **name != entry);
            for file in others.map(|(_, f)| f).chain(self.files.get(&entry)) {
                let (current, rest) = items.split_at_mut(file.2.items.len());
                items = rest;
                if file.2.imports.is_empty() {
                    continue;
                }
                // Parser-generated temporaries start above user-written u32 suffixes.
                crate::parser::arrays::lower(current, &types, 1 << 48, false).map_err(|e| {
                    LoadError {
                        code: "PARSE_ERROR",
                        message: format!(
                            "parse error in '{}' at {}:{}: {}",
                            file.0.display(),
                            e.span.line,
                            e.span.col,
                            e.message
                        ),
                        file: Some(file.0.clone()),
                        span: e.span,
                        quick_fix: None,
                    }
                })?;
            }
        }
        Ok(SharedWorkspace {
            item_ranges: self.item_ranges,
            single_pass,
            files: self.files,
            aliases: self.aliases,
            merged,
        })
    }

    /// One name, one file.
    fn own(&mut self, name: &str, file: Arc<SourceFile>) -> Result<(), String> {
        match self.files.get(name) {
            Some(other) if other.0 != file.0 => Err(format!(
                "module '{name}' has two files: '{}' and '{}'",
                other.0.display(),
                file.0.display()
            )),
            _ => {
                self.files.insert(name.to_owned(), file);
                Ok(())
            }
        }
    }

    fn file(&mut self, fpath: &Path) -> Result<String, LoadError> {
        let canon = self.sources.key(fpath);
        if let Some(root) = self.session_root {
            if self.in_dependency {
                self.dependencies.insert(canon.clone());
            } else if !canon.starts_with(root) || canon != fpath {
                return Err(
                    format!("source outside workspace or symlink: {}", fpath.display()).into(),
                );
            }
        }
        if let Some(name) = self.visited.get(&canon) {
            return Ok(name.clone());
        }
        let at = |message: String, span: Span| LoadError {
            quick_fix: None,
            code: "LOAD_ERROR",
            message,
            file: Some(canon.clone()),
            span,
        };
        let file = if let Some(file) = self.parsed.get(canon.as_path()) {
            Arc::clone(file)
        } else {
            let src = self
                .sources
                .read(fpath)
                .map_err(|e| at(e, Span::default()))?;
            let syntax = crate::parser::parse_with_ranges(&src).map(|(module, ranges)| {
                if self.sources.mode == SourceMode::Virtual {
                    self.item_ranges.insert(canon.clone(), ranges.into());
                }
                module
            });
            let mut m = syntax.map_err(|e| {
                let place = if fpath == Path::new(SOURCE) {
                    String::new()
                } else {
                    format!("in '{}' ", fpath.display())
                };
                let (line, col) = (e.span.line, e.span.col);
                LoadError {
                    quick_fix: crate::parser::syntax_fix(&src, &e).map(Box::new),
                    code: "PARSE_ERROR",
                    message: format!("parse error {place}at {line}:{col}: {}", e.message),
                    file: Some(canon.clone()),
                    span: e.span,
                }
            })?;
            // Checking the standard library file directly must use the same intrinsic
            // boundary as an import. The declared name alone grants no privileges.
            let embedded = crate::stdlib::module_source(&m.name);
            if m.name == "std_bytes" && embedded == Some(src.as_str()) {
                crate::stdlib::stamp_stdlib_origin(&mut m, "std_bytes", false);
            }
            Arc::new((canon.clone(), src, m))
        };
        let (_, src, m) = file.as_ref();
        let embedded = crate::stdlib::module_source(&m.name);
        let declared_name = m.name.clone();
        let alone = self.one_file && self.visited.is_empty();
        if embedded.is_some_and(|text| {
            self.sources.mode == SourceMode::Virtual || (!alone && text != src.as_str())
        }) {
            return Err(at(
                format!(
                    "'{}' declares module '{declared_name}', which is a module of the standard library",
                    canon.display()
                ),
                Span::default(),
            ));
        }

        let package = if self.sources.mode == SourceMode::Virtual {
            None
        } else {
            self.package_of(canon.parent().unwrap_or(Path::new(".")))?
        };
        let cur_pkg_root = package.as_ref().map(|(r, _)| r.clone());
        let existing_other = self
            .files
            .get(&declared_name)
            .filter(|other| other.0 != canon)
            .map(|other| other.0.clone())
            .or_else(|| {
                self.visited
                    .iter()
                    .find(|(p, n)| *p != &canon && n.as_str() == declared_name.as_str())
                    .map(|(p, _)| p.clone())
            });
        let other_pkg_root = self.module_packages.get(&declared_name).cloned().flatten();
        // Unison-inspired content-hashed package isolation: when two distinct dependency
        // package roots declare the same module name (diamond dependency), isolate the
        // colliding version under a deterministic content-addressed internal namespace.
        let isolate = existing_other.is_some()
            && self.in_dependency
            && cur_pkg_root.is_some()
            && cur_pkg_root != other_pkg_root;

        let (name, file) = if isolate {
            let content_hex = crate::util::sha256::sha256_hex(src.as_bytes());
            let mut isolated = format!("{declared_name}__h{}", &content_hex[..8]);
            if self.files.get(&isolated).is_some_and(|o| o.0 != canon)
                || self
                    .visited
                    .iter()
                    .any(|(p, n)| n == &isolated && *p != canon)
            {
                let path_hex = crate::util::sha256::sha256_hex(
                    format!("{}\0{content_hex}", canon.display()).as_bytes(),
                );
                isolated = format!("{declared_name}__h{}", &path_hex[..8]);
            }
            let mut isolated_mod = m.clone();
            isolated_mod.name = isolated.clone();
            if isolated_mod.pure_modules.remove(&declared_name) {
                isolated_mod.pure_modules.insert(isolated.clone());
            }
            let origin = Some(isolated.clone());
            for item in &mut isolated_mod.items {
                match item {
                    Item::Struct(s) => s.origin_module = origin.clone(),
                    Item::TypeAlias(t) => t.origin_module = origin.clone(),
                    Item::Test(t) => t.origin_module = origin.clone(),
                    Item::Fn(f) => f.origin_module = origin.clone(),
                    Item::ExternFn(ef) => ef.origin_module = origin.clone(),
                    Item::Impl(im) => {
                        for mf in &mut im.methods {
                            mf.origin_module = origin.clone();
                        }
                    }
                    _ => {}
                }
            }
            let isolated_file = Arc::new((canon.clone(), src.clone(), isolated_mod));
            (isolated, isolated_file)
        } else {
            (declared_name, file)
        };

        self.visited.insert(canon.clone(), name.clone());
        self.module_packages
            .entry(name.clone())
            .or_insert(cur_pkg_root);

        let (_, src, m) = file.as_ref();
        let pkg_for_imports = (!m.imports.is_empty()).then_some(package).flatten();
        for (nth, import) in m.imports.iter().enumerate() {
            self.import(&canon, &name, import, pkg_for_imports.as_ref())
                .map_err(|e| match e.file {
                    Some(_) => e,
                    None => at(e.message, import_span(src, nth)),
                })?;
        }
        self.own(&name, file).map_err(|e| at(e, Span::default()))?;
        Ok(name)
    }

    /// The nearest `axiom.toml`, at most three directories up.
    fn package_of(&self, dir: &Path) -> Result<Option<(PathBuf, Manifest)>, LoadError> {
        for dir in dir.ancestors().take(4) {
            if let Some(manifest) = self.sources.manifest(dir)? {
                return Ok(Some((dir.to_path_buf(), manifest)));
            }
        }
        Ok(None)
    }

    fn import(
        &mut self,
        importer: &Path,
        module: &str,
        spec: &str,
        package: Option<&(PathBuf, Manifest)>,
    ) -> Result<(), LoadError> {
        let (path, alias) = parse_import_spec(spec);
        let segs: Vec<&str> = path.split("::").collect();
        let dir = importer.parent().unwrap_or(Path::new("."));
        let sources = self.sources;
        let mut dependency = false;
        let mut found = match self.imports {
            Some(map) => map
                .get(module)
                .and_then(|paths| paths.get(path))
                .map(PathBuf::from),
            None => sources.module_in(dir, &segs),
        };
        if let (None, Some((root, manifest))) = (&found, package) {
            found = sources
                .module_in(&root.join("src"), &segs)
                .or_else(|| sources.module_in(root, &segs));
            if found.is_none() {
                dependency = true;
                found = match dependency_path(self.resolution, root, manifest, segs[0])? {
                    Some(dep) if segs.len() == 1 && sources.is_file(&dep) => Some(dep),
                    Some(dep) => {
                        let root = if sources.is_file(&dep) {
                            dep.parent().unwrap_or(root).to_path_buf()
                        } else {
                            dep
                        };
                        let names: &[&[&str]] = match segs.len() {
                            1 => &[&segs, &["lib"]],
                            _ => &[&segs[1..]],
                        };
                        names.iter().find_map(|segs| {
                            sources
                                .module_in(&root.join("src"), segs)
                                .or_else(|| sources.module_in(&root, segs))
                        })
                    }
                    None => None,
                };
            }
        }

        let target = if let Some(found) = found {
            let previous = self.in_dependency;
            self.in_dependency |= dependency;
            let target = self.file(&found)?;
            self.in_dependency = previous;
            target
        } else if let Some(text) = crate::stdlib::module_source(path) {
            let file = PathBuf::from(format!("<stdlib>/{path}.ax"));
            // Virtual paths cannot enter this reserved directory. Reuse only
            // the stamped tree for this exact embedded source.
            let cached = self
                .files
                .get(path)
                .filter(|old| old.0 == file)
                .or_else(|| self.parsed.get(file.as_path()).copied());
            let source = match cached {
                Some(old) if old.1 == text => Arc::clone(old),
                _ => {
                    let mut m = parse_module(text).map_err(|e| {
                        format!("invalid standard library module {path}: {}", e.message)
                    })?;
                    crate::stdlib::stamp_stdlib_origin(&mut m, path, path != "std_ffi");
                    Arc::new((file, text.into(), m))
                }
            };
            self.own(path, source)?;
            path.to_owned()
        } else if sources.mode == SourceMode::Virtual {
            return Err(format!(
                "module '{module}' imports '{path}', which is missing from the virtual workspace"
            )
            .into());
        } else if sources.mode == SourceMode::Open {
            return Err(format!(
                "module '{module}' imports '{path}', which is not in the source that was given. Name its folder or file."
            )
            .into());
        } else {
            return Err(format!(
                "module '{module}' imports '{path}', but neither '{}' nor an `axiom.toml` [dependencies] entry was found",
                dir.join(format!("{}.ax", segs.join("/"))).display()
            )
            .into());
        };

        // The resolver also accepts the declared name, even for aliased imports.
        let short = alias.unwrap_or(segs[segs.len() - 1]);
        for name in [path, short, target.as_str()] {
            if name == module && target != module {
                return Err(format!(
                    "module '{module}' cannot import '{path}' as '{name}': '{name}' is the module's own name"
                )
                .into());
            }
            let key = (module.to_owned(), name.to_owned());
            match self.aliases.get(&key) {
                Some(other) if *other != target => {
                    return Err(format!(
                        "module '{module}' imports both '{other}' and '{target}' as '{name}'. Give one of them another name with `as`."
                    )
                    .into());
                }
                _ => self.aliases.insert(key, target.clone()),
            };
        }
        Ok(())
    }
}

/// The path after the `nth` `import` of `src`.
pub fn import_span(src: &str, nth: usize) -> Span {
    let tokens = tokenize(src).unwrap_or_default();
    let mut imports = tokens
        .iter()
        .zip(tokens.iter().skip(1))
        .filter(|(t, _)| t.kind == TokenKind::Import);
    imports.nth(nth).map(|(_, t)| t.span).unwrap_or_default()
}

/// The file of each symbol of a merged module. Spans have a line, but no file.
#[derive(Debug, Clone, Default)]
pub struct Origins {
    root: PathBuf,
    entry: PathBuf,
    symbols: BTreeMap<String, Vec<Origin>>,
    pub renamed_functions: BTreeMap<String, String>,
    /// The length of each line of each file.
    widths: BTreeMap<PathBuf, Vec<usize>>,
}

#[derive(Debug, Clone)]
struct Origin {
    file: PathBuf,
    /// A wrong call of a private symbol. Its message has the name of that symbol.
    call: bool,
    first_line: usize,
    /// Where the next one starts, or the line after the file.
    end_line: usize,
}

pub fn item_span(item: &Item) -> Span {
    match item {
        Item::Struct(x) => x.span,
        Item::Table(x) => x.span,
        Item::Typestate(x) => x.span,
        Item::Effect(x) => x.span,
        Item::Fn(x) => x.span,
        Item::ExternFn(x) => x.span,
        Item::Test(x) => x.span,
        Item::TypeAlias(x) => x.span,
        Item::Trait(x) => x.span,
        Item::Impl(x) => x.span,
    }
}

/// The names that a message has for the parts of `item`, with the first and the last line of each.
fn item_symbols(item: &Item, end: usize) -> Vec<(String, usize, usize)> {
    let name = match item {
        Item::Struct(x) => &x.name,
        Item::Table(x) => &x.name,
        Item::Typestate(x) => &x.name,
        Item::Effect(x) => &x.name,
        Item::Fn(x) => &x.name,
        Item::ExternFn(x) => &x.name,
        Item::Test(x) => &format!("test::{}", x.name),
        Item::TypeAlias(x) => &x.name,
        Item::Trait(x) => &x.name,
        Item::Impl(x) => &x.target_ty,
    };
    let mut symbols = vec![(name.clone(), item_span(item).line, end)];
    if let Item::Impl(x) = item {
        for (nth, m) in x.methods.iter().enumerate() {
            let end = x.methods.get(nth + 1).map_or(end, |next| next.span.line);
            symbols.push((m.name.clone(), m.span.line, end));
            symbols.push((format!("{}.{}", x.target_ty, m.name), m.span.line, end));
        }
    }
    symbols
}

impl LoadedWorkspace {
    /// The path, the text and the module of the entry file, before the merge.
    pub fn entry(&self) -> &(PathBuf, String, Module) {
        &self.files[&self.entry_module]
    }

    /// What the names in its modules refer to.
    pub fn names(&self) -> Names<'_> {
        Names::new(&self.entry_module, &self.files, &self.aliases)
    }

    /// Each module before the merge.
    pub fn modules(&self) -> Vec<&Module> {
        self.files.values().map(|(_, _, m)| m).collect()
    }

    /// The error for the first old spelling with a fix. One without a fix is no error: the type of
    /// a value is not known, or the new spelling would do something else.
    fn old_syntax(&self) -> Option<LoadError> {
        let spellings = self.old_spellings().into_iter();
        let mut fixable = spellings.filter(|(_, s)| s.fix.is_some());
        let (file, old) = fixable.next()?;
        let place = if file.ends_with(SOURCE) {
            String::new()
        } else {
            format!("in '{}' ", file.display())
        };
        let more = match fixable.count() {
            0 => String::new(),
            n => format!(", and {n} more"),
        };
        let (line, col) = (old.span.line, old.span.col);
        Some(LoadError {
            message: format!(
                "[{}] old syntax {place}at {line}:{col}: {} (`axiom fix --syntax --write` changes this{more})",
                old.code, old.message
            ),
            quick_fix: old.fix.map(Box::new),
            code: old.code,
            file: Some(file),
            span: old.span,
        })
    }

    /// The old spellings in the files of the user. Those with a fix are what `fix --syntax` changes.
    pub fn old_spellings(&self) -> Vec<(PathBuf, crate::parser::Spelling)> {
        let mut readings = BTreeMap::new();
        for (nth, (name, (_, text, _))) in self.files.iter().enumerate() {
            if crate::stdlib::module_source(name) != Some(text.as_str())
                && let Ok(reading) = Reading::new(text, nth)
            {
                readings.insert(name.as_str(), reading);
            }
        }
        let types = self.site_types(readings.iter().map(|(name, r)| (*name, r)).collect());
        let mut found = Vec::new();
        for (name, reading) in readings {
            let (file, text, _) = &self.files[name];
            let mut spellings = reading.spellings(text, &types);
            crate::ai::syntax_fix::keep_safe_fixes(&mut spellings, text, self, name);
            found.extend(spellings.into_iter().map(|s| (file.clone(), s)));
        }
        found
    }

    /// What the values in `readings` hold, which are new versions of modules by name.
    pub(crate) fn site_types(&self, readings: BTreeMap<&str, &Reading>) -> Sites {
        if !readings.values().any(|r| r.needs_types()) {
            return Sites::new();
        }
        let modules = readings.into_iter().map(|(name, r)| (name, &r.module));
        crate::stdlib::site_types(&self.merged_with(&modules.collect()))
    }

    /// The module of this workspace with other versions of some modules, by name.
    pub(crate) fn merged_with(&self, modules: &BTreeMap<&str, &Module>) -> Module {
        let file = |(name, old): (&String, &SourceFile)| {
            let module = modules.get(name.as_str()).map_or(&old.2, |m| *m);
            (name.clone(), (old.0.clone(), String::new(), module.clone()))
        };
        let files: Files = self.files.iter().map(file).collect();
        merge_files(&self.entry_module, &files, &self.aliases, None).0
    }

    pub fn origins(&self) -> Origins {
        self.origins_in(canonical(&self.root_dir.join(".")))
    }

    /// Virtual callers pass their lexical root directly, without resolving it on the host.
    pub fn origins_in(&self, root: PathBuf) -> Origins {
        let mut symbols: BTreeMap<String, Vec<Origin>> = BTreeMap::new();
        for v in &self.merged.visibility_violations {
            if let Some((file, ..)) = self.files.get(&v.caller_module) {
                symbols.entry(v.symbol.clone()).or_default().push(Origin {
                    file: file.clone(),
                    call: true,
                    first_line: v.span.line,
                    end_line: v.span.line,
                });
            }
        }
        let widths = self.files.values().map(|(file, text, _)| {
            let widths = text.lines().map(|l| l.chars().count());
            (file.clone(), widths.collect())
        });
        let widths = widths.collect();
        let entry = self.files.get(&self.entry_module);
        let others = self.files.iter().filter(|(n, _)| **n != self.entry_module);
        // The merge keeps the items of a file together and puts the entry last.
        let mut merged = self.merged.items.iter();
        let mut renamed_functions = BTreeMap::new();
        for (file, text, m) in others.map(|(_, f)| f).chain(entry) {
            let last = text.lines().count() + 1;
            for (nth, item) in merged.by_ref().take(m.items.len()).enumerate() {
                if let (Item::Fn(joined), Item::Fn(source)) = (item, &m.items[nth])
                    && joined.name != source.name
                {
                    renamed_functions.insert(joined.name.clone(), source.name.clone());
                }
                let next = m.items.get(nth + 1);
                let end = next.map_or(last, |i| item_span(i).line);
                for (symbol, first_line, end_line) in item_symbols(item, end) {
                    symbols.entry(symbol).or_default().push(Origin {
                        file: file.clone(),
                        call: false,
                        first_line,
                        end_line,
                    });
                }
            }
        }
        Origins {
            root,
            entry: self.entry().0.clone(),
            symbols,
            renamed_functions,
            widths,
        }
    }
}

impl Origins {
    /// The files that have `symbol` at this place, which can be more than one.
    pub fn files(&self, symbol: &str, line: usize, col: usize) -> Vec<&Path> {
        let found = self.symbols.get(symbol).into_iter().flatten();
        let found = found.filter(|o| {
            let width = self
                .widths
                .get(&o.file)
                .and_then(|w| w.get(line.wrapping_sub(1)));
            o.first_line <= line && line <= o.end_line && width.is_some_and(|w| col <= *w)
        });
        let (calls, items): (Vec<_>, Vec<_>) = found.partition(|o| o.call);
        let found = if calls.is_empty() { items } else { calls };
        // The line where the next one starts seldom belongs to this one too.
        let (sure, shared): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|o| line < o.end_line || line == o.first_line);
        let found = if sure.is_empty() { shared } else { sure };
        let mut files: Vec<&Path> = found.into_iter().map(|o| o.file.as_path()).collect();
        files.sort();
        files.dedup();
        files
    }

    /// The file and the first line of the function `symbol`.
    pub fn place(&self, symbol: &str) -> Option<(&Path, usize)> {
        let o = self.symbols.get(symbol)?.iter().find(|o| !o.call)?;
        Some((&o.file, o.first_line))
    }

    /// `line:col`, after the file if that is not the entry.
    pub fn at(&self, symbol: &str, line: usize, col: usize) -> String {
        let files = self.files(symbol, line, col);
        match self.display(symbol, line, col) {
            Some(names) if files != [self.entry.as_path()] => format!("{names}:{line}:{col}"),
            _ => format!("{line}:{col}"),
        }
    }

    /// The file, or each file that it can be, as a reader in the folder of the workspace writes it.
    pub fn display(&self, symbol: &str, line: usize, col: usize) -> Option<String> {
        let files = self.files(symbol, line, col);
        let short = |file: &Path| {
            let short = file.strip_prefix(&self.root).unwrap_or(file);
            short.display().to_string()
        };
        let names: Vec<String> = files.into_iter().map(short).collect();
        (!names.is_empty()).then(|| names.join(" or "))
    }
}

pub fn is_ax(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "ax")
}

/// Gives `visit` each entry below the folder `root`, in the same order on each machine. It says
/// whether to go into the entry.
pub fn walk(root: &Path, mut visit: impl FnMut(&fs::DirEntry) -> bool) -> Result<(), String> {
    const MAX_ENTRIES: usize = 200_000;
    const MAX_DEPTH: usize = 64;
    fs::read_dir(root).map_err(|e| format!("cannot read '{}': {e}", root.display()))?;
    let mut dirs = vec![(root.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = dirs.pop() {
        let entries = fs::read_dir(&dir).into_iter().flatten().flatten();
        let mut entries: Vec<_> = entries.take(MAX_ENTRIES + 1).collect();
        entries.sort_by_key(|e| e.file_name());
        seen += entries.len();
        if seen > MAX_ENTRIES || depth > MAX_DEPTH {
            return Err(format!(
                "'{}' has more than {MAX_ENTRIES} files or {MAX_DEPTH} levels of folders",
                root.display()
            ));
        }
        let entered = entries.iter().filter(|e| visit(e));
        dirs.extend(entered.map(|e| (e.path(), depth + 1)));
    }
    Ok(())
}

/// The `.ax` files at or below `root`, in order of their paths. Follows no symbolic link, so each
/// file comes once and none is outside.
pub fn walk_ax_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    if root.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut files = Vec::new();
    walk(root, |entry| {
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        if kind.is_file() && is_ax(&entry.path()) {
            files.push(entry.path());
        }
        let name = entry.file_name();
        let skipped = name == "target" || name == "node_modules";
        kind.is_dir() && !skipped && !name.as_encoded_bytes().starts_with(b".")
    })?;
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod virtual_reload {
    use super::*;

    #[test]
    fn unchanged_importer_resolves_the_current_declaration_and_rechecks_reachability() {
        let mut files = BTreeMap::from([
            (
                "app.ax".to_string(),
                "module app\nimport cost as c;\nfn f() -> u64 { c::fee() }".to_string(),
            ),
            (
                "cost.ax".to_string(),
                "module old_cost\npub fn fee() -> u64 { 1 }".to_string(),
            ),
        ]);
        let original = Sources::reload_virtual("app.ax", &files, None).unwrap();
        files.insert(
            "cost.ax".into(),
            "module new_cost\npub fn fee() -> u64 { 2 }".into(),
        );
        let reload = |files: &BTreeMap<String, String>| {
            Sources::reload_virtual("app.ax", files, Some(&original))
        };
        let next = reload(&files).unwrap();
        let cold = Sources::load_virtual("app.ax", &files).unwrap();
        assert!(Arc::ptr_eq(&original.files["app"], &next.files["app"]));
        assert_ne!(original.aliases, next.aliases);
        assert_eq!(next.aliases, cold.aliases);
        assert_eq!(next.merged, cold.merged);
        files.insert("cost.ax".into(), "module old_cost\npub fn fee(".into());
        assert!(reload(&files).unwrap_err().contains("parse error"));
        files.remove("cost.ax");
        assert!(reload(&files).unwrap_err().contains("missing"));
        files.insert("app.ax".into(), "module app\nfn f() -> u64 { 0 }".into());
        files.insert("cost.ax".into(), original.files["old_cost"].1.clone());
        assert!(reload(&files).unwrap_err().contains("unreachable"));
    }
}
