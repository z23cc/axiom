use crate::ast::*;
use crate::parser::parse_module;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct LoadedWorkspace {
    pub root_dir: PathBuf,
    pub entry_module: String,
    pub files: BTreeMap<String, (PathBuf, String, Module)>,
    pub merged: Module,
}

/// Load either a single `.ax` file (recursively resolving `import foo;` from sibling `foo.ax`)
/// or a directory containing `.ax` modules.
pub fn load_workspace(path: &Path) -> Result<LoadedWorkspace, String> {
    let mut files: BTreeMap<String, (PathBuf, String, Module)> = BTreeMap::new();
    let mut visited = BTreeSet::new();

    if path.is_dir() {
        let mut ax_files: Vec<PathBuf> = fs::read_dir(path)
            .map_err(|e| format!("failed reading dir '{}': {}", path.display(), e))?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("ax"))
            .collect();
        ax_files.sort();
        if ax_files.is_empty() {
            return Err(format!("no .ax files found in '{}'", path.display()));
        }
        let mut entry = String::new();
        for fpath in ax_files {
            let mname = load_file_recursive(&fpath, &mut visited, &mut files)?;
            if entry.is_empty() || mname == "main" {
                entry = mname;
            }
        }
        let merged = merge_modules(&entry, &files);
        Ok(LoadedWorkspace {
            root_dir: path.to_path_buf(),
            entry_module: entry,
            files,
            merged,
        })
    } else {
        let root_dir = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let entry = load_file_recursive(path, &mut visited, &mut files)?;
        let merged = merge_modules(&entry, &files);
        Ok(LoadedWorkspace {
            root_dir,
            entry_module: entry,
            files,
            merged,
        })
    }
}

fn load_file_recursive(
    fpath: &Path,
    visited: &mut BTreeSet<PathBuf>,
    files: &mut BTreeMap<String, (PathBuf, String, Module)>,
) -> Result<String, String> {
    let canon = fs::canonicalize(fpath).unwrap_or_else(|_| fpath.to_path_buf());
    let src = fs::read_to_string(&canon)
        .map_err(|e| format!("error reading '{}': {}", fpath.display(), e))?;
    let m = parse_module(&src).map_err(|e| {
        format!(
            "parse error in '{}' at {}:{}: {}",
            fpath.display(),
            e.span.line,
            e.span.col,
            e.message
        )
    })?;
    let mname = m.name.clone();
    if !visited.insert(canon.clone()) {
        return Ok(mname);
    }

    let dir = canon.parent().unwrap_or_else(|| Path::new("."));
    for imp in &m.imports {
        let candidate = dir.join(format!("{}.ax", imp));
        if candidate.exists() {
            load_file_recursive(&candidate, visited, files)?;
        } else {
            return Err(format!(
                "module '{}' imports '{}', but '{}' was not found",
                mname,
                imp,
                candidate.display()
            ));
        }
    }

    files.insert(mname.clone(), (canon, src, m));
    Ok(mname)
}

fn merge_modules(entry: &str, files: &BTreeMap<String, (PathBuf, String, Module)>) -> Module {
    let mut items = Vec::new();
    let mut seen_names = BTreeSet::new();
    // Deterministic dependency order: imported modules first, entry module last
    for (mname, (_, _, m)) in files {
        if mname == entry {
            continue;
        }
        for it in &m.items {
            let iname = item_name(it);
            if seen_names.insert(iname) {
                items.push(it.clone());
            }
        }
    }
    if let Some((_, _, m)) = files.get(entry) {
        for it in &m.items {
            let iname = item_name(it);
            if seen_names.insert(iname) {
                items.push(it.clone());
            }
        }
    }
    Module {
        name: entry.to_string(),
        imports: Vec::new(),
        items,
    }
}

pub fn item_name(it: &Item) -> String {
    match it {
        Item::Struct(s) => s.name.clone(),
        Item::Table(t) => t.name.clone(),
        Item::Typestate(ts) => ts.name.clone(),
        Item::Effect(ef) => ef.name.clone(),
        Item::Fn(f) => f.name.clone(),
        Item::ExternFn(ef) => ef.name.clone(),
        Item::Test(t) => format!("test::{}", t.name),
        Item::TypeAlias(td) => td.name.clone(),
        Item::Trait(tr) => tr.name.clone(),
        Item::Impl(im) => format!("impl::{}::{}", im.trait_name, im.target_ty),
    }
}
