//! Semantic navigation MCP tool handlers (`axiom_symbols`, `axiom_definition`,
//! `axiom_references`, `axiom_call_hierarchy`) backed directly by Axiom's LSP semantic engine.

use crate::ai::lsp::features::build_workspace_symbols;
use crate::ai::lsp::hierarchy::{
    build_incoming_calls, build_outgoing_calls, build_prepare_call_hierarchy,
    find_fn_def_in_workspace, format_call_hierarchy_item,
};
use crate::ai::lsp::navigation::{
    build_definition, build_document_symbols, build_references, find_top_level_def_in_module,
    format_lsp_range, path_to_file_uri,
};
use crate::ai::lsp::LspState;
use crate::json::{self, esc, Value};
use crate::lexer::{tokenize, TokenKind};
use crate::parser::parse_module;
use std::path::{Path, PathBuf};

fn collect_ax_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();
    for p in sorted {
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with('.') && name != "target" && name != "node_modules" {
                collect_ax_files(&p, out);
            }
        } else if p.extension().and_then(|e| e.to_str()) == Some("ax") {
            out.push(p);
        }
    }
}

/// Build a transient `LspState` from an optional workspace `root`, optional active `file`,
/// and/or inline `source`. Returns `(state, active_uri, active_source)`.
fn build_nav_state(
    args: &Value,
    inline_source: &str,
) -> Result<(LspState, String, String), String> {
    let mut lsp = LspState::default();
    if let Some(root_str) = args.get("root").and_then(Value::as_str) {
        let root = Path::new(root_str);
        if !root.exists() {
            return Err(format!("workspace root does not exist: {root_str}"));
        }
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.to_path_buf());
        } else {
            collect_ax_files(root, &mut files);
        }
        for f in files {
            if let Ok(text) = std::fs::read_to_string(&f) {
                lsp.docs.insert(path_to_file_uri(&f), text);
            }
        }
    }

    if let Some(file_str) = args.get("file").and_then(Value::as_str) {
        let p = Path::new(file_str);
        let uri = path_to_file_uri(p);
        let text = if !inline_source.is_empty() {
            inline_source.to_string()
        } else {
            std::fs::read_to_string(p).map_err(|e| format!("failed to read `{file_str}`: {e}"))?
        };
        lsp.docs.insert(uri.clone(), text.clone());
        return Ok((lsp, uri, text));
    }

    if !inline_source.is_empty() {
        let uri = "file:///memory.ax".to_string();
        lsp.docs.insert(uri.clone(), inline_source.to_string());
        return Ok((lsp, uri, inline_source.to_string()));
    }

    if let Some((first_uri, first_src)) = lsp.docs.iter().next() {
        let u = first_uri.clone();
        let s = first_src.clone();
        return Ok((lsp, u, s));
    }

    Err("provide either `source`, `file`, or `root`".into())
}

fn opt_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

pub(super) fn handle_axiom_symbols(args: &Value, inline_source: &str) -> String {
    let (lsp, _uri, src) = match build_nav_state(args, inline_source) {
        Ok(v) => v,
        Err(e) => return format!("{{\"error\": {}}}", esc(&e)),
    };
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if args.get("root").and_then(Value::as_str).is_some() || !query.is_empty() {
        let syms = build_workspace_symbols(&lsp, query);
        format!(
            "{{\"files_indexed\": {}, \"count\": {}, \"symbols\": [{}]}}",
            lsp.docs.len(),
            syms.len(),
            syms.join(",")
        )
    } else {
        let syms = build_document_symbols(&src);
        format!(
            "{{\"files_indexed\": {}, \"count\": {}, \"symbols\": [{}]}}",
            lsp.docs.len(),
            syms.len(),
            syms.join(",")
        )
    }
}

