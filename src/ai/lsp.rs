//! Zero-dependency Language Server Protocol (LSP) server (`axiom lsp`).
//!
//! Brings Axiom's Tier 0 static safety, Tier 1 Z3 formal proofs + counterexamples,
//! Content-Addressed Semantic Graph (CSG) hover metadata, inline Z3 CodeLens badges,
//! and 1-click Auto-Fix CodeActions natively into VS Code, Cursor, Neovim, and Zed.

use crate::acp;
use crate::ast::{Block, FnDef, Item, Module, Param, Span, Stmt};
use crate::autofix::auto_fix_source;
use crate::fmt;
use crate::json::{self, esc, Value};
use crate::lexer::{tokenize, TokenKind};
use crate::oracle::explain_module_perf;
use crate::parser::parse_module;
use crate::smt::VerifyStatus;
use crate::synth::synth_from_spec;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};

#[derive(Default)]
pub struct LspState {
    pub docs: BTreeMap<String, String>,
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
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"definitionProvider\":true,\"referencesProvider\":true,\"documentSymbolProvider\":true,\"workspaceSymbolProvider\":true,\"documentFormattingProvider\":true,\"inlayHintProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\"]}},\"signatureHelpProvider\":{{\"triggerCharacters\":[\"(\",\",\"]}},\"renameProvider\":true,\"codeLensProvider\":{{\"resolveProvider\":false}},\"codeActionProvider\":true}},\"serverInfo\":{{\"name\":\"axiom-lsp\",\"version\":\"1.7.0\"}}}}}}",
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
                vec![build_publish_diagnostics(uri, text)]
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
            let actions = build_code_actions(uri, &text);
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

fn build_publish_diagnostics(uri: &str, src: &str) -> String {
    let mut diags: Vec<String> = Vec::new();
    match acp::analyze_source(src) {
        Err(e) => {
            diags.push(format!(
                "{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":0,\"character\":1}}}},\"severity\":1,\"source\":\"axiom-parser\",\"message\":{}}}",
                esc(&e)
            ));
        }
        Ok(rep) => {
            for d in &rep.tier0.diagnostics {
                let l = d.line.saturating_sub(1);
                let c = d.col.saturating_sub(1);
                let msg = format!("[{}] {}", d.code, d.message);
                diags.push(format!(
                    "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":1,\"source\":\"axiom-tier0\",\"code\":{},\"message\":{}}}",
                    l, c, l, c + 1, esc(&d.code), esc(&msg)
                ));
            }
            let fn_lines = collect_fn_lines(src);
            for v in &rep.tier1 {
                if v.status == VerifyStatus::ProofFailed {
                    let l = fn_lines
                        .get(&v.fn_name)
                        .copied()
                        .unwrap_or(1)
                        .saturating_sub(1);
                    let ce = v
                        .counterexample
                        .as_ref()
                        .map(|c| {
                            let assigns: Vec<String> = c
                                .values
                                .iter()
                                .map(|(k, val)| format!("{}={}", k, val))
                                .collect();
                            format!(" [counterexample: {}]", assigns.join(", "))
                        })
                        .unwrap_or_default();
                    let note = v.note.as_deref().unwrap_or("proof obligation violated");
                    let msg = format!("Z3 ProofFailed for `{}`: {}{}", v.fn_name, note, ce);
                    diags.push(format!(
                        "{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":80}}}},\"severity\":1,\"source\":\"axiom-z3\",\"message\":{}}}",
                        l, l, esc(&msg)
                    ));
                }
            }
        }
    }
    format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":{},\"diagnostics\":[{}]}}}}",
        esc(uri),
        diags.join(",")
    )
}

fn build_code_lenses(src: &str) -> Vec<String> {
    let mut lenses = Vec::new();
    let Ok(m) = parse_module(src) else {
        return lenses;
    };
    let rep = acp::analyze_module(&m);
    let perf = explain_module_perf(&m);
    let perf_map: BTreeMap<String, Vec<String>> = perf
        .functions
        .into_iter()
        .map(|f| (f.fn_name, f.optimizations_fired))
        .collect();
    let fn_lines = collect_fn_lines(src);
    for v in &rep.tier1 {
        let l = fn_lines
            .get(&v.fn_name)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1);
        let hash = rep
            .csg
            .nodes
            .get(&v.fn_name)
            .map(|n| n.hash.as_str())
            .unwrap_or("0000");
        let perf_suffix = perf_map
            .get(&v.fn_name)
            .filter(|hits| !hits.is_empty())
            .map(|hits| format!(" | ⚡ {}", hits.join(", ")))
            .unwrap_or_default();
        let title = match v.status {
            VerifyStatus::Proven => format!(
                "✓ Z3 Proven ({}/{} obligations) | CSG #{}{}",
                v.obligations_proven, v.obligations_checked, hash, perf_suffix
            ),
            VerifyStatus::ProofFailed => format!(
                "✗ Z3 ProofFailed ({}) — Quick Fix available{}",
                v.note.as_deref().unwrap_or("counterexample"),
                perf_suffix
            ),
            VerifyStatus::FallbackSim => {
                format!("~ Tier-2 Sim Fallback | CSG #{}{}", hash, perf_suffix)
            }
            VerifyStatus::Unchecked => format!("○ Unchecked | CSG #{}{}", hash, perf_suffix),
        };
        lenses.push(format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":1}}}},\"command\":{{\"title\":{},\"command\":\"axiom.inspect\",\"arguments\":[{}]}}}}",
            l, l, esc(&title), esc(&v.fn_name)
        ));
    }
    lenses
}

fn build_hover_markdown(src: &str, target_line_1based: usize) -> Option<String> {
    let m = parse_module(src).ok()?;
    // First check if hovering directly on a Z3 Refinement Type declaration!
    for item in &m.items {
        if let Item::TypeAlias(td) = item {
            if td.span.line == target_line_1based {
                return Some(format!(
                    "```axiom\n{}\n```\n\n**Z3 Refinement Type**: `{}` refines `{}` with compile-time invariant `{}`",
                    fmt::format_item(item),
                    td.name,
                    td.base_ty.display(),
                    fmt::format_expr(&td.predicate)
                ));
            }
        }
    }
    let rep = acp::analyze_module(&m);
    let perf = explain_module_perf(&m);
    let mut best_fn = None;
    for item in &m.items {
        if let Item::Fn(f) = item {
            if f.span.line <= target_line_1based {
                best_fn = Some(f);
            }
        }
    }
    let f = best_fn?;
    let sig = fmt::format_fn_signature(f);
    let hash = rep
        .csg
        .nodes
        .get(&f.name)
        .map(|n| n.hash.as_str())
        .unwrap_or("0000");
    let z3 = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == f.name)
        .map(|v| {
            format!(
                "`{}` ({})",
                v.status.badge(),
                v.note.as_deref().unwrap_or("")
            )
        })
        .unwrap_or_else(|| "`Unchecked`".into());
    let mut extra = String::new();
    if let Some(pi) = perf.functions.iter().find(|x| x.fn_name == f.name) {
        if !pi.optimizations_fired.is_empty() {
            extra.push_str(&format!(
                "  \n**Performance Oracle**: ⚡ {}",
                pi.optimizations_fired.join(" · ")
            ));
        }
    }
    for item in &m.items {
        if let Item::TypeAlias(td) = item {
            let referenced =
                f.params.iter().any(|p| p.ty.display() == td.name) || f.ret_ty.display() == td.name;
            if referenced {
                extra.push_str(&format!(
                    "  \n**Refinement Type `{}`**: `{} where {}`",
                    td.name,
                    td.base_ty.display(),
                    fmt::format_expr(&td.predicate)
                ));
            }
        }
    }
    Some(format!(
        "```axiom\n{}\n```\n\n**CSG Hash**: `{}#{}`  \n**Z3 Verification**: {}{}",
        sig, f.name, hash, z3, extra
    ))
}

