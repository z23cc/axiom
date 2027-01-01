//! `axiom pkg`: the capability sandbox of a package and its dependencies (`axiom.toml`).
//!
//! The audit reads the files that the loader can reach, linked as the loader links them. Each
//! package on a path from the root keeps to the limits of all packages before it.

use crate::ast::*;
use crate::check::{Diagnostic, check_module};
use crate::frontend::fn_key::module_digest;
use crate::frontend::manifest::{Capabilities, Manifest};
use crate::frontend::namespaces::merge_namespaced_modules_with_aliases;
use crate::frontend::resolve::{Resolution, for_audit};
use crate::json;
use crate::parser::parse_module;
use crate::sha256::sha256_hex;
use crate::verify::builtins::builtin_effects;
use crate::workspace::{LoadedWorkspace, Sources, canonical, dependency_path, is_ax, walk};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PkgViolation {
    pub code: String,
    pub package: String,
    pub symbol: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct PackageAuditReport {
    pub package_name: String,
    pub files_checked: usize,
    /// All packages after the root, also the dependencies of dependencies.
    pub deps_checked: usize,
    /// `None` without an `allow` list: the root sets no limit.
    pub allowed_capabilities: Option<Vec<String>>,
    pub denied_capabilities: Vec<String>,
    pub package_csg_hash: String,
    pub passed: bool,
    pub violations: Vec<PkgViolation>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Limits {
    allow: Option<BTreeSet<String>>,
    deny: BTreeSet<String>,
}

impl Limits {
    fn of(own: &Capabilities) -> Self {
        Limits {
            allow: own.allow.as_ref().map(|a| a.iter().cloned().collect()),
            deny: own.deny.iter().cloned().collect(),
        }
    }

    /// What both permit.
    fn within(&self, other: &Limits) -> Limits {
        let allow = match (&self.allow, &other.allow) {
            (Some(a), Some(b)) => Some(a & b),
            (a, b) => a.clone().or_else(|| b.clone()),
        };
        Limits {
            allow,
            deny: &self.deny | &other.deny,
        }
    }

    fn permit(&self, capability: &str) -> bool {
        let allowed = self.allow.as_ref().is_none_or(|a| a.contains(capability));
        allowed && !self.deny.contains(capability)
    }
}

struct Package {
    name: String,
    manifest: Manifest,
    limits: Limits,
    /// The canonical path of each file, with the path that the hash has for it.
    files: BTreeMap<PathBuf, String>,
    /// The name and the root of each declared dependency.
    dependencies: Vec<(String, PathBuf)>,
    /// The path from this package and the root of each package in its folder. Imports reach them
    /// without an entry in `[dependencies]`.
    inner: Vec<(String, PathBuf)>,
}

#[derive(Default)]
struct Audit<'a> {
    resolution: Option<&'a Resolution>,
    /// By the canonical folder, or the file of a dependency that is one file.
    packages: BTreeMap<PathBuf, Package>,
    violations: BTreeSet<PkgViolation>,
}

/// Audits the package in `dir`, which has an `axiom.toml`.
pub fn verify_package_manifest(dir: &Path) -> Result<PackageAuditReport, String> {
    let resolution = for_audit(dir, &[])?;
    verify_resolved(dir, resolution.as_ref())
}

pub fn verify_resolved(
    dir: &Path,
    resolution: Option<&Resolution>,
) -> Result<PackageAuditReport, String> {
    let path = dir.join("axiom.toml");
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("failed reading `{}`: {e}", path.display()))?;
    let manifest =
        Manifest::parse(&text).map_err(|e| format!("error in `{}`: {e}", path.display()))?;
    let name = manifest.package.name.clone();
    let name = name.unwrap_or_else(|| "unnamed".into());

    let root = canonical(dir);
    let mut audit = Audit {
        resolution,
        ..Audit::default()
    };
    audit.add(root.clone(), &name, &Limits::default());
    // A wrong entry of the root stops every other command too.
    if let Err(e) = Sources::disk().load_resolved(dir, resolution) {
        audit.report("LOAD_ERROR", &name, &name, e.message);
    }
    let mut open: BTreeSet<PathBuf> = audit.packages.keys().cloned().collect();
    while let Some(package) = open.pop_first() {
        open.extend(audit.link(&package));
    }
    audit.check_pins();
    audit.check_denied_names();

    let files: BTreeSet<&PathBuf> = audit
        .packages
        .values()
        .flat_map(|p| p.files.keys())
        .collect();
    Ok(PackageAuditReport {
        package_name: name,
        files_checked: files.len(),
        deps_checked: audit.packages.len() - 1,
        allowed_capabilities: manifest.capabilities.allow,
        denied_capabilities: manifest.capabilities.deny,
        package_csg_hash: audit.hash(&root, &mut Vec::new()),
        passed: audit.violations.is_empty(),
        violations: audit.violations.into_iter().collect(),
    })
}

