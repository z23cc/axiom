use super::{escape, visible_line};

pub(super) fn render(docs: &str, mut resolve: impl FnMut(&str) -> Option<String>) -> String {
    let mut html = String::new();
    let mut lines = docs.lines();
    let mut block = "";
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        let heading = (1..=6).contains(&hashes) && line[hashes..].starts_with(' ');
        let fence = line.strip_prefix("```");
        let (tag, body) = if line.is_empty() || heading || fence.is_some() {
            ("", line)
        } else if let Some(item) = ["- ", "* ", "+ "]
            .into_iter()
            .find_map(|prefix| line.strip_prefix(prefix))
        {
            ("ul", item)
        } else if let Some((_, item)) = line
            .split_once(". ")
            .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            ("ol", item)
        } else {
            ("p", line)
        };

        if tag != block {
            if !block.is_empty() {
                html.push_str(&format!("</{block}>"));
            }
            if !tag.is_empty() {
                html.push_str(&format!("<{tag}>"));
            }
            block = tag;
        } else if tag == "p" {
            html.push(' ');
        }

        if let Some(info) = fence {
            let info = info.trim();
            let axiom = info.split(',').next().map(str::trim) == Some("axiom");
            if axiom {
                html.push_str(&format!(
                    "<small>{}</small><pre class=\"example\"><code>",
                    escape(info)
                ));
            } else {
                html.push_str("<pre><code>");
            }
            for code in lines.by_ref() {
                if code.trim() == "```" {
                    break;
                }
                let visible = if axiom {
                    visible_line(code)
                } else {
                    Some(code)
                };
                if let Some(text) = visible {
                    html.push_str(&escape(text));
                    html.push('\n');
                }
            }
            html.push_str("</code></pre>");
        } else if heading {
            html.push_str(&format!("<h{hashes}>"));
            inline(&mut html, line[hashes..].trim_start(), &mut resolve);
            html.push_str(&format!("</h{hashes}>"));
        } else if tag == "p" {
            inline(&mut html, body, &mut resolve);
        } else if !tag.is_empty() {
            html.push_str("<li>");
            inline(&mut html, body, &mut resolve);
            html.push_str("</li>");
        }
    }
    if !block.is_empty() {
        html.push_str(&format!("</{block}>"));
    }
    html
}

fn destination(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix('(')?;
    let mut depth = 0;
    for (i, c) in body.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some((&body[..i], &body[i + 1..])),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn inline(html: &mut String, mut text: &str, resolve: &mut impl FnMut(&str) -> Option<String>) {
    while let Some(pos) = text.find(['`', '*', '[']) {
        html.push_str(&escape(&text[..pos]));
        text = &text[pos..];
        if let Some((code, rest)) = text.strip_prefix('`').and_then(|s| s.split_once('`')) {
            html.push_str(&format!("<code>{}</code>", escape(code)));
            text = rest;
        } else if let Some((bold, rest)) = text.strip_prefix("**").and_then(|s| s.split_once("**"))
        {
            html.push_str(&format!("<strong>{}</strong>", escape(bold)));
            text = rest;
        } else if let Some((label, rest)) = text.strip_prefix('[').and_then(|s| s.split_once(']')) {
            let code = label.strip_prefix('`').and_then(|s| s.strip_suffix('`'));
            let (target, tail) = destination(rest).unwrap_or((code.unwrap_or(label), rest));
            let href = resolve(target);
            if let Some(url) = &href {
                html.push_str(&format!("<a href=\"{}\">", escape(url)));
            }
            if let Some(symbol) = code {
                html.push_str(&format!("<code>{}</code>", escape(symbol)));
            } else {
                html.push_str(&escape(label));
            }
            if href.is_some() {
                html.push_str("</a>");
            }
            text = tail;
        } else {
            html.push_str(&text[..1]);
            text = &text[1..];
        }
    }
    html.push_str(&escape(text));
}
