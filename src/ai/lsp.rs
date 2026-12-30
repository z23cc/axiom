//! Zero-dependency Language Server Protocol (LSP) server (`axiom lsp`).
//!
//! Brings Axiom's Tier 0 static safety, Tier 1 Z3 formal proofs + counterexamples,
//! Content-Addressed Semantic Graph (CSG) hover metadata, inline Z3 CodeLens badges,
//! and 1-click Auto-Fix CodeActions natively into VS Code, Cursor, Neovim, and Zed.

use crate::frontend::workspace::{canonical, LoadError, LoadedWorkspace, Sources};
use crate::json::{self, esc, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub(crate) mod features;
pub(crate) mod hierarchy;
mod intellisense;
mod names;
pub(crate) mod navigation;
pub(crate) mod position;
#[cfg(test)]
mod tests;

use features::{
    build_code_actions, build_code_lenses, build_diagnostics, build_formatting_edits,
    build_hover_markdown, build_inlay_hints, build_workspace_symbols,
};
use hierarchy::{build_incoming_calls, build_outgoing_calls, build_prepare_call_hierarchy};
use intellisense::{build_completions, build_signature_help};
use navigation::{
    build_definition, build_document_symbols, build_references, file_uri_to_path, path_to_file_uri,
};
use position::LineIndex;

#[derive(Default)]
pub struct LspState {
    /// The text of each open document, by the URI that the client uses.
    pub docs: BTreeMap<String, String>,
    pub proof_db: crate::incremental::IncrementalDb,
    pub shutdown_requested: bool,
    /// The folders that the client has open.
    roots: Vec<PathBuf>,
    /// No file is read, because the request gives the whole text.
    pub(crate) only_docs: bool,
    /// The last diagnostics of each document, with the files behind them if it could be loaded.
    published: BTreeMap<String, (Option<BTreeSet<PathBuf>>, String)>,
}

impl LspState {
    fn path_of(&self, uri: &str) -> PathBuf {
        canonical(&file_uri_to_path(uri).unwrap_or_else(|| PathBuf::from(uri)))
    }

    /// The URI of a file as the client writes it, which can go through a symbolic link.
    fn uri_of(&self, path: &Path) -> String {
        if let Some(open) = self.docs.keys().find(|uri| self.path_of(uri) == path) {
            return open.clone();
        }
        let docs = self.docs.keys().filter_map(|uri| file_uri_to_path(uri));
        let folders = docs.filter_map(|doc| Some(doc.parent()?.to_path_buf()));
        let inside = folders.chain(self.roots.clone()).filter_map(|folder| {
            let rest = path.strip_prefix(canonical(&folder)).ok()?;
            Some((rest.components().count(), folder.join(rest)))
        });
        let nearest = inside.min().map(|(_, path)| path);
        path_to_file_uri(&nearest.unwrap_or_else(|| path.to_path_buf()))
    }

    fn sources(&self) -> Sources {
        let mut sources = if self.only_docs {
            Sources::default()
        } else {
            Sources::disk()
        };
        for (uri, text) in &self.docs {
            sources.insert(&self.path_of(uri), text.clone());
        }
        sources
    }

    /// The program that starts at the open document `uri`, with everything it imports.
    fn load(&self, uri: &str) -> Option<Result<LoadedWorkspace, LoadError>> {
        self.docs.get(uri)?;
        Some(self.sources().load(&self.path_of(uri)))
    }

    /// The message with the diagnostics of `uri`, and whether the client has not seen them yet.
    fn publish(&mut self, uri: &str) -> (String, bool) {
        let loaded = self.load(uri);
        let old = self.published.remove(uri);
        let mut diagnostics = Vec::new();
        if let (Some(loaded), Some(text)) = (&loaded, self.docs.get(uri)) {
            let path = self.path_of(uri);
            diagnostics = build_diagnostics(&mut self.proof_db, &path, text, loaded);
        }
        let message = format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":{},\"diagnostics\":[{}]}}}}",
            esc(uri),
            diagnostics.join(",")
        );
        let new = old.is_none_or(|(_, seen)| seen != message);
        if let Some(loaded) = loaded {
            let paths = |ws: LoadedWorkspace| ws.files.into_values().map(|(path, ..)| path);
            let files = loaded.ok().map(|ws| paths(ws).collect());
            self.published
                .insert(uri.to_owned(), (files, message.clone()));
        }
        (message, new)
    }

    /// The diagnostics of `uri`, whose text changed, and of each open document that may see it.
    fn changed(&mut self, uri: &str) -> Vec<String> {
        let path = self.path_of(uri);
        // An import can find a new file before the one that it found until now.
        let saved = path.is_file();
        let sees = |other: &&String| match self.published.get(*other) {
            Some((Some(files), _)) => !saved || files.contains(&path),
            _ => true,
        };
        let others = self.docs.keys().filter(|other| *other != uri);
        let others: Vec<String> = others.filter(sees).cloned().collect();
        let mut messages = vec![self.publish(uri).0];
        for other in others {
            let (message, new) = self.publish(&other);
            messages.extend(new.then_some(message));
        }
        messages
    }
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
    let params = message.get("params").unwrap_or(&Value::Null);
    let Some(id) = message.rpc_id() else {
        return notification(state, method, params);
    };
    let reply = match request(state, method, params) {
        Ok(result) => format!("\"result\":{result}"),
        Err((code, message)) => {
            format!(
                "\"error\":{{\"code\":{code},\"message\":{}}}",
                esc(&message)
            )
        }
    };
    vec![format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},{reply}}}")]
}

