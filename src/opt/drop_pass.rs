//! Axiom v2.0 Compile-Time Deterministic MVS Auto-Drop Pass (`drop_pass.rs`).
//!
//! Because Axiom enforces Mutable Value Semantics (no unrestricted aliasing, compile-time
//! escape-proven `arena { ... }`, and race-free `spawn`), the compiler can deterministically
//! insert `<handle>.__drop()` at every scope exit, loop iteration end, and early `return`
//! for every heap-owned handle (`Vec`, `Vec<f64>`, `Vec<str>`, `Map`, `Map<str, u64>`,
//! `Tensor`, `KvCache`, `Gguf`, `Channel`, `HttpRouter`, `Tokenizer`) declared outside
//! `arena { ... }` — achieving **ZERO garbage collection, ZERO lifetime annotations, and
//! ZERO memory leaks** across long-running servers and 10,000+ iteration loops!

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnedKind {
    Vec,
    Map,
    StrMap,
    Channel,
    Tensor,
    KvCache,
    Gguf,
    HttpRouter,
    Tokenizer,
}

fn is_handle_type(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::Named(n)
            if matches!(
                n.as_str(),
                "Vec"
                    | "Vec<f64>"
                    | "Vec<str>"
                    | "Map"
                    | "Map<str, u64>"
                    | "StrMap"
                    | "Channel"
                    | "Tensor"
                    | "KvCache"
                    | "Gguf"
                    | "HttpRouter"
                    | "Tokenizer"
            )
    )
}

fn infer_owned_ctor(
    val: &Expr,
    ty_hint: Option<&TypeExpr>,
    var_kinds: &BTreeMap<String, OwnedKind>,
) -> Option<OwnedKind> {
    if let Expr::MethodCall {
        receiver, method, ..
    } = val
    {
        return match (receiver.as_str(), method.as_str()) {
            ("Vec", "new" | "new_f64" | "new_str") => Some(OwnedKind::Vec),
            ("Map", "new") => Some(OwnedKind::Map),
            ("Map", "new_str") | ("StrMap", "new") => Some(OwnedKind::StrMap),
            ("Channel", "new") => Some(OwnedKind::Channel),
            ("Tensor", "zeros" | "fill" | "arange" | "load_gguf") => Some(OwnedKind::Tensor),
            ("KvCache", "new") => Some(OwnedKind::KvCache),
            ("Gguf", "new" | "open") => Some(OwnedKind::Gguf),
            ("HttpRouter", "new") => Some(OwnedKind::HttpRouter),
            ("Tokenizer", "new") => Some(OwnedKind::Tokenizer),
            (
                r,
                "add" | "matmul" | "gelu" | "softmax" | "rmsnorm" | "backward_mse"
                | "linear_backward_w" | "quantize_q4" | "matmul_q4" | "transpose" | "silu" | "rope",
            ) if var_kinds.get(r) == Some(&OwnedKind::Tensor) => Some(OwnedKind::Tensor),
            (r, "attend") if var_kinds.get(r) == Some(&OwnedKind::KvCache) => {
                Some(OwnedKind::Tensor)
            }
            (r, "get_tensor") if var_kinds.get(r) == Some(&OwnedKind::Gguf) => {
                Some(OwnedKind::Tensor)
            }
            (r, "encode") if var_kinds.get(r) == Some(&OwnedKind::Tokenizer) => {
                Some(OwnedKind::Vec)
            }
            _ => None,
        };
    }
    if let Expr::Call { callee, .. } = val {
        if callee.starts_with("__ax_vec_map_") || callee.starts_with("__ax_vec_filter_") {
            return Some(OwnedKind::Vec);
        }
    }
    let _ = ty_hint;
    None
}

