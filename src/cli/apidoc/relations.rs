use crate::doc::Symbol;
use std::fmt::Write;

use super::{escape, symbol_url};

fn position(symbol: &Symbol) -> (usize, usize) {
    (symbol.source.line, symbol.source.column)
}

// The IR links methods to their type. Separate impl blocks share a method ID
// prefix, so use source order to identify the block that owns each method.
fn implementation<'a>(method: &Symbol, symbols: &'a [Symbol]) -> Option<&'a Symbol> {
    let (base, _) = method.id.rsplit_once('-')?;
    if !base.starts_with("impl-") {
        return None;
    }
    symbols
        .iter()
        .filter(|item| {
            item.kind == "impl"
                && item.module == method.module
                && item.source.file == method.source.file
                && item
                    .id
                    .split_once("--")
                    .is_some_and(|(prefix, _)| prefix == base)
                && position(item) <= position(method)
        })
        .max_by_key(|item| position(item))
}

pub(super) fn render(symbol: &Symbol, symbols: &[Symbol]) -> String {
    let mut parent = String::new();
    let mut traits = String::new();
    let mut implementations = String::new();
    let mut methods = String::new();
    let mut types = String::new();
    let mut other = String::new();

    let owner = (symbol.kind == "method")
        .then(|| implementation(symbol, symbols))
        .flatten();
    for target in symbols {
        let block_method = symbol.kind == "impl"
            && target.kind == "method"
            && target
                .id
                .rsplit_once('-')
                .is_some_and(|(base, _)| symbol.id.starts_with(base))
            && implementation(target, symbols).is_some_and(|item| item.id == symbol.id);
        if target.id == symbol.id
            || !(block_method
                || owner.is_some_and(|item| item.id == target.id)
                || symbol.related.contains(&target.id))
        {
            continue;
        }
        let list = match target.kind.as_str() {
            "impl" => &mut implementations,
            "method" => &mut methods,
            _ if symbol
                .parent
                .as_deref()
                .is_some_and(|name| name == target.name || name == target.path) =>
            {
                &mut parent
            }
            "trait" => &mut traits,
            "struct" | "enum" | "table" | "type" => &mut types,
            _ => &mut other,
        };
        write!(
            list,
            "<li><a href=\"{}\"><code>{}</code></a></li>",
            escape(&symbol_url(&target.id)),
            escape(&target.path)
        )
        .unwrap();
    }

    let mut html = String::new();
    for (title, list) in [
        ("Parent", parent),
        ("Traits", traits),
        ("Implementations", implementations),
        ("Methods", methods),
        ("Related types", types),
        ("Related symbols", other),
    ] {
        if !list.is_empty() {
            write!(html, "<h3>{title}</h3><ul>{list}</ul>").unwrap();
        }
    }
    html
}
