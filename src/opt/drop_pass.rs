//! Insert reverse-order cleanup for native handles and user-defined Drop implementations.
//! Direct moves disarm the caller's cleanup. Conditional escapes are conservative
//! until ownership can be tracked separately on each control-flow edge.

use crate::ast::*;
use crate::stdlib::Resource;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnedKind {
    Vec,
    Map,
    StrMap,
    Channel,
    Tensor,
    Native(Resource),
    Custom(usize),
}

fn kind_from_type_name(n: &str) -> Option<OwnedKind> {
    if n.starts_with("Channel<") && n.ends_with('>') {
        return Some(OwnedKind::Channel);
    }
    if n.starts_with("Map<str,") && n.ends_with('>') {
        return Some(OwnedKind::StrMap);
    }
    if n.starts_with("Map<") && n.ends_with('>') {
        return Some(OwnedKind::Map);
    }
    match n {
        "Vec" | "Vec<f64>" | "Vec<str>" => Some(OwnedKind::Vec),
        "Map" => Some(OwnedKind::Map),
        "Map<str,u64>" | "Map<str, u64>" | "StrMap" => Some(OwnedKind::StrMap),
        "Channel" => Some(OwnedKind::Channel),
        "Tensor" => Some(OwnedKind::Tensor),
        _ => Resource::named(n).map(OwnedKind::Native),
    }
}

fn chan_elem_owned_from_type_name(n: &str) -> Option<OwnedKind> {
    if n.starts_with("Channel<") && n.ends_with('>') {
        let inner = n[8..n.len() - 1].trim();
        return kind_from_type_name(inner);
    }
    None
}

fn kind_from_type_expr(ty: &TypeExpr) -> Option<OwnedKind> {
    match ty {
        TypeExpr::Named(n) => kind_from_type_name(n),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => kind_from_type_expr(inner),
        _ => None,
    }
}

struct InterprocInfo {
    custom: Vec<String>,
    interpreter: bool,
    fn_ret_owned: BTreeMap<String, OwnedKind>,
    fn_take_params: BTreeMap<String, Vec<bool>>,
    soa_ret_fns: BTreeSet<String>,
}

impl InterprocInfo {
    fn custom_kind(&self, name: &str) -> Option<OwnedKind> {
        self.custom
            .iter()
            .position(|n| n == name)
            .map(OwnedKind::Custom)
    }

    fn owns(&self, kind: OwnedKind) -> bool {
        !self.interpreter || matches!(kind, OwnedKind::Custom(_) | OwnedKind::Native(_))
    }
}