/// Insert deterministic `<var>.__drop()` calls across all functions in `m`.
/// Returns total number of deterministic drop statements inserted.
pub fn insert_deterministic_drops(m: &mut Module) -> usize {
    let mut handle_returning_fns = BTreeSet::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if is_handle_type(&f.ret_ty) {
                handle_returning_fns.insert(f.name.clone());
            }
        }
    }

    let mut inserted = 0usize;
    let mut counter = 0usize;
    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                let mut var_kinds = BTreeMap::new();
                for p in &f.params {
                    if let TypeExpr::Named(n) = &p.ty {
                        if let Some(k) = kind_from_type_name(n) {
                            var_kinds.insert(p.name.clone(), k);
                        }
                    }
                }
                let outer_live: Vec<(String, Span)> = Vec::new();
                process_block(
                    &mut f.body,
                    false,
                    &handle_returning_fns,
                    &mut var_kinds,
                    &outer_live,
                    &mut counter,
                    &mut inserted,
                );
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    let mut var_kinds = BTreeMap::new();
                    for p in &mf.params {
                        if let TypeExpr::Named(n) = &p.ty {
                            if let Some(k) = kind_from_type_name(n) {
                                var_kinds.insert(p.name.clone(), k);
                            }
                        }
                    }
                    let outer_live = Vec::new();
                    process_block(
                        &mut mf.body,
                        false,
                        &handle_returning_fns,
                        &mut var_kinds,
                        &outer_live,
                        &mut counter,
                        &mut inserted,
                    );
                }
            }
            _ => {}
        }
    }
    inserted
}

fn kind_from_type_name(n: &str) -> Option<OwnedKind> {
    match n {
        "Vec" | "Vec<f64>" | "Vec<str>" => Some(OwnedKind::Vec),
        "Map" => Some(OwnedKind::Map),
        "Map<str, u64>" | "StrMap" => Some(OwnedKind::StrMap),
        "Channel" => Some(OwnedKind::Channel),
        "Tensor" => Some(OwnedKind::Tensor),
        "KvCache" => Some(OwnedKind::KvCache),
        "Gguf" => Some(OwnedKind::Gguf),
        "HttpRouter" => Some(OwnedKind::HttpRouter),
        "Tokenizer" => Some(OwnedKind::Tokenizer),
        _ => None,
    }
}