fn at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, key| value.get(key))
}

fn text_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    at(value, path)?.as_str()
}

fn position_at(params: &Value, path: &[&str]) -> Option<(usize, usize)> {
    let position = at(params, path)?;
    let number = |key| usize::try_from(position.get(key)?.as_u64()?).ok();
    Some((number("line")?, number("character")?))
}

fn notification(state: &mut LspState, method: &str, params: &Value) -> Vec<String> {
    let uri = text_at(params, &["textDocument", "uri"]);
    let (uri, text) = match (method, uri) {
        ("exit", _) => {
            state.shutdown_requested = true;
            return Vec::new();
        }
        ("textDocument/didOpen", Some(uri)) => (uri, text_at(params, &["textDocument", "text"])),
        ("textDocument/didChange", Some(uri)) => {
            // Full sync sends complete snapshots. Only the last one remains current.
            let changes = params.get("contentChanges").and_then(Value::as_array);
            let last = changes.and_then(|all| all.last());
            (uri, last.and_then(|last| text_at(last, &["text"])))
        }
        ("textDocument/didClose", Some(uri)) => {
            state.docs.remove(uri);
            return state.changed(uri);
        }
        _ => return Vec::new(),
    };
    let Some(text) = text else {
        return Vec::new();
    };
    state.docs.insert(uri.to_owned(), text.to_owned());
    state.changed(uri)
}

const CAPABILITIES: &str = r#"{"textDocumentSync":1,"hoverProvider":true,"definitionProvider":true,"referencesProvider":true,"documentSymbolProvider":true,"workspaceSymbolProvider":true,"documentFormattingProvider":true,"inlayHintProvider":true,"callHierarchyProvider":true,"completionProvider":{"triggerCharacters":["."]},"signatureHelpProvider":{"triggerCharacters":["(",","]},"renameProvider":true,"codeLensProvider":{"resolveProvider":false},"codeActionProvider":true}"#;

const INVALID_PARAMS: i32 = -32602;
const METHOD_NOT_FOUND: i32 = -32601;

