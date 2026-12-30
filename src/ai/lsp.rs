//! Zero-dependency Language Server Protocol (LSP) server (`axiom lsp`).
//!
//! Brings Axiom's Tier 0 static safety, Tier 1 Z3 formal proofs + counterexamples,
//! Content-Addressed Semantic Graph (CSG) hover metadata, inline Z3 CodeLens badges,
//! and 1-click Auto-Fix CodeActions natively into VS Code, Cursor, Neovim, and Zed.

use crate::json::{self, esc, Value};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};

pub(crate) mod features;
pub(crate) mod hierarchy;
mod intellisense;
pub(crate) mod navigation;
#[cfg(test)]
mod tests;

use features::{
    build_code_actions, build_code_lenses, build_formatting_edits, build_hover_markdown,
    build_inlay_hints, build_publish_diagnostics, build_workspace_symbols,
};
use hierarchy::{build_incoming_calls, build_outgoing_calls, build_prepare_call_hierarchy};
use intellisense::{build_completions, build_rename_edit, build_signature_help};
use navigation::{build_definition, build_document_symbols, build_references, extract_position};

#[derive(Default)]
pub struct LspState {
    pub docs: BTreeMap<String, String>,
    pub proof_db: crate::incremental::IncrementalDb,
    pub shutdown_requested: bool,
}

pub fn run_lsp_stdio_server() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut out = stdout.lock();
    let mut state = LspState::default();

    while let Some(body) = read_lsp_frame(&mut reader) {
        let Some(message) = json::parse(&body) else {
            continue;
        };
        let replies = dispatch(&mut state, &message);
        for reply in replies {
            let header = format!("Content-Length: {}\r\n\r\n", reply.len());
            if out.write_all(header.as_bytes()).is_err()
                || out.write_all(reply.as_bytes()).is_err()
                || out.flush().is_err()
            {
                return;
            }
        }
        if message.get("method").and_then(Value::as_str) == Some("exit") {
            break;
        }
    }
}

fn read_lsp_frame<R: BufRead>(reader: &mut R) -> Option<String> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse::<usize>().ok();
        }
    }
    let len = content_length?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

/// Process a single JSON-RPC 2.0 LSP message and return 0..N outgoing JSON-RPC payloads.
pub fn handle_lsp_message(state: &mut LspState, msg: &str) -> Vec<String> {
    let Some(message) = json::parse(msg) else {
        return Vec::new();
    };
    dispatch(state, &message)
}

