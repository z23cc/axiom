//! Semantic navigation MCP tool handlers (`axiom_symbols`, `axiom_definition`,
//! `axiom_references`, `axiom_call_hierarchy`) backed directly by Axiom's LSP semantic engine.

use super::inputs::Location;
use crate::ai::lsp::features::build_workspace_symbols;
use crate::ai::lsp::hierarchy::{
    build_incoming_calls, build_outgoing_calls, build_prepare_call_hierarchy,
    find_fn_def_in_workspace, format_call_hierarchy_item,
};
use crate::ai::lsp::navigation::{
    build_definition, build_document_symbols, build_name_references, build_references,
    find_top_level_def_in_module, path_to_file_uri,
};
use crate::ai::lsp::LspState;
use crate::frontend::workspace::{walk_ax_files, Sources};
use crate::json::{self, esc, Value};
use crate::parser::parse_module;
use std::path::Path;

/// Build a transient `LspState` from an optional workspace `root`, optional active `file`,
/// and/or inline `source`. Returns `(state, active_uri, active_source)`.
fn build_nav_state(
    args: &Value,
    location: Option<&Location>,
) -> Result<(LspState, String, String), String> {
    let inline_source = args.get("source").and_then(Value::as_str);
    let mut lsp = LspState::default();
    if let Some(location) = location {
        let active = match location {
            Location::Draft { tx, path } => {
                // The LSP indexes virtual files as file:///..., while sessions store
                // relative import targets. Rebase both sides of every lookup together.
                let mut imports = tx.files().imports().cloned();
                if let Some(map) = &mut imports {
                    for target in map.values_mut().flat_map(|paths| paths.values_mut()) {
                        target.insert(0, '/');
                    }
                }
                lsp.draft_sources = Some(Sources::virtual_files(imports.as_ref()));
                let uri = |name: &str| path_to_file_uri(&Path::new("/").join(name));
                for (name, text) in tx.files().iter() {
                    lsp.docs.insert(uri(name), text.as_ref().clone());
                }
                uri(path)
            }
            Location::Disk { root, path, .. } => {
                for file in walk_ax_files(root)? {
                    if let Ok(text) = std::fs::read_to_string(&file) {
                        lsp.docs.insert(path_to_file_uri(&file), text);
                    }
                }
                path_to_file_uri(path)
            }
        };
        let text = location.source().to_owned();
        lsp.docs.insert(active.clone(), text.clone());
        return Ok((lsp, active, text));
    }
    if let Some(root_str) = args.get("root").and_then(Value::as_str) {
        for f in walk_ax_files(Path::new(root_str))? {
            if let Ok(text) = std::fs::read_to_string(&f) {
                lsp.docs.insert(path_to_file_uri(&f), text);
            }
        }
    }

    if let Some(file_str) = args.get("file").and_then(Value::as_str) {
        let p = Path::new(file_str);
        let uri = path_to_file_uri(p);
        let text = match inline_source {
            Some(text) => text.to_string(),
            None => std::fs::read_to_string(p)
                .map_err(|e| format!("failed to read `{file_str}`: {e}"))?,
        };
        lsp.docs.insert(uri.clone(), text.clone());
        return Ok((lsp, uri, text));
    }

    if let Some(inline_source) = inline_source {
        let uri = "file:///memory.ax".to_string();
        lsp.only_docs = lsp.docs.is_empty();
        lsp.docs.insert(uri.clone(), inline_source.to_string());
        return Ok((lsp, uri, inline_source.to_string()));
    }

    if let Some((first_uri, first_src)) = lsp.docs.iter().next() {
        let u = first_uri.clone();
        let s = first_src.clone();
        return Ok((lsp, u, s));
    }

    Err("no .ax file was found under `root`".into())
}

const NO_PLACE: &str = "provide either `symbol` or 1-indexed `line` and `col`";

fn opt_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

/// The offset of a line and a column that count from 1, as in a message of `axiom check`.
fn offset_of(src: &str, line1: usize, col1: usize) -> usize {
    let line = src.split_inclusive('\n').take(line1.saturating_sub(1));
    let start: usize = line.map(str::len).sum();
    let chars = src[start..].char_indices();
    let mut chars = chars.take_while(|(_, c)| *c != '\n');
    let column = chars.nth(col1.saturating_sub(1)).map(|(at, _)| at);
    let length = src[start..].find('\n').unwrap_or(src.len() - start);
    start + column.unwrap_or(length)
}

pub(super) fn handle_axiom_symbols(
    args: &Value,
    location: Option<&Location>,
) -> Result<String, String> {
    let (lsp, _uri, src) = build_nav_state(args, location)?;
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let syms = if location.is_some() || args.get("root").is_some() || !query.is_empty() {
        build_workspace_symbols(&lsp, query)
    } else {
        build_document_symbols(&src)
    };
    Ok(format!(
        "{{\"files_indexed\": {}, \"count\": {}, \"symbols\": [{}]}}",
        lsp.docs.len(),
        syms.len(),
        syms.join(",")
    ))
}