/// The result of a request as JSON, or a code and a message.
fn request(state: &mut LspState, method: &str, params: &Value) -> Result<String, (i32, String)> {
    let list = |items: Vec<String>| Ok(format!("[{}]", items.join(",")));
    let or_null = |item: Option<String>| Ok(item.unwrap_or_else(|| "null".into()));
    match method {
        "initialize" => {
            let folders = params.get("workspaceFolders").and_then(Value::as_array);
            let folders = folders.into_iter().flatten();
            let folders = folders.filter_map(|folder| text_at(folder, &["uri"]));
            let root = text_at(params, &["rootUri"]);
            state.roots = folders.chain(root).filter_map(file_uri_to_path).collect();
            return Ok(format!(
                "{{\"capabilities\":{CAPABILITIES},\"serverInfo\":{{\"name\":\"axiom-lsp\",\"version\":\"1.7.0\"}}}}"
            ));
        }
        "shutdown" => {
            state.shutdown_requested = true;
            return Ok("null".into());
        }
        "workspace/symbol" => {
            let query = text_at(params, &["query"]).unwrap_or_default();
            return list(build_workspace_symbols(state, query));
        }
        "callHierarchy/incomingCalls" => {
            let name = text_at(params, &["item", "name"]).unwrap_or_default();
            return list(build_incoming_calls(state, name));
        }
        "callHierarchy/outgoingCalls" => {
            let name = text_at(params, &["item", "name"]).unwrap_or_default();
            let uri = text_at(params, &["item", "uri"]).unwrap_or_default();
            return list(build_outgoing_calls(state, uri, name));
        }
        "textDocument/codeLens"
        | "textDocument/codeAction"
        | "textDocument/documentSymbol"
        | "textDocument/formatting"
        | "textDocument/inlayHint"
        | "textDocument/hover"
        | "textDocument/definition"
        | "textDocument/references"
        | "textDocument/completion"
        | "textDocument/signatureHelp"
        | "textDocument/rename"
        | "textDocument/prepareCallHierarchy" => {}
        _ => return Err((METHOD_NOT_FOUND, format!("unknown method '{method}'"))),
    }

    let uri = text_at(params, &["textDocument", "uri"]).unwrap_or_default();
    let Some(text) = state.docs.get(uri).map(String::as_str) else {
        return Ok("null".into());
    };
    let line = |end: &str| position_at(params, &["range", end]).map(|(line, _)| line);
    match method {
        "textDocument/codeLens" => return list(build_code_lenses(state, uri)),
        "textDocument/codeAction" => {
            let line = line("start").unwrap_or(0);
            return list(build_code_actions(uri, text, line + 1));
        }
        "textDocument/documentSymbol" => return list(build_document_symbols(text)),
        "textDocument/formatting" => return list(build_formatting_edits(text)),
        "textDocument/inlayHint" => {
            let (start, end) = (line("start").unwrap_or(0), line("end"));
            return list(build_inlay_hints(
                state,
                uri,
                start,
                end.unwrap_or(usize::MAX),
            ));
        }
        _ => {}
    }

    let Some((line, character)) = position_at(params, &["position"]) else {
        return Err((INVALID_PARAMS, "the request has no position".into()));
    };
    let offset = LineIndex::new(text).offset(line, character);
    match method {
        "textDocument/hover" => or_null(build_hover_markdown(state, uri, line + 1).map(|md| {
            format!(
                "{{\"contents\":{{\"kind\":\"markdown\",\"value\":{}}}}}",
                esc(&md)
            )
        })),
        "textDocument/definition" => or_null(build_definition(state, uri, text, offset)),
        "textDocument/references" => {
            let declaration = at(params, &["context", "includeDeclaration"]);
            let with_declaration = declaration != Some(&Value::Bool(false));
            list(build_references(state, uri, text, offset, with_declaration))
        }
        "textDocument/completion" => list(build_completions(state, uri, text, offset)),
        "textDocument/signatureHelp" => or_null(build_signature_help(text, offset)),
        "textDocument/rename" => {
            let new_name = text_at(params, &["newName"]).unwrap_or_default();
            or_null(names::rename(state, uri, offset, new_name).map_err(|e| (INVALID_PARAMS, e))?)
        }
        _ => {
            let items = build_prepare_call_hierarchy(state, uri, text, offset);
            or_null((!items.is_empty()).then(|| format!("[{}]", items.join(","))))
        }
    }
}
