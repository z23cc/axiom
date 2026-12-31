//! LSP file URIs, document symbols, go-to-definition, and find-references.

use super::LspState;
use super::names::{Meaning, Use, name_at, occurrences, owner, uses};
use super::position::LineIndex;
use crate::ast::{Block, FnDef, Item, Module, Span, Stmt};
use crate::fmt;
use crate::frontend::workspace::LoadedWorkspace;
use crate::json::esc;
use crate::parser::parse_module;
use std::path::{Path, PathBuf};

pub(crate) fn build_document_symbols(src: &str) -> Vec<String> {
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let index = LineIndex::new(src);
    let format_doc_symbol = |name: &str,
                             detail: &str,
                             kind: u8,
                             span: Span,
                             children: &[String]| {
        let range = index.name_range(span, name);
        format!(
            "{{\"name\":{},\"detail\":{},\"kind\":{},\"range\":{},\"selectionRange\":{},\"children\":[{}]}}",
            esc(name),
            esc(detail),
            kind,
            range,
            range,
            children.join(",")
        )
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

/// The name at `offset`, and the name before the `.` in front of it.
pub(super) fn ident_at(src: &str, offset: usize) -> Option<(&str, Option<&str>)> {
    let name = name_at(src, offset)?;
    let start = name.as_ptr() as usize - src.as_ptr() as usize;
    let receiver = src[..start].strip_suffix('.').map(str::trim_end);
    Some((name, receiver.and_then(|text| name_at(text, text.len()))))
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

/// The path in a `file:` URI, with each `%XX` decoded.
pub(super) fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let decoded = (byte == b'%').then(|| {
            let hex = std::str::from_utf8(after.get(..2)?).ok()?;
            u8::from_str_radix(hex, 16).ok()
        });
        rest = match decoded.flatten() {
            Some(_) => &after[2..],
            None => after,
        };
        bytes.push(decoded.flatten().unwrap_or(byte));
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

pub(crate) fn path_to_file_uri(p: &Path) -> String {
    let path = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut uri = "file://".to_owned();
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The documents related to `uri`: the other open ones and the files it imports.
pub(super) fn collect_workspace_docs(state: &LspState, uri: &str) -> Vec<(String, String)> {
    let mut out = state.docs.clone();
    if let Some(Ok(ws)) = state.load(uri) {
        for (path, text, _) in ws.files.into_values() {
            if path.is_absolute() {
                out.entry(state.uri_of(&path)).or_insert(text);
            }
        }
    }
    out.remove(uri);
    out.into_iter().collect()
}

fn location(uri: &str, range: &str) -> String {
    format!("{{\"uri\":{},\"range\":{range}}}", esc(uri))
}

pub(crate) fn find_top_level_def_in_module(
    uri: &str,
    src: &str,
    m: &Module,
    ident: &str,
    qualifier: Option<&str>,
) -> Option<String> {
    let method = |im: &crate::ast::ImplDef| {
        let found = im.methods.iter().find(|mf| mf.name == ident);
        found.map(|mf| mf.span)
    };
    let member = qualifier.and_then(|qual| {
        m.items.iter().find_map(|item| match item {
            Item::Impl(im) if im.target_ty == qual => method(im),
            Item::Effect(e) if e.name == qual => {
                e.ops.iter().find(|op| op.name == ident).map(|op| op.span)
            }
            Item::Typestate(ts) if ts.name == qual => {
                let found = ts.variants.iter().find(|v| v.name == ident);
                found.map(|v| v.span)
            }
            _ => None,
        })
    });
    let symbol = || {
        m.items.iter().find_map(|item| match item {
            Item::Fn(f) if f.name == ident => Some(f.span),
            Item::ExternFn(ef) if ef.name == ident => Some(ef.span),
            Item::Struct(s) if s.name == ident => Some(s.span),
            Item::Table(t) if t.name == ident => Some(t.span),
            Item::Typestate(ts) if ts.name == ident => Some(ts.span),
            Item::Effect(e) if e.name == ident => Some(e.span),
            Item::Trait(tr) if tr.name == ident => Some(tr.span),
            Item::TypeAlias(ta) if ta.name == ident => Some(ta.span),
            _ => None,
        })
    };
    let any_method = || {
        qualifier?;
        m.items.iter().find_map(|item| match item {
            Item::Impl(im) => method(im),
            _ => None,
        })
    };
    let span = member.or_else(symbol).or_else(any_method)?;
    let range = LineIndex::new(src).name_range(span, ident);
    Some(location(uri, &range))
}

fn use_at(
    src: &str,
    ident: &str,
    offset: usize,
    ws: Option<&LoadedWorkspace>,
) -> Option<(Vec<Use>, Meaning)> {
    let all = uses(src, ident, ws.map(|ws| (ws, ws.entry_module.as_str()))).ok()?;
    let here = all.iter().find(|u| u.start <= offset && offset <= u.end)?;
    let meaning = here.meaning.clone()?;
    Some((all, meaning))
}

pub(super) fn in_doc_comment(src: &str, offset: usize) -> bool {
    src[..offset]
        .rsplit('\n')
        .next()
        .is_some_and(|line| line.trim_start().starts_with("///"))
}

// Expand from any component of module::Type.method, excluding sentence punctuation.
fn doc_key(src: &str, offset: usize) -> Option<&str> {
    let ident = name_at(src, offset)?;
    let mut start = ident.as_ptr() as usize - src.as_ptr() as usize;
    let mut end = start + ident.len();
    while let Some(left) = src[..start]
        .strip_suffix("::")
        .or_else(|| src[..start].strip_suffix('.'))
    {
        let Some(name) = name_at(left, left.len()) else {
            break;
        };
        start = left.len() - name.len();
    }
    while let Some(right) = src[end..]
        .strip_prefix("::")
        .or_else(|| src[end..].strip_prefix('.'))
    {
        let Some(name) = name_at(right, 0) else { break };
        end = src.len() - right.len() + name.len();
    }
    Some(&src[start..end])
}

pub(super) fn doc_reference(
    ws: &LoadedWorkspace,
    src: &str,
    offset: usize,
) -> Option<crate::doc::Symbol> {
    let key = doc_key(src, offset)?;
    let qualified;
    let key = if let Some((prefix, name)) = key.rsplit_once("::") {
        let module = ws
            .aliases
            .get(&(ws.entry_module.clone(), prefix.to_owned()))
            .map_or(prefix, String::as_str);
        qualified = format!("{module}::{name}");
        &qualified
    } else {
        key
    };
    let index = crate::doc::Index::project(ws, false).ok()?;
    crate::doc::search::resolve(&index.symbols, key)
        .ok()
        .cloned()
}

fn doc_definition(
    state: &LspState,
    uri: &str,
    ws: &LoadedWorkspace,
    src: &str,
    offset: usize,
) -> Option<String> {
    let symbol = doc_reference(ws, src, offset)?;
    let (path, text, _) = ws.files.get(&symbol.module)?;
    let uri = if symbol.module == ws.entry_module {
        uri.to_owned()
    } else {
        state.uri_of(path)
    };

    // DocIR columns count characters. LineIndex takes byte offsets and emits UTF-16.
    let line = symbol.source.line;
    let col = symbol.source.column;
    let row = text.lines().nth(line - 1)?;
    let start = row.as_ptr() as usize - text.as_ptr() as usize + row.char_indices().nth(col - 1)?.0;
    let span = Span {
        line,
        col,
        start,
        end: start,
    };
    Some(location(
        &uri,
        &LineIndex::new(text).name_range(span, &symbol.name),
    ))
}

pub(crate) fn build_definition(
    state: &LspState,
    uri: &str,
    src: &str,
    offset: usize,
) -> Option<String> {
    let (ident, qualifier) = ident_at(src, offset)?;
    let ws = state.load(uri).and_then(Result::ok);
    if in_doc_comment(src, offset) {
        if let Some(ws) = &ws {
            return doc_definition(state, uri, ws, src, offset);
        }
        // An unrelated missing import must not hide declarations in the open file.
        let m = parse_module(src).ok()?;
        let key = doc_key(src, offset)?;
        let local = match key.rsplit_once("::") {
            Some((module, name)) if module == m.name => name,
            Some(_) => return None,
            None => key,
        };
        let (owner, name) = local
            .split_once('.')
            .map_or((None, local), |(owner, name)| (Some(owner), name));
        return find_top_level_def_in_module(uri, src, &m, name, owner);
    }

    // 1. Local variable / parameter inside the enclosing function
    let meaning = use_at(src, ident, offset, ws.as_ref()).map(|(_, meaning)| meaning);
    if meaning == Some(Meaning::Keyword) {
        return None;
    }
    if let Some(Meaning::Local(at)) = meaning {
        let range = LineIndex::new(src).range(at, at + ident.len());
        return Some(location(uri, &range));
    }

    // 2. The item that the name, or the name before the `.`, refers to
    if let Some(ws) = &ws {
        let names = ws.names();
        let module = &ws.entry_module;
        let found = match (&meaning, qualifier) {
            (Some(Meaning::Symbol(_)), _) => Some((owner(&names, module, ident, &meaning), None)),
            (_, Some(name)) => {
                let at = name.as_ptr() as usize - src.as_ptr() as usize;
                let meaning = use_at(src, name, at, Some(ws)).map(|(_, meaning)| meaning);
                let owner = owner(&names, module, name, &meaning);
                owner.map(|owner| (Some(owner), qualifier))
            }
            _ => None,
        };
        if let Some((owner, qualifier)) = found {
            let (path, text, m) = &ws.files[owner?];
            let uri = path.is_absolute().then(|| state.uri_of(path))?;
            return find_top_level_def_in_module(&uri, text, m, ident, qualifier);
        }
    }

    // 3. Current module declarations (qualified and unqualified)
    let m = parse_module(src).ok()?;
    if let Some(loc) = find_top_level_def_in_module(uri, src, &m, ident, qualifier) {
        return Some(loc);
    }

    // 4. Cross-file workspace / imported sibling modules
    let others = collect_workspace_docs(state, uri);
    others.iter().find_map(|(uri, src)| {
        let m = parse_module(src).ok()?;
        find_top_level_def_in_module(uri, src, &m, ident, qualifier)
    })
}

/// Every place of `ident` in the document `uri` that does not certainly mean something else than
/// the symbol that `file` defines.
fn symbol_places(
    state: &LspState,
    uri: &str,
    src: &str,
    ident: &str,
    file: Option<&Path>,
) -> Vec<(usize, usize)> {
    let ws = state.sources().load(&state.path_of(uri)).ok();
    let program = ws.as_ref().map(|ws| (ws, ws.entry_module.as_str()));
    let Ok(all) = uses(src, ident, program) else {
        return name_places(src, ident);
    };
    let names = ws.as_ref().map(|ws| (ws, ws.names()));
    let same = |meaning: &Option<Meaning>| match (meaning, &names) {
        (None, _) | (Some(Meaning::Symbol(_)), None) => true,
        (Some(Meaning::Symbol(_)), Some((ws, names))) => {
            let owner = owner(names, &ws.entry_module, ident, meaning);
            owner.map(|owner| ws.files[owner].0.as_path()) == file
        }
        _ => false,
    };
    let same = all.iter().filter(|u| same(&u.meaning));
    same.map(|u| (u.start, u.end)).collect()
}

fn name_places(src: &str, ident: &str) -> Vec<(usize, usize)> {
    occurrences(src, ident).unwrap_or_default()
}

pub(crate) fn locations(uri: &str, src: &str, places: &[(usize, usize)]) -> Vec<String> {
    let index = LineIndex::new(src);
    let range = |(start, end): &(usize, usize)| location(uri, &index.range(*start, *end));
    places.iter().map(range).collect()
}

/// Every place of `name` in all documents of `state`, whatever it means there.
pub(crate) fn build_name_references(state: &LspState, name: &str) -> Vec<String> {
    let docs = state.docs.iter();
    docs.flat_map(|(uri, src)| locations(uri, src, &name_places(src, name)))
        .collect()
}

pub(crate) fn build_references(
    state: &LspState,
    uri: &str,
    src: &str,
    offset: usize,
    include_decl: bool,
) -> Vec<String> {
    let Some((ident, qualifier)) = ident_at(src, offset) else {
        return Vec::new();
    };
    let ws = state.load(uri).and_then(Result::ok);
    let Some((all, meaning)) = use_at(src, ident, offset, ws.as_ref()) else {
        return Vec::new();
    };
    if meaning == Meaning::Keyword {
        return Vec::new();
    }
    if let Meaning::Local(at) = meaning {
        let same = all.iter().filter(|u| u.meaning == Some(Meaning::Local(at)));
        let shown = same.filter(|u| include_decl || u.start != at);
        let places: Vec<_> = shown.map(|u| (u.start, u.end)).collect();
        return locations(uri, src, &places);
    }
    let meaning = Some(meaning);
    let file = ws.as_ref().and_then(|ws| {
        let owner = owner(&ws.names(), &ws.entry_module, ident, &meaning)?;
        Some(ws.files[owner].0.as_path())
    });
    let places = |uri: &str, src: &str| match meaning {
        Some(Meaning::Symbol(_)) => symbol_places(state, uri, src, ident, file),
        _ => name_places(src, ident),
    };
    let declaration = (!include_decl)
        .then(|| build_definition(state, uri, src, offset))
        .flatten()
        .filter(|_| qualifier.is_none());
    let mut out = locations(uri, src, &places(uri, src));
    for (uri, src) in collect_workspace_docs(state, uri) {
        out.extend(locations(&uri, &src, &places(&uri, &src)));
    }
    out.retain(|location| Some(location) != declaration.as_ref());
    out
}
