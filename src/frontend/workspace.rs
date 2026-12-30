use crate::ast::*;
use crate::parser::parse_module;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct LoadedWorkspace {
    pub root_dir: PathBuf,
    pub entry_module: String,
    pub files: BTreeMap<String, (PathBuf, String, Module)>,
    pub merged: Module,
}

/// Parse an import spec string (`"foo"`, `"pkg::submod"`, or `"pkg::submod as alias"`)
/// into `(import_path, optional_alias)`.
pub fn parse_import_spec(spec: &str) -> (&str, Option<&str>) {
    match spec.split_once(" as ") {
        Some((path, alias)) => (path.trim(), Some(alias.trim())),
        None => (spec.trim(), None),
    }
}

/// Convert a `::`-delimited import path (`"net::http"`) into a relative filesystem subpath.
pub fn import_path_to_rel_ax(imp_path: &str) -> PathBuf {
    let mut pb = PathBuf::new();
    let segs: Vec<&str> = imp_path.split("::").filter(|s| !s.is_empty()).collect();
    if let Some((last, parents)) = segs.split_last() {
        for p in parents {
            pb.push(p);
        }
        pb.push(format!("{last}.ax"));
    }
    pb
}

/// Load either a single `.ax` file (recursively resolving `import foo::bar [as alias];`
/// from sibling paths, `src/`, `axiom.toml` `[dependencies]`, or embedded stdlib)
/// or a package/directory containing `axiom.toml` or `.ax` modules.
pub fn load_workspace(path: &Path) -> Result<LoadedWorkspace, String> {
    let mut files: BTreeMap<String, (PathBuf, String, Module)> = BTreeMap::new();
    let mut aliases: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut visited = BTreeMap::new();

    if path.is_dir() {
        // Package root with `axiom.toml`: honor `[package] entry` or `src/main.ax` / `main.ax`.
        let manifest = path.join("axiom.toml");
        if manifest.is_file() {
            if let Some(entry_path) = discover_package_entry(path, &manifest) {
                let entry =
                    load_file_recursive(&entry_path, &mut visited, &mut files, &mut aliases)?;
                let merged = merge_modules(&entry, &files, &aliases);
                return Ok(LoadedWorkspace {
                    root_dir: path.to_path_buf(),
                    entry_module: entry,
                    files,
                    merged,
                });
            }
        }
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
            let mname = load_file_recursive(&fpath, &mut visited, &mut files, &mut aliases)?;
            if entry.is_empty() || mname == "main" {
                entry = mname;
            }
        }
        let merged = merge_modules(&entry, &files, &aliases);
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
        let entry = load_file_recursive(path, &mut visited, &mut files, &mut aliases)?;
        let merged = merge_modules(&entry, &files, &aliases);
        Ok(LoadedWorkspace {
            root_dir,
            entry_module: entry,
            files,
            merged,
        })
    }
}

