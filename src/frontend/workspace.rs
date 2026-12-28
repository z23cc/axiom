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
    let manifest_deps = discover_manifest_dependencies(dir);
    for imp in &m.imports {
        let candidate = dir.join(format!("{}.ax", imp));
        if candidate.exists() {
            load_file_recursive(&candidate, visited, files)?;
        } else if let Some(dep_entry) = manifest_deps.get(imp) {
            load_file_recursive(dep_entry, visited, files)?;
        } else if let Some(src) = crate::stdlib::module_source(imp) {
            if !files.contains_key(imp) {
                let mut module = parse_module(src).map_err(|e| {
                    format!("invalid standard library module {}: {}", imp, e.message)
                })?;
                crate::stdlib::stamp_stdlib_origin(&mut module, imp, imp != "std_ffi");
                files.insert(
                    imp.clone(),
                    (
                        PathBuf::from(format!("<stdlib>/{}.ax", imp)),
                        src.into(),
                        module,
                    ),
                );
            }
        } else {
            return Err(format!(
                "module '{}' imports '{}', but neither '{}' nor an `axiom.toml` [dependencies] entry was found",
                mname,
                imp,
                candidate.display()
            ));
        }
    }

    files.insert(mname.clone(), (canon, src, m));
    Ok(mname)
}

/// Walk up from `start_dir` (up to 3 levels) looking for `axiom.toml`, parse its `[dependencies]`
/// table (`dep = { path = "../dep_pkg" }` or `dep = "../dep_pkg"`), and map each dependency name
/// to its `.ax` entry file (`<dep>/<name>.ax`, `<dep>/src/<name>.ax`, `<dep>/lib.ax`, `<dep>/src/lib.ax`).
pub fn discover_manifest_dependencies(start_dir: &Path) -> BTreeMap<String, PathBuf> {
    let mut deps = BTreeMap::new();
    let mut cur = Some(start_dir);
    for _ in 0..4 {
        let Some(d) = cur else {
            break;
        };
        let manifest = d.join("axiom.toml");
        if manifest.is_file() {
            if let Ok(text) = fs::read_to_string(&manifest) {
                parse_toml_dependencies(&text, d, &mut deps);
            }
            break;
        }
        cur = d.parent();
    }
    deps
}

fn parse_toml_dependencies(text: &str, base_dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
    let mut in_deps = false;
    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_deps = line == "[dependencies]";
            continue;
        }
        if !in_deps {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let dep_name = lhs.trim().trim_matches('"').to_string();
        let rhs_trim = rhs.trim();
        let rel_path = if rhs_trim.starts_with('{') {
            extract_toml_inline_str(rhs_trim, "path")
        } else {
            Some(rhs_trim.trim_matches('"').to_string())
        };
        if let Some(rp) = rel_path {
            let dep_path = base_dir.join(rp);
            if dep_path.is_file() {
                out.insert(dep_name, dep_path);
            } else if dep_path.is_dir() {
                let candidates = [
                    dep_path.join(format!("{}.ax", dep_name)),
                    dep_path.join("src").join(format!("{}.ax", dep_name)),
                    dep_path.join("lib.ax"),
                    dep_path.join("src").join("lib.ax"),
                ];
                if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
                    out.insert(dep_name, found);
                }
            }
        }
    }
}

fn extract_toml_inline_str(inline: &str, key: &str) -> Option<String> {
    let idx = inline.find(key)?;
    let rest = &inline[idx + key.len()..];
    let eq = rest.find('=')?;
    let after = rest[eq + 1..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let inner = &after[1..];
    let end = inner.find('"')?;
    Some(inner[..end].to_string())
}

fn merge_modules(entry: &str, files: &BTreeMap<String, (PathBuf, String, Module)>) -> Module {
    crate::frontend::namespaces::merge_namespaced_modules(entry, files)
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
