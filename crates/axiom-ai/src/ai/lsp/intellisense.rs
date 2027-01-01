//! LSP completions and signature help.

use super::LspState;
use super::features::{bind_local_type, builtin_owner, param_types};
use super::navigation::{collect_local_lets, collect_workspace_docs, enclosing_fn};
use super::position::LineIndex;
use crate::ast::{FnDef, Item, Module, Param, Stmt};
use crate::fmt;
use crate::json::esc;
use crate::lexer::{TokenKind, tokenize};
use crate::parser::parse_module;
use crate::verify::builtins;

pub(super) fn completion_item(label: &str, kind: u8, detail: &str) -> String {
    format!(
        "{{\"label\":{},\"kind\":{},\"detail\":{}}}",
        esc(label),
        kind,
        esc(detail)
    )
}

fn builtin_signature(op: &builtins::Op, receiver: &str) -> String {
    format!(
        "fn {}.{}({}) -> {}",
        receiver,
        op.name,
        op.params.join(", "),
        fmt::type_source(&op.source_result(receiver))
    )
}

pub(super) fn infer_var_type_name(
    m: &Module,
    f: &FnDef,
    var: &str,
    line1: usize,
) -> Option<String> {
    if var == "self" {
        for item in &m.items {
            if let Item::Impl(im) = item
                && im.methods.iter().any(|mf| mf.span == f.span)
            {
                return Some(im.target_ty.clone());
            }
        }
    }
    let mut types = param_types(f);
    for st in &f.body.stmts {
        if let Stmt::Let {
            name,
            ty,
            value,
            span,
            ..
        } = st
        {
            if span.line > line1 {
                break;
            }
            bind_local_type(m, &mut types, name, ty.as_ref(), value);
        }
    }
    types.remove(var)
}

pub(super) fn build_completions(
    state: &LspState,
    uri: &str,
    src: &str,
    offset: usize,
) -> Vec<String> {
    let index = LineIndex::new(src);
    let line0 = index.position(offset).0;
    let prefix_slice = &src[index.offset(line0, 0)..offset];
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
        let inferred = m_opt.as_ref().and_then(|m| {
            enclosing_fn(m, line0 + 1).and_then(|f| infer_var_type_name(m, f, &recv, line0 + 1))
        });
        let resolved_ty = inferred.as_deref().unwrap_or(&recv);
        let base_ty = resolved_ty.split('<').next().unwrap_or(resolved_ty);

        let (owner, module) = builtin_owner(m_opt.as_ref(), resolved_ty, inferred.is_some());
        for op in builtins::methods(owner, module) {
            push_item(
                op.name,
                2,
                &format!("{} — {}", builtin_signature(op, resolved_ty), op.doc),
            );
        }
        if let Some(ref m) = m_opt {
            let mut all_mods = vec![m.clone()];
            for (_, osrc) in collect_workspace_docs(state, uri) {
                if let Ok(om) = parse_module(&osrc) {
                    all_mods.push(om);
                }
            }
            for md in &all_mods {
                for item in &md.items {
                    match item {
                        Item::Struct(s) if s.name == resolved_ty || s.name == base_ty => {
                            for fd in &s.fields {
                                push_item(&fd.name, 5, &fmt::type_source(&fd.ty));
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
                                push_item(&op.name, 2, &fmt::type_source(&op.ret_ty));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        for f in crate::stdlib::public_methods(base_ty) {
            push_item(&f.name, 2, &fmt::format_fn_signature(f));
        }
        return items;
    }

    // General identifier completion: locals, module & imported symbols, builtins
    if let Some(ref m) = m_opt {
        if let Some(f) = enclosing_fn(m, line0 + 1) {
            for p in &f.params {
                push_item(&p.name, 6, &fmt::type_source(&p.ty));
            }
            let mut lets = Vec::new();
            collect_local_lets(&f.body, line0 + 1, &mut lets);
            for (name, _) in lets {
                push_item(&name, 6, "local");
            }
        }
        let mut all_mods = vec![m.clone()];
        for (_, osrc) in collect_workspace_docs(state, uri) {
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
                    Item::TypeAlias(ta) => push_item(&ta.name, 25, &fmt::type_source(&ta.base_ty)),
                    _ => {}
                }
            }
        }
    }
    push_item(
        "new",
        14,
        "new Type { fields } or new Type.Variant { fields }",
    );
    for im in crate::stdlib::public_impls() {
        push_item(&im.target_ty, 22, "standard library");
    }
    let spelled = |op: &&builtins::Op| op.module && op.owner != builtins::TEXT;
    for op in builtins::OPS.iter().filter(spelled) {
        push_item(op.owner, 9, "builtin module");
    }
    items
}

pub(super) fn find_call_context(
    src: &str,
    offset: usize,
) -> Option<(Option<String>, String, usize)> {
    let prefix = &src.as_bytes()[..offset];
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
    format!("{}{}: {}", mode, p.name, fmt::type_source(&p.ty))
}

pub(super) fn build_signature_help(src: &str, offset: usize) -> Option<String> {
    let (qual, callee, active_param) = find_call_context(src, offset)?;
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
                            fmt::type_source(&mf.ret_ty)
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
                            fmt::type_source(&op.ret_ty)
                        );
                        found = Some((label, params));
                        break;
                    }
                }
                _ => {}
            }
        }
        if found.is_none() {
            let line1 = LineIndex::new(src).position(offset).0 + 1;
            let inferred =
                enclosing_fn(&m, line1).and_then(|f| infer_var_type_name(&m, f, q, line1));
            let resolved = inferred.as_deref().unwrap_or(q);
            let (owner, module) = builtin_owner(Some(&m), resolved, inferred.is_some());
            if let Some(op) = builtins::lookup(owner, &callee, module) {
                found = Some((
                    builtin_signature(op, resolved),
                    op.params.iter().map(|p| p.to_string()).collect(),
                ));
            }
        }
        if found.is_none() {
            for item in &m.items {
                if let Item::Impl(im) = item
                    && let Some(mf) = im.methods.iter().find(|mf| mf.name == callee)
                {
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
                        fmt::type_source(&mf.ret_ty)
                    );
                    found = Some((label, params));
                    break;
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
                        fmt::type_source(&ef.ret_ty)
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
            | "Option"
            | "Result"
            | "Key"
            | "Secret"
            | "Tainted"
            | "pure"
            | "reduce"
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
    ) || crate::opt::shorthand::enum_of(name).is_some()
        || builtins::OPS.iter().any(|op| op.owner == name)
        || crate::stdlib::public_impls().any(|im| im.target_ty == name)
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