fn discover_package_entry(pkg_dir: &Path, manifest: &Path) -> Option<PathBuf> {
    if let Ok(text) = fs::read_to_string(manifest) {
        let mut in_pkg = false;
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_pkg = line == "[package]";
                continue;
            }
            if in_pkg {
                if let Some((k, v)) = line.split_once('=') {
                    if k.trim() == "entry" {
                        let rel = v.trim().trim_matches('"');
                        let p = pkg_dir.join(rel);
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    [
        pkg_dir.join("src").join("main.ax"),
        pkg_dir.join("main.ax"),
        pkg_dir.join("src").join("lib.ax"),
        pkg_dir.join("lib.ax"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

fn resolve_subpath_candidates(base: &Path, segs: &[&str]) -> Option<PathBuf> {
    if segs.is_empty() {
        return None;
    }
    let mut direct = base.to_path_buf();
    let (last, parents) = segs.split_last()?;
    for p in parents {
        direct.push(p);
    }
    let as_file = direct.join(format!("{last}.ax"));
    if as_file.is_file() {
        return Some(as_file);
    }
    let as_mod = direct.join(last).join("mod.ax");
    if as_mod.is_file() {
        return Some(as_mod);
    }
    None
}

fn load_file_recursive(
    fpath: &Path,
    visited: &mut BTreeMap<PathBuf, String>,
    files: &mut BTreeMap<String, (PathBuf, String, Module)>,
    aliases: &mut BTreeMap<(String, String), String>,
) -> Result<String, String> {
    let canon = fs::canonicalize(fpath).unwrap_or_else(|_| fpath.to_path_buf());
    // Cache the declared name before following imports, including cycles.
    if let Some(name) = visited.get(&canon) {
        return Ok(name.clone());
    }
    let src = fs::read_to_string(&canon)
        .map_err(|e| format!("error reading '{}': {}", fpath.display(), e))?;
    let mut m = parse_module(&src).map_err(|e| {
        format!(
            "parse error in '{}' at {}:{}: {}",
            fpath.display(),
            e.span.line,
            e.span.col,
            e.message
        )
    })?;
    // Checking the standard library file directly must use the same intrinsic
    // boundary as an import. The declared name alone grants no privileges.
    if m.name == "std_bytes" && crate::stdlib::module_source("std_bytes") == Some(src.as_str()) {
        crate::stdlib::stamp_stdlib_origin(&mut m, "std_bytes", false);
    }
    let mname = m.name.clone();
    visited.insert(canon.clone(), mname.clone());

    let dir = canon.parent().unwrap_or_else(|| Path::new("."));
    let (manifest_dir, manifest_deps, manifest_dep_dirs) = if m.imports.is_empty() {
        Default::default()
    } else {
        discover_manifest_info(dir)
    };
    for imp_raw in &m.imports {
        let (imp_path, alias) = parse_import_spec(imp_raw);
        let segs: Vec<&str> = imp_path.split("::").filter(|s| !s.is_empty()).collect();

        let local_hit = resolve_subpath_candidates(dir, &segs).or_else(|| {
            manifest_dir.as_ref().and_then(|md| {
                resolve_subpath_candidates(&md.join("src"), &segs)
                    .or_else(|| resolve_subpath_candidates(md, &segs))
            })
        });

        let dep_hit = if local_hit.is_some() {
            None
        } else if segs.len() == 1 {
            manifest_deps.get(segs[0]).cloned()
        } else if segs.len() > 1 {
            manifest_dep_dirs.get(segs[0]).and_then(|dep_root| {
                resolve_subpath_candidates(&dep_root.join("src"), &segs[1..])
                    .or_else(|| resolve_subpath_candidates(dep_root, &segs[1..]))
            })
        } else {
            None
        };

        let target_mod = if let Some(found) = local_hit.or(dep_hit) {
            load_file_recursive(&found, visited, files, aliases)?
        } else if let Some(src) = crate::stdlib::module_source(imp_path) {
            if !files.contains_key(imp_path) {
                let mut module = parse_module(src).map_err(|e| {
                    format!(
                        "invalid standard library module {}: {}",
                        imp_path, e.message
                    )
                })?;
                crate::stdlib::stamp_stdlib_origin(&mut module, imp_path, imp_path != "std_ffi");
                files.insert(
                    imp_path.to_string(),
                    (
                        PathBuf::from(format!("<stdlib>/{}.ax", imp_path)),
                        src.into(),
                        module,
                    ),
                );
            }
            imp_path.to_string()
        } else {
            let candidate = dir.join(import_path_to_rel_ax(imp_path));
            return Err(format!(
                "module '{}' imports '{}', but neither '{}' nor an `axiom.toml` [dependencies] entry was found",
                mname,
                imp_path,
                candidate.display()
            ));
        };

        // Bind both the full import path (e.g. `util::math`), leaf segment (`math`),
        // and any explicit `as alias` (`m`) for qualified resolution in `namespaces.rs`.
        if imp_path != target_mod {
            aliases.insert((mname.clone(), imp_path.to_string()), target_mod.clone());
        }
        if let Some(&last) = segs.last() {
            if last != target_mod {
                aliases.insert((mname.clone(), last.to_string()), target_mod.clone());
            }
        }
        if let Some(al) = alias {
            aliases.insert((mname.clone(), al.to_string()), target_mod);
        }
    }

    if let Some((other, ..)) = files.get(&mname) {
        return Err(format!(
            "module '{mname}' has two files: '{}' and '{}'",
            other.display(),
            canon.display()
        ));
    }
    files.insert(mname.clone(), (canon, src, m));
    Ok(mname)
}

/// Walk up from `start_dir` (up to 3 levels) looking for `axiom.toml`, parse its `[dependencies]`
/// table (`dep = { path = "../dep_pkg" }` or `dep = "../dep_pkg"`), and map each dependency name
/// to its `.ax` entry file (`<dep>/<name>.ax`, `<dep>/src/<name>.ax`, `<dep>/lib.ax`, `<dep>/src/lib.ax`).
pub fn discover_manifest_dependencies(start_dir: &Path) -> BTreeMap<String, PathBuf> {
    discover_manifest_info(start_dir).1
}

fn discover_manifest_info(
    start_dir: &Path,
) -> (
    Option<PathBuf>,
    BTreeMap<String, PathBuf>,
    BTreeMap<String, PathBuf>,
) {
    let mut deps = BTreeMap::new();
    let mut dep_dirs = BTreeMap::new();
    let mut found_dir = None;
    let mut cur = Some(start_dir);
    for _ in 0..4 {
        let Some(d) = cur else {
            break;
        };
        let manifest = d.join("axiom.toml");
        if manifest.is_file() {
            found_dir = Some(d.to_path_buf());
            if let Ok(text) = fs::read_to_string(&manifest) {
                parse_toml_dependencies(&text, d, &mut deps, &mut dep_dirs);
            }
            break;
        }
        cur = d.parent();
    }
    (found_dir, deps, dep_dirs)
}

fn parse_toml_dependencies(
    text: &str,
    base_dir: &Path,
    out: &mut BTreeMap<String, PathBuf>,
    out_dirs: &mut BTreeMap<String, PathBuf>,
) {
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
                if let Some(parent) = dep_path.parent() {
                    out_dirs.insert(dep_name.clone(), parent.to_path_buf());
                }
                out.insert(dep_name, dep_path);
            } else if dep_path.is_dir() {
                out_dirs.insert(dep_name.clone(), dep_path.clone());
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

fn merge_modules(
    entry: &str,
    files: &BTreeMap<String, (PathBuf, String, Module)>,
    aliases: &BTreeMap<(String, String), String>,
) -> Module {
    crate::frontend::namespaces::merge_namespaced_modules_with_aliases(entry, files, aliases)
}