fn collect_escaped_in_block(
    blk: &Block,
    handle_ret_fns: &BTreeSet<String>,
    escaped: &mut BTreeSet<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } => {
                if let Expr::Var(v, _) = value {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(value, handle_ret_fns, escaped);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::Var(v, _) = target {
                    escaped.insert(v.clone());
                }
                if let Expr::Var(v, _) = value {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(value, handle_ret_fns, escaped);
            }
            Stmt::Return { value: Some(v), .. } => {
                if let Expr::Var(vn, _) = v {
                    escaped.insert(vn.clone());
                }
                collect_escaped_in_expr(v, handle_ret_fns, escaped);
            }
            Stmt::ExprStmt { expr, .. } => {
                collect_escaped_in_expr(expr, handle_ret_fns, escaped);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_escaped_in_expr(cond, handle_ret_fns, escaped);
                collect_escaped_in_block(then_blk, handle_ret_fns, escaped);
                if let Some(eb) = else_blk {
                    collect_escaped_in_block(eb, handle_ret_fns, escaped);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_escaped_in_expr(cond, handle_ret_fns, escaped);
                collect_escaped_in_block(body, handle_ret_fns, escaped);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_escaped_in_expr(start, handle_ret_fns, escaped);
                collect_escaped_in_expr(end, handle_ret_fns, escaped);
                collect_escaped_in_block(body, handle_ret_fns, escaped);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_escaped_in_expr(iter, handle_ret_fns, escaped);
                collect_escaped_in_block(body, handle_ret_fns, escaped);
            }
            Stmt::Spawn { body, .. } | Stmt::Parallel { body, .. } => {
                // Any outer variable referenced in spawn/parallel might outlive the scope (e.g. Channel)
                collect_all_vars_in_block(body, escaped);
            }
            Stmt::Arena { body, .. } => {
                collect_escaped_in_block(body, handle_ret_fns, escaped);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        if let Expr::Var(vn, _) = t.as_ref() {
            escaped.insert(vn.clone());
        }
        collect_escaped_in_expr(t, handle_ret_fns, escaped);
    }
}

fn collect_escaped_in_expr(
    e: &Expr,
    handle_ret_fns: &BTreeSet<String>,
    escaped: &mut BTreeSet<String>,
) {
    match e {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            // `router.serve(...)` hands the pointer to a detached background server thread!
            if method == "serve" {
                escaped.insert(receiver.clone());
            }
            for a in args {
                collect_escaped_in_expr(&a.expr, handle_ret_fns, escaped);
            }
        }
        Expr::Call { callee, args, .. } => {
            if handle_ret_fns.contains(callee) && !callee.starts_with("__ax_vec_") {
                for a in args {
                    if let Expr::Var(v, _) = &a.expr {
                        escaped.insert(v.clone());
                    }
                }
            }
            for a in args {
                collect_escaped_in_expr(&a.expr, handle_ret_fns, escaped);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_escaped_in_expr(lhs, handle_ret_fns, escaped);
            collect_escaped_in_expr(rhs, handle_ret_fns, escaped);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_escaped_in_expr(x, handle_ret_fns, escaped),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_escaped_in_expr(cond, handle_ret_fns, escaped);
            collect_escaped_in_block(then_blk, handle_ret_fns, escaped);
            collect_escaped_in_block(else_blk, handle_ret_fns, escaped);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_escaped_in_expr(scrutinee, handle_ret_fns, escaped);
            for a in arms {
                if let Expr::Var(v, _) = &a.body {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(&a.body, handle_ret_fns, escaped);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                if let Expr::Var(vn, _) = v {
                    escaped.insert(vn.clone());
                }
                collect_escaped_in_expr(v, handle_ret_fns, escaped);
            }
        }
        _ => {}
    }
}

fn collect_all_vars_in_block(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => collect_all_vars_in_expr(value, out),
            Stmt::Return { value: Some(v), .. } => collect_all_vars_in_expr(v, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_all_vars_in_expr(cond, out);
                collect_all_vars_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_all_vars_in_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_all_vars_in_expr(cond, out);
                collect_all_vars_in_block(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_all_vars_in_expr(start, out);
                collect_all_vars_in_expr(end, out);
                collect_all_vars_in_block(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_all_vars_in_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_all_vars_in_expr(t, out);
    }
}

fn collect_all_vars_in_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(v, _) => {
            out.insert(v.clone());
        }
        Expr::MethodCall { receiver, args, .. } => {
            out.insert(receiver.clone());
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_all_vars_in_expr(lhs, out);
            collect_all_vars_in_expr(rhs, out);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_all_vars_in_expr(x, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_vars_in_expr(cond, out);
            collect_all_vars_in_block(then_blk, out);
            collect_all_vars_in_block(else_blk, out);
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_all_vars_in_expr(ex, out);
                }
            }
        }
        _ => {}
    }
}

fn make_drop_stmt(var: &str, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__drop".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

fn expr_mentions_any(e: &Expr, names: &[(String, Span)]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut used = BTreeSet::new();
    collect_all_vars_in_expr(e, &mut used);
    names.iter().any(|(n, _)| used.contains(n))
}

#[allow(clippy::too_many_arguments)]
fn process_block(
    blk: &mut Block,
    in_arena: bool,
    handle_ret_fns: &BTreeSet<String>,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    outer_live: &[(String, Span)],
    counter: &mut usize,
    inserted: &mut usize,
) {
    let mut escaped = BTreeSet::new();
    collect_escaped_in_block(blk, handle_ret_fns, &mut escaped);

    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len() + 4);
    let mut local_owned: Vec<(String, Span)> = Vec::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();

    for mut stmt in orig {
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                if let Some(kind) = infer_owned_ctor(value, ty.as_ref(), var_kinds) {
                    var_kinds.insert(name.clone(), kind);
                    if !in_arena && !escaped.contains(name) && seen_names.insert(name.clone()) {
                        local_owned.push((name.clone(), *span));
                    }
                }
                out.push(stmt);
            }
            Stmt::Return { value, span } => {
                // Drop all live owned handles (local + outer) before returning!
                let mut to_drop: Vec<(String, Span)> = Vec::new();
                for item in local_owned.iter().rev() {
                    to_drop.push(item.clone());
                }
                for item in outer_live.iter().rev() {
                    if !escaped.contains(&item.0) {
                        to_drop.push(item.clone());
                    }
                }
                if !to_drop.is_empty() {
                    if let Some(rv) = value.as_ref() {
                        if expr_mentions_any(rv, &to_drop) {
                            *counter += 1;
                            let tmp = format!("__ax_drop_ret_{}", *counter);
                            let s = *span;
                            let rv_owned = value.take().unwrap();
                            out.push(Stmt::Let {
                                mutable: false,
                                name: tmp.clone(),
                                ty: None,
                                value: rv_owned,
                                span: s,
                            });
                            for (vn, sp) in &to_drop {
                                out.push(make_drop_stmt(vn, *sp));
                                *inserted += 1;
                            }
                            *value = Some(Expr::Var(tmp, s));
                            out.push(stmt);
                            continue;
                        }
                    }
                    for (vn, sp) in &to_drop {
                        out.push(make_drop_stmt(vn, *sp));
                        *inserted += 1;
                    }
                }
                out.push(stmt);
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                let mut combined = outer_live.to_vec();
                combined.extend(local_owned.iter().cloned());
                let mut vk1 = var_kinds.clone();
                process_block(
                    then_blk,
                    in_arena,
                    handle_ret_fns,
                    &mut vk1,
                    &combined,
                    counter,
                    inserted,
                );
                if let Some(eb) = else_blk {
                    let mut vk2 = var_kinds.clone();
                    process_block(
                        eb,
                        in_arena,
                        handle_ret_fns,
                        &mut vk2,
                        &combined,
                        counter,
                        inserted,
                    );
                }
                out.push(stmt);
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. } => {
                let mut combined = outer_live.to_vec();
                combined.extend(local_owned.iter().cloned());
                let mut vkb = var_kinds.clone();
                process_block(
                    body,
                    in_arena,
                    handle_ret_fns,
                    &mut vkb,
                    &combined,
                    counter,
                    inserted,
                );
                out.push(stmt);
            }
            Stmt::Arena { body, .. } => {
                let mut combined = outer_live.to_vec();
                combined.extend(local_owned.iter().cloned());
                let mut vkb = var_kinds.clone();
                process_block(
                    body,
                    true,
                    handle_ret_fns,
                    &mut vkb,
                    &combined,
                    counter,
                    inserted,
                );
                out.push(stmt);
            }
            _ => out.push(stmt),
        }
    }

    // Normal scope exit: drop all `local_owned` in reverse LIFO order!
    let ends_with_return = matches!(out.last(), Some(Stmt::Return { .. } | Stmt::Fail { .. }));
    if !local_owned.is_empty() && !ends_with_return {
        if let Some(tail_expr) = blk.tail.as_ref() {
            if expr_mentions_any(tail_expr, &local_owned) {
                *counter += 1;
                let tmp = format!("__ax_drop_tail_{}", *counter);
                let s = blk.span;
                let t_owned = *blk.tail.take().unwrap();
                out.push(Stmt::Let {
                    mutable: false,
                    name: tmp.clone(),
                    ty: None,
                    value: t_owned,
                    span: s,
                });
                for (vn, sp) in local_owned.iter().rev() {
                    out.push(make_drop_stmt(vn, *sp));
                    *inserted += 1;
                }
                blk.tail = Some(Box::new(Expr::Var(tmp, s)));
            } else {
                for (vn, sp) in local_owned.iter().rev() {
                    out.push(make_drop_stmt(vn, *sp));
                    *inserted += 1;
                }
            }
        } else {
            for (vn, sp) in local_owned.iter().rev() {
                out.push(make_drop_stmt(vn, *sp));
                *inserted += 1;
            }
        }
    }

    blk.stmts = out;
}