pub(super) fn handle_axiom_definition(args: &Value, inline_source: &str) -> String {
    let (lsp, uri, src) = match build_nav_state(args, inline_source) {
        Ok(v) => v,
        Err(e) => return format!("{{\"error\": {}}}", esc(&e)),
    };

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
        build_definition(
            &lsp,
            &uri,
            &src,
            line1.saturating_sub(1),
            col1.saturating_sub(1),
        )
    } else {
        return "{\"error\": \"provide either `symbol` or 1-indexed `line` and `col`\"}".into();
    };

    match loc {
        Some(l) => format!("{{\"found\": true, \"location\": {}}}", l),
        None => "{\"found\": false, \"location\": null}".into(),
    }
}

pub(super) fn handle_axiom_references(args: &Value, inline_source: &str) -> String {
    let (lsp, uri, src) = match build_nav_state(args, inline_source) {
        Ok(v) => v,
        Err(e) => return format!("{{\"error\": {}}}", esc(&e)),
    };
    let include_decl = match args.get("include_declaration") {
        Some(Value::Bool(b)) => *b,
        _ => true,
    };

    let refs = if let (Some(line1), Some(col1)) = (opt_usize(args, "line"), opt_usize(args, "col"))
    {
        build_references(
            &lsp,
            &uri,
            &src,
            line1.saturating_sub(1),
            col1.saturating_sub(1),
            include_decl,
        )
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
        let mut out = Vec::new();
        for (doc_uri, doc_src) in &lsp.docs {
            if let Ok(toks) = tokenize(doc_src) {
                for tok in toks {
                    if let TokenKind::Ident(ref s) = tok.kind {
                        if s == ident {
                            let loc = format!(
                                "{{\"uri\":{},\"range\":{}}}",
                                esc(doc_uri),
                                format_lsp_range(tok.span.line, tok.span.col, ident.len())
                            );
                            if decl_loc.as_deref() != Some(loc.as_str()) {
                                out.push(loc);
                            }
                        }
                    }
                }
            }
        }
        out
    } else {
        return "{\"error\": \"provide either `symbol` or 1-indexed `line` and `col`\"}".into();
    };

    format!(
        "{{\"count\": {}, \"references\": [{}]}}",
        refs.len(),
        refs.join(",")
    )
}

pub(super) fn handle_axiom_call_hierarchy(args: &Value, inline_source: &str) -> String {
    let (lsp, uri, src) = match build_nav_state(args, inline_source) {
        Ok(v) => v,
        Err(e) => return format!("{{\"error\": {}}}", esc(&e)),
    };

    let (item_json, target_uri, target_name) = if let Some(sym) =
        args.get("symbol").and_then(Value::as_str)
    {
        match find_fn_def_in_workspace(&lsp, &uri, sym) {
            Some((def_uri, f)) => {
                let item = format_call_hierarchy_item(&def_uri, &f);
                (item, def_uri, f.name)
            }
            None => {
                return format!(
                    "{{\"found\": false, \"item\": null, \"incoming\": [], \"outgoing\": [], \"error\": {}}}",
                    esc(&format!("function `{sym}` not found"))
                );
            }
        }
    } else if let (Some(line1), Some(col1)) = (opt_usize(args, "line"), opt_usize(args, "col")) {
        let items = build_prepare_call_hierarchy(
            &lsp,
            &uri,
            &src,
            line1.saturating_sub(1),
            col1.saturating_sub(1),
        );
        let Some(first) = items.into_iter().next() else {
            return "{\"found\": false, \"item\": null, \"incoming\": [], \"outgoing\": []}".into();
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
        return "{\"error\": \"provide either `symbol` or 1-indexed `line` and `col`\"}".into();
    };

    let incoming = build_incoming_calls(&lsp, &target_name);
    let outgoing = build_outgoing_calls(&lsp, &target_uri, &target_name);
    format!(
        "{{\"found\": true, \"item\": {}, \"incoming\": [{}], \"outgoing\": [{}]}}",
        item_json,
        incoming.join(","),
        outgoing.join(",")
    )
}