fn build_code_actions(uri: &str, src: &str) -> Vec<String> {
    let mut actions = Vec::new();
    let line_count = src.lines().count() + 1;
    if src.contains('?') {
        if let Ok(srep) = synth_from_spec(src) {
            if !srep.synthesized_fns.is_empty() && srep.synthesized_source != src {
                let title = format!(
                    "✨ Synthesize ?synth via Z3 ({} fn(s))",
                    srep.synthesized_fns.len()
                );
                actions.push(format!(
                    "{{\"title\":{},\"kind\":\"quickfix\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
                    esc(&title),
                    esc(uri),
                    line_count,
                    esc(&srep.synthesized_source)
                ));
            }
        }
    }
    if let Ok(rep) = auto_fix_source(src) {
        if !rep.applied_fixes.is_empty() && rep.fixed_source != src {
            let title = format!("Axiom Auto-Fix ({} repair(s))", rep.applied_fixes.len());
            actions.push(format!(
                "{{\"title\":{},\"kind\":\"quickfix\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
                esc(&title),
                esc(uri),
                line_count,
                esc(&rep.fixed_source)
            ));
        }
    }
    actions
}

fn build_formatting_edits(src: &str) -> Vec<String> {
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let formatted = fmt::format_module(&m);
    if formatted == src {
        return Vec::new();
    }
    let line_count = src.lines().count() + 1;
    vec![format!(
        "{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}",
        line_count,
        esc(&formatted)
    )]
}

fn infer_inlay_expr_ty(m: &Module, e: &crate::ast::Expr) -> Option<String> {
    use crate::ast::Expr;
    match e {
        Expr::IntLit(_, _) => Some("u64".into()),
        Expr::FloatLit(_, _) => Some("f64".into()),
        Expr::BoolLit(_, _) => Some("bool".into()),
        Expr::StrLit(_, _) => Some("str".into()),
        Expr::StructLit { name, .. } => Some(name.clone()),
        Expr::VariantLit { typestate, .. } => Some(typestate.clone()),
        Expr::Call { callee, .. } => m.items.iter().find_map(|it| match it {
            Item::Fn(f) if f.name == *callee => Some(f.ret_ty.display()),
            Item::ExternFn(ef) if ef.name == *callee => Some(ef.ret_ty.display()),
            _ => None,
        }),
        Expr::MethodCall {
            receiver, method, ..
        } => match (receiver.as_str(), method.as_str()) {
            ("Vec", "new") => Some("Vec".into()),
            ("Vec", "new_f64") => Some("Vec<f64>".into()),
            ("Vec", "new_str") => Some("Vec<str>".into()),
            ("Map", "new") => Some("Map".into()),
            ("Map", "new_str") | ("StrMap", "new") => Some("StrMap".into()),
            ("Bytes", "new" | "from_str") => Some("Bytes".into()),
            ("Tokenizer", "new") => Some("Tokenizer".into()),
            ("Json", "parse") => Some("JsonDoc".into()),
            ("Clock", "now" | "elapsed_us")
            | ("Time", "now_ms" | "now_ns")
            | ("Rand", "next_u64") => Some("u64".into()),
            ("Fs", "read_text") => Some("Tainted<str>".into()),
            ("Fs", "write_text") => Some("bool".into()),
            _ => m.items.iter().find_map(|it| match it {
                Item::Impl(im) if im.target_ty == *receiver => im
                    .methods
                    .iter()
                    .find(|mf| mf.name == *method)
                    .map(|mf| mf.ret_ty.display()),
                _ => None,
            }),
        },
        _ => None,
    }
}

