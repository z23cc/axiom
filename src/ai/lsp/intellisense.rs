//! LSP completions, signature help, and workspace-aware symbol rename.

use super::navigation::{
    collect_local_lets, collect_workspace_docs, enclosing_fn, find_local_def_span,
    format_lsp_range, ident_at_position,
};
use super::LspState;
use crate::ast::{FnDef, Item, Module, Param, Stmt};
use crate::fmt;
use crate::json::esc;
use crate::lexer::{tokenize, TokenKind};
use crate::parser::parse_module;

pub(super) fn completion_item(label: &str, kind: u8, detail: &str) -> String {
    format!(
        "{{\"label\":{},\"kind\":{},\"detail\":{}}}",
        esc(label),
        kind,
        esc(detail)
    )
}

pub(super) fn stdlib_member_completions(recv: &str) -> Vec<(&'static str, u8, &'static str)> {
    match recv {
        "Vec" => vec![
            ("new", 2, "fn Vec.new() -> Vec"),
            ("with_capacity", 2, "fn Vec.with_capacity(cap: u64) -> Vec"),
            ("new_f64", 2, "fn Vec.new_f64() -> Vec<f64>"),
            ("new_str", 2, "fn Vec.new_str() -> Vec<str>"),
            ("new_u8", 2, "fn Vec.new_u8() -> Vec<u8>"),
            ("new_f32", 2, "fn Vec.new_f32() -> Vec<f32>"),
            ("reserve", 2, "fn reserve(mut self, cap: u64)"),
            ("push", 2, "fn push(mut self, val)"),
            ("pop", 2, "fn pop(mut self) -> u64"),
            ("get", 2, "fn get(self, idx: u64)"),
            ("set", 2, "fn set(mut self, idx: u64, val)"),
            ("len", 2, "fn len(self) -> u64"),
            ("bytes", 2, "fn bytes(self) -> u64"),
            ("sum", 2, "fn sum(self) -> u64"),
        ],
        "Map" | "StrMap" => vec![
            ("new", 2, "fn Map.new() -> Map"),
            ("with_capacity", 2, "fn Map.with_capacity(cap: u64) -> Map"),
            ("new_str", 2, "fn Map.new_str() -> StrMap"),
            (
                "with_capacity_str",
                2,
                "fn Map.with_capacity_str(cap: u64) -> StrMap",
            ),
            ("reserve", 2, "fn reserve(mut self, cap: u64)"),
            ("set", 2, "fn set(mut self, key, val)"),
            ("get", 2, "fn get(self, key)"),
            ("has", 2, "fn has(self, key) -> bool"),
            ("remove", 2, "fn remove(mut self, key) -> bool"),
            ("len", 2, "fn len(self) -> u64"),
        ],
        "StrBuf" => vec![
            ("new", 2, "fn StrBuf.new() -> StrBuf"),
            (
                "with_capacity",
                2,
                "fn StrBuf.with_capacity(cap: u64) -> StrBuf",
            ),
            ("push_str", 2, "fn push_str(mut self, s: str)"),
            (
                "push_slice",
                2,
                "fn push_slice(mut self, s: str, start: u64, end: u64)",
            ),
            ("push_byte", 2, "fn push_byte(mut self, b: u64)"),
            ("push_u64", 2, "fn push_u64(mut self, v: u64)"),
            ("len", 2, "fn len(self) -> u64"),
            ("clear", 2, "fn clear(mut self)"),
            ("as_str", 2, "fn as_str(self) -> str"),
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
        "Http" => vec![
            (
                "parse_method",
                2,
                "fn Http.parse_method(raw_req: str) -> str",
            ),
            (
                "parse_target",
                2,
                "fn Http.parse_target(raw_req: str) -> str",
            ),
            ("parse_path", 2, "fn Http.parse_path(raw_req: str) -> str"),
            (
                "parse_query",
                2,
                "fn Http.parse_query(raw_or_target: str, key: str) -> str",
            ),
            (
                "parse_header",
                2,
                "fn Http.parse_header(raw_req: str, name: str) -> str",
            ),
            ("parse_body", 2, "fn Http.parse_body(raw_req: str) -> str"),
            (
                "match_route",
                2,
                "fn Http.match_route(pattern: str, path: str) -> bool",
            ),
            (
                "route_param",
                2,
                "fn Http.route_param(pattern: str, path: str, name: str) -> str",
            ),
            (
                "response",
                2,
                "fn Http.response(status: str, content_type: str, body: str) -> str",
            ),
        ],
        "KvStore" => vec![
            ("new", 2, "fn KvStore.new() -> KvStore"),
            ("set", 2, "fn set(mut self, key: str, value: str) -> unit"),
            ("get", 2, "fn get(self, key: str) -> str"),
            (
                "get_or",
                2,
                "fn get_or(self, key: str, default_val: str) -> str",
            ),
            (
                "set_u64",
                2,
                "fn set_u64(mut self, key: str, value: u64) -> unit",
            ),
            ("get_u64", 2, "fn get_u64(self, key: str) -> u64"),
            ("incr", 2, "fn incr(mut self, key: str, delta: u64) -> u64"),
            ("has", 2, "fn has(self, key: str) -> bool"),
            ("remove", 2, "fn remove(mut self, key: str) -> bool"),
            ("len", 2, "fn len(self) -> u64"),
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

pub(super) fn infer_var_type_name(
    m: &Module,
    f: &FnDef,
    var: &str,
    line1: usize,
) -> Option<String> {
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

pub(super) fn build_completions(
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
        ("Http", "std_http pure parser & router"),
        ("KvStore", "std_kv pure KV store"),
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

pub(super) fn find_call_context(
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

pub(super) fn format_param_label(p: &Param) -> String {
    let mode = match p.mode {
        crate::ast::ParamMode::Read => "",
        crate::ast::ParamMode::Mut => "mut ",
        crate::ast::ParamMode::Take => "take ",
    };
    format!("{}{}: {}", mode, p.name, p.ty.display())
}

pub(super) fn build_signature_help(src: &str, line0: usize, char0: usize) -> Option<String> {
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

pub(super) fn is_reserved_or_builtin(name: &str) -> bool {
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
            | "StrBuf"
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
            | "Http"
            | "HttpRouter"
            | "Gguf"
            | "KvCache"
            | "KvStore"
    )
}

pub(super) fn is_valid_rename_ident(name: &str) -> bool {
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

pub(super) fn next_item_line(m: &Module, after_line1: usize) -> usize {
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

pub(super) fn build_rename_edit(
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
