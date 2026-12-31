//! Source documentation and executable examples for the loaded workspace.
use crate::ast::{Item, TestDef};
use crate::frontend::namespaces::merge_namespaced_modules_with_aliases;
use crate::runtime::Interpreter;
use crate::workspace::{load_workspace, LoadedWorkspace};
use crate::{acp, fmt, parser};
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

fn kind(item: &Item) -> &'static str {
    match item {
        Item::Fn(_) => "fn",
        Item::ExternFn(_) => "extern",
        Item::Struct(_) => "struct",
        Item::Table(_) => "table",
        Item::Typestate(_) => "enum",
        Item::Effect(_) => "effect",
        Item::TypeAlias(_) => "type",
        Item::Trait(_) => "trait",
        Item::Impl(_) => "impl",
        Item::Test(_) => unreachable!(),
    }
}

fn anchor(name: &str) -> String {
    let mut id = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            id.push(char::from(byte));
        } else {
            write!(id, "~{byte:02x}").unwrap();
        }
    }
    id
}

fn public_outline(item: &mut Item) {
    match item {
        Item::Struct(s) => s.fields.retain(|field| !field.is_priv),
        Item::Table(t) => t.fields.retain(|field| !field.is_priv),
        Item::Typestate(t) => {
            for variant in &mut t.variants {
                variant.fields.retain(|field| !field.is_priv);
            }
        }
        Item::Impl(i) => i.methods.retain(|method| !method.is_priv),
        _ => {}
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
        use crate::frontend::namespaces::{base_type, is_private};
        let mut examples = Vec::new();
        let mut html = String::new();
        for (name, (file, source, module)) in &ws.files {
            if library.map_or_else(|| file.starts_with("<stdlib>"), |lib| name != lib) {
                continue;
            }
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
            // Ranges include visibility and modifiers, even on separate lines.
            let (_, ranges) = parser::parse_with_ranges(source).map_err(|e| e.message)?;
            let lines: Vec<_> = source.lines().collect();
            let starts: Vec<_> = source.match_indices('\n').map(|(i, _)| i + 1).collect();
            let comments = |line: usize, offset: usize| {
                // A comment belongs only to the first declaration on the next line.
                let start = line.checked_sub(1).map_or(0, |prev| starts[prev]);
                if !matches!(source[start..offset].trim(), "" | "pub" | "priv") {
                    return Vec::new();
                }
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
                if matches!(item, Item::Test(_)) {
                    continue;
                }
                let (symbol, private) = if let Item::Impl(i) = item {
                    let target = base_type(&i.target_ty);
                    let private = module
                        .items
                        .iter()
                        .any(|it| fmt::item_name(it) == Some(target))
                        && is_private(module, target);
                    let title = if i.trait_name.is_empty() {
                        i.target_ty.clone()
                    } else {
                        format!("{} for {}", i.trait_name, i.target_ty)
                    };
                    (title, private)
                } else {
                    let symbol = fmt::item_name(item).unwrap();
                    (symbol.to_owned(), is_private(module, symbol))
                };
                if private && options.public_only {
                    continue;
                }
                let mut visible;
                let item = if options.public_only {
                    visible = item.clone();
                    public_outline(&mut visible);
                    if matches!(&visible, Item::Impl(i) if i.methods.is_empty()) {
                        continue;
                    }
                    &visible
                } else {
                    item
                };
                let line = starts.partition_point(|&start| start <= range.start);
                let docs = comments(line, range.start);
                if !private && !matches!(item, Item::Impl(_)) {
                    self.record(has_text(&docs), file, line + 1, &symbol);
                }
                let kind = kind(item);
                let base = format!("{kind}-{module_id}-{}", anchor(&symbol));
                // Distinct impl blocks may extend the same type. Method links stay independent.
                let id = match item {
                    Item::Impl(i) if !i.methods.is_empty() => {
                        format!("{base}--{}", anchor(&i.methods[0].name))
                    }
                    _ => base.clone(),
                };
                let label = if private { "private · " } else { "" };
                let filename = file.file_name().unwrap_or_default().to_string_lossy();
                writeln!(html,r##"<article id="{id}"><div><a href="#{id}">{label}{kind} {}</a><small>{}:{}</small></div><pre><code>{}</code></pre>"##,escape(&symbol),escape(&filename),line+1,escape(&fmt::outline(module,item))).unwrap();
                if !docs.is_empty() {
                    render_docs(&mut html, file, origin, &docs, options.test, &mut examples)?;
                }
                let mut method = |span: crate::ast::Span,
                                  method_name: &str,
                                  hidden: bool|
                 -> Result<(), String> {
                    let line = span.line;
                    let mut index = line - 1;
                    let mut offset = span.start;
                    if index > 0 && matches!(lines[index - 1].trim(), "pub" | "priv") {
                        index -= 1;
                        offset = index.checked_sub(1).map_or(0, |prev| starts[prev]);
                    }
                    let docs = comments(index, offset);
                    if !private && !hidden {
                        self.record(
                            has_text(&docs),
                            file,
                            line,
                            &format!("{symbol}.{method_name}"),
                        );
                    }
                    let mid = format!("{base}-{}", anchor(method_name));
                    writeln!(
                        html,
                        r##"<h3 id="{mid}"><a href="#{mid}">{}</a></h3>"##,
                        escape(method_name)
                    )
                    .unwrap();
                    if !docs.is_empty() {
                        render_docs(&mut html, file, origin, &docs, options.test, &mut examples)?;
                    }
                    Ok(())
                };
                match item {
                    Item::Impl(i) => {
                        for m in &i.methods {
                            method(m.span, &m.name, m.is_priv)?;
                        }
                    }
                    Item::Trait(t) => {
                        for m in &t.methods {
                            method(m.span, &m.name, false)?;
                        }
                    }
                    _ => {}
                }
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

fn has_text(docs: &[(usize, usize, &str)]) -> bool {
    docs.iter().any(|(_, _, text)| !text.trim().is_empty())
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
            let mut rest = text.strip_prefix(' ').unwrap_or(text);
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
