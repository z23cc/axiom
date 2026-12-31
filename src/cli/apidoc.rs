//! Source documentation and executable examples for the loaded workspace.
use crate::ast::{Item, TestDef};
use crate::doc::collect::{self, anchor};
use crate::frontend::namespaces::merge_namespaced_modules_with_aliases;
use crate::runtime::Interpreter;
use crate::workspace::{load_workspace, LoadedWorkspace};
use crate::{acp, parser};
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
    passed: usize,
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
            let mut ws =
                crate::workspace::Sources::link_text(&format!("module consumer\nimport {name};"))?;
            reference.workspace(&mut ws, Some(name), &options)?;
        }
    } else {
        reference.workspace(&mut load_workspace(path)?, None, &options)?;
    }
    let covered = reference.public - reference.missing.len();
    let summary = format!("{covered}/{} public symbols documented", reference.public);
    println!("{summary}");
    if options.deny_missing && !reference.missing.is_empty() {
        return Err(reference.missing.join("\n"));
    }
    if options.test {
        println!("doc tests: {} passed", reference.passed);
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
        ws: &mut LoadedWorkspace,
        library: Option<&str>,
        options: &Options,
    ) -> Result<(), String> {
        let mut examples = Vec::new();
        let mut html = String::new();
        for (name, symbols) in collect::modules(ws, library, options.public_only, options.test)? {
            let (file, source, _) = &ws.files[name];
            let module_id = anchor(name);
            let origin = if library.is_some() {
                &ws.entry_module
            } else {
                name
            };
            write!(
                self.nav,
                r##"<a href="#module-{module_id}">{}</a>"##,
                escape(name)
            )
            .unwrap();
            writeln!(html, r##"<section id="module-{module_id}"><h2><a href="#module-{module_id}">{}</a></h2>"##, escape(name)).unwrap();

            let filename = file.file_name().unwrap_or_default().to_string_lossy();
            let mut article = None;
            let lines: Vec<_> = source.lines().collect();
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
                if options.test {
                    for example in &symbol.examples {
                        // Restore the comment prefix width to keep diagnostics at source columns.
                        let start = example.line - 1;
                        let mut body = String::new();
                        for (original, line) in lines[start..].iter().zip(example.code.lines()) {
                            let indent = original.len() - line.len();
                            writeln!(body, "{:indent$}{line}", "").unwrap();
                        }
                        // Put braces on the fence lines and replace the comment marker with spaces.
                        let block = format!("{}{{\n{body}}}", "\n".repeat(start - 1));
                        let body = parser::parse_block_str(&block).map_err(|e| {
                            format!(
                                "{}:{}:{}: {}",
                                file.display(),
                                e.span.line,
                                e.span.col,
                                e.message
                            )
                        })?;
                        examples.push(TestDef {
                            name: format!("{}:{}: doctest", file.display(), start + 1),
                            origin_module: Some(origin.to_owned()),
                            span: body.span,
                            body,
                        });
                    }
                }
            }
            if article.is_some() {
                html.push_str("</article>\n");
            }
            html.push_str("</section>\n");
        }
        self.body.push_str(&html);
        for example in &examples {
            run_example(ws, example).map_err(|e| format!("{}: {e}", example.name))?;
            println!("{} ... ok", example.name);
            self.passed += 1;
        }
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
        html.push_str(r#"<pre class="example">"#);
        for line in lines.by_ref() {
            if line.trim() == "```" {
                break;
            }
            writeln!(html, "{}", escape(line)).unwrap();
        }
        html.push_str("</pre>");
    }
    html.push_str("</div>");
}

fn run_example(ws: &mut LoadedWorkspace, example: &TestDef) -> Result<(), String> {
    // Link in the declaring module so private names and aliases have their usual meaning.
    let module = example.origin_module.as_ref().unwrap();
    let items = &mut ws.files.get_mut(module).unwrap().2.items;
    items.push(Item::Test(example.clone()));
    let linked = merge_namespaced_modules_with_aliases(&ws.entry_module, &ws.files, &ws.aliases);
    ws.files.get_mut(module).unwrap().2.items.pop();
    let report = acp::analyze_module(&linked);
    if report.tier0.has_errors() || report.tier1.iter().any(|v| v.status.blocks_codegen()) {
        return Err(acp::render_check_human(&report));
    }
    let test = linked
        .items
        .iter()
        .find_map(|item| match item {
            Item::Test(t) if t.origin_module == example.origin_module && t.span == example.span => {
                Some(t)
            }
            _ => None,
        })
        .ok_or("missing linked doctest")?;
    Interpreter::new(&linked, 0xA10_7E57)
        .run_test(test)
        .map_err(|e| e.display())
}