fn collect_inlay_hints_block(
    m: &Module,
    src_lines: &[&str],
    blk: &Block,
    start_line1: usize,
    end_line1: usize,
    out: &mut Vec<String>,
) {
    for st in &blk.stmts {
        match st {
            Stmt::Let {
                name,
                ty: None,
                value,
                span,
                ..
            } => {
                if span.line >= start_line1 && span.line <= end_line1 {
                    if let Some(inferred) = infer_inlay_expr_ty(m, value) {
                        if let Some(line_txt) = src_lines.get(span.line.saturating_sub(1)) {
                            if let Some(pos) = line_txt.find(name.as_str()) {
                                let char_after = pos + name.len();
                                out.push(format!(
                                    "{{\"position\":{{\"line\":{},\"character\":{}}},\"label\":{},\"kind\":1,\"paddingLeft\":false,\"paddingRight\":true}}",
                                    span.line.saturating_sub(1),
                                    char_after,
                                    esc(&format!(": {inferred}"))
                                ));
                            }
                        }
                    }
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_inlay_hints_block(m, src_lines, then_blk, start_line1, end_line1, out);
                if let Some(eb) = else_blk {
                    collect_inlay_hints_block(m, src_lines, eb, start_line1, end_line1, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                collect_inlay_hints_block(m, src_lines, body, start_line1, end_line1, out);
            }
            _ => {}
        }
    }
}

fn build_inlay_hints(src: &str, start_line0: usize, end_line0: usize) -> Vec<String> {
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let lines: Vec<&str> = src.lines().collect();
    let lo = start_line0.saturating_add(1);
    let hi = end_line0.saturating_add(1);
    let mut hints = Vec::new();
    for item in &m.items {
        match item {
            Item::Fn(f) => collect_inlay_hints_block(&m, &lines, &f.body, lo, hi, &mut hints),
            Item::Impl(im) => {
                for mf in &im.methods {
                    collect_inlay_hints_block(&m, &lines, &mf.body, lo, hi, &mut hints);
                }
            }
            _ => {}
        }
    }
    hints
}

fn build_workspace_symbols(state: &LspState, query: &str) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let mut docs: BTreeMap<String, String> = state.docs.clone();
    let open_uris: Vec<(String, String)> = state
        .docs
        .iter()
        .map(|(u, s)| (u.clone(), s.clone()))
        .collect();
    for (uri, src) in open_uris {
        if let Ok(m) = parse_module(&src) {
            for (other_uri, other_src) in collect_workspace_docs(state, &uri, &m) {
                docs.entry(other_uri).or_insert(other_src);
            }
        }
    }

    let mut out = Vec::new();
    for (uri, src) in docs {
        let Ok(m) = parse_module(&src) else {
            continue;
        };
        let mut push_sym = |name: &str, kind: u8, span: Span, container: Option<&str>| {
            if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                return;
            }
            let loc = format!(
                "{{\"uri\":{},\"range\":{}}}",
                esc(&uri),
                format_lsp_range(span.line, span.col, name.len())
            );
            let cname = container.unwrap_or(&m.name);
            out.push(format!(
                "{{\"name\":{},\"kind\":{},\"location\":{},\"containerName\":{}}}",
                esc(name),
                kind,
                loc,
                esc(cname)
            ));
        };
        for item in &m.items {
            match item {
                Item::Fn(f) => push_sym(&f.name, 12, f.span, None),
                Item::ExternFn(ef) => push_sym(&ef.name, 12, ef.span, None),
                Item::Struct(s) => push_sym(&s.name, 23, s.span, None),
                Item::Table(t) => push_sym(&t.name, 23, t.span, None),
                Item::Typestate(ts) => push_sym(&ts.name, 10, ts.span, None),
                Item::Effect(e) => push_sym(&e.name, 11, e.span, None),
                Item::Impl(im) => {
                    for mf in &im.methods {
                        push_sym(&mf.name, 6, mf.span, Some(&im.target_ty));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn collect_fn_lines(src: &str) -> BTreeMap<String, usize> {
    let mut map = BTreeMap::new();
    if let Ok(m) = parse_module(src) {
        for item in &m.items {
            if let Item::Fn(f) = item {
                map.insert(f.name.clone(), f.span.line);
            }
        }
    }
    map
}

fn extract_position(params: &Value) -> (usize, usize) {
    let pos = params.get("position").unwrap_or(&Value::Null);
    let line0 = pos
        .get("line")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0) as usize;
    let char0 = pos
        .get("character")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0) as usize;
    (line0, char0)
}

fn format_lsp_range(line1: usize, col1: usize, len: usize) -> String {
    let l = line1.saturating_sub(1);
    let c = col1.saturating_sub(1);
    format!(
        "{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}",
        l,
        c,
        l,
        c + len.max(1)
    )
}

fn format_doc_symbol(
    name: &str,
    detail: &str,
    kind: u8,
    span: Span,
    children: &[String],
) -> String {
    let range = format_lsp_range(span.line, span.col, name.len());
    format!(
        "{{\"name\":{},\"detail\":{},\"kind\":{},\"range\":{},\"selectionRange\":{},\"children\":[{}]}}",
        esc(name),
        esc(detail),
        kind,
        range,
        range,
        children.join(",")
    )
}

fn build_document_symbols(src: &str) -> Vec<String> {
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let mut syms = Vec::new();
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                syms.push(format_doc_symbol(
                    &f.name,
                    &fmt::format_fn_signature(f),
                    12,
                    f.span,
                    &[],
                ));
            }
            Item::ExternFn(ef) => {
                let ps: Vec<String> = ef
                    .params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, p.ty.display()))
                    .collect();
                let detail = format!(
                    "extern fn {}({}) -> {}",
                    ef.name,
                    ps.join(", "),
                    ef.ret_ty.display()
                );
                syms.push(format_doc_symbol(&ef.name, &detail, 12, ef.span, &[]));
            }
            Item::Struct(s) => {
                let children: Vec<String> = s
                    .fields
                    .iter()
                    .map(|fd| format_doc_symbol(&fd.name, &fd.ty.display(), 8, fd.span, &[]))
                    .collect();
                syms.push(format_doc_symbol(&s.name, "struct", 23, s.span, &children));
            }
            Item::Table(t) => {
                let children: Vec<String> = t
                    .fields
                    .iter()
                    .map(|fd| format_doc_symbol(&fd.name, &fd.ty.display(), 8, fd.span, &[]))
                    .collect();
                let detail = if t.durable { "durable table" } else { "table" };
                syms.push(format_doc_symbol(&t.name, detail, 23, t.span, &children));
            }
            Item::Typestate(ts) => {
                let children: Vec<String> = ts
                    .variants
                    .iter()
                    .map(|v| format_doc_symbol(&v.name, &ts.name, 22, v.span, &[]))
                    .collect();
                syms.push(format_doc_symbol(
                    &ts.name,
                    "typestate",
                    10,
                    ts.span,
                    &children,
                ));
            }
            Item::Effect(e) => {
                let children: Vec<String> = e
                    .ops
                    .iter()
                    .map(|op| format_doc_symbol(&op.name, &op.ret_ty.display(), 6, op.span, &[]))
                    .collect();
                syms.push(format_doc_symbol(&e.name, "effect", 11, e.span, &children));
            }
            Item::Trait(tr) => {
                let children: Vec<String> = tr
                    .methods
                    .iter()
                    .map(|ms| format_doc_symbol(&ms.name, &ms.ret_ty.display(), 6, ms.span, &[]))
                    .collect();
                syms.push(format_doc_symbol(&tr.name, "trait", 11, tr.span, &children));
            }
            Item::Impl(im) => {
                let label = if im.trait_name.is_empty() {
                    format!("impl {}", im.target_ty)
                } else {
                    format!("impl {} for {}", im.trait_name, im.target_ty)
                };
                let children: Vec<String> = im
                    .methods
                    .iter()
                    .map(|mf| {
                        format_doc_symbol(&mf.name, &fmt::format_fn_signature(mf), 6, mf.span, &[])
                    })
                    .collect();
                syms.push(format_doc_symbol(
                    &label,
                    &im.target_ty,
                    5,
                    im.span,
                    &children,
                ));
            }
            Item::TypeAlias(ta) => {
                let detail = format!(
                    "{} where {}",
                    ta.base_ty.display(),
                    fmt::format_expr(&ta.predicate)
                );
                syms.push(format_doc_symbol(&ta.name, &detail, 26, ta.span, &[]));
            }
            Item::Test(t) => {
                syms.push(format_doc_symbol(
                    &format!("test {}", t.name),
                    "test",
                    12,
                    t.span,
                    &[],
                ));
            }
        }
    }
    syms
}

fn ident_at_position(src: &str, line0: usize, char0: usize) -> Option<(String, Option<String>)> {
    let line_str = src.lines().nth(line0)?;
    let bytes = line_str.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut idx = char0.min(bytes.len().saturating_sub(1));
    if !is_id(bytes[idx]) {
        if idx > 0 && is_id(bytes[idx - 1]) {
            idx -= 1;
        } else {
            return None;
        }
    }
    let mut start = idx;
    while start > 0 && is_id(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_id(bytes[end]) {
        end += 1;
    }
    let ident = std::str::from_utf8(&bytes[start..end]).ok()?.to_string();
    // Capture optional `Receiver.` qualifier immediately before `ident`
    let qualifier = if start >= 2 && bytes[start - 1] == b'.' {
        let mut qend = start - 1;
        while qend > 0 && bytes[qend - 1].is_ascii_whitespace() {
            qend -= 1;
        }
        let mut qstart = qend;
        while qstart > 0 && is_id(bytes[qstart - 1]) {
            qstart -= 1;
        }
        if qstart < qend {
            std::str::from_utf8(&bytes[qstart..qend])
                .ok()
                .map(str::to_string)
        } else {
            None
        }
    } else {
        None
    };
    Some((ident, qualifier))
}

fn find_ident_token_col(src: &str, line1: usize, name: &str) -> usize {
    if let Ok(toks) = tokenize(src) {
        for tok in toks {
            if tok.span.line == line1 {
                if let TokenKind::Ident(ref s) = tok.kind {
                    if s == name {
                        return tok.span.col;
                    }
                }
            }
        }
    }
    1
}

fn collect_local_lets(blk: &Block, target_line1: usize, out: &mut Vec<(String, Span)>) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { name, span, .. } if span.line <= target_line1 => {
                out.push((name.clone(), *span));
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_local_lets(then_blk, target_line1, out);
                if let Some(eb) = else_blk {
                    collect_local_lets(eb, target_line1, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                collect_local_lets(body, target_line1, out);
            }
            _ => {}
        }
    }
}