fn is_stdlib(path: &Path) -> bool {
    path.starts_with("<stdlib>")
}

impl Audit<'_> {
    fn report(&mut self, code: &str, package: &str, symbol: &str, message: String) {
        self.violations.insert(PkgViolation {
            code: code.into(),
            package: package.into(),
            symbol: symbol.into(),
            message,
        });
    }

    /// Adds the package at `root` with its dependencies, or narrows its limits if it was there.
    fn add(&mut self, root: PathBuf, name: &str, outer: &Limits) {
        if let Some(known) = self.packages.get_mut(&root) {
            let limits = known.limits.within(outer);
            if limits == known.limits {
                return;
            }
            known.limits = limits.clone();
            let next = [known.dependencies.clone(), known.inner.clone()].concat();
            for (name, package) in next {
                self.add(package, &name, &limits);
            }
            return;
        }
        let path = root.join("axiom.toml");
        let manifest = match fs::read_to_string(&path) {
            Ok(text) => Manifest::parse(&text).unwrap_or_else(|e| {
                let message = format!("error in `{}`: {e}", path.display());
                self.report("LOAD_ERROR", name, name, message);
                Manifest::default()
            }),
            Err(_) => Manifest::default(),
        };
        for key in manifest.unknown_keys() {
            let message = format!("`{}` has the unknown key `{key}`", path.display());
            self.report("UNKNOWN_MANIFEST_KEY", name, &key, message);
        }
        let limits = outer.within(&Limits::of(&manifest.capabilities));
        let mut dependencies = Vec::new();
        for name_of_dependency in manifest.dependencies.keys() {
            match dependency_path(self.resolution, &root, &manifest, name_of_dependency) {
                Ok(Some(path)) => {
                    dependencies.push((name_of_dependency.clone(), canonical(&path)));
                }
                Ok(None) => {}
                Err(e) => self.report("MISSING_DEPENDENCY", name, name_of_dependency, e),
            }
        }

        let mut files = BTreeMap::new();
        let mut inner = Vec::new();
        if root.is_file() {
            let label = root.file_name().unwrap_or_default();
            files.insert(root.clone(), label.to_string_lossy().into_owned());
        } else {
            let own: BTreeSet<&PathBuf> = dependencies.iter().map(|(_, d)| d).collect();
            if let Err(e) = collect_files(&root, &own, &mut files, &mut inner) {
                self.report("LOAD_ERROR", name, name, e);
            }
        }
        if files.is_empty() && inner.is_empty() {
            let message = format!("no .ax files found in '{}'", root.display());
            self.report("LOAD_ERROR", name, name, message);
        }
        let package = Package {
            name: name.to_owned(),
            manifest,
            limits: limits.clone(),
            files,
            dependencies: dependencies.clone(),
            inner: inner.clone(),
        };
        self.packages.insert(root, package);
        for (name, dependency) in dependencies {
            self.add(dependency, &name, &limits);
        }
        for (_, folder) in inner {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            self.add(folder.clone(), &name, &limits);
        }
    }

    /// Checks each file of the package at `root` with all that it imports. Returns the other
    /// packages that have a new file now.
    fn link(&mut self, root: &Path) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        let package = &self.packages[root];
        let name = package.name.clone();
        let entry = package.manifest.package.entry.as_ref();
        let entry = entry.and_then(|e| Some(canonical(&root.join(e.as_str()?))));
        let mut open: Vec<PathBuf> = package.files.keys().rev().cloned().collect();
        open.extend(entry.filter(|e| e.is_file()));
        let mut linked = BTreeSet::new();
        while let Some(file) = open.pop() {
            if linked.contains(&file) {
                continue;
            }
            let ws = match Sources::disk().load_resolved(&file, self.resolution) {
                Ok(ws) => ws,
                Err(e) => {
                    linked.insert(file);
                    self.report("LOAD_ERROR", &name, &name, e.message);
                    continue;
                }
            };
            for (path, ..) in ws.files.values().filter(|f| !is_stdlib(&f.0)) {
                linked.insert(path.clone());
                changed.extend(self.place(root, path));
            }
            self.check_effects(root, &ws);
            self.check_tests(root, &ws);
            self.check_tier0(root, &ws);
        }
        changed.retain(|p| p != root);
        changed
    }

    /// Gives `file`, which the package at `root` imports, to a package if none has it. A dependency
    /// that is one file has the folder around it too: `import lib::other` reads from there.
    /// Returns the packages that did not have it before.
    fn place(&mut self, root: &Path, file: &Path) -> Vec<PathBuf> {
        let has_file = |(root, package): (&PathBuf, &Package)| {
            package.files.contains_key(file) && (root == file || !root.is_file())
        };
        if self.packages.iter().any(has_file) {
            return Vec::new();
        }
        let is_around = |dir: Option<&Path>| dir.is_some_and(|d| file.starts_with(d));
        let roots = self.packages.keys();
        let around = roots.filter(|r| r.is_file() && is_around(r.parent()));
        let mut owners: Vec<PathBuf> = around.cloned().collect();
        if owners.is_empty() {
            owners.push(root.to_owned());
        }
        owners.retain(|owner| {
            let folder = owner.parent().filter(|_| owner.is_file()).unwrap_or(owner);
            let label = file.strip_prefix(folder).unwrap_or(file);
            let label = label.display().to_string();
            let package = self.packages.get_mut(owner).expect("a known package");
            package.files.insert(file.to_owned(), label).is_none()
        });
        owners
    }

    /// The package with `file`: that at `root` if it has it.
    fn owner(&self, root: &Path, file: &Path) -> &Package {
        let own = &self.packages[root];
        let mut others = self.packages.values();
        match own.files.contains_key(file) {
            true => own,
            false => others.find(|p| p.files.contains_key(file)).unwrap_or(own),
        }
    }

    fn check_tier0(&mut self, root: &Path, ws: &LoadedWorkspace) {
        let origins = ws.origins();
        for d in errors(&ws.merged) {
            let files = origins.files(&d.symbol, d.line, d.col);
            let file = files.first().copied().unwrap_or(&ws.entry().0);
            let package = self.owner(root, file).name.clone();
            self.report(&d.code, &package, &d.symbol, d.message);
        }
    }

    /// The effects in the signatures of functions, methods and externs. The checker keeps the
    /// bodies to them.
    fn check_effects(&mut self, root: &Path, ws: &LoadedWorkspace) {
        let built_in = builtin_effects();
        let tables: BTreeSet<&str> = tables(ws).filter(|t| !built_in.contains(t)).collect();
        let mut found = Vec::new();
        for (path, _, module) in ws.files.values() {
            let Some(package) = self.packages.get(root) else {
                continue;
            };
            if !package.files.contains_key(path) {
                continue;
            }
            let mut check = |kind: &str, symbol: String, uses: &[String], eps: &[String]| {
                for effect in uses {
                    if eps.contains(effect) {
                        continue;
                    }
                    let own = effect.rsplit("::").next().unwrap_or(effect);
                    // A table does not hide the effect that has its name.
                    if !tables.contains(own) && !package.limits.permit(own) {
                        let message = format!(
                            "package `{}` {kind} `{symbol}` requests unauthorized capability `{effect}` (blocked by axiom.toml sandbox!)",
                            package.name
                        );
                        found.push((package.name.clone(), symbol.clone(), message));
                    }
                }
            };
            for item in &module.items {
                match item {
                    Item::Fn(f) => check("function", f.name.clone(), &f.uses, &f.effect_params),
                    Item::Impl(im) => {
                        for m in &im.methods {
                            check(
                                "method",
                                format!("{}.{}", im.target_ty, m.name),
                                &m.uses,
                                &m.effect_params,
                            );
                        }
                    }
                    Item::ExternFn(ef) => {
                        check("extern fn", ef.name.clone(), &["Ffi".into()], &[]);
                        check(
                            "extern fn",
                            ef.name.clone(),
                            ef.uses.as_deref().unwrap_or(&[]),
                            &[],
                        );
                    }
                    _ => {}
                }
            }
        }
        for (package, symbol, message) in found {
            self.report("CAPABILITY_SANDBOX_VIOLATION", &package, &symbol, message);
        }
    }

    /// A test declares no effects. Here each one is a function that declares what its package
    /// permits, so the checker finds what goes beyond.
    fn check_tests(&mut self, root: &Path, ws: &LoadedWorkspace) {
        const MARK: &str = "test::";
        let has_test = |m: &Module| m.items.iter().any(|i| matches!(i, Item::Test(_)));
        if !has_test(&ws.merged) {
            return;
        }
        let built_in = builtin_effects();
        let names = tables(ws).filter(|t| !built_in.contains(t));
        let names: Vec<String> = names.map(String::from).collect();
        let effects = ws.merged.items.iter().filter_map(|item| match item {
            Item::Effect(e) => Some(e.name.as_str()),
            _ => None,
        });
        let effects: Vec<&str> = effects.chain(built_in).collect();
        let mut files = ws.files.clone();
        for (path, _, module) in files.values_mut() {
            let limits = &self.owner(root, path).limits;
            let permitted = effects.iter().filter(|e| limits.permit(e));
            let mut uses: Vec<String> = permitted.map(|e| e.to_string()).collect();
            uses.extend(names.iter().cloned());
            for (nth, item) in module.items.iter_mut().enumerate() {
                if let Item::Test(t) = item {
                    let name = format!("{MARK}{nth}::{}", t.name);
                    *item = Item::Fn(effectful(name, uses.clone(), t));
                }
            }
        }
        let merged = merge_namespaced_modules_with_aliases(&ws.entry_module, &files, &ws.aliases);
        for d in errors(&merged) {
            let test = d
                .symbol
                .split_once(MARK)
                .and_then(|(_, t)| t.split_once("::"));
            let (Some((_, test)), "UNDECLARED_EFFECT") = (test, d.code.as_str()) else {
                continue;
            };
            let of_test = |m: &Module| {
                let mut tests = m.items.iter();
                tests.any(|i| matches!(i, Item::Test(t) if t.name == test && t.span.line <= d.line))
            };
            let mut with_test = ws.files.values().filter(|(_, _, m)| of_test(m));
            let file = with_test.next().map_or(root, |f| &f.0);
            let package = self.owner(root, file).name.clone();
            let message = format!(
                "package `{package}` test `{test}` goes beyond the capabilities that the axiom.toml sandbox permits: {}",
                d.message.replace(&d.symbol, test)
            );
            self.report("CAPABILITY_SANDBOX_VIOLATION", &package, test, message);
        }
    }

    fn check_pins(&mut self) {
        let mut wrong = Vec::new();
        for package in self.packages.values() {
            for (name, root) in &package.dependencies {
                let pin = package.manifest.dependencies[name].csg_hash();
                let actual = self.hash(root, &mut Vec::new());
                if let Some(expected) = pin.filter(|p| *p != actual) {
                    wrong.push((name.clone(), expected.to_owned(), actual));
                }
            }
        }
        for (name, expected, actual) in wrong {
            let message = format!(
                "dependency `{name}` CSG hash tampered: expected {expected}, computed {actual}"
            );
            self.report("CSG_HASH_MISMATCH", &name, &name, message);
        }
    }

    /// A misspelled name in `deny` would deny nothing.
    fn check_denied_names(&mut self) {
        let built_in = Vec::from_iter(builtin_effects());
        let mut wrong = Vec::new();
        for package in self.packages.values() {
            for name in &package.manifest.capabilities.deny {
                if !built_in.contains(&name.as_str()) {
                    let message = format!(
                        "`deny` names `{name}`, which is not one of {}",
                        built_in.join(", ")
                    );
                    wrong.push((package.name.clone(), name.clone(), message));
                }
            }
        }
        for (package, name, message) in wrong {
            self.report("UNKNOWN_CAPABILITY", &package, &name, message);
        }
    }

    /// Changes with the meaning of each file, with its path, and with the manifests and files of
    /// the dependencies and inner packages. Not with comments and white space. The digest is whole:
    /// two packages with the same first 48 bits take a minute to find.
    fn hash(&self, root: &Path, open: &mut Vec<PathBuf>) -> String {
        let Some(package) = self.packages.get(root) else {
            return String::new();
        };
        let files: BTreeMap<&String, String> = package.files.iter().map(file_digest).collect();
        let limits = &package.manifest.capabilities;
        open.push(root.to_owned());
        let mut hash = |root: &PathBuf| {
            let is_cycle = open.contains(root);
            (!is_cycle).then(|| self.hash(root, open))
        };
        let dependencies = package.dependencies.iter();
        let dependencies: Vec<_> = dependencies
            .map(|(name, root)| {
                let path = package.manifest.dependencies[name].path();
                (name, path, hash(root))
            })
            .collect();
        let inner = package.inner.iter();
        let inner: Vec<_> = inner.map(|(path, root)| (path, hash(root))).collect();
        open.pop();
        let entry = &package.manifest.package.entry;
        let content = format!(
            "{:?}",
            (
                files,
                entry,
                &limits.allow,
                &limits.deny,
                dependencies,
                inner
            )
        );
        format!("#{}", sha256_hex(content.as_bytes()))
    }
}