fn infer_owned_ctor(
    val: &Expr,
    ty_hint: Option<&TypeExpr>,
    var_kinds: &BTreeMap<String, OwnedKind>,
    chan_elem_kinds: &BTreeMap<String, OwnedKind>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<OwnedKind> {
    if let Expr::StructLit { name, .. } = val {
        return ip.custom_kind(name);
    }
    if let Expr::MethodCall {
        receiver, method, ..
    } = val
    {
        if method == "new" {
            if receiver.starts_with("Channel<") && receiver.ends_with('>') {
                return Some(OwnedKind::Channel);
            }
            if receiver.starts_with("Map<str,") && receiver.ends_with('>') {
                return Some(OwnedKind::StrMap);
            }
            if receiver.starts_with("Map<") && receiver.ends_with('>') {
                return Some(OwnedKind::Map);
            }
        }
        if method == "recv" {
            if let Some(&ek) = chan_elem_kinds.get(receiver) {
                return Some(ek);
            }
            if let Some(th) = ty_hint {
                if let Some(k) = kind_from_type_expr(th) {
                    return Some(k);
                }
            }
        }
        return match (receiver.as_str(), method.as_str()) {
            ("Vec", "new" | "new_f64" | "new_str") => Some(OwnedKind::Vec),
            ("Map", "new") => {
                if let Some(TypeExpr::Named(n)) = ty_hint {
                    if n.starts_with("Map<str,") || n == "StrMap" {
                        return Some(OwnedKind::StrMap);
                    }
                }
                Some(OwnedKind::Map)
            }
            ("Map", "new_str") | ("StrMap", "new") => Some(OwnedKind::StrMap),
            ("Channel", "new") => Some(OwnedKind::Channel),
            ("Tensor", "zeros" | "fill" | "arange" | "load_gguf") => Some(OwnedKind::Tensor),
            (
                r,
                "add" | "matmul" | "gelu" | "softmax" | "rmsnorm" | "backward_mse"
                | "linear_backward_w" | "quantize_q4" | "matmul_q4" | "transpose" | "silu" | "rope",
            ) if var_kinds.get(r) == Some(&OwnedKind::Tensor) => Some(OwnedKind::Tensor),
            (r, method) => match var_kinds.get(r) {
                Some(OwnedKind::Native(kind)) => {
                    kind.owned_result(method).and_then(kind_from_type_name)
                }
                _ => Resource::constructor(r, method).map(OwnedKind::Native),
            },
        };
    }
    if let Expr::Call { callee, .. } = val {
        if callee.starts_with("__ax_vec_map_") || callee.starts_with("__ax_vec_filter_") {
            return Some(OwnedKind::Vec);
        }
        // Interprocedural ownership receipt: caller receives ownership of handle returned by user fn!
        if let Some(&k) = ip.fn_ret_owned.get(callee) {
            return Some(k);
        }
    }
    // Unpacking owned SoA columns returned via synthesized `struct __SoaVec_*`:
    if let Expr::FieldAccess { expr, .. } = val {
        if let Expr::Var(base, _) = expr.as_ref() {
            if soa_ret_vars.contains(base) {
                if let Some(th) = ty_hint {
                    if let Some(k) = kind_from_type_expr(th) {
                        return Some(k);
                    }
                }
            }
        }
    }
    None
}

/// Insert deterministic `<var>.__drop()` calls across all functions in `m`,
/// tracking interprocedural `take` ownership moves and returned heap handles.
/// Returns `(auto_drops_inserted, ownership_moves_tracked)`.
pub fn insert_deterministic_drops(m: &mut Module) -> (usize, usize) {
    lower_drops(m, false)
}

pub(crate) fn lower_drops(m: &mut Module, interpreter: bool) -> (usize, usize) {
    let custom: Vec<_> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Impl(im) if im.trait_name == "Drop" && im.type_params.is_empty() => {
                Some(im.target_ty.clone())
            }
            _ => None,
        })
        .collect();
    let mut fn_ret_owned = BTreeMap::new();
    let mut fn_take_params = BTreeMap::new();
    let mut soa_ret_fns = BTreeSet::new();

    for item in &m.items {
        if let Item::Fn(f) = item {
            if let Some(k) = kind_from_type_expr(&f.ret_ty).or_else(|| {
                custom
                    .iter()
                    .position(|n| matches!(&f.ret_ty, TypeExpr::Named(t) if t == n))
                    .map(OwnedKind::Custom)
            }) {
                fn_ret_owned.insert(f.name.clone(), k);
            }
            if let TypeExpr::Named(n) = &f.ret_ty {
                if n.starts_with("__SoaVec_") {
                    soa_ret_fns.insert(f.name.clone());
                }
            }
            let takes: Vec<bool> = f.params.iter().map(|p| p.mode == ParamMode::Take).collect();
            if takes.iter().any(|&t| t) {
                fn_take_params.insert(f.name.clone(), takes);
            }
        }
    }

    let ip = InterprocInfo {
        custom,
        interpreter,
        fn_ret_owned,
        fn_take_params,
        soa_ret_fns,
    };

    let mut inserted = 0usize;
    let mut moves_tracked = 0usize;
    let mut counter = 0usize;

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                run_drop_pass_on_fn(f, &ip, &mut counter, &mut inserted, &mut moves_tracked);
            }
            Item::Test(t) => {
                process_block(
                    &mut t.body,
                    false,
                    &ip,
                    &mut BTreeMap::new(),
                    &mut BTreeMap::new(),
                    &mut BTreeSet::new(),
                    vec![],
                    &[],
                    &mut counter,
                    &mut inserted,
                    &mut moves_tracked,
                );
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    run_drop_pass_on_fn(mf, &ip, &mut counter, &mut inserted, &mut moves_tracked);
                }
            }
            _ => {}
        }
    }
    (inserted, moves_tracked)
}

