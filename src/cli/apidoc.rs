//! Source documentation and executable examples for the loaded workspace.
mod doctest;
use crate::doc::collect::{self, anchor};
use crate::doc::{examples::visible_line, Symbol};
use crate::workspace::{load_workspace, LoadedWorkspace};
use std::ops::Range;
use std::path::Path;

mod links;
mod markdown;
mod relations;
mod search;
mod site;
mod source;
use site::{module_url, symbol_url};

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[derive(Default)]
pub(super) struct Options {
    pub test: bool,
    pub public_only: bool,
    pub deny_missing: bool,
}

struct Module {
    name: String,
    source: Option<String>,
    range: Range<usize>,
}

#[derive(Default)]
struct Reference {
    modules: Vec<Module>,
    aliases: std::collections::BTreeMap<(String, String), String>,
    symbols: Vec<Symbol>,
    public: usize,
    missing: Vec<String>,
    tests: doctest::Suite,
}

impl Reference {
    fn record(&mut self, documented: bool, file: &Path, line: usize, name: &str) {
        self.public += 1;
        if !documented {
            self.missing.push(format!(
                "{}:{line}: missing documentation for {name}",
                file.display()
            ));
        }
    }
}

pub(super) fn run(path: &Path, out: &Path, mut options: Options) -> Result<(), String> {
    let mut reference = Reference::default();
    if path == Path::new("--stdlib") {
        options.public_only = true;
        for &(name, _) in crate::stdlib::MODULES {
            // Check the same import and visibility boundary as a library consumer.
            let ws =
                crate::workspace::Sources::link_text(&format!("module consumer\nimport {name};"))?;
            reference.workspace(&ws, Some(name), &options)?;
        }
        crate::doc::relations::link(&mut reference.symbols, None);
    } else {
        let ws = load_workspace(path)?;
        reference.workspace(&ws, None, &options)?;
        crate::doc::relations::link(&mut reference.symbols, Some(&ws.names()));
    }
    let covered = reference.public - reference.missing.len();
    let summary = format!("{covered}/{} public symbols documented", reference.public);
    println!("{summary}");
    if options.deny_missing && !reference.missing.is_empty() {
        return Err(reference.missing.join("\n"));
    }
    if options.test {
        reference.tests.summary();
    }

    site::publish(out, &reference, &summary, options.public_only)?;
    println!("{}", out.join("index.html").display());
    Ok(())
}

impl Reference {
    fn workspace(
        &mut self,
        ws: &LoadedWorkspace,
        library: Option<&str>,
        options: &Options,
    ) -> Result<(), String> {
        self.aliases.extend(ws.aliases.clone());
        let modules = collect::modules(ws, library, options.public_only, options.test)?;
        if options.test {
            self.tests.run(ws, library, &modules)?;
        }
        for (name, symbols) in modules {
            let (file, source, _) = &ws.files[name];
            for s in &symbols {
                if s.visibility == "public" && s.kind != "impl" {
                    let title = s
                        .parent
                        .as_ref()
                        .map_or_else(|| s.name.clone(), |p| format!("{p}.{}", s.name));
                    self.record(!s.docs.trim().is_empty(), file, s.source.line, &title);
                }
            }
            let start = self.symbols.len();
            self.symbols.extend(symbols);
            self.modules.push(Module {
                name: name.to_owned(),
                source: (!options.public_only).then(|| source.to_string()),
                range: start..self.symbols.len(),
            });
        }
        Ok(())
    }
}
