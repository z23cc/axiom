use super::{Package, deprecation};
use std::{collections::BTreeMap, fmt::Write};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(super) fn html(package: &Package) -> String {
    let title = format!(
        "{} {} API reference",
        escape(&package.name),
        escape(&package.version)
    );
    let mut page = format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
body {{ max-width: 72ch; margin: auto; padding: 1rem; font: 1rem/1.6 system-ui, sans-serif; color: #172337; background: white; overflow-wrap: anywhere }}
a {{ color: #0956a5 }}
article {{ border-top: 1px solid #bcc8d6; padding-block: 1rem }}
pre, .docs {{ white-space: pre-wrap }}
pre {{ background: #f0f4fa; padding: 1rem }}
strong {{ color: #903700 }}
</style>
</head>
<body>
<h1>{title}</h1>
<a href="#reference">Skip to API reference</a>
<nav aria-label="Symbols" id="symbols"><ul>
"##
    );
    let symbols = &package.index.symbols;
    let mut anchors = BTreeMap::new();
    for (i, symbol) in symbols.iter().enumerate() {
        anchors.insert(symbol.id.as_str(), i);
        writeln!(
            page,
            r##"<li><a href="#s{i}">{}</a> ({})</li>"##,
            escape(&symbol.path),
            escape(&symbol.kind)
        )
        .unwrap();
    }
    page.push_str("</ul></nav>\n<main id=\"reference\">\n");
    for (i, symbol) in symbols.iter().enumerate() {
        let source = &symbol.source;
        writeln!(
            page,
            r#"<article id="s{i}">
<h2>{} {}</h2>
<pre><code>{}</code></pre>
<p>Source <code>{}:{}:{}</code></p>"#,
            escape(&symbol.kind),
            escape(&symbol.path),
            escape(&symbol.signature),
            escape(&source.file),
            source.line,
            source.column
        )
        .unwrap();
        if let Some(reason) = deprecation::reason(&symbol.docs) {
            writeln!(
                page,
                "<p><strong>Deprecated</strong> {}</p>",
                escape(&reason)
            )
            .unwrap();
        }
        writeln!(page, r#"<div class="docs">{}</div>"#, escape(&symbol.docs)).unwrap();
        if !symbol.related.is_empty() {
            page.push_str("<h3>Related</h3><ul>\n");
            for id in &symbol.related {
                if let Some(target) = anchors.get(id.as_str()) {
                    writeln!(
                        page,
                        r##"<li><a href="#s{target}">{}</a></li>"##,
                        escape(id)
                    )
                    .unwrap();
                } else {
                    writeln!(page, "<li>{}</li>", escape(id)).unwrap();
                }
            }
            page.push_str("</ul>\n");
        }
        page.push_str("<a href=\"#symbols\">Back to symbols</a>\n</article>\n");
    }
    page.push_str("</main>\n</body>\n</html>\n");
    page
}