fn dispatch(state: &mut LspState, message: &Value) -> Vec<String> {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Vec::new();
    };
    let id = message.rpc_id();
    let params = message.get("params").unwrap_or(&Value::Null);
    let doc = params.get("textDocument").unwrap_or(&Value::Null);
    let uri = doc.get("uri").and_then(Value::as_str).unwrap_or_default();

    match method {
        "initialize" => {
            let rid = id.unwrap_or_else(|| "null".into());
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"definitionProvider\":true,\"referencesProvider\":true,\"documentSymbolProvider\":true,\"workspaceSymbolProvider\":true,\"documentFormattingProvider\":true,\"inlayHintProvider\":true,\"callHierarchyProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\"]}},\"signatureHelpProvider\":{{\"triggerCharacters\":[\"(\",\",\"]}},\"renameProvider\":true,\"codeLensProvider\":{{\"resolveProvider\":false}},\"codeActionProvider\":true}},\"serverInfo\":{{\"name\":\"axiom-lsp\",\"version\":\"1.7.0\"}}}}}}",
                rid
            )]
        }
        "initialized" => Vec::new(),
        "shutdown" => {
            state.shutdown_requested = true;
            let rid = id.unwrap_or_else(|| "null".into());
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                rid
            )]
        }
        "exit" => {
            state.shutdown_requested = true;
            Vec::new()
        }
        "textDocument/didOpen" | "textDocument/didChange" => {
            let change = if method == "textDocument/didOpen" {
                doc
            } else {
                // Full sync sends complete snapshots. Only the last one remains current.
                let Some(last) = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .and_then(|a| a.last())
                else {
                    return Vec::new();
                };
                last
            };
            let Some(text) = change.get("text").and_then(Value::as_str) else {
                return Vec::new();
            };
            if !uri.is_empty() {
                state.docs.insert(uri.to_owned(), text.to_owned());
                vec![build_publish_diagnostics(&mut state.proof_db, uri, text)]
            } else {
                Vec::new()
            }
        }
        "textDocument/codeLens" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let lenses = build_code_lenses(&text);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                lenses.join(",")
            )]
        }
        "textDocument/hover" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let line = params
                .get("position")
                .and_then(|p| p.get("line"))
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0) as usize;
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            if let Some(md) = build_hover_markdown(&text, line + 1) {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"contents\":{{\"kind\":\"markdown\",\"value\":{}}}}}}}",
                    rid,
                    esc(&md)
                )]
            } else {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    rid
                )]
            }
        }
        "textDocument/codeAction" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let line = params
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|p| p.get("line"))
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            let actions = build_code_actions(uri, &text, line as usize + 1);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                actions.join(",")
            )]
        }
        "textDocument/documentSymbol" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let symbols = build_document_symbols(&text);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                symbols.join(",")
            )]
        }
        "textDocument/formatting" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let edits = build_formatting_edits(&text);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                edits.join(",")
            )]
        }
        "textDocument/inlayHint" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let start_line0 = params
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|p| p.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let end_line0 = params
                .get("range")
                .and_then(|r| r.get("end"))
                .and_then(|p| p.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX) as usize;
            let hints = build_inlay_hints(&text, start_line0, end_line0);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                hints.join(",")
            )]
        }
        "workspace/symbol" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let query = params
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let syms = build_workspace_symbols(state, query);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                syms.join(",")
            )]
        }
        "textDocument/definition" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let (line0, char0) = extract_position(params);
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            if let Some(loc) = build_definition(state, uri, &text, line0, char0) {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                    rid, loc
                )]
            } else {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    rid
                )]
            }
        }
        "textDocument/references" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let (line0, char0) = extract_position(params);
            let include_decl = match params
                .get("context")
                .and_then(|c| c.get("includeDeclaration"))
            {
                Some(Value::Bool(b)) => *b,
                _ => true,
            };
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let refs = build_references(state, uri, &text, line0, char0, include_decl);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                refs.join(",")
            )]
        }
        "textDocument/completion" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let (line0, char0) = extract_position(params);
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let items = build_completions(state, uri, &text, line0, char0);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                items.join(",")
            )]
        }
        "textDocument/signatureHelp" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let (line0, char0) = extract_position(params);
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            if let Some(sig) = build_signature_help(&text, line0, char0) {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                    rid, sig
                )]
            } else {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    rid
                )]
            }
        }
        "textDocument/rename" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let (line0, char0) = extract_position(params);
            let new_name = params
                .get("newName")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            match build_rename_edit(uri, &text, line0, char0, new_name) {
                Ok(Some(edit)) => vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                    rid, edit
                )],
                Ok(None) => vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    rid
                )],
                Err(err_msg) => vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32602,\"message\":{}}}}}",
                    rid,
                    esc(&err_msg)
                )],
            }
        }
        "textDocument/prepareCallHierarchy" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let (line0, char0) = extract_position(params);
            let text = state.docs.get(uri).cloned().unwrap_or_default();
            let items = build_prepare_call_hierarchy(state, uri, &text, line0, char0);
            if items.is_empty() {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    rid
                )]
            } else {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                    rid,
                    items.join(",")
                )]
            }
        }
        "callHierarchy/incomingCalls" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let target_name = params
                .get("item")
                .and_then(|it| it.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let calls = build_incoming_calls(state, target_name);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                calls.join(",")
            )]
        }
        "callHierarchy/outgoingCalls" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let target_name = params
                .get("item")
                .and_then(|it| it.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let item_uri = params
                .get("item")
                .and_then(|it| it.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let calls = build_outgoing_calls(state, item_uri, target_name);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                calls.join(",")
            )]
        }
        _ => {
            if let Some(rid) = id {
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    rid
                )]
            } else {
                Vec::new()
            }
        }
    }
}
