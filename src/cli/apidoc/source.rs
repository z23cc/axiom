use super::escape;
use crate::doc::Symbol;
use std::collections::BTreeMap;
use std::fmt::Write;

pub(super) fn render(source: Option<&str>, symbols: &[Symbol]) -> String {
    let mut html = String::from(r#"<pre class="source">"#);
    if let Some(source) = source {
        for (index, line) in source.lines().enumerate() {
            append_line(&mut html, index + 1, line);
        }
    } else {
        let mut lines = BTreeMap::<usize, Vec<&str>>::new();
        for symbol in symbols.iter().filter(|s| s.visibility == "public") {
            lines
                .entry(symbol.source.line)
                .or_default()
                .push(&symbol.signature);
        }
        for (number, signatures) in lines {
            append_line(&mut html, number, &signatures.join("\n"));
        }
    }
    html.push_str("</pre>");
    html
}

fn append_line(html: &mut String, number: usize, text: &str) {
    writeln!(
        html,
        r##"<span class="line" id="L{number}"><a class="number" href="#L{number}">{number}</a> {}</span>"##,
        escape(text)
    )
    .unwrap();
}
