use super::{validate, Package};
use crate::doc::Index;
use crate::frontend::manifest::Manifest;
use crate::frontend::resolve::{self, Mode, Resolution};
use crate::workspace::Sources;
use std::path::Path;

fn inspect(root: &Path) -> Result<Resolution, String> {
    resolve::for_pkg(root, &[], Mode::Inspect)
        .map_err(|err| err.message)?
        .ok_or_else(|| "could not resolve documentation dependencies".to_owned())
}

fn package(
    root: &Path,
    resolution: &Resolution,
    dependency: Option<(&str, &str)>,
) -> Result<Package, String> {
    let path = root.join("axiom.toml");
    let text =
        std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    let manifest = Manifest::parse(&text)?.package;
    let (name, version) = match dependency {
        Some((name, version)) => (name.to_owned(), version.to_owned()),
        None => (
            manifest
                .name
                .ok_or_else(|| "missing package.name in axiom.toml".to_owned())?,
            manifest.version.unwrap_or_default(),
        ),
    };
    validate::name(&name)?;
    // Imports can resolve src/<name>.ax even without a manifest entry.
    let named = root.join("src").join(format!("{name}.ax"));
    let entry = if manifest.entry.is_none() && named.is_file() {
        &named
    } else {
        root
    };
    let mut workspace = Sources::disk().load_resolved(entry, Some(resolution))?;
    workspace.root_dir = root.to_owned();
    // A path dependency can live inside its consumer's directory.
    workspace.files.retain(|_, (file, _, _)| {
        file.ancestors()
            .skip(1)
            .find(|dir| dir.join("axiom.toml").is_file())
            == Some(root)
    });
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
