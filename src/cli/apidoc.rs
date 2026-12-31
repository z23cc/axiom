//! Source documentation and executable examples for the loaded workspace.
mod doctest;
use crate::doc::collect::{self, anchor};
use crate::doc::examples;
use crate::workspace::{load_workspace, LoadedWorkspace};
use std::fmt::Write;
use std::fs;
use std::path::Path;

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

#[derive(Default)]
struct Reference {
    nav: String,
    body: String,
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
    } else {
        reference.workspace(&load_workspace(path)?, None, &options)?;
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
    let html = format!(
        r#"{}<small>v{} · {summary}</small></header>
<div class="layout"><aside><input type="search" aria-label="Search API" placeholder="Search API   /">
<output aria-live="polite"></output><nav aria-label="Modules">{}</nav></aside><main>{}{}"#,
        include_str!("apidoc/header.html"),
        env!("CARGO_PKG_VERSION"),
        reference.nav,
        reference.body,
        include_str!("apidoc/footer.html")
    );
    let index = out.join("index.html");
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", index.display()))?;
    super::devtools::publish(&index, &html)?;
    println!("{}", index.display());
    Ok(())
}

impl Reference {
    fn workspace(
        &mut self,
        ws: &LoadedWorkspace,
        library: Option<&str>,
        options: &Options,
    ) -> Result<(), String> {
        let modules = collect::modules(ws, library, options.public_only, options.test)?;
        if options.test {
            self.tests.run(ws, library, &modules)?;
        }
        let mut html = String::new();
        for (name, symbols) in modules {
            let (file, _, _) = &ws.files[name];
            let module_id = anchor(name);
            write!(
                self.nav,
                r##"<a href="#module-{module_id}">{}</a>"##,
                escape(name)
            )
            .unwrap();
            writeln!(html, r##"<section id="module-{module_id}"><h2><a href="#module-{module_id}">{}</a></h2>"##, escape(name)).unwrap();

            let filename = file.file_name().unwrap_or_default().to_string_lossy();
            let mut article = None;
            for symbol in &symbols {
                let id = &symbol.id;
                let private = symbol.visibility == "private";
                let line = symbol.source.line;
                let title = if symbol.kind == "method" {
                    writeln!(
                        html,
                        r##"<h3 id="{id}"><a href="#{id}">{}</a></h3>"##,
                        escape(&symbol.name)
                    )
                    .unwrap();
                    format!("{}.{}", article.unwrap(), symbol.name)
                } else {
                    if article.replace(&symbol.name).is_some() {
                        html.push_str("</article>\n");
                    }
                    let label = if private { "private · " } else { "" };
                    let kind = &symbol.kind;
                    writeln!(html,r##"<article id="{id}"><div><a href="#{id}">{label}{kind} {}</a><small>{}:{line}</small></div><pre><code>{}</code></pre>"##,escape(&symbol.name),escape(&filename),escape(&symbol.signature)).unwrap();
                    symbol.name.clone()
                };
                if !private && symbol.kind != "impl" {
                    self.record(!symbol.docs.trim().is_empty(), file, line, &title);
                }
                if !symbol.docs.is_empty() {
                    render_docs(&mut html, &symbol.docs);
                }
            }
            if article.is_some() {
                html.push_str("</article>\n");
            }
            html.push_str("</section>\n");
        }
        self.body.push_str(&html);
        Ok(())
    }
}

fn render_docs(html: &mut String, docs: &str) {
    html.push_str(r#"<div class="docs">"#);
    let mut lines = docs.split('\n');
    while let Some(text) = lines.next() {
        if !text.trim().starts_with("```") {
            let mut rest = text;
            while let Some((before, code, after)) =
                rest.split_once('`').and_then(|(before, tail)| {
                    tail.split_once('`')
                        .map(|(code, after)| (before, code, after))
                })
            {
                write!(html, "{}<code>{}</code>", escape(before), escape(code)).unwrap();
                rest = after;
            }
            writeln!(html, "{}", escape(rest)).unwrap();
            continue;
        };
        let info = text.trim()[3..].trim();
        let axiom = examples::is_axiom(info);
        if axiom && info != "axiom" {
            write!(html, "<small>{}</small>", escape(info)).unwrap();
        }
        html.push_str(r#"<pre class="example">"#);
        for line in lines.by_ref() {
            if line.trim() == "```" {
                break;
            }
            let line = if axiom {
                let Some(visible) = examples::visible_line(line) else {
                    continue;
                };
                visible
            } else {
                line
            };
            writeln!(html, "{}", escape(line)).unwrap();
        }
        html.push_str("</pre>");
    }
    html.push_str("</div>");
}