fn enclosing_fn(m: &Module, line1: usize) -> Option<&FnDef> {
    let mut best: Option<&FnDef> = None;
    for item in &m.items {
        match item {
            Item::Fn(f) if f.span.line <= line1 => {
                if best.is_none_or(|b| f.span.line >= b.span.line) {
                    best = Some(f);
                }
            }
            Item::Impl(im) => {
                for mf in &im.methods {
                    if mf.span.line <= line1 && best.is_none_or(|b| mf.span.line >= b.span.line) {
                        best = Some(mf);
                    }
                }
            }
            _ => {}
        }
    }
    best
}

fn find_local_def_span(f: &FnDef, name: &str, line1: usize) -> Option<Span> {
    let mut lets = Vec::new();
    collect_local_lets(&f.body, line1, &mut lets);
    if let Some((_, sp)) = lets.into_iter().rev().find(|(n, _)| n == name) {
        return Some(sp);
    }
    f.params.iter().find(|p| p.name == name).map(|p| p.span)
}

fn file_uri_to_path(uri: &str) -> Option<std::path::PathBuf> {
    uri.strip_prefix("file://").map(std::path::PathBuf::from)
}

fn path_to_file_uri(p: &std::path::Path) -> String {
    format!("file://{}", p.to_string_lossy())
}

