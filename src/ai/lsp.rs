//! Zero-dependency Language Server Protocol (LSP) server (`axiom lsp`).
//!
//! Brings Axiom's Tier 0 static safety, Tier 1 Z3 formal proofs + counterexamples,
//! Content-Addressed Semantic Graph (CSG) hover metadata, inline Z3 CodeLens badges,
//! and 1-click Auto-Fix CodeActions natively into VS Code, Cursor, Neovim, and Zed.

use crate::acp;
use crate::ast::Item;
use crate::autofix::auto_fix_source;
use crate::fmt;
use crate::json::esc;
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
        let replies = handle_lsp_message(&mut state, &body);
        for reply in replies {
            let header = format!("Content-Length: {}\r\n\r\n", reply.len());
            if out.write_all(header.as_bytes()).is_err()
                || out.write_all(reply.as_bytes()).is_err()
                || out.flush().is_err()
            {
                return;
            }
        }
        if state.shutdown_requested && body.contains("\"method\":\"exit\"") {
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
    let method = extract_json_str(msg, "method").unwrap_or_default();
    let id = extract_json_raw_id(msg);

    match method.as_str() {
        "initialize" => {
            let rid = id.unwrap_or_else(|| "null".into());
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"codeLensProvider\":{{\"resolveProvider\":false}},\"codeActionProvider\":true}},\"serverInfo\":{{\"name\":\"axiom-lsp\",\"version\":\"1.7.0\"}}}}}}",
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
            let uri = extract_json_str(msg, "uri").unwrap_or_default();
            let text = extract_json_str(msg, "text").unwrap_or_default();
            if !uri.is_empty() {
                state.docs.insert(uri.clone(), text.clone());
                vec![build_publish_diagnostics(&uri, &text)]
            } else {
                Vec::new()
            }
        }
        "textDocument/codeLens" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let uri = extract_json_str(msg, "uri").unwrap_or_default();
            let text = state.docs.get(&uri).cloned().unwrap_or_default();
            let lenses = build_code_lenses(&text);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                lenses.join(",")
            )]
        }
        "textDocument/hover" => {
            let rid = id.unwrap_or_else(|| "null".into());
            let uri = extract_json_str(msg, "uri").unwrap_or_default();
            let line = extract_json_uint(msg, "line").unwrap_or(0) as usize;
            let text = state.docs.get(&uri).cloned().unwrap_or_default();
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
            let uri = extract_json_str(msg, "uri").unwrap_or_default();
            let text = state.docs.get(&uri).cloned().unwrap_or_default();
            let actions = build_code_actions(&uri, &text);
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":[{}]}}",
                rid,
                actions.join(",")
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

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let pos = json.find(&pat)?;
    let rest = &json[pos + pat.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = after[1..].chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            return Some(out);
        }
        if c == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => out.push(other),
            }
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_json_raw_id(json: &str) -> Option<String> {
    let pat = "\"id\"";
    let pos = json.find(pat)?;
    let rest = &json[pos + pat.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if after.starts_with('"') {
        let s = extract_json_str(&json[pos..], "id")?;
        return Some(esc(&s));
    }
    let num: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    if num.is_empty() {
        None
    } else {
        Some(num)
    }
}

fn extract_json_uint(json: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{}\"", key);
    let pos = json.find(&pat)?;
    let rest = &json[pos + pat.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}
