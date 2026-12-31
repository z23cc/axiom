use super::{Package, validate};
use crate::doc::Index;
use crate::frontend::manifest::Manifest;
use crate::frontend::resolve::{self, Mode, Resolution};
use crate::workspace::{self, Sources};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn inspect(root: &Path) -> Result<Resolution, String> {
    resolve::for_pkg(root, &[], Mode::Inspect)
        .map_err(|err| err.message)?
        .ok_or_else(|| "could not resolve documentation dependencies".to_owned())
}

fn module_files(root: &Path, resolution: &Resolution) -> Result<BTreeSet<PathBuf>, String> {
    if root.is_file() {
        return Ok(BTreeSet::from([root.to_owned()]));
    }
    let mut pending = BTreeSet::new();
    const SKIP: &[&str] = &[
        "tests",
        "test",
        "examples",
        "example",
        "benches",
        "target",
        "node_modules",
        "bin",
    ];
    // A nested path dependency may have no manifest of its own.
    let boundaries: BTreeSet<_> = resolution.packages.iter().map(|p| &p.root).collect();
    workspace::walk(root, |item| {
        let file = item.path();
        if boundaries.contains(&file) {
            return false;
        }
        let Ok(kind) = item.file_type() else {
            return false;
        };
        if kind.is_file() && workspace::is_ax(&file) {
            pending.insert(file);
            return false;
        }
        let name = item.file_name();
        kind.is_dir()
            && name
                .to_str()
                .is_some_and(|n| !n.starts_with('.') && !SKIP.contains(&n))
            && !file.join("axiom.toml").is_file()
    })?;
    Ok(pending)
}

fn package(
    root: &Path,
    resolution: &Resolution,
    dependency: Option<(&str, &str)>,
) -> Result<Package, String> {
    let path = root.join("axiom.toml");
    let manifest = if dependency.is_none() || path.is_file() {
        let text =
            std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        Some(Manifest::parse(&text)?.package)
    } else {
        None
    };
    let (name, version) = match dependency {
        Some((name, version)) => (name.to_owned(), version.to_owned()),
        None => (
            manifest
                .as_ref()
                .and_then(|m| m.name.clone())
                .ok_or_else(|| "missing package.name in axiom.toml".to_owned())?,
            manifest
                .as_ref()
                .and_then(|m| m.version.clone())
                .unwrap_or_default(),
        ),
    };
    validate::name(&name)?;
    let mut pending = module_files(root, resolution)?;
    // Match Loader::import's bare dependency lookup before falling back to a binary.
    let library = [name.as_str(), "lib"].into_iter().find_map(|stem| {
        [root.join("src"), root.to_owned()]
            .into_iter()
            .find_map(|dir| {
                [
                    dir.join(format!("{stem}.ax")),
                    dir.join(stem).join("mod.ax"),
                ]
                .into_iter()
                .find(|file| pending.contains(file))
            })
    });
    let main = [root.join("src/main.ax"), root.join("main.ax")];
    let entry = library
        .or_else(|| {
            if manifest.as_ref().is_some_and(|m| m.entry.is_some()) {
                Some(root.to_owned())
            } else {
                main.iter().find(|file| pending.contains(*file)).cloned()
            }
        })
        .or_else(|| pending.first().cloned())
        .ok_or_else(|| format!("no Axiom sources in '{}'", root.display()))?;
    let sources = Sources::disk();
    let mut workspace = sources.load_resolved(&entry, Some(resolution))?;
    workspace.root_dir = if root.is_file() {
        root.parent().unwrap_or(root)
    } else {
        root
    }
    .to_owned();
    workspace
        .files
        .retain(|_, (file, _, _)| pending.remove(file));
    // Independent modules are importable even when the library never imports them.
    while let Some(file) = pending.pop_first() {
        let extra = sources.load_resolved(&file, Some(resolution))?;
        let mut files = extra.files;
        files.retain(|_, (path, _, _)| *path == file || pending.remove(path));
        workspace.aliases.extend(
            extra
                .aliases
                .into_iter()
                .filter(|((module, _), _)| files.contains_key(module)),
        );
        for (module, source) in files {
            if let Some(other) = workspace.files.insert(module.clone(), source) {
                return Err(format!(
                    "duplicate module '{module}' in '{}'",
                    other.0.display()
                ));
            }
        }
    }
    Ok(Package {
        name,
        version,
        index: Index::project(&workspace, true)?,
    })
}

pub(super) fn dependencies(root: &Path) -> Result<Vec<Package>, String> {
    let root = root.canonicalize().map_err(|err| err.to_string())?;
    // The resolver already narrows member requests and preserves whole workspaces.
    let resolution = inspect(&root)?;
    let mut packages = Vec::new();
    for dep in &resolution.packages {
        if dep.root != root {
            packages.push(package(
                &dep.root,
                &resolution,
                Some((&dep.name, &dep.version)),
            )?);
        }
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(packages)
}

pub(super) fn project(root: &Path) -> Result<Package, String> {
    let root = root.canonicalize().map_err(|err| err.to_string())?;
    let resolution = inspect(&root)?;
    package(&root, &resolution, None)
}
