//! Source rewriting with cross-module caller precondition verification.

pub use axiom_core::rewrite_core::*;

use crate::ai::evidence;
use crate::check::check_module;
use crate::workspace::{Sources, load_workspace};
use std::path::{Path, PathBuf};

/// Replace the text of every file in `changes`, or of none of them. With a `root`, every file must
/// be in this folder after all symbolic links. `checked` are the other files whose calls the tool
/// has checked, since a new precondition binds every caller. Returns the files that have a new text.
pub fn write_sources(
    root: Option<&Path>,
    changes: &[SourceChange<'_>],
    checked: &[&Path],
) -> Result<Vec<PathBuf>, String> {
    let known = changes.iter().map(|c| c.path);
    let known = known.chain(checked.iter().copied());
    let known: Vec<PathBuf> = known.filter_map(|p| p.canonicalize().ok()).collect();
    let mut sources = Sources::disk();
    for change in changes {
        sources.insert(change.path, change.new.to_owned());
    }
    write_checked(root, changes, |SourceChange { old, new, .. }, target| {
        parse(new)?;
        keeps_comments(old, new)?;
        unmet_in_callers(root, target, old, new, &sources, &known)
    })
}

/// An error if a function of the file `path` gets a precondition, and a file that is not `known`
/// imports this file and is not proven to meet it. `sources` has the new texts.
fn unmet_in_callers(
    root: Option<&Path>,
    path: &Path,
    old: &str,
    new: &str,
    sources: &Sources,
    known: &[PathBuf],
) -> Result<(), String> {
    let stronger = evidence::strengthened(&parse(old)?, &parse(new)?);
    let Some(folder) = path.parent().filter(|_| !stronger.is_empty()) else {
        return Ok(());
    };
    let project = folder.ancestors().find(|p| p.join("axiom.toml").is_file());
    let root = root.and_then(|root| root.canonicalize().ok());
    let mut files = Vec::new();
    for all in root.as_deref().into_iter().chain(project) {
        files.extend(files_that_can_call(all)?);
    }
    // Without a manifest, an import starts in the folder of the file that has it.
    for entries in folder.ancestors().filter_map(|p| std::fs::read_dir(p).ok()) {
        files.extend(entries.flatten().map(|entry| entry.path()));
    }
    files.retain(|file| file.extension().is_some_and(|e| e == "ax"));
    for file in files {
        if file.canonicalize().is_ok_and(|file| known.contains(&file)) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        // In comments too, since this text need not be a program.
        let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
        let Some(name) = words.find(|word| stronger.contains(*word)) else {
            continue;
        };
        let refuse = |name: &str, why: &str| {
            let file = file.display();
            Err(format!(
                "`{name}` would get a precondition, and {why} '{file}'"
            ))
        };
        const BROKEN: &str = "nobody can check the calls in the broken file";
        // Nobody knows what a file with an error imports.
        let (Ok(before), Ok(after)) = (load_workspace(&file), sources.load(&file)) else {
            return refuse(name, BROKEN);
        };
        // An import can come through another file.
        if !before.files.values().any(|(file, _, _)| file == path) {
            continue;
        }
        if check_module(&after.merged).has_errors() {
            return refuse(name, BROKEN);
        }
        let joined = evidence::strengthened(&before.merged, &after.merged);
        let unmet = evidence::unmet_preconditions(&after.merged, &joined);
        if let Some(unmet) = unmet.first() {
            let is_own = |own: &&String| unmet == *own || unmet.ends_with(&format!("__{own}"));
            let name = stronger.iter().find(is_own).unwrap_or(unmet);
            return refuse(name, "no proof shows that it holds for the calls in");
        }
    }
    Ok(())
}
