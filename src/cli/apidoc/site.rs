use super::{anchor, escape, links::Links, markdown, relations, search, source, Reference, Symbol};
use crate::cli::devtools;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::path::Path;

// The input is an ASCII anchor. Preserve case distinctions on insensitive filesystems
// and keep long qualified names below a single filesystem component's size limit.
fn page_name(kind: &str, id: &str) -> String {
    let mut stem = format!("{kind}-");
    for byte in id.bytes() {
        if byte.is_ascii_uppercase() {
            write!(stem, "~{byte:02x}").unwrap();
        } else {
            stem.push(char::from(byte));
        }
    }
    if stem.len() > 220 {
        stem = format!("{kind}.{:x}", Sha256::digest(id));
    }
    format!("{stem}.html")
}

pub(super) fn module_url(name: &str) -> String {
    page_name("module", &anchor(name))
}

pub(super) fn symbol_url(id: &str) -> String {
    page_name("symbol", id)
}

fn article(s: &Symbol, links: &Links, source_url: &str) -> String {
    let mut warnings = std::collections::BTreeSet::new();
    let docs = markdown::render(&s.docs, |target| match links.resolve(s, target) {
        Ok(url) => Some(url),
        Err(message) => {
            if warnings.insert(message.clone()) {
                eprintln!(
                    "{}:{}: warning: {} ({})",
                    s.source.file, s.source.line, message, s.path
                );
            }
            None
        }
    });
    let filename = Path::new(&s.source.file)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let private = if s.visibility == "private" {
        "private · "
    } else {
        ""
    };
    let local = s
        .parent
        .as_ref()
        .map_or_else(|| s.name.clone(), |p| format!("{p}.{}", s.name));
    format!(
        r##"<article id="{}"><div><h3><a href="{}">{private}{} {}</a></h3>
<small><a href="#{}" aria-label="Permalink">#</a> · <a href="{source_url}#L{}">{}:{}</a></small></div>
<pre><code>{}</code></pre><div class="docs">{docs}</div></article>
"##,
        escape(&s.id),
        symbol_url(&s.id),
        escape(&s.kind),
        escape(&local),
        escape(&s.id),
        s.source.line,
        escape(&filename),
        s.source.line,
        escape(&s.signature)
    )
}

// A public build must never leave previously generated private pages in its output.
// Refuse stale filenames before writing instead of deleting files from a caller's directory.
fn check_public_destination(out: &Path, reference: &Reference) -> Result<(), String> {
    let mut pages = std::collections::BTreeSet::new();
    for module in &reference.modules {
        pages.insert(module_url(&module.name));
        pages.insert(page_name("source", &anchor(&module.name)));
    }
    pages.extend(reference.symbols.iter().map(|s| symbol_url(&s.id)));
    let error = |e: std::io::Error| format!("{}: {e}", out.display());
    for entry in std::fs::read_dir(out).map_err(error)? {
        let name = entry.map_err(error)?.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".html")
            && [
                "module-", "source-", "symbol-", "module.", "source.", "symbol.",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            && !pages.contains(name.as_ref())
        {
            return Err(format!("{}: {name} may contain stale private documentation. Use a fresh output directory for public docs.",out.display()));
        }
    }
    Ok(())
}

pub(super) fn publish(
    out: &Path,
    reference: &Reference,
    summary: &str,
    public_only: bool,
) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    if public_only {
        check_public_destination(out, reference)?;
    }
    let put = |file: &str, text: &str| devtools::publish(&out.join(file), text);
    let symbols = &reference.symbols;
    let links = Links::new(symbols, &reference.modules);
    put("reference.css", include_str!("reference.css"))?;
    put("search.js", &search::script(symbols))?;
    let mut nav = String::new();
    for m in &reference.modules {
        write!(
            nav,
            r#"<a href="{}">{}</a>"#,
            module_url(&m.name),
            escape(&m.name)
        )
        .unwrap();
    }
    let version = env!("CARGO_PKG_VERSION");
    let page = |file: &str, title: &str, body: &str| {
        put(
            file,
            &format!(
                r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{} · Axiom API reference</title>
<link rel="stylesheet" href="reference.css"><script defer src="search.js"></script></head>
<body><a class="skip" href="#main">Skip to content</a>
<header><h1><a href="index.html">Axiom</a> <small>/ API reference</small></h1>
<small>v{version} · {summary}</small></header>
<div class="layout"><aside>
<input id="search" type="search" aria-label="Search API" aria-describedby="help" aria-keyshortcuts="/" placeholder="Search API   /">
<small id="help">Try <code>kind:fn type:u64</code>. Use ↑ ↓ to choose, Enter to open, Esc to clear.</small>
<output id="status" for="search" aria-live="polite">Modules</output>
<nav id="results" aria-label="Search results" hidden></nav><nav id="modules" aria-label="Modules">{nav}</nav>
</aside><main id="main" tabindex="-1">{body}</main></div></body></html>
"##,
                escape(title)
            ),
        )
    };
    let mut index = String::new();
    for m in &reference.modules {
        let name = escape(&m.name);
        let id = anchor(&m.name);
        let module_url = module_url(&m.name);
        let source_url = page_name("source", &id);
        let crumbs = format!(
            r#"<nav class="breadcrumbs" aria-label="Breadcrumb"><a href="index.html">All modules</a> / <a href="{module_url}">{name}</a></nav>"#
        );
        let items = &symbols[m.range.clone()];
        let heading = if m.source.is_some() {
            "Source"
        } else {
            "Public declarations"
        };
        page(
            &source_url,
            &format!("{} · {heading}", m.name),
            &format!(
                "{crumbs}<h2>{heading}</h2>{}",
                source::render(m.source.as_deref(), items)
            ),
        )?;
        let mut section = format!(
            r#"<section id="module-{id}"><h2><a href="{module_url}">{name}</a></h2><a href="{source_url}">{heading}</a>"#
        );
        for symbol in items {
            let html = article(symbol, &links, &source_url);
            section.push_str(&html);
            let related = relations::render(symbol, symbols);
            let title = escape(&symbol.path);
            page(
                &symbol_url(&symbol.id),
                &symbol.path,
                &format!("{crumbs}<h2>{title}</h2>{html}{related}"),
            )?;
        }
        section.push_str("</section>");
        page(&module_url, &m.name, &section)?;
        index.push_str(&section);
    }
    page("index.html", "All modules", &index)
}
