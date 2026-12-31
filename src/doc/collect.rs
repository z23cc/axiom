//! Source-ordered API declarations shared by reference pages and the document index.
use super::{metadata, Example, Metadata, Source, Symbol};
use crate::ast::{Item, Span};
use crate::frontend::namespaces::{base_type, is_private};
use crate::workspace::LoadedWorkspace;
use crate::{fmt, parser};
use std::fmt::Write;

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

pub(crate) fn anchor(name: &str) -> String {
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

pub fn workspace(
    ws: &LoadedWorkspace,
    library: Option<&str>,
    public_only: bool,
) -> Result<Vec<Symbol>, String> {
    Ok(modules(ws, library, public_only, false)?
        .into_iter()
        .flat_map(|(_, symbols)| symbols)
        .collect())
}

// Keep empty sections and source order for HTML, including consecutive impl blocks.
pub(crate) fn modules<'a>(
    ws: &'a LoadedWorkspace,
    library: Option<&str>,
    public_only: bool,
    test: bool,
) -> Result<Vec<(&'a str, Vec<Symbol>)>, String> {
    let root = ws
        .root_dir
        .join(".")
        .canonicalize()
        .unwrap_or_else(|_| ws.root_dir.clone());
    let mut result = Vec::new();
    for (name, (file, source, module)) in &ws.files {
        if library.map_or_else(|| file.starts_with("<stdlib>"), |lib| name != lib) {
            continue;
        }
        let module_id = anchor(name);

        let relative = if file.is_absolute() {
            root.ancestors()
                .find_map(|base| {
                    let suffix = file.strip_prefix(base).ok()?;
                    let mut path = std::path::PathBuf::new();
                    for _ in root.strip_prefix(base).ok()?.components() {
                        path.push("..");
                    }
                    Some(path.join(suffix))
                })
                .unwrap_or_else(|| std::path::PathBuf::from(file.file_name().unwrap_or_default()))
        } else {
            file.strip_prefix(&ws.root_dir).unwrap_or(file).to_owned()
        };
        let mut symbols = Vec::new();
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
                    Some((i + 1, text.strip_prefix(' ').unwrap_or(text)))
                })
                .collect();
            docs.reverse();
            docs
        };

        let mut push = |line: usize,
                        column: usize,
                        docs: Vec<(usize, &str)>,
                        id: String,
                        kind: &str,
                        local: &str,
                        parent: Option<&str>,
                        private: bool,
                        signature: String,
                        metadata: Metadata|
         -> Result<(), String> {
            let mut examples = Vec::new();
            let mut iter = docs.iter().copied();
            while let Some((start, text)) = iter.next() {
                let Some(language) = text.trim().strip_prefix("```") else {
                    continue;
                };
                let mut code = String::new();
                let mut closed = false;
                for (_, line) in iter.by_ref() {
                    if line.trim() == "```" {
                        closed = true;
                        break;
                    }
                    writeln!(code, "{line}").unwrap();
                }
                if language.trim() == "axiom" {
                    if closed {
                        examples.push(Example {
                            line: start + 1,
                            language: "axiom".into(),
                            code,
                        });
                    } else if test {
                        return Err(format!("{}:{start}: unclosed axiom fence", file.display()));
                    }
                }
            }
            symbols.push(Symbol {
                id,
                module: name.clone(),
                name: local.into(),
                path: match parent {
                    Some(owner) => format!("{name}::{owner}.{local}"),
                    None => format!("{name}::{local}"),
                },
                parent: parent.map(str::to_owned),
                kind: kind.into(),
                visibility: if private { "private" } else { "public" }.into(),
                signature,
                docs: docs
                    .into_iter()
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>()
                    .join("\n"),
                source: Source {
                    file: relative.to_string_lossy().into_owned(),
                    line,
                    column,
                },
                examples,
                metadata,
                verification: "not_checked".into(),
                related: Vec::new(),
            });
            Ok(())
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
            if private && public_only {
                continue;
            }
            let mut visible;
            let item = if public_only {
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
            let kind = kind(item);
            let base = format!("{kind}-{module_id}-{}", anchor(&symbol));
            // Distinct impl blocks may extend the same type. Method links stay independent.
            let id = match item {
                Item::Impl(i) if !i.methods.is_empty() => {
                    format!("{base}--{}", anchor(&i.methods[0].name))
                }
                _ => base.clone(),
            };

            let start = line.checked_sub(1).map_or(0, |prev| starts[prev]);
            push(
                line + 1,
                source[start..range.start].chars().count() + 1,
                docs,
                id,
                kind,
                &symbol,
                None,
                private,
                fmt::outline(module, item),
                metadata::item(item),
            )?;
            let mut method = |span: Span,
                              method_name: &str,
                              owner: &str,
                              hidden: bool,
                              signature: String,
                              metadata: Metadata|
             -> Result<(), String> {
                let line = span.line;
                let mut index = line - 1;
                let mut offset = span.start;
                if index > 0 && matches!(lines[index - 1].trim(), "pub" | "priv") {
                    index -= 1;
                    offset = index.checked_sub(1).map_or(0, |prev| starts[prev]);
                }
                let docs = comments(index, offset);

                let mid = format!("{base}-{}", anchor(method_name));
                push(
                    line,
                    span.col,
                    docs,
                    mid,
                    "method",
                    method_name,
                    Some(owner),
                    private || hidden,
                    signature,
                    metadata,
                )
            };
            match item {
                Item::Impl(i) => {
                    for m in &i.methods {
                        method(
                            m.span,
                            &m.name,
                            base_type(&i.target_ty),
                            m.is_priv,
                            fmt::format_fn_signature(m),
                            {
                                let mut meta = metadata::method(m);
                                meta.type_parameters
                                    .splice(0..0, i.type_params.iter().cloned());
                                meta
                            },
                        )?;
                    }
                }
                Item::Trait(t) => {
                    // The formatter emits one declaration per trait method in source order.
                    let outline = fmt::outline(module, item);
                    for (m, signature) in t.methods.iter().zip(outline.lines().skip(1)) {
                        method(
                            m.span,
                            &m.name,
                            &symbol,
                            false,
                            signature.trim().into(),
                            metadata::trait_method(m),
                        )?;
                    }
                }
                _ => {}
            }
        }
        result.push((name.as_str(), symbols));
    }
    Ok(result)
}