fn file_digest<'a>((path, label): (&PathBuf, &'a String)) -> (&'a String, String) {
    let text = fs::read_to_string(path).unwrap_or_default();
    let digest = match parse_module(&text) {
        Ok(module) => module_digest(&module).to_vec(),
        Err(_) => text.into_bytes(),
    };
    (label, sha256_hex(&digest))
}

/// The `.ax` files below `dir`, also in hidden folders, in `target` and behind symbolic links: an
/// import, an entry or a dependency can name each of them. `inner` gets each folder with a manifest
/// of its own, and `own` has the folders and files that belong to dependencies.
fn collect_files(
    dir: &Path,
    own: &BTreeSet<&PathBuf>,
    files: &mut BTreeMap<PathBuf, String>,
    inner: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut seen = BTreeSet::from([dir.to_owned()]);
    walk(dir, |entry| {
        let path = entry.path();
        let real = canonical(&path);
        if own.contains(&real) || path == dir.join(".axiom/packages") {
            return false;
        }
        let label = path.strip_prefix(dir).unwrap_or(&path);
        let label = label.display().to_string();
        if !real.is_dir() {
            if is_ax(&path) && real.is_file() {
                files.insert(real, label);
            }
            return false;
        }
        if !seen.insert(real.clone()) {
            return false;
        }
        let is_package = path.join("axiom.toml").is_file();
        if is_package {
            inner.push((label, real));
        }
        !is_package
    })?;
    inner.sort();
    Ok(())
}