/// Collect workspace documents related to `uri`: other open `state.docs` plus imported sibling `.ax` files.
fn collect_workspace_docs(state: &LspState, uri: &str, m: &Module) -> Vec<(String, String)> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (u, text) in &state.docs {
        if u != uri {
            out.insert(u.clone(), text.clone());
        }
    }
    if let Some(path) = file_uri_to_path(uri) {
        if let Some(dir) = path.parent() {
            for imp in &m.imports {
                let candidate = dir.join(format!("{imp}.ax"));
                if candidate.is_file() {
                    let c_uri = path_to_file_uri(&candidate);
                    if c_uri != uri && !out.contains_key(&c_uri) {
                        if let Ok(text) = std::fs::read_to_string(&candidate) {
                            out.insert(c_uri, text);
                        }
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

fn find_top_level_def_in_module(
    uri: &str,
    src: &str,
    m: &Module,
    ident: &str,
    qualifier: Option<&str>,
) -> Option<String> {
    if let Some(qual) = qualifier {
        for item in &m.items {
            match item {
                Item::Impl(im) if im.target_ty == qual => {
                    if let Some(mf) = im.methods.iter().find(|mf| mf.name == ident) {
                        let col = find_ident_token_col(src, mf.span.line, &mf.name);
                        return Some(format!(
                            "{{\"uri\":{},\"range\":{}}}",
                            esc(uri),
                            format_lsp_range(mf.span.line, col, mf.name.len())
                        ));
                    }
                }
                Item::Effect(e) if e.name == qual => {
                    if let Some(op) = e.ops.iter().find(|o| o.name == ident) {
                        let col = find_ident_token_col(src, op.span.line, &op.name);
                        return Some(format!(
                            "{{\"uri\":{},\"range\":{}}}",
                            esc(uri),
                            format_lsp_range(op.span.line, col, op.name.len())
                        ));
                    }
                }
                Item::Typestate(ts) if ts.name == qual => {
                    if let Some(v) = ts.variants.iter().find(|v| v.name == ident) {
                        let col = find_ident_token_col(src, v.span.line, &v.name);
                        return Some(format!(
                            "{{\"uri\":{},\"range\":{}}}",
                            esc(uri),
                            format_lsp_range(v.span.line, col, v.name.len())
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    for item in &m.items {
        let found: Option<Span> = match item {
            Item::Fn(f) if f.name == ident => Some(f.span),
            Item::ExternFn(ef) if ef.name == ident => Some(ef.span),
            Item::Struct(s) if s.name == ident => Some(s.span),
            Item::Table(t) if t.name == ident => Some(t.span),
            Item::Typestate(ts) if ts.name == ident => Some(ts.span),
            Item::Effect(e) if e.name == ident => Some(e.span),
            Item::Trait(tr) if tr.name == ident => Some(tr.span),
            Item::TypeAlias(ta) if ta.name == ident => Some(ta.span),
            _ => None,
        };
        if let Some(sp) = found {
            let col = find_ident_token_col(src, sp.line, ident);
            return Some(format!(
                "{{\"uri\":{},\"range\":{}}}",
                esc(uri),
                format_lsp_range(sp.line, col, ident.len())
            ));
        }
    }
    if qualifier.is_some() {
        for item in &m.items {
            if let Item::Impl(im) = item {
                if let Some(mf) = im.methods.iter().find(|mf| mf.name == ident) {
                    let col = find_ident_token_col(src, mf.span.line, &mf.name);
                    return Some(format!(
                        "{{\"uri\":{},\"range\":{}}}",
                        esc(uri),
                        format_lsp_range(mf.span.line, col, mf.name.len())
                    ));
                }
            }
        }
    }
    None
}

fn build_definition(
    state: &LspState,
    uri: &str,
    src: &str,
    line0: usize,
    char0: usize,
) -> Option<String> {
    let (ident, qualifier) = ident_at_position(src, line0, char0)?;
    let m = parse_module(src).ok()?;
    let line1 = line0 + 1;

    // 1. Local variable / parameter inside the enclosing function
    if qualifier.is_none() {
        if let Some(f) = enclosing_fn(&m, line1) {
            if let Some(sp) = find_local_def_span(f, &ident, line1) {
                let col = find_ident_token_col(src, sp.line, &ident);
                return Some(format!(
                    "{{\"uri\":{},\"range\":{}}}",
                    esc(uri),
                    format_lsp_range(sp.line, col, ident.len())
                ));
            }
        }
    }

    // 2. Current module declarations (qualified and unqualified)
    if let Some(loc) = find_top_level_def_in_module(uri, src, &m, &ident, qualifier.as_deref()) {
        return Some(loc);
    }

    // 3. Cross-file workspace / imported sibling modules
    for (other_uri, other_src) in collect_workspace_docs(state, uri, &m) {
        if let Ok(other_m) = parse_module(&other_src) {
            if let Some(loc) = find_top_level_def_in_module(
                &other_uri,
                &other_src,
                &other_m,
                &ident,
                qualifier.as_deref(),
            ) {
                return Some(loc);
            }
        }
    }
    None
}

fn build_references(
    state: &LspState,
    uri: &str,
    src: &str,
    line0: usize,
    char0: usize,
    include_decl: bool,
) -> Vec<String> {
    let Some((ident, _)) = ident_at_position(src, line0, char0) else {
        return Vec::new();
    };
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let line1 = line0 + 1;
    let local_scope: Option<(usize, usize, Span)> = enclosing_fn(&m, line1).and_then(|f| {
        let sp = find_local_def_span(f, &ident, line1)?;
        Some((f.span.line, next_item_line(&m, f.span.line), sp))
    });

    let mut out = Vec::new();
    let collect_in_doc = |doc_uri: &str,
                          doc_src: &str,
                          line_bounds: Option<(usize, usize)>,
                          skip_line: Option<usize>,
                          acc: &mut Vec<String>| {
        if let Ok(toks) = tokenize(doc_src) {
            for tok in toks {
                if let TokenKind::Ident(ref s) = tok.kind {
                    if s != &ident {
                        continue;
                    }
                    if let Some((lo, hi)) = line_bounds {
                        if tok.span.line < lo || tok.span.line >= hi {
                            continue;
                        }
                    }
                    if skip_line == Some(tok.span.line) {
                        continue;
                    }
                    acc.push(format!(
                        "{{\"uri\":{},\"range\":{}}}",
                        esc(doc_uri),
                        format_lsp_range(tok.span.line, tok.span.col, ident.len())
                    ));
                }
            }
        }
    };

    if let Some((lo, hi, decl_sp)) = local_scope {
        let skip = (!include_decl).then_some(decl_sp.line);
        collect_in_doc(uri, src, Some((lo, hi)), skip, &mut out);
        return out;
    }

    let decl_loc = (!include_decl)
        .then(|| find_top_level_def_in_module(uri, src, &m, &ident, None))
        .flatten();
    collect_in_doc(uri, src, None, None, &mut out);
    for (other_uri, other_src) in collect_workspace_docs(state, uri, &m) {
        collect_in_doc(&other_uri, &other_src, None, None, &mut out);
    }
    if let Some(ref dloc) = decl_loc {
        out.retain(|loc| loc != dloc);
    }
    out
}

fn completion_item(label: &str, kind: u8, detail: &str) -> String {
    format!(
        "{{\"label\":{},\"kind\":{},\"detail\":{}}}",
        esc(label),
        kind,
        esc(detail)
    )
}

fn stdlib_member_completions(recv: &str) -> Vec<(&'static str, u8, &'static str)> {
    match recv {
        "Vec" => vec![
            ("new", 2, "fn Vec.new() -> Vec"),
            ("new_f64", 2, "fn Vec.new_f64() -> Vec<f64>"),
            ("new_str", 2, "fn Vec.new_str() -> Vec<str>"),
            ("push", 2, "fn push(mut self, val)"),
            ("pop", 2, "fn pop(mut self) -> u64"),
            ("get", 2, "fn get(self, idx: u64)"),
            ("set", 2, "fn set(mut self, idx: u64, val)"),
            ("len", 2, "fn len(self) -> u64"),
            ("sum", 2, "fn sum(self) -> u64"),
        ],
        "Map" | "StrMap" => vec![
            ("new", 2, "fn Map.new() -> Map"),
            ("new_str", 2, "fn Map.new_str() -> StrMap"),
            ("set", 2, "fn set(mut self, key, val)"),
            ("get", 2, "fn get(self, key)"),
            ("has", 2, "fn has(self, key) -> bool"),
            ("remove", 2, "fn remove(mut self, key) -> bool"),
            ("len", 2, "fn len(self) -> u64"),
        ],
        "Str" => vec![
            ("len", 2, "fn Str.len(s: str) -> u64"),
            ("eq", 2, "fn Str.eq(a: str, b: str) -> bool"),
            ("contains", 2, "fn Str.contains(s: str, sub: str) -> bool"),
            ("concat", 2, "fn Str.concat(a: str, b: str) -> str"),
            (
                "slice",
                2,
                "fn Str.slice(s: str, start: u64, end: u64) -> str",
            ),
            ("byte_at", 2, "fn Str.byte_at(s: str, idx: u64) -> u64"),
            ("trim", 2, "fn Str.trim(s: str) -> str"),
            (
                "starts_with",
                2,
                "fn Str.starts_with(s: str, pfx: str) -> bool",
            ),
            ("ends_with", 2, "fn Str.ends_with(s: str, sfx: str) -> bool"),
            (
                "replace",
                2,
                "fn Str.replace(s: str, from: str, to: str) -> str",
            ),
            ("to_u64", 2, "fn Str.to_u64(s: str) -> u64"),
        ],
        "Bytes" => vec![
            ("new", 2, "fn Bytes.new() -> Bytes"),
            ("from_str", 2, "fn Bytes.from_str(s: str) -> Bytes"),
            ("push", 2, "fn push(mut self, b: u64) -> unit"),
            ("get", 2, "fn get(self, i: u64) -> u64"),
            ("set", 2, "fn set(mut self, i: u64, b: u64) -> unit"),
            ("len", 2, "fn len(self) -> u64"),
            ("slice", 2, "fn slice(self, start: u64, end: u64) -> Bytes"),
            ("eq", 2, "fn eq(self, other: Bytes) -> bool"),
            (
                "starts_with",
                2,
                "fn starts_with(self, prefix: Bytes) -> bool",
            ),
            (
                "find_byte",
                2,
                "fn find_byte(self, target: u64, from: u64) -> i64",
            ),
        ],
        "Tokenizer" => vec![
            ("new", 2, "fn Tokenizer.new() -> Tokenizer"),
            ("add_token", 2, "fn add_token(mut self, piece: str) -> u64"),
            ("vocab_size", 2, "fn vocab_size(self) -> u64"),
            ("encode", 2, "fn encode(self, text: str) -> Vec"),
            ("decode", 2, "fn decode(self, ids: Vec) -> str"),
        ],
        "Clock" => vec![
            ("now", 2, "fn Clock.now() -> u64"),
            ("elapsed_us", 2, "fn Clock.elapsed_us() -> u64"),
        ],
        "Time" => vec![
            ("now_ms", 2, "fn Time.now_ms() -> u64"),
            ("now_ns", 2, "fn Time.now_ns() -> u64"),
        ],
        "Rand" => vec![("next_u64", 2, "fn Rand.next_u64() -> u64")],
        "Fs" => vec![
            ("read_text", 2, "fn Fs.read_text(path: str) -> Tainted<str>"),
            (
                "write_text",
                2,
                "fn Fs.write_text(path: str, content: str) -> bool",
            ),
        ],
        "Mem" => vec![
            ("live_allocs", 2, "fn Mem.live_allocs() -> u64"),
            ("freed_allocs", 2, "fn Mem.freed_allocs() -> u64"),
        ],
        "Json" => vec![
            ("parse", 2, "fn Json.parse(s: str) -> JsonDoc"),
            ("get_u64", 2, "fn Json.get_u64(s: str, key: str) -> u64"),
            ("get_str", 2, "fn Json.get_str(s: str, key: str) -> str"),
        ],
        "Console" => vec![("print", 2, "fn Console.print(...)")],
        _ => Vec::new(),
    }
}

fn infer_var_type_name(m: &Module, f: &FnDef, var: &str, line1: usize) -> Option<String> {
    if var == "self" {
        for item in &m.items {
            if let Item::Impl(im) = item {
                if im.methods.iter().any(|mf| mf.span == f.span) {
                    return Some(im.target_ty.clone());
                }
            }
        }
    }
    for p in &f.params {
        if p.name == var {
            return Some(p.ty.display());
        }
    }
    let mut found = None;
    for st in &f.body.stmts {
        if let Stmt::Let {
            name,
            ty,
            value,
            span,
            ..
        } = st
        {
            if name == var && span.line <= line1 {
                if let Some(t) = ty {
                    found = Some(t.display());
                } else if let crate::ast::Expr::StructLit { name: sn, .. } = value {
                    found = Some(sn.clone());
                } else if let crate::ast::Expr::MethodCall { receiver, .. } = value {
                    found = Some(receiver.clone());
                }
            }
        }
    }
    found
}

fn build_completions(
    state: &LspState,
    uri: &str,
    src: &str,
    line0: usize,
    char0: usize,
) -> Vec<String> {
    let line_str = src.lines().nth(line0).unwrap_or("");
    let prefix_slice = line_str
        .get(..char0.min(line_str.len()))
        .unwrap_or(line_str);
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = prefix_slice.as_bytes();
    let mut pstart = bytes.len();
    while pstart > 0 && is_id(bytes[pstart - 1]) {
        pstart -= 1;
    }
    let typed_prefix = &prefix_slice[pstart..];
    let dot_receiver = if pstart > 0 && bytes[pstart - 1] == b'.' {
        let mut rend = pstart - 1;
        while rend > 0 && bytes[rend - 1].is_ascii_whitespace() {
            rend -= 1;
        }
        let mut rstart = rend;
        while rstart > 0 && is_id(bytes[rstart - 1]) {
            rstart -= 1;
        }
        (rstart < rend).then(|| prefix_slice[rstart..rend].to_string())
    } else {
        None
    };

    // Parse current module (if currently mid-edit on `p.`, strip trailing `.` to keep AST valid)
    let m_opt = parse_module(src).ok().or_else(|| {
        let mut lines: Vec<String> = src.lines().map(str::to_string).collect();
        if let Some(l) = lines.get_mut(line0) {
            *l = String::new();
        }
        parse_module(&lines.join("\n")).ok()
    });

    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut items: Vec<String> = Vec::new();
    let mut push_item = |label: &str, kind: u8, detail: &str| {
        if !typed_prefix.is_empty() && !label.starts_with(typed_prefix) {
            return;
        }
        if seen.insert(label.to_string()) {
            items.push(completion_item(label, kind, detail));
        }
    };

    if let Some(recv) = dot_receiver {
        let resolved_ty = m_opt
            .as_ref()
            .and_then(|m| {
                enclosing_fn(m, line0 + 1).and_then(|f| infer_var_type_name(m, f, &recv, line0 + 1))
            })
            .unwrap_or_else(|| recv.clone());
        let base_ty = resolved_ty.split('<').next().unwrap_or(&resolved_ty);

        for (label, kind, detail) in stdlib_member_completions(base_ty) {
            push_item(label, kind, detail);
        }
        if let Some(ref m) = m_opt {
            let mut all_mods = vec![m.clone()];
            for (_, osrc) in collect_workspace_docs(state, uri, m) {
                if let Ok(om) = parse_module(&osrc) {
                    all_mods.push(om);
                }
            }
            for md in &all_mods {
                for item in &md.items {
                    match item {
                        Item::Struct(s) if s.name == resolved_ty || s.name == base_ty => {
                            for fd in &s.fields {
                                push_item(&fd.name, 5, &fd.ty.display());
                            }
                        }
                        Item::Impl(im)
                            if im.target_ty == resolved_ty || im.target_ty == base_ty =>
                        {
                            for mf in &im.methods {
                                push_item(&mf.name, 2, &fmt::format_fn_signature(mf));
                            }
                        }
                        Item::Typestate(ts) if ts.name == recv => {
                            for v in &ts.variants {
                                push_item(&v.name, 20, &format!("{}.{}", ts.name, v.name));
                            }
                        }
                        Item::Effect(e) if e.name == recv => {
                            for op in &e.ops {
                                push_item(&op.name, 2, &op.ret_ty.display());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        return items;
    }

    // General identifier completion: locals, module & imported symbols, builtins
    if let Some(ref m) = m_opt {
        if let Some(f) = enclosing_fn(m, line0 + 1) {
            for p in &f.params {
                push_item(&p.name, 6, &p.ty.display());
            }
            let mut lets = Vec::new();
            collect_local_lets(&f.body, line0 + 1, &mut lets);
            for (name, _) in lets {
                push_item(&name, 6, "local");
            }
        }
        let mut all_mods = vec![m.clone()];
        for (_, osrc) in collect_workspace_docs(state, uri, m) {
            if let Ok(om) = parse_module(&osrc) {
                all_mods.push(om);
            }
        }
        for md in &all_mods {
            for item in &md.items {
                match item {
                    Item::Fn(f) => push_item(&f.name, 3, &fmt::format_fn_signature(f)),
                    Item::ExternFn(ef) => push_item(&ef.name, 3, &format!("extern fn {}", ef.name)),
                    Item::Struct(s) => push_item(&s.name, 22, "struct"),
                    Item::Table(t) => push_item(&t.name, 22, "table"),
                    Item::Typestate(ts) => push_item(&ts.name, 13, "typestate"),
                    Item::Effect(e) => push_item(&e.name, 8, "effect"),
                    Item::Trait(tr) => push_item(&tr.name, 8, "trait"),
                    Item::TypeAlias(ta) => push_item(&ta.name, 25, &ta.base_ty.display()),
                    _ => {}
                }
            }
        }
    }
    for (name, detail) in [
        ("Vec", "builtin container"),
        ("Map", "builtin map"),
        ("Str", "builtin string module"),
        ("Bytes", "std_bytes buffer"),
        ("Tokenizer", "std_tokenizer"),
        ("Clock", "Clock effect"),
        ("Rand", "Rand effect"),
        ("Time", "Time module"),
        ("Fs", "Fs effect"),
        ("Mem", "Mem telemetry"),
        ("Json", "Json module"),
        ("Console", "Console effect"),
    ] {
        push_item(name, 9, detail);
    }
    items
}

fn find_call_context(
    src: &str,
    line0: usize,
    char0: usize,
) -> Option<(Option<String>, String, usize)> {
    let mut byte_off = 0usize;
    for (idx, line) in src.split_inclusive('\n').enumerate() {
        if idx == line0 {
            let line_no_nl = line.trim_end_matches(&['\r', '\n'][..]);
            byte_off += char0.min(line_no_nl.len());
            break;
        }
        byte_off += line.len();
    }
    let prefix = src.get(..byte_off)?.as_bytes();
    let mut depth = 0i32;
    let mut active_param = 0usize;
    let mut in_str = false;
    let mut open_pos = None;
    let mut i = prefix.len();
    while i > 0 {
        i -= 1;
        let b = prefix[i];
        if b == b'"' && (i == 0 || prefix[i - 1] != b'\\') {
            in_str = !in_str;
            continue;
        }
        if in_str {
            continue;
        }
        match b {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    open_pos = Some(i);
                    break;
                }
                depth -= 1;
            }
            b',' if depth == 0 => active_param += 1,
            _ => {}
        }
    }
    let mut end = open_pos?;
    while end > 0 && prefix[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut start = end;
    while start > 0 && is_id(prefix[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    let callee = std::str::from_utf8(&prefix[start..end]).ok()?.to_string();
    let mut qual = None;
    if start >= 2 && prefix[start - 1] == b'.' {
        let mut qend = start - 1;
        while qend > 0 && prefix[qend - 1].is_ascii_whitespace() {
            qend -= 1;
        }
        let mut qstart = qend;
        while qstart > 0 && is_id(prefix[qstart - 1]) {
            qstart -= 1;
        }
        if qstart < qend {
            qual = std::str::from_utf8(&prefix[qstart..qend])
                .ok()
                .map(str::to_string);
        }
    }
    Some((qual, callee, active_param))
}

fn format_param_label(p: &Param) -> String {
    let mode = match p.mode {
        crate::ast::ParamMode::Read => "",
        crate::ast::ParamMode::Mut => "mut ",
        crate::ast::ParamMode::Take => "take ",
    };
    format!("{}{}: {}", mode, p.name, p.ty.display())
}

fn build_signature_help(src: &str, line0: usize, char0: usize) -> Option<String> {
    let (qual, callee, active_param) = find_call_context(src, line0, char0)?;
    let m = parse_module(src).ok()?;

    let mut found: Option<(String, Vec<String>)> = None;
    if let Some(ref q) = qual {
        for item in &m.items {
            match item {
                Item::Impl(im) if im.target_ty == *q => {
                    if let Some(mf) = im.methods.iter().find(|mf| mf.name == callee) {
                        let params: Vec<String> = mf
                            .params
                            .iter()
                            .filter(|p| p.name != "self")
                            .map(format_param_label)
                            .collect();
                        let label = format!(
                            "fn {}.{}({}) -> {}",
                            im.target_ty,
                            mf.name,
                            params.join(", "),
                            mf.ret_ty.display()
                        );
                        found = Some((label, params));
                        break;
                    }
                }
                Item::Effect(e) if e.name == *q => {
                    if let Some(op) = e.ops.iter().find(|o| o.name == callee) {
                        let params: Vec<String> =
                            op.params.iter().map(format_param_label).collect();
                        let label = format!(
                            "{}.{}({}) -> {}",
                            e.name,
                            op.name,
                            params.join(", "),
                            op.ret_ty.display()
                        );
                        found = Some((label, params));
                        break;
                    }
                }
                _ => {}
            }
        }
        if found.is_none() {
            for item in &m.items {
                if let Item::Impl(im) = item {
                    if let Some(mf) = im.methods.iter().find(|mf| mf.name == callee) {
                        let params: Vec<String> = mf
                            .params
                            .iter()
                            .filter(|p| p.name != "self")
                            .map(format_param_label)
                            .collect();
                        let label = format!(
                            "fn {}.{}({}) -> {}",
                            im.target_ty,
                            mf.name,
                            params.join(", "),
                            mf.ret_ty.display()
                        );
                        found = Some((label, params));
                        break;
                    }
                }
            }
        }
    } else {
        for item in &m.items {
            match item {
                Item::Fn(f) if f.name == callee => {
                    let params: Vec<String> = f.params.iter().map(format_param_label).collect();
                    found = Some((fmt::format_fn_signature(f), params));
                    break;
                }
                Item::ExternFn(ef) if ef.name == callee => {
                    let params: Vec<String> = ef.params.iter().map(format_param_label).collect();
                    let label = format!(
                        "extern fn {}({}) -> {}",
                        ef.name,
                        params.join(", "),
                        ef.ret_ty.display()
                    );
                    found = Some((label, params));
                    break;
                }
                _ => {}
            }
        }
    }

    let (label, params) = found?;
    let clamped_param = if params.is_empty() {
        0
    } else {
        active_param.min(params.len() - 1)
    };
    let param_objs: Vec<String> = params
        .iter()
        .map(|p| format!("{{\"label\":{}}}", esc(p)))
        .collect();
    Some(format!(
        "{{\"signatures\":[{{\"label\":{},\"parameters\":[{}]}}],\"activeSignature\":0,\"activeParameter\":{}}}",
        esc(&label),
        param_objs.join(","),
        clamped_param
    ))
}

fn is_reserved_or_builtin(name: &str) -> bool {
    matches!(
        name,
        "self"
            | "Self"
            | "u64"
            | "i64"
            | "f64"
            | "bool"
            | "str"
            | "unit"
            | "Ptr"
            | "pub"
            | "priv"
            | "trait"
            | "impl"
            | "type"
            | "where"
            | "par_for"
            | "parallel"
            | "spawn"
            | "arena"
            | "comptime"
            | "decreases"
            | "Vec"
            | "Map"
            | "StrMap"
            | "Channel"
            | "Tensor"
            | "Str"
            | "Bytes"
            | "Tokenizer"
            | "Console"
            | "Clock"
            | "Rand"
            | "Time"
            | "Mem"
            | "Fs"
            | "Io"
            | "Net"
            | "Json"
            | "JsonDoc"
            | "HttpRouter"
            | "Gguf"
            | "KvCache"
    )
}

fn is_valid_rename_ident(name: &str) -> bool {
    if name.is_empty() || is_reserved_or_builtin(name) {
        return false;
    }
    let Ok(toks) = tokenize(name) else {
        return false;
    };
    let non_eof: Vec<_> = toks
        .into_iter()
        .filter(|t| t.kind != TokenKind::Eof)
        .collect();
    non_eof.len() == 1 && matches!(&non_eof[0].kind, TokenKind::Ident(s) if s == name)
}

fn next_item_line(m: &Module, after_line1: usize) -> usize {
    let mut next = usize::MAX;
    for item in &m.items {
        let line = match item {
            Item::Fn(f) => f.span.line,
            Item::ExternFn(ef) => ef.span.line,
            Item::Struct(s) => s.span.line,
            Item::Table(t) => t.span.line,
            Item::Typestate(ts) => ts.span.line,
            Item::Effect(e) => e.span.line,
            Item::Trait(tr) => tr.span.line,
            Item::Impl(im) => im.span.line,
            Item::TypeAlias(ta) => ta.span.line,
            Item::Test(t) => t.span.line,
        };
        if line > after_line1 && line < next {
            next = line;
        }
        if let Item::Impl(im) = item {
            for mf in &im.methods {
                if mf.span.line > after_line1 && mf.span.line < next {
                    next = mf.span.line;
                }
            }
        }
    }
    next
}

fn build_rename_edit(
    uri: &str,
    src: &str,
    line0: usize,
    char0: usize,
    new_name: &str,
) -> Result<Option<String>, String> {
    if !is_valid_rename_ident(new_name) {
        return Err(format!(
            "invalid rename identifier '{}': must be a non-reserved Axiom identifier",
            new_name
        ));
    }
    let Some((ident, _qualifier)) = ident_at_position(src, line0, char0) else {
        return Ok(None);
    };
    if is_reserved_or_builtin(&ident) {
        return Err(format!(
            "cannot rename reserved keyword or builtin '{}'",
            ident
        ));
    }
    let Ok(m) = parse_module(src) else {
        return Ok(None);
    };
    let line1 = line0 + 1;
    let scope_lines: Option<(usize, usize)> = enclosing_fn(&m, line1)
        .filter(|f| find_local_def_span(f, &ident, line1).is_some())
        .map(|f| (f.span.line, next_item_line(&m, f.span.line)));

    let Ok(toks) = tokenize(src) else {
        return Ok(None);
    };
    let mut edits = Vec::new();
    for tok in toks {
        if let TokenKind::Ident(ref s) = tok.kind {
            if s != &ident {
                continue;
            }
            if let Some((lo, hi)) = scope_lines {
                if tok.span.line < lo || tok.span.line >= hi {
                    continue;
                }
            }
            edits.push(format!(
                "{{\"range\":{},\"newText\":{}}}",
                format_lsp_range(tok.span.line, tok.span.col, ident.len()),
                esc(new_name)
            ));
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "{{\"changes\":{{{}:[{}]}}}}",
        esc(uri),
        edits.join(",")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"module lsp_demo

struct Point {
    x: u64,
    y: u64,
}

impl Point {
    fn sum(self, bias: u64) -> u64 {
        self.x + self.y + bias
    }
}

fn add_scaled(val: u64, scale: u64) -> u64 {
    let doubled: u64 = val * 2;
    // val in comment must not be renamed
    let msg: str = "val";
    doubled + scale
}

fn main() -> u64 {
    let p = Point { x: 3, y: 4 };
    add_scaled(p.sum(1), 5)
}
"#;

    #[test]
    fn lsp_capabilities_document_symbol_definition_signature_help_and_rename() {
        let mut st = LspState::default();
        let uri = "file:///demo.ax";

        let init = handle_lsp_message(
            &mut st,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        );
        assert_eq!(init.len(), 1);
        assert!(
            init[0].contains("\"definitionProvider\":true"),
            "{}",
            init[0]
        );
        assert!(
            init[0].contains("\"documentSymbolProvider\":true"),
            "{}",
            init[0]
        );
        assert!(init[0].contains("\"signatureHelpProvider\""), "{}", init[0]);
        assert!(init[0].contains("\"renameProvider\":true"), "{}", init[0]);

        let open = format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
            esc(uri),
            esc(SAMPLE)
        );
        let _ = handle_lsp_message(&mut st, &open);

        // 1. documentSymbol
        let syms = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"textDocument/documentSymbol\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
                esc(uri)
            ),
        );
        let sym_json = &syms[0];
        assert!(
            sym_json.contains("\"name\":\"Point\"")
                && sym_json.contains("\"name\":\"add_scaled\"")
                && sym_json.contains("\"name\":\"sum\"")
                && sym_json.contains("\"name\":\"main\""),
            "{sym_json}"
        );

        // 2. definition: `add_scaled` call at line 22 (0-based), col 6 -> jumps to fn add_scaled (line 13, 0-based)
        let def_fn = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":22,\"character\":6}}}}}}",
                esc(uri)
            ),
        );
        assert!(
            def_fn[0].contains("\"line\":13"),
            "expected fn add_scaled definition at 0-based line 13: {}",
            def_fn[0]
        );

        // 3. definition: local `doubled` use at line 17 -> jumps to let doubled at line 14
        let def_local = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":17,\"character\":6}}}}}}",
                esc(uri)
            ),
        );
        assert!(
            def_local[0].contains("\"line\":14"),
            "expected local `doubled` definition at 0-based line 14: {}",
            def_local[0]
        );

        // 4. signatureHelp: second argument of `add_scaled(p.sum(1), 5)` at line 22, character 26
        let sig = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"textDocument/signatureHelp\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":22,\"character\":26}}}}}}",
                esc(uri)
            ),
        );
        assert!(
            sig[0].contains("add_scaled")
                && sig[0].contains("scale: u64")
                && sig[0].contains("\"activeParameter\":1"),
            "{}",
            sig[0]
        );

        // 5. rename: local param `val` at line 13 -> edits ONLY lines 13 and 14 (NOT comment/string!)
        let ren = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"textDocument/rename\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":15}},\"newName\":\"input\"}}}}",
                esc(uri)
            ),
        );
        assert!(
            ren[0].contains("\"line\":13")
                && ren[0].contains("\"line\":14")
                && !ren[0].contains("\"line\":15")
                && !ren[0].contains("\"line\":16")
                && ren[0].contains("\"newText\":\"input\""),
            "{}",
            ren[0]
        );

        // 6. rename rejects reserved keywords
        let bad_ren = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"textDocument/rename\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":15}},\"newName\":\"while\"}}}}",
                esc(uri)
            ),
        );
        assert!(
            bad_ren[0].contains("\"error\"") && bad_ren[0].contains("-32602"),
            "{}",
            bad_ren[0]
        );

        // 7. textDocument/references (local `val` finds 2 refs, skips comment/string)
        let refs = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"textDocument/references\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":15}},\"context\":{{\"includeDeclaration\":true}}}}}}",
                esc(uri)
            ),
        );
        assert!(
            refs[0].contains("\"line\":13")
                && refs[0].contains("\"line\":14")
                && !refs[0].contains("\"line\":15"),
            "{}",
            refs[0]
        );

        // 8. textDocument/completion after `p.` resolves Point fields (`x`, `y`) and impl method (`sum`)
        let comp = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"textDocument/completion\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":22,\"character\":17}}}}}}",
                esc(uri)
            ),
        );
        assert!(
            comp[0].contains("\"label\":\"sum\"")
                && comp[0].contains("\"label\":\"x\"")
                && comp[0].contains("\"label\":\"y\""),
            "{}",
            comp[0]
        );

        // 9. Cross-file workspace definition (`import helper;` -> jumps to helper.ax!)
        let dir = std::env::temp_dir().join(format!("axiom-lsp-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let helper_path = dir.join("helper.ax");
        let main_path = dir.join("main.ax");
        std::fs::write(
            &helper_path,
            "module helper\npub fn magic(n: u64) -> u64 { n + 1 }\n",
        )
        .unwrap();
        let main_src = "module app\nimport helper;\nfn main() -> u64 { magic(41) }\n";
        std::fs::write(&main_path, main_src).unwrap();
        let main_uri = path_to_file_uri(&main_path);
        let helper_uri = path_to_file_uri(&helper_path);
        let _ = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
                esc(&main_uri),
                esc(main_src)
            ),
        );
        let ws_def = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":2,\"character\":21}}}}}}",
                esc(&main_uri)
            ),
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            ws_def[0].contains(&helper_uri) && ws_def[0].contains("\"line\":1"),
            "expected cross-file jump to helper.ax: {}",
            ws_def[0]
        );

        // 10. textDocument/inlayHint infers `: Point` on `let p = Point { x: 3, y: 4 };`
        let hints = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"textDocument/inlayHint\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":30,\"character\":0}}}}}}}}",
                esc(uri)
            ),
        );
        assert!(
            hints[0].contains("\": Point\""),
            "expected inferred `: Point` inlay hint: {}",
            hints[0]
        );

        // 11. textDocument/formatting returns canonical formatted TextEdit on messy source
        let messy_uri = "file:///messy.ax";
        let messy_src = "module m\nfn f(a:u64)->u64{a+1}\n";
        let _ = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
                esc(messy_uri),
                esc(messy_src)
            ),
        );
        let fmt_edits = handle_lsp_message(
            &mut st,
            &format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"textDocument/formatting\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
                esc(messy_uri)
            ),
        );
        assert!(
            fmt_edits[0].contains("fn f(a: u64) -> u64"),
            "expected canonical formatting edit: {}",
            fmt_edits[0]
        );

        // 12. workspace/symbol finds symbols across open documents by substring query
        let ws_syms = handle_lsp_message(
            &mut st,
            r#"{"jsonrpc":"2.0","id":13,"method":"workspace/symbol","params":{"query":"add_sc"}}"#,
        );
        assert!(
            ws_syms[0].contains("\"name\":\"add_scaled\"") && ws_syms[0].contains(uri),
            "expected workspace symbol match for `add_scaled`: {}",
            ws_syms[0]
        );
    }
}
