//! `axiom init`: the files of a new package.

use crate::check::check_module;
use crate::frontend::manifest::{Manifest, is_module_name, module_name_for};
use crate::workspace::Sources;
use std::fs;
use std::path::Path;

const UTIL: &str = "module util\n\npub fn add_safe(a: u64, b: u64) -> u64\n    requires { a <= 1000000, b <= 1000000 }\n    ensures |r| { r == a + b }\n{\n    a + b\n}\n";

/// The path and the text of each file of the package `name` in `dir`. They were read back once, so
/// what `init` writes is what the other commands accept.
fn scaffold(dir: &Path, name: &str) -> Result<[(&'static str, String); 3], String> {
    if !is_module_name(name) {
        return Err(format!(
            "'{name}' is not a module name: use ASCII letters, digits and '_', without a digit first, and no keyword"
        ));
    }
    let files = [
        (
            "axiom.toml",
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/main.ax\"\n\n[capabilities]\nallow = [\"Console\"]\n\n[dependencies]\n"
            ),
        ),
        ("src/util.ax", UTIL.to_owned()),
        (
            "src/main.ax",
            format!(
                "module {name}\n\nimport util as u;\n\nfn main() -> u64\n    ensures |r| {{ r == 42 }}\n{{\n    u::add_safe(19, 23)\n}}\n\ntest \"smoke_add\" {{\n    assert_eq(main(), 42);\n}}\n"
            ),
        ),
    ];
    let refused = |e: String| format!("a package cannot have the name '{name}': {e}");
    let unknown = Manifest::parse(&files[0].1)
        .map_err(refused)?
        .unknown_keys();
    if !unknown.is_empty() {
        return Err(refused(format!("unknown keys {unknown:?}")));
    }
    // These paths exist in memory only.
    let mut sources = Sources::default();
    for (path, text) in &files {
        sources.insert(&dir.join(path), text.clone());
    }
    let linked = sources.load(dir).map_err(|e| refused(e.message))?;
    match check_module(&linked.merged).diagnostics.first() {
        Some(d) => Err(refused(d.message.clone())),
        None => Ok(files),
    }
}

/// Creates the package in `dir` and gives its name. Leaves the files that exist.
pub(super) fn init_package(dir: &Path, name: Option<String>) -> Result<String, String> {
    let (name, files) = match name {
        Some(name) => scaffold(dir, &name).map(|files| (name, files))?,
        None => {
            let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or(".");
            let name = module_name_for(folder);
            match scaffold(dir, &name) {
                Ok(files) => (name, files),
                // A name that `util` or the standard library has already.
                Err(_) => {
                    let name = format!("app_{name}");
                    scaffold(dir, &name).map(|files| (name, files))?
                }
            }
        }
    };
    let src = dir.join("src");
    fs::create_dir_all(&src).map_err(|e| format!("failed creating {}: {e}", src.display()))?;
    for (path, text) in files {
        let path = dir.join(path);
        if !path.exists() {
            fs::write(&path, text)
                .map_err(|e| format!("failed writing {}: {e}", path.display()))?;
        }
    }
    Ok(name)
}
