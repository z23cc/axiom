//! LSP call hierarchy (`prepareCallHierarchy`, `incomingCalls`, `outgoingCalls`).

use super::names::name_at;
use super::position::LineIndex;
use super::LspState;
use crate::ast::{Block, FnDef, Item, Span, Stmt};
use crate::json::esc;
use crate::parser::parse_module;
use std::collections::BTreeMap;

pub(crate) fn format_call_hierarchy_item(uri: &str, src: &str, f: &FnDef) -> String {
    let sig = format!(
        "fn {}({}) -> {}",
        f.name,
        f.params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.display()))
            .collect::<Vec<_>>()
            .join(", "),
        f.ret_ty.display()
    );
    let range = LineIndex::new(src).name_range(f.span, &f.name);
    format!(
        "{{\"name\":{},\"kind\":12,\"detail\":{},\"uri\":{},\"range\":{},\"selectionRange\":{}}}",
        esc(&f.name),
        esc(&sig),
        esc(uri),
        range,
        range
    )
}

pub(crate) fn find_fn_def_in_workspace(
    state: &LspState,
    prefer_uri: &str,
    fn_name: &str,
) -> Option<(String, FnDef)> {
    let mut search_uris: Vec<&String> = state.docs.keys().collect();
    if let Some(pos) = search_uris.iter().position(|u| u.as_str() == prefer_uri) {
        let u = search_uris.remove(pos);
        search_uris.insert(0, u);
    }
    for doc_uri in search_uris {
        let Some(doc_src) = state.docs.get(doc_uri) else {
            continue;
        };
        let Ok(m) = parse_module(doc_src) else {
            continue;
        };
        for it in m.items {
            if let Item::Fn(f) = it {
                if f.name == fn_name {
                    return Some((doc_uri.clone(), f));
                }
            }
        }
    }
    None
}

pub(super) fn collect_call_sites_in_block(blk: &Block, out: &mut Vec<(String, Span)>) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => collect_call_sites_in_expr(value, out),
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => collect_call_sites_in_expr(v, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_call_sites_in_expr(cond, out);
                collect_call_sites_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_call_sites_in_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_call_sites_in_expr(cond, out);
                collect_call_sites_in_block(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_call_sites_in_expr(start, out);
                collect_call_sites_in_expr(end, out);
                collect_call_sites_in_block(body, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_call_sites_in_expr(iter, out);
                collect_call_sites_in_block(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_call_sites_in_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = blk.tail.as_deref() {
        collect_call_sites_in_expr(t, out);
    }
}

pub(super) fn collect_call_sites_in_expr(e: &crate::ast::Expr, out: &mut Vec<(String, Span)>) {
    use crate::ast::Expr;
    match e {
        Expr::Call { callee, args, span } => {
            let short = callee.rsplit("::").next().unwrap_or(callee);
            out.push((short.to_string(), *span));
            for a in args {
                collect_call_sites_in_expr(&a.expr, out);
            }
        }
        Expr::MethodCall {
            method, args, span, ..
        } => {
            out.push((method.clone(), *span));
            for a in args {
                collect_call_sites_in_expr(&a.expr, out);
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } => {
            collect_call_sites_in_expr(receiver, out);
            out.push((method.clone(), *span));
            for a in args {
                collect_call_sites_in_expr(&a.expr, out);
            }
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Closure { body: expr, .. } => collect_call_sites_in_expr(expr, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_call_sites_in_expr(lhs, out);
            collect_call_sites_in_expr(rhs, out);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_call_sites_in_expr(v, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_call_sites_in_expr(cond, out);
            collect_call_sites_in_block(then_blk, out);
            collect_call_sites_in_block(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_call_sites_in_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_call_sites_in_expr(g, out);
                }
                collect_call_sites_in_expr(&a.body, out);
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_call_sites_in_expr(body, out);
            for a in arms {
                collect_call_sites_in_expr(&a.body, out);
            }
        }
        Expr::TierRpc { body, .. } => collect_call_sites_in_block(body, out),
        _ => {}
    }
}

pub(crate) fn build_prepare_call_hierarchy(
    state: &LspState,
    uri: &str,
    src: &str,
    offset: usize,
) -> Vec<String> {
    let found = name_at(src, offset).and_then(|name| find_fn_def_in_workspace(state, uri, name));
    let item = |(uri, f): (String, FnDef)| format_call_hierarchy_item(&uri, &state.docs[&uri], &f);
    found.map(item).into_iter().collect()
}

pub(crate) fn build_incoming_calls(state: &LspState, target_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    if target_name.is_empty() {
        return out;
    }
    for (doc_uri, doc_src) in &state.docs {
        let Ok(m) = parse_module(doc_src) else {
            continue;
        };
        let index = LineIndex::new(doc_src);
        for it in &m.items {
            if let Item::Fn(f) = it {
                let mut calls = Vec::new();
                collect_call_sites_in_block(&f.body, &mut calls);
                let ranges: Vec<String> = calls
                    .into_iter()
                    .filter(|(c, _)| c == target_name)
                    .map(|(c, sp)| index.name_range(sp, &c))
                    .collect();
                if !ranges.is_empty() {
                    out.push(format!(
                        "{{\"from\":{},\"fromRanges\":[{}]}}",
                        format_call_hierarchy_item(doc_uri, doc_src, f),
                        ranges.join(",")
                    ));
                }
            }
        }
    }
    out
}

pub(crate) fn build_outgoing_calls(state: &LspState, item_uri: &str, fn_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some((uri, f)) = find_fn_def_in_workspace(state, item_uri, fn_name) else {
        return out;
    };
    let index = LineIndex::new(&state.docs[&uri]);
    let mut calls = Vec::new();
    collect_call_sites_in_block(&f.body, &mut calls);
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (callee, sp) in calls {
        grouped
            .entry(callee.clone())
            .or_default()
            .push(index.name_range(sp, &callee));
    }
    for (callee, ranges) in grouped {
        if let Some((callee_uri, callee_fn)) = find_fn_def_in_workspace(state, item_uri, &callee) {
            out.push(format!(
                "{{\"to\":{},\"fromRanges\":[{}]}}",
                format_call_hierarchy_item(&callee_uri, &state.docs[&callee_uri], &callee_fn),
                ranges.join(",")
            ));
        }
    }
    out
}
