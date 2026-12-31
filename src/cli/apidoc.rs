//! Source documentation and executable examples for the loaded workspace.
use crate::ast::{Item, TestDef};
use crate::frontend::namespaces::merge_namespaced_modules_with_aliases;
use crate::runtime::Interpreter;
use crate::workspace::{load_workspace, LoadedWorkspace};
use crate::{acp, fmt, parser};
use std::fmt::Write;
use std::fs;
use std::path::Path;

const HEADER: &str = r#"<!doctype html>
<html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Axiom API</title>
<style>
body{max-width:56rem;margin:auto;padding:2rem;font:1rem/1.6 system-ui;color:#20334a}
h2{border-bottom:2px solid #206461;margin-top:2em}
pre{white-space:pre-wrap;overflow-wrap:anywhere}
code{display:block;padding:1rem;background:#edf6f5;color:#144f4c}
article{margin-bottom:2rem}
nav{display:flex;flex-wrap:wrap;gap:1rem}
a{color:#206461}
.example{background:#f5f7fa;padding:1rem}
.docs{font:inherit;white-space:pre-wrap;overflow-wrap:anywhere}
</style><body><h1>Axiom API</h1>
"#;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(super) fn run(path: &Path, out: &Path, test: bool) -> Result<(), String> {
    let mut ws = load_workspace(path)?;
    let mut html = String::from(HEADER);
    let mut examples = Vec::new();
    let modules = ws
        .files
        .iter()
        .filter(|(_, (file, _, _))| !file.starts_with("<stdlib>"));
    html.push_str("<nav>");
    for (i, (name, _)) in modules.clone().enumerate() {
        write!(html, r##"<a href="#module-{i}">{}</a>"##, escape(name)).unwrap();
    }
    html.push_str("</nav>");
    for (i, (name, (file, source, module))) in modules.enumerate() {
        writeln!(html, r#"<h2 id="module-{i}">module {}</h2>"#, escape(name)).unwrap();
        // Ranges include visibility and modifiers, even on separate lines.
        let (_, ranges) = parser::parse_with_ranges(source).map_err(|e| e.message)?;
        let lines: Vec<_> = source.lines().collect();
        let starts: Vec<_> = source.match_indices('\n').map(|(i, _)| i + 1).collect();
        let comments = |line: usize| {
            let mut docs: Vec<_> = lines[..line]
                .iter()
                .enumerate()
                .rev()
                .map_while(|(i, line)| {
                    let text = line.trim_start().strip_prefix("///")?;
                    Some((i + 1, line.len() - text.len(), text))
                })
                .collect();
            docs.reverse();
            docs
        };
        for (item, range) in module.items.iter().zip(ranges) {
            let docs = comments(starts.partition_point(|&start| start <= range.start));
            if matches!(item, Item::Test(_)) {
                continue;
            }
            writeln!(
                html,
                "<article><pre><code>{}</code></pre>",
                escape(&fmt::outline(module, item))
            )
            .unwrap();
            if !docs.is_empty() {
                render_docs(&mut html, file, name, &docs, test, &mut examples)?;
            }
            let mut method = |line: usize, method_name: &str| -> Result<(), String> {
                let mut index = line - 1;
                if index > 0 && matches!(lines[index - 1].trim(), "pub" | "priv") {
                    index -= 1;
                }
                let docs = comments(index);
                if !docs.is_empty() {
                    writeln!(html, "<h3>{}</h3>", escape(method_name)).unwrap();
                    render_docs(&mut html, file, name, &docs, test, &mut examples)?;
                }
                Ok(())
            };
            match item {
                Item::Impl(i) => {
                    for m in &i.methods {
                        method(m.span.line, &m.name)?;
                    }
                }
                Item::Trait(t) => {
                    for m in &t.methods {
                        method(m.span.line, &m.name)?;
                    }
                }
                _ => {}
            }
            html.push_str("</article>\n");
        }
    }
    for example in &examples {
        run_example(&mut ws, example).map_err(|e| format!("{}: {e}", example.name))?;
        println!("{} ... ok", example.name);
    }
    if test {
        println!("doc tests: {} passed", examples.len());
    }
    html.push_str("</body></html>\n");
    let index = out.join("index.html");
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", index.display()))?;
    super::devtools::publish(&index, &html)?;
    println!("{}", index.display());
    Ok(())
}

fn render_docs(
    html: &mut String,
    file: &Path,
    module: &str,
    docs: &[(usize, usize, &str)],
    test: bool,
    examples: &mut Vec<TestDef>,
) -> Result<(), String> {
    html.push_str(r#"<div class="docs">"#);
    let mut lines = docs.iter().copied();
    while let Some((start, _, text)) = lines.next() {
        let Some(language) = text.trim().strip_prefix("```") else {
            writeln!(html, "{}", escape(text.strip_prefix(' ').unwrap_or(text))).unwrap();
            continue;
        };
        html.push_str(r#"<pre class="example">"#);
        let mut body = String::new();
        let mut closed = false;
        for (_, indent, line) in lines.by_ref() {
            if line.trim() == "```" {
                closed = true;
                break;
            }
            writeln!(html, "{}", escape(line.strip_prefix(' ').unwrap_or(line))).unwrap();
            writeln!(body, "{:indent$}{line}", "").unwrap();
        }
        html.push_str("</pre>");
        if !test || language.trim() != "axiom" {
            continue;
        }
        if !closed {
            return Err(format!("{}:{start}: unclosed axiom fence", file.display()));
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
            origin_module: Some(module.to_owned()),
            span: body.span,
            body,
        });
    }
    html.push_str("</div>");
    Ok(())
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