fn run_drop_pass_on_fn(
    f: &mut FnDef,
    ip: &InterprocInfo,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    if ip.custom_kind(&f.ret_ty.display()).is_some() {
        f.body.split_owner_returns(true);
    }
    let mut var_kinds = BTreeMap::new();
    let mut chan_elem_kinds = BTreeMap::new();
    let mut initial_owned: Vec<(String, Span)> = Vec::new();
    for p in &f.params {
        if let Some(k) = kind_from_type_expr(&p.ty).or_else(|| ip.custom_kind(&p.ty.display())) {
            var_kinds.insert(p.name.clone(), k);
            if let TypeExpr::Named(n) = &p.ty {
                if let Some(ek) = chan_elem_owned_from_type_name(n) {
                    chan_elem_kinds.insert(p.name.clone(), ek);
                }
            }
            // `take` parameters transfer ownership into this function: callee MUST auto-drop them
            // unless callee moves them onward via `take` or returns them!
            if p.mode == ParamMode::Take && ip.owns(k) {
                initial_owned.push((p.name.clone(), p.span));
            }
        }
    }
    let outer_live: Vec<(String, Span)> = Vec::new();
    let mut soa_ret_vars = BTreeSet::new();
    process_block(
        &mut f.body,
        false,
        ip,
        &mut var_kinds,
        &mut chan_elem_kinds,
        &mut soa_ret_vars,
        initial_owned,
        &outer_live,
        counter,
        inserted,
        moves_tracked,
    );
}

/// Collects variables that escape a block via aliasing, reassignment, `return`, tail value,
/// struct/variant packing, `spawn`/`parallel`, or conditional `take` inside sub-blocks.
fn collect_escaped_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    top_level: bool,
    escaped: &mut BTreeSet<String>,
) {
    // A transfer on an exiting path cannot affect the live set after a join.
    let top_level = top_level || block_always_terminates(blk);
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } => {
                if let Expr::Var(v, _) = value {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(value, ip, !top_level, escaped);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::Var(v, _) = target {
                    escaped.insert(v.clone());
                }
                if let Expr::Var(v, _) = value {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(value, ip, !top_level, escaped);
            }
            Stmt::Return { value: Some(v), .. } => {
                // A return transfers only on that path. process_block excludes the
                // returned variable while keeping it live for other exits.
                collect_escaped_in_expr(v, ip, false, escaped);
            }
            Stmt::ExprStmt { expr, .. } => {
                collect_escaped_in_expr(expr, ip, !top_level, escaped);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_escaped_in_expr(cond, ip, true, escaped);
                collect_escaped_in_block(then_blk, ip, false, escaped);
                if let Some(eb) = else_blk {
                    collect_escaped_in_block(eb, ip, false, escaped);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_escaped_in_expr(cond, ip, true, escaped);
                collect_escaped_in_block(body, ip, false, escaped);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_escaped_in_expr(start, ip, true, escaped);
                collect_escaped_in_expr(end, ip, true, escaped);
                collect_escaped_in_block(body, ip, false, escaped);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_escaped_in_expr(iter, ip, true, escaped);
                collect_escaped_in_block(body, ip, false, escaped);
            }
            Stmt::Parallel { body, .. } => {
                collect_all_vars_in_block(body, escaped);
            }
            Stmt::Spawn { .. } => {
                // `spawn` handles refcounted `Channel`s via `__retain`/`__drop` and moves `take` handles
                // directly — do NOT blanket-escape parent handles so they still drop deterministically!
            }
            Stmt::Arena { body, .. } => {
                collect_escaped_in_block(body, ip, false, escaped);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        if !top_level {
            if let Expr::Var(vn, _) = t.as_ref() {
                escaped.insert(vn.clone());
            }
        }
        collect_escaped_in_expr(t, ip, !top_level, escaped);
    }
}

fn collect_escaped_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    in_conditional_subblock: bool,
    escaped: &mut BTreeSet<String>,
) {
    match e {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if method == "__drop" {
                escaped.insert(receiver.clone());
            }
            for a in args {
                collect_escaped_in_expr(&a.expr, ip, in_conditional_subblock, escaped);
            }
        }
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") {
                if let Some(CallArg {
                    expr: Expr::Var(n, _),
                    ..
                }) = args.first()
                {
                    escaped.insert(n.clone());
                }
            }
            let takes = ip.fn_take_params.get(callee);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                // If an outer variable is conditionally moved inside an `if`/loop subblock,
                // mark it escaped to avoid any possibility of double-free on the other branch.
                if is_take && in_conditional_subblock {
                    if let Expr::Var(v, _) = &a.expr {
                        escaped.insert(v.clone());
                    }
                }
                collect_escaped_in_expr(&a.expr, ip, in_conditional_subblock, escaped);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_escaped_in_expr(lhs, ip, in_conditional_subblock, escaped);
            collect_escaped_in_expr(rhs, ip, in_conditional_subblock, escaped);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Try { expr: x, .. } => {
            collect_escaped_in_expr(x, ip, in_conditional_subblock, escaped);
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_escaped_in_expr(cond, ip, true, escaped);
            collect_escaped_in_block(then_blk, ip, false, escaped);
            collect_escaped_in_block(else_blk, ip, false, escaped);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_escaped_in_expr(scrutinee, ip, true, escaped);
            for a in arms {
                if let Expr::Var(v, _) = &a.body {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(&a.body, ip, true, escaped);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                if let Expr::Var(vn, _) = v {
                    escaped.insert(vn.clone());
                }
                collect_escaped_in_expr(v, ip, in_conditional_subblock, escaped);
            }
        }
        _ => {}
    }
}