pub(super) fn handle_axiom_definition(
    args: &Value,
    location: Option<&Location>,
) -> Result<String, String> {
    let (lsp, uri, src) = build_nav_state(args, location)?;

    let loc = if let Some(sym) = args.get("symbol").and_then(Value::as_str) {
        let (qual, ident) = match sym.split_once('.') {
            Some((q, id)) => (Some(q), id),
            None => (None, sym),
        };
        // Check active document first, then all indexed workspace documents.
        let mut found = parse_module(&src)
            .ok()
            .and_then(|m| find_top_level_def_in_module(&uri, &src, &m, ident, qual));
        if found.is_none() {
            for (doc_uri, doc_src) in &lsp.docs {
                if doc_uri == &uri {
                    continue;
                }
                if let Ok(m) = parse_module(doc_src) {
                    if let Some(hit) =
                        find_top_level_def_in_module(doc_uri, doc_src, &m, ident, qual)
                    {
                        found = Some(hit);
                        break;
                    }
                }
            }
        }
        found
    } else if let (Some(line1), Some(col1)) = (opt_usize(args, "line"), opt_usize(args, "col")) {
        build_definition(&lsp, &uri, &src, offset_of(&src, line1, col1))
    } else {
        return Err(NO_PLACE.into());
    };

    Ok(match loc {
        Some(l) => format!("{{\"found\": true, \"location\": {}}}", l),
        None => "{\"found\": false, \"location\": null}".into(),
    })
}

pub(super) fn handle_axiom_references(
    args: &Value,
    location: Option<&Location>,
) -> Result<String, String> {
    let (lsp, uri, src) = build_nav_state(args, location)?;
    let include_decl = match args.get("include_declaration") {
        Some(Value::Bool(b)) => *b,
        _ => true,
    };

    let refs = if let (Some(line1), Some(col1)) = (opt_usize(args, "line"), opt_usize(args, "col"))
    {
        build_references(&lsp, &uri, &src, offset_of(&src, line1, col1), include_decl)
    } else if let Some(sym) = args.get("symbol").and_then(Value::as_str) {
        let ident = sym.rsplit('.').next().unwrap_or(sym);
        let decl_loc = (!include_decl)
            .then(|| {
                for (doc_uri, doc_src) in &lsp.docs {
                    if let Ok(m) = parse_module(doc_src) {
                        if let Some(hit) =
                            find_top_level_def_in_module(doc_uri, doc_src, &m, ident, None)
                        {
                            return Some(hit);
                        }
                    }
                }
                None
            })
            .flatten();
        let mut out = build_name_references(&lsp, ident);
        out.retain(|loc| decl_loc.as_ref() != Some(loc));
        out
    } else {
        return Err(NO_PLACE.into());
    };

    Ok(format!(
        "{{\"count\": {}, \"references\": [{}]}}",
        refs.len(),
        refs.join(",")
    ))
}

pub(super) fn handle_axiom_call_hierarchy(
    args: &Value,
    location: Option<&Location>,
) -> Result<String, String> {
    let (lsp, uri, src) = build_nav_state(args, location)?;

    let (item_json, target_uri, target_name) = if let Some(sym) =
        args.get("symbol").and_then(Value::as_str)
    {
        match find_fn_def_in_workspace(&lsp, &uri, sym) {
            Some((def_uri, f)) => {
                let item = format_call_hierarchy_item(&def_uri, &lsp.docs[&def_uri], &f);
                (item, def_uri, f.name)
            }
            None => {
                return Ok(format!(
                    "{{\"found\": false, \"item\": null, \"incoming\": [], \"outgoing\": [], \"error\": {}}}",
                    esc(&format!("function `{sym}` not found"))
                ));
            }
        }
    } else if let (Some(line1), Some(col1)) = (opt_usize(args, "line"), opt_usize(args, "col")) {
        let offset = offset_of(&src, line1, col1);
        let items = build_prepare_call_hierarchy(&lsp, &uri, &src, offset);
        let Some(first) = items.into_iter().next() else {
            return Ok(
                "{\"found\": false, \"item\": null, \"incoming\": [], \"outgoing\": []}".into(),
            );
        };
        let parsed = json::parse(&first).unwrap_or(Value::Null);
        let name = parsed
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let def_uri = parsed
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or(&uri)
            .to_string();
        (first, def_uri, name)
    } else {
        return Err(NO_PLACE.into());
    };

    let incoming = build_incoming_calls(&lsp, &target_name);
    let outgoing = build_outgoing_calls(&lsp, &target_uri, &target_name);
    Ok(format!(
        "{{\"found\": true, \"item\": {}, \"incoming\": [{}], \"outgoing\": [{}]}}",
        item_json,
        incoming.join(","),
        outgoing.join(",")
    ))
}