fn tables(ws: &LoadedWorkspace) -> impl Iterator<Item = &str> {
    let modules = ws.files.values().map(|(_, _, m)| m).chain([&ws.merged]);
    modules
        .flat_map(|m| &m.items)
        .filter_map(|item| match item {
            Item::Table(t) => Some(t.name.as_str()),
            _ => None,
        })
}

fn errors(module: &Module) -> impl Iterator<Item = Diagnostic> + use<> {
    let found = check_module(module).diagnostics.into_iter();
    found.filter(|d| d.severity == "ERROR")
}

fn effectful(name: String, uses: Vec<String>, test: &TestDef) -> FnDef {
    FnDef {
        tier: Tier::Shared,
        reactive: false,
        memo: false,
        fast_math: false,
        is_drop_glue: false,
        is_priv: false,
        origin_module: test.origin_module.clone(),
        name,
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        effect_params: Vec::new(),
        params: Vec::new(),
        ret_ty: TypeExpr::Unit,
        uses,
        fails: Vec::new(),
        requires: Vec::new(),
        ensures_bind: None,
        ensures: Vec::new(),
        decreases: None,
        body: test.body.clone(),
        span: test.span,
    }
}

pub fn render_pkg_audit_json(rep: &PackageAuditReport) -> String {
    let mut vs = Vec::new();
    for v in &rep.violations {
        vs.push(format!(
            "    {{\"code\": {}, \"package\": {}, \"symbol\": {}, \"message\": {}}}",
            json::esc(&v.code),
            json::esc(&v.package),
            json::esc(&v.symbol),
            json::esc(&v.message)
        ));
    }
    let allow = rep.allowed_capabilities.as_deref();
    format!(
        "{{\n  \"package\": {},\n  \"csg_hash\": {},\n  \"files_checked\": {},\n  \"deps_checked\": {},\n  \"allow\": {},\n  \"passed\": {},\n  \"violations\": [\n{}\n  ]\n}}",
        json::esc(&rep.package_name),
        json::esc(&rep.package_csg_hash),
        rep.files_checked,
        rep.deps_checked,
        allow.map_or("null".into(), json::str_array),
        rep.passed,
        vs.join(",\n")
    )
}