/// Collect variables unconditionally moved via `take v` inside an expression.
fn collect_moved_in_expr(e: &Expr, ip: &InterprocInfo, moved: &mut BTreeSet<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            let takes = ip.fn_take_params.get(callee);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take {
                    if let Expr::Var(v, _) = &a.expr {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, moved);
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args {
                if a.mode == ParamMode::Take {
                    if let Expr::Var(v, _) = &a.expr {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, moved);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_moved_in_expr(lhs, ip, moved);
            collect_moved_in_expr(rhs, ip, moved);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_moved_in_expr(x, ip, moved),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_moved_in_expr(v, ip, moved);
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
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_all_vars_in_expr(v, out);
            }
        }
        _ => {}
    }
}

fn collect_moved_in_block(blk: &Block, ip: &InterprocInfo, moved: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => collect_moved_in_expr(value, ip, moved),
            Stmt::Return { value: Some(v), .. } => collect_moved_in_expr(v, ip, moved),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_moved_in_expr(cond, ip, moved);
                collect_moved_in_block(then_blk, ip, moved);
                if let Some(eb) = else_blk {
                    collect_moved_in_block(eb, ip, moved);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_moved_in_expr(cond, ip, moved);
                collect_moved_in_block(body, ip, moved);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_moved_in_expr(start, ip, moved);
                collect_moved_in_expr(end, ip, moved);
                collect_moved_in_block(body, ip, moved);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_moved_in_block(body, ip, moved);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_moved_in_expr(t, ip, moved);
    }
}

fn make_retain_stmt(var: &str, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__retain".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

fn make_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    ip: &InterprocInfo,
) -> Stmt {
    if let Some(OwnedKind::Custom(idx)) = kinds.get(var) {
        return Stmt::ExprStmt {
            expr: Expr::Call {
                callee: format!("{}__drop", ip.custom[*idx]),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(var.into(), span),
                    span,
                }],
                span,
            },
            span,
        };
    }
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

