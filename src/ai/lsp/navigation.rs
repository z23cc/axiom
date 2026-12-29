//! LSP position/range utilities, document symbols, go-to-definition, and find-references.

use super::intellisense::next_item_line;
use super::LspState;
use crate::ast::{Block, FnDef, Item, Module, Span, Stmt};
use crate::fmt;
use crate::json::{esc, Value};
use crate::lexer::{tokenize, TokenKind};
use crate::parser::parse_module;
use std::collections::BTreeMap;

pub(super) fn extract_position(params: &Value) -> (usize, usize) {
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

pub(crate) fn format_lsp_range(line1: usize, col1: usize, len: usize) -> String {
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

pub(super) fn format_doc_symbol(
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

pub(crate) fn build_document_symbols(src: &str) -> Vec<String> {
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

pub(super) fn ident_at_position(
    src: &str,
    line0: usize,
    char0: usize,
) -> Option<(String, Option<String>)> {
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

pub(super) fn find_ident_token_col(src: &str, line1: usize, name: &str) -> usize {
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

pub(super) fn collect_local_lets(blk: &Block, target_line1: usize, out: &mut Vec<(String, Span)>) {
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

pub(super) fn enclosing_fn(m: &Module, line1: usize) -> Option<&FnDef> {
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

pub(super) fn find_local_def_span(f: &FnDef, name: &str, line1: usize) -> Option<Span> {
    let mut lets = Vec::new();
    collect_local_lets(&f.body, line1, &mut lets);
    if let Some((_, sp)) = lets.into_iter().rev().find(|(n, _)| n == name) {
        return Some(sp);
    }
    f.params.iter().find(|p| p.name == name).map(|p| p.span)
}

pub(super) fn file_uri_to_path(uri: &str) -> Option<std::path::PathBuf> {
    uri.strip_prefix("file://").map(std::path::PathBuf::from)
}

pub(crate) fn path_to_file_uri(p: &std::path::Path) -> String {
    format!("file://{}", p.to_string_lossy())
}

/// Collect workspace documents related to `uri`: other open `state.docs` plus imported sibling `.ax` files.
pub(super) fn collect_workspace_docs(
    state: &LspState,
    uri: &str,
    m: &Module,
) -> Vec<(String, String)> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (u, text) in &state.docs {
        if u != uri {
            out.insert(u.clone(), text.clone());
        }
    }
    if let Some(path) = file_uri_to_path(uri) {
        if let Some(dir) = path.parent() {
            for imp in &m.imports {
                let (imp_path, _) = crate::frontend::workspace::parse_import_spec(imp);
                let candidate =
                    dir.join(crate::frontend::workspace::import_path_to_rel_ax(imp_path));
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

pub(crate) fn find_top_level_def_in_module(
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

pub(crate) fn build_definition(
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

pub(crate) fn build_references(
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