// Only descend into expressions here. The callback owns traversal of a block
// and gets a fresh scope so that branch-local bindings never escape.
fn visit_expr_blocks(expr: &mut Expr, visit: &mut impl FnMut(&mut Block)) {
    match expr {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            visit_expr_blocks(cond, visit);
            visit(then_blk);
            visit(else_blk);
        }
        Expr::Binary { lhs, rhs, .. } => {
            visit_expr_blocks(lhs, visit);
            visit_expr_blocks(rhs, visit);
        }
        Expr::Unary { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. } => visit_expr_blocks(expr, visit),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                visit_expr_blocks(&mut a.expr, visit);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    visit_expr_blocks(e, visit);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for e in elems {
                visit_expr_blocks(e, visit);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, e) in fields {
                visit_expr_blocks(e, visit);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            visit_expr_blocks(scrutinee, visit);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    visit_expr_blocks(g, visit);
                }
                visit_expr_blocks(&mut arm.body, visit);
            }
        }
        Expr::Handle { body, arms, .. } => {
            visit_expr_blocks(body, visit);
            for arm in arms {
                visit_expr_blocks(&mut arm.body, visit);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn process_block(
    blk: &mut Block,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    chan_elem_kinds: &mut BTreeMap<String, OwnedKind>,
    soa_ret_vars: &mut BTreeSet<String>,
    initial_owned: Vec<(String, Span)>,
    outer_live: &[(String, Span)],
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    let mut escaped = BTreeSet::new();
    collect_escaped_in_block(blk, ip, true, &mut escaped);

    let ends_with_return = block_always_terminates(blk);
    let mut outer_live = outer_live.to_vec();
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len() + 4);
    let mut local_owned: Vec<(String, Span)> = Vec::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    for (n, sp) in initial_owned {
        if !in_arena && !escaped.contains(&n) && seen_names.insert(n.clone()) {
            local_owned.push((n, sp));
        }
    }

    let disarm_moved = |e: &Expr,
                        local_owned: &mut Vec<(String, Span)>,
                        inherited: &mut Vec<(String, Span)>,
                        moves_tracked: &mut usize| {
        let mut moved_now = BTreeSet::new();
        collect_moved_in_expr(e, ip, &mut moved_now);
        if !moved_now.is_empty() {
            for live in [local_owned, inherited] {
                let before = live.len();
                live.retain(|(vn, _)| !moved_now.contains(vn));
                *moves_tracked += before - live.len();
            }
        }
    };

    let mut pending = orig.into_iter();
    loop {
        let mut nested = |body: &mut Block| {
            let mut live = outer_live.to_vec();
            live.extend(local_owned.iter().cloned());
            process_block(
                body,
                in_arena,
                ip,
                &mut var_kinds.clone(),
                &mut chan_elem_kinds.clone(),
                &mut soa_ret_vars.clone(),
                Vec::new(),
                &live,
                counter,
                inserted,
                moves_tracked,
            );
        };
        let Some(mut stmt) = pending.next() else {
            if let Some(tail) = &mut blk.tail {
                visit_expr_blocks(tail, &mut nested);
            }
            break;
        };
        match &mut stmt {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt { expr: value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Fail {
                message: Some(value),
                ..
            } => visit_expr_blocks(value, &mut nested),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    visit_expr_blocks(key, &mut nested);
                }
                visit_expr_blocks(value, &mut nested);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                visit_expr_blocks(cond, &mut nested);
                nested(then_blk);
                if let Some(eb) = else_blk {
                    nested(eb);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                visit_expr_blocks(cond, &mut nested);
                nested(body);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                visit_expr_blocks(start, &mut nested);
                visit_expr_blocks(end, &mut nested);
                nested(body);
            }
            _ => {}
        }
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                // Disarm any handles moved via `take` while evaluating RHS before binding `name`!
                disarm_moved(value, &mut local_owned, &mut outer_live, moves_tracked);
                if let Expr::Call { callee, .. } = value {
                    if ip.soa_ret_fns.contains(callee) {
                        soa_ret_vars.insert(name.clone());
                    }
                }
                if let Some(TypeExpr::Named(tn)) = ty.as_ref() {
                    if let Some(ek) = chan_elem_owned_from_type_name(tn) {
                        chan_elem_kinds.insert(name.clone(), ek);
                    }
                }
                if let Expr::MethodCall {
                    receiver, method, ..
                } = value
                {
                    if method == "new" {
                        if let Some(ek) = chan_elem_owned_from_type_name(receiver) {
                            chan_elem_kinds.insert(name.clone(), ek);
                        }
                    }
                }
                if let Some(kind) = infer_owned_ctor(
                    value,
                    ty.as_ref(),
                    var_kinds,
                    chan_elem_kinds,
                    soa_ret_vars,
                    ip,
                ) {
                    var_kinds.insert(name.clone(), kind);
                    if ip.owns(kind)
                        && (!in_arena || matches!(kind, OwnedKind::Custom(_)))
                        && !escaped.contains(name)
                        && seen_names.insert(name.clone())
                    {
                        local_owned.push((name.clone(), *span));
                    }
                }
                out.push(stmt);
            }
            Stmt::ExprStmt { expr, .. } => {
                disarm_moved(expr, &mut local_owned, &mut outer_live, moves_tracked);
                out.push(stmt);
            }
            Stmt::Assign { value, .. } => {
                disarm_moved(value, &mut local_owned, &mut outer_live, moves_tracked);
                out.push(stmt);
            }
            Stmt::Return { value, span }
            | Stmt::Fail {
                message: value,
                span,
                ..
            } => {
                if let Some(rv) = value.as_ref() {
                    disarm_moved(rv, &mut local_owned, &mut outer_live, moves_tracked);
                }
                let ret_var = match value.as_ref() {
                    Some(Expr::Var(vn, _)) => Some(vn.clone()),
                    _ => None,
                };
                // Drop all live owned handles (local + outer) EXCEPT the returned variable!
                let mut to_drop: Vec<(String, Span)> = Vec::new();
                for item in local_owned.iter().rev() {
                    if ret_var.as_deref() != Some(item.0.as_str()) {
                        to_drop.push(item.clone());
                    }
                }
                for item in outer_live.iter().rev() {
                    if !escaped.contains(&item.0) && ret_var.as_deref() != Some(item.0.as_str()) {
                        to_drop.push(item.clone());
                    }
                }
                if !to_drop.is_empty() {
                    if let Some(rv) = value.as_ref() {
                        if expr_mentions_any(rv, &to_drop)
                            || to_drop.iter().any(|(v, _)| {
                                matches!(var_kinds.get(v), Some(OwnedKind::Custom(_)))
                            })
                        {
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
                                out.push(make_drop_stmt(vn, *sp, var_kinds, ip));
                                *inserted += 1;
                            }
                            *value = Some(Expr::Var(tmp, s));
                            out.push(stmt);
                            continue;
                        }
                    }
                    for (vn, sp) in &to_drop {
                        out.push(make_drop_stmt(vn, *sp, var_kinds, ip));
                        *inserted += 1;
                    }
                }
                out.push(stmt);
            }
            Stmt::Spawn { body, span } => {
                // 1. Disarm any parent-owned handle moved via `take` into the spawned thread!
                let mut moved_in_spawn = BTreeSet::new();
                collect_moved_in_block(body, ip, &mut moved_in_spawn);
                if !moved_in_spawn.is_empty() {
                    let before = local_owned.len();
                    local_owned.retain(|(vn, _)| !moved_in_spawn.contains(vn));
                    *moves_tracked += before - local_owned.len();
                }
                // 2. Retain any captured `Channel` before spawning so parent & worker share it safely!
                let mut used_in_spawn = BTreeSet::new();
                collect_all_vars_in_block(body, &mut used_in_spawn);
                let mut spawn_initial_owned: Vec<(String, Span)> = Vec::new();
                for vn in &used_in_spawn {
                    if !ip.interpreter && var_kinds.get(vn) == Some(&OwnedKind::Channel) {
                        out.push(make_retain_stmt(vn, *span));
                        spawn_initial_owned.push((vn.clone(), *span));
                    }
                }
                // 3. Process the spawned body independently (worker owns its own locals & retained Channels!)
                let mut vkb = var_kinds.clone();
                let mut ckb = chan_elem_kinds.clone();
                let mut srb = soa_ret_vars.clone();
                process_block(
                    body,
                    false,
                    ip,
                    &mut vkb,
                    &mut ckb,
                    &mut srb,
                    spawn_initial_owned,
                    &[],
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::Arena { body, .. } => {
                let mut combined = outer_live.to_vec();
                combined.extend(local_owned.iter().cloned());
                let mut vkb = var_kinds.clone();
                let mut ckb = chan_elem_kinds.clone();
                let mut srb = soa_ret_vars.clone();
                process_block(
                    body,
                    true,
                    ip,
                    &mut vkb,
                    &mut ckb,
                    &mut srb,
                    Vec::new(),
                    &combined,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            _ => out.push(stmt),
        }
    }

    // Normal scope exit: disarm any handle moved via `take` in the tail expression,
    // then drop remaining live `local_owned` in reverse LIFO order!

    if !local_owned.is_empty() && !ends_with_return {
        if let Some(tail_expr) = blk.tail.as_ref() {
            disarm_moved(tail_expr, &mut local_owned, &mut outer_live, moves_tracked);
            // If tail directly returns a handle variable, do not drop it (ownership transfers to caller)
            if let Expr::Var(vn, _) = tail_expr.as_ref() {
                local_owned.retain(|(n, _)| n != vn);
            }
        }
        if !local_owned.is_empty() {
            if let Some(tail_expr) = blk.tail.as_ref() {
                if expr_mentions_any(tail_expr, &local_owned)
                    || local_owned
                        .iter()
                        .any(|(v, _)| matches!(var_kinds.get(v), Some(OwnedKind::Custom(_))))
                {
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
                        out.push(make_drop_stmt(vn, *sp, var_kinds, ip));
                        *inserted += 1;
                    }
                    blk.tail = Some(Box::new(Expr::Var(tmp, s)));
                } else {
                    for (vn, sp) in local_owned.iter().rev() {
                        out.push(make_drop_stmt(vn, *sp, var_kinds, ip));
                        *inserted += 1;
                    }
                }
            } else {
                for (vn, sp) in local_owned.iter().rev() {
                    out.push(make_drop_stmt(vn, *sp, var_kinds, ip));
                    *inserted += 1;
                }
            }
        }
    }

    blk.stmts = out;
}
