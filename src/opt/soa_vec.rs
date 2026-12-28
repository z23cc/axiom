//! Axiom v2.1 Data-Oriented SoA `Vec<MyStruct>` Lowering (`soa_vec.rs`):
//!   1. **Recursive Nested-Struct Flattening**: `struct Vec2 { x: f64, y: f64 }; struct Particle { id: u64, pos: Vec2, mass: f64 }`
//!      flattens into 4 cache-contiguous parallel column vectors:
//!      `__soa_ps_id: Vec`, `__soa_ps_pos__x: Vec<f64>`, `__soa_ps_pos__y: Vec<f64>`, `__soa_ps_mass: Vec<f64>`.
//!   2. **Zero-Materialization Scalar Replacement & Column Projection**:
//!      - `ps[i].pos.x` reads ONLY `__soa_ps_pos__x.get(i)` (never touches other columns!).
//!      - `for p in ps { acc += p.mass + p.pos.x; }` scalar-replaces field chains directly with
//!        `get_unchecked(__soa_i)` without ever materializing `Particle` or `Vec2` on the stack!
//!   3. **Cross-Function Zero-Copy Ownership Transfer**:
//!      - Parameters `ps: Vec<S>` / `mut ps: Vec<S>` / `take ps: Vec<S>` expand cleanly into
//!        $K$ column parameters preserving `ParamMode` (`Read` / `Mut` / `Take`)!
//!      - Returns `-> Vec<S>` synthesize a lightweight register-passed descriptor struct
//!        `struct __SoaVec_<S> { col0: Vec/Vec<f64>/Vec<str>, ... }` unpacked at every call site!
//!      - Runs BEFORE `drop_pass.rs`, so EVERY column — local, returned, or moved via `take` —
//!        is deterministically auto-dropped with ZERO leaks and ZERO double-frees!

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
struct SoaColumn {
    col_suffix: String,
    path: Vec<String>,
    leaf_ty: TypeExpr,
}

#[derive(Debug, Clone)]
struct SoaStructLayout {
    struct_name: String,
    columns: Vec<SoaColumn>,
}

struct SoaSignatures {
    /// fn_name -> Vec<Option<(ParamMode, SoaStructLayout)>> aligned with original `f.params`
    param_layouts: BTreeMap<String, Vec<Option<(ParamMode, SoaStructLayout)>>>,
    /// fn_name -> SoaStructLayout for functions returning `Vec<S>`
    ret_layouts: BTreeMap<String, SoaStructLayout>,
}

/// Lowers `Vec<MyStruct>` (including nested structs, cross-function params, `take` moves,
/// and cross-function returns) into cache-contiguous SoA column vectors.
pub fn lower_soa_struct_vecs(m: &mut Module) -> usize {
    let mut all_structs: BTreeMap<String, StructDef> = BTreeMap::new();
    for it in &m.items {
        if let Item::Struct(s) = it {
            if s.type_params.is_empty() && !s.fields.is_empty() {
                all_structs.insert(s.name.clone(), s.clone());
            }
        }
    }

    let mut layouts: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
    for (sname, sdef) in &all_structs {
        let mut cols = Vec::new();
        if flatten_struct_fields(sdef, &all_structs, &mut Vec::new(), &mut cols, 0)
            && !cols.is_empty()
        {
            layouts.insert(
                sname.clone(),
                SoaStructLayout {
                    struct_name: sname.clone(),
                    columns: cols,
                },
            );
        }
    }

    // Step 1: Collect cross-function `Vec<S>` parameter & return signatures.
    let mut param_layouts: BTreeMap<String, Vec<Option<(ParamMode, SoaStructLayout)>>> =
        BTreeMap::new();
    let mut ret_layouts: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
    let mut needed_ret_structs: BTreeSet<String> = BTreeSet::new();

    for it in &m.items {
        if let Item::Fn(f) = it {
            if !f.type_params.is_empty() {
                continue;
            }
            let mut pl = Vec::with_capacity(f.params.len());
            let mut any_param_soa = false;
            for p in &f.params {
                if let Some(sname) = extract_vec_inner_struct(&p.ty, &layouts) {
                    pl.push(Some((p.mode, layouts[&sname].clone())));
                    any_param_soa = true;
                } else {
                    pl.push(None);
                }
            }
            if any_param_soa {
                param_layouts.insert(f.name.clone(), pl);
            }
            if let Some(sname) = extract_vec_inner_struct(&f.ret_ty, &layouts) {
                ret_layouts.insert(f.name.clone(), layouts[&sname].clone());
                needed_ret_structs.insert(sname);
            }
        }
    }

    let sigs = SoaSignatures {
        param_layouts,
        ret_layouts,
    };

    // Step 2: Synthesize `struct __SoaVec_<S>` descriptors for functions returning `Vec<S>`.
    let mut synth_structs = Vec::new();
    for sname in &needed_ret_structs {
        let layout = &layouts[sname];
        let span = all_structs[sname].span;
        let fields = layout
            .columns
            .iter()
            .map(|c| {
                let (_, vty) = col_vec_ctor_and_ty(&c.leaf_ty);
                FieldDef {
                    name: c.col_suffix.clone(),
                    ty: TypeExpr::Named(vty.to_string()),
                    is_priv: false,
                    span,
                }
            })
            .collect();
        synth_structs.push(Item::Struct(StructDef {
            name: soa_ret_struct_name(sname),
            type_params: Vec::new(),
            fields,
            origin_module: None,
            span,
        }));
    }

    let mut lowered_count = 0usize;
    let mut counter = 0usize;

    // Step 3: Transform every function signature and body.
    for it in &mut m.items {
        match it {
            Item::Fn(f) if f.type_params.is_empty() => {
                let mut soa_vars: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
                // Expand `Vec<S>` parameters into $K$ column parameters preserving `ParamMode`!
                let mut new_params = Vec::with_capacity(f.params.len());
                for p in &f.params {
                    if let Some(sname) = extract_vec_inner_struct(&p.ty, &layouts) {
                        let layout = layouts[&sname].clone();
                        for col in &layout.columns {
                            let (_, vty) = col_vec_ctor_and_ty(&col.leaf_ty);
                            new_params.push(Param {
                                mode: p.mode,
                                name: col_var_name(&p.name, &col.col_suffix),
                                ty: TypeExpr::Named(vty.to_string()),
                                span: p.span,
                            });
                        }
                        soa_vars.insert(p.name.clone(), layout);
                        lowered_count += 1;
                    } else {
                        new_params.push(p.clone());
                    }
                }
                f.params = new_params;

                let cur_ret_soa = if let Some(sname) = extract_vec_inner_struct(&f.ret_ty, &layouts)
                {
                    f.ret_ty = TypeExpr::Named(soa_ret_struct_name(&sname));
                    Some(layouts[&sname].clone())
                } else {
                    None
                };

                lower_soa_block(
                    &mut f.body,
                    &all_structs,
                    &layouts,
                    &sigs,
                    cur_ret_soa.as_ref(),
                    true,
                    &mut soa_vars,
                    &mut counter,
                    &mut lowered_count,
                );
            }
            Item::Test(t) => {
                let mut soa_vars: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
                lower_soa_block(
                    &mut t.body,
                    &all_structs,
                    &layouts,
                    &sigs,
                    None,
                    false,
                    &mut soa_vars,
                    &mut counter,
                    &mut lowered_count,
                );
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    let mut soa_vars: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
                    lower_soa_block(
                        &mut mf.body,
                        &all_structs,
                        &layouts,
                        &sigs,
                        None,
                        false,
                        &mut soa_vars,
                        &mut counter,
                        &mut lowered_count,
                    );
                }
            }
            _ => {}
        }
    }

    if !synth_structs.is_empty() {
        synth_structs.extend(std::mem::take(&mut m.items));
        m.items = synth_structs;
    }

    lowered_count
}

fn soa_ret_struct_name(sname: &str) -> String {
    format!("__SoaVec_{}", sname)
}

fn extract_vec_inner_struct(
    ty: &TypeExpr,
    layouts: &BTreeMap<String, SoaStructLayout>,
) -> Option<String> {
    if let TypeExpr::Named(n) = ty {
        if let Some(inner) = n.strip_prefix("Vec<").and_then(|r| r.strip_suffix('>')) {
            if layouts.contains_key(inner) {
                return Some(inner.to_string());
            }
        }
    }
    None
}

fn flatten_struct_fields(
    sdef: &StructDef,
    all_structs: &BTreeMap<String, StructDef>,
    prefix_path: &mut Vec<String>,
    out_cols: &mut Vec<SoaColumn>,
    depth: usize,
) -> bool {
    if depth > 4 {
        return false;
    }
    for fd in &sdef.fields {
        prefix_path.push(fd.name.clone());
        match &fd.ty {
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str => {
                out_cols.push(SoaColumn {
                    col_suffix: prefix_path.join("__"),
                    path: prefix_path.clone(),
                    leaf_ty: fd.ty.clone(),
                });
            }
            TypeExpr::Named(nested) if all_structs.contains_key(nested) => {
                let nsub = &all_structs[nested];
                if !flatten_struct_fields(nsub, all_structs, prefix_path, out_cols, depth + 1) {
                    prefix_path.pop();
                    return false;
                }
            }
            _ => {
                prefix_path.pop();
                return false;
            }
        }
        prefix_path.pop();
    }
    true
}

fn col_var_name(vec_var: &str, col_suffix: &str) -> String {
    format!("__soa_{}_{}", vec_var, col_suffix)
}

fn col_vec_ctor_and_ty(field_ty: &TypeExpr) -> (&'static str, &'static str) {
    match field_ty {
        TypeExpr::F64 => ("new_f64", "Vec<f64>"),
        TypeExpr::Str => ("new_str", "Vec<str>"),
        _ => ("new", "Vec"),
    }
}

fn encode_field_for_col(field_ty: &TypeExpr, val: Expr, span: Span) -> Expr {
    if *field_ty == TypeExpr::Bool {
        Expr::IfExpr {
            cond: Box::new(val),
            then_blk: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(Expr::IntLit(1, span))),
                span,
            },
            else_blk: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(Expr::IntLit(0, span))),
                span,
            },
            span,
        }
    } else {
        val
    }
}

fn decode_field_from_col(field_ty: &TypeExpr, get_expr: Expr, span: Span) -> Expr {
    if *field_ty == TypeExpr::Bool {
        Expr::Binary {
            op: BinOp::Ne,
            lhs: Box::new(get_expr),
            rhs: Box::new(Expr::IntLit(0, span)),
            span,
        }
    } else {
        get_expr
    }
}

fn extract_vec_struct_name(
    ty: Option<&TypeExpr>,
    value: &Expr,
    layouts: &BTreeMap<String, SoaStructLayout>,
) -> Option<String> {
    if let Some(t) = ty {
        if let Some(s) = extract_vec_inner_struct(t, layouts) {
            return Some(s);
        }
    }
    match value {
        Expr::MethodCall {
            receiver, method, ..
        } if method == "new" => {
            if let Some(inner) = receiver
                .strip_prefix("Vec<")
                .and_then(|r| r.strip_suffix('>'))
            {
                if layouts.contains_key(inner) {
                    return Some(inner.to_string());
                }
            }
            None
        }
        Expr::VecLit { elems, .. } => {
            if let Some(Expr::StructLit { name, .. }) = elems.first() {
                if layouts.contains_key(name) {
                    return Some(name.clone());
                }
            }
            None
        }
        _ => None,
    }
}

/// Extract leaf field expression along `path` directly from nested `StructLit` (zero temporary struct!).
fn extract_from_struct_lit<'a>(e: &'a Expr, path: &[String]) -> Option<&'a Expr> {
    if path.is_empty() {
        return Some(e);
    }
    if let Expr::StructLit { fields, .. } = e {
        let (_, sub) = fields.iter().find(|(fnm, _)| fnm == &path[0])?;
        return extract_from_struct_lit(sub, &path[1..]);
    }
    None
}

fn build_field_chain_from_var(root_var: &str, path: &[String], span: Span) -> Expr {
    let mut cur = Expr::Var(root_var.to_string(), span);
    for seg in path {
        cur = Expr::FieldAccess {
            expr: Box::new(cur),
            field: seg.clone(),
            span,
        };
    }
    cur
}

fn emit_soa_push_stmts(
    vname: &str,
    layout: &SoaStructLayout,
    elem_expr: Expr,
    span: Span,
    counter: &mut usize,
    out: &mut Vec<Stmt>,
) {
    let all_in_lit = layout
        .columns
        .iter()
        .all(|c| extract_from_struct_lit(&elem_expr, &c.path).is_some());
    if all_in_lit {
        for col in &layout.columns {
            let fexpr = extract_from_struct_lit(&elem_expr, &col.path).unwrap();
            let encoded = encode_field_for_col(&col.leaf_ty, fexpr.clone(), span);
            out.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: col_var_name(vname, &col.col_suffix),
                    method: "push".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: encoded,
                        span,
                    }],
                    span,
                },
                span,
            });
        }
    } else {
        *counter += 1;
        let tmp = format!("__soa_elem_{}", *counter);
        out.push(Stmt::Let {
            mutable: false,
            name: tmp.clone(),
            ty: Some(TypeExpr::Named(layout.struct_name.clone())),
            value: elem_expr,
            span,
        });
        for col in &layout.columns {
            let fval = build_field_chain_from_var(&tmp, &col.path, span);
            let encoded = encode_field_for_col(&col.leaf_ty, fval, span);
            out.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: col_var_name(vname, &col.col_suffix),
                    method: "push".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: encoded,
                        span,
                    }],
                    span,
                },
                span,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_soa_set_stmts(
    vname: &str,
    layout: &SoaStructLayout,
    idx_expr: Expr,
    val_expr: Expr,
    unchecked: bool,
    span: Span,
    counter: &mut usize,
    out: &mut Vec<Stmt>,
) {
    let idx_ref = match &idx_expr {
        Expr::Var(_, _) | Expr::IntLit(_, _) => idx_expr,
        _ => {
            *counter += 1;
            let idx_tmp = format!("__soa_idx_{}", *counter);
            out.push(Stmt::Let {
                mutable: false,
                name: idx_tmp.clone(),
                ty: Some(TypeExpr::U64),
                value: idx_expr,
                span,
            });
            Expr::Var(idx_tmp, span)
        }
    };
    let set_method = if unchecked { "set_unchecked" } else { "set" };
    let all_in_lit = layout
        .columns
        .iter()
        .all(|c| extract_from_struct_lit(&val_expr, &c.path).is_some());
    if all_in_lit {
        for col in &layout.columns {
            let fexpr = extract_from_struct_lit(&val_expr, &col.path).unwrap();
            let encoded = encode_field_for_col(&col.leaf_ty, fexpr.clone(), span);
            out.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: col_var_name(vname, &col.col_suffix),
                    method: set_method.into(),
                    args: vec![
                        CallArg {
                            mode: ParamMode::Read,
                            expr: idx_ref.clone(),
                            span,
                        },
                        CallArg {
                            mode: ParamMode::Read,
                            expr: encoded,
                            span,
                        },
                    ],
                    span,
                },
                span,
            });
        }
    } else {
        *counter += 1;
        let tmp = format!("__soa_val_{}", *counter);
        out.push(Stmt::Let {
            mutable: false,
            name: tmp.clone(),
            ty: Some(TypeExpr::Named(layout.struct_name.clone())),
            value: val_expr,
            span,
        });
        for col in &layout.columns {
            let fval = build_field_chain_from_var(&tmp, &col.path, span);
            let encoded = encode_field_for_col(&col.leaf_ty, fval, span);
            out.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: col_var_name(vname, &col.col_suffix),
                    method: set_method.into(),
                    args: vec![
                        CallArg {
                            mode: ParamMode::Read,
                            expr: idx_ref.clone(),
                            span,
                        },
                        CallArg {
                            mode: ParamMode::Read,
                            expr: encoded,
                            span,
                        },
                    ],
                    span,
                },
                span,
            });
        }
    }
}

fn build_nested_struct_lit(
    sname: &str,
    all_structs: &BTreeMap<String, StructDef>,
    vname: &str,
    prefix: &mut Vec<String>,
    idx_ref: &Expr,
    get_method: &str,
    span: Span,
) -> Expr {
    let sdef = &all_structs[sname];
    let mut fields = Vec::with_capacity(sdef.fields.len());
    for fd in &sdef.fields {
        prefix.push(fd.name.clone());
        let val = match &fd.ty {
            TypeExpr::Named(sub) if all_structs.contains_key(sub) => {
                build_nested_struct_lit(sub, all_structs, vname, prefix, idx_ref, get_method, span)
            }
            leaf_ty => {
                let col_suffix = prefix.join("__");
                let get_call = Expr::MethodCall {
                    receiver: col_var_name(vname, &col_suffix),
                    method: get_method.into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: idx_ref.clone(),
                        span,
                    }],
                    span,
                };
                decode_field_from_col(leaf_ty, get_call, span)
            }
        };
        fields.push((fd.name.clone(), val));
        prefix.pop();
    }
    Expr::StructLit {
        name: sname.to_string(),
        fields,
        span,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_soa_struct_read(
    vname: &str,
    layout: &SoaStructLayout,
    all_structs: &BTreeMap<String, StructDef>,
    idx_expr: Expr,
    unchecked: bool,
    span: Span,
    counter: &mut usize,
    _hoist: &mut Vec<Stmt>,
) -> Expr {
    let mut stmts = Vec::new();
    let idx_ref = match &idx_expr {
        Expr::Var(_, _) | Expr::IntLit(_, _) => idx_expr,
        _ => {
            *counter += 1;
            let idx_tmp = format!("__soa_idx_{}", *counter);
            stmts.push(Stmt::Let {
                mutable: false,
                name: idx_tmp.clone(),
                ty: Some(TypeExpr::U64),
                value: idx_expr,
                span,
            });
            Expr::Var(idx_tmp, span)
        }
    };
    let get_method = if unchecked { "get_unchecked" } else { "get" };
    let lit = build_nested_struct_lit(
        &layout.struct_name,
        all_structs,
        vname,
        &mut Vec::new(),
        &idx_ref,
        get_method,
        span,
    );
    // Bind through `__soa_read_*` inside an inline block so `drop_pass` recognizes this as
    // a borrowed container read (never a freshly constructed owner) without speculating past
    // short-circuit or branch conditions.
    *counter += 1;
    let read_tmp = format!("__soa_read_{}", *counter);
    stmts.push(Stmt::Let {
        mutable: false,
        name: read_tmp.clone(),
        ty: Some(TypeExpr::Named(layout.struct_name.clone())),
        value: lit,
        span,
    });
    Expr::IfExpr {
        cond: Box::new(Expr::BoolLit(true, span)),
        then_blk: Block {
            stmts,
            tail: Some(Box::new(Expr::Var(read_tmp, span))),
            span,
        },
        else_blk: Block {
            stmts: Vec::new(),
            tail: None,
            span,
        },
        span,
    }
}

fn build_soa_ret_pack(vname: &str, layout: &SoaStructLayout, span: Span) -> Expr {
    let fields = layout
        .columns
        .iter()
        .map(|col| {
            (
                col.col_suffix.clone(),
                Expr::Var(col_var_name(vname, &col.col_suffix), span),
            )
        })
        .collect();
    Expr::StructLit {
        name: soa_ret_struct_name(&layout.struct_name),
        fields,
        span,
    }
}

/// Extract a field access chain rooted at either a `Var(v)` or `TableIndex { table, key }`.
enum FieldChainRoot<'a> {
    Var(&'a str),
    TableIndex(&'a str, &'a Expr),
}

fn extract_field_chain(e: &Expr) -> Option<(FieldChainRoot<'_>, Vec<String>)> {
    let mut segs = Vec::new();
    let mut cur = e;
    while let Expr::FieldAccess { expr, field, .. } = cur {
        segs.push(field.clone());
        cur = expr;
    }
    if segs.is_empty() {
        return None;
    }
    segs.reverse();
    match cur {
        Expr::Var(v, _) => Some((FieldChainRoot::Var(v.as_str()), segs)),
        Expr::TableIndex { table, key, .. } => {
            Some((FieldChainRoot::TableIndex(table.as_str(), key), segs))
        }
        _ => None,
    }
}

/// Returns true iff every reference to `var` inside `blk` is a read-only leaf field projection
/// matching some column in `layout` (enabling zero-materialization SoA scalar replacement!).
fn var_only_used_via_leaf_paths(blk: &Block, var: &str, layout: &SoaStructLayout) -> bool {
    for s in &blk.stmts {
        if !stmt_var_only_leaf_paths(s, var, layout) {
            return false;
        }
    }
    if let Some(t) = &blk.tail {
        if !expr_var_only_leaf_paths(t, var, layout) {
            return false;
        }
    }
    true
}

fn stmt_var_only_leaf_paths(s: &Stmt, var: &str, layout: &SoaStructLayout) -> bool {
    match s {
        Stmt::Let { name, value, .. } => {
            name != var && expr_var_only_leaf_paths(value, var, layout)
        }
        Stmt::Assign { target, value, .. } => {
            let tgt_ok = match target {
                LValue::Var(v, _) => v != var,
                LValue::Field { base, .. } => base != var,
                LValue::TableField { table, key, .. } => {
                    table != var && expr_var_only_leaf_paths(key, var, layout)
                }
                LValue::Index { base, index, .. } => {
                    base != var && expr_var_only_leaf_paths(index, var, layout)
                }
            };
            tgt_ok && expr_var_only_leaf_paths(value, var, layout)
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => expr_var_only_leaf_paths(v, var, layout),
        Stmt::ExprStmt { expr, .. } => expr_var_only_leaf_paths(expr, var, layout),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_var_only_leaf_paths(cond, var, layout)
                && var_only_used_via_leaf_paths(then_blk, var, layout)
                && else_blk
                    .as_ref()
                    .is_none_or(|eb| var_only_used_via_leaf_paths(eb, var, layout))
        }
        Stmt::While { cond, body, .. } => {
            expr_var_only_leaf_paths(cond, var, layout)
                && var_only_used_via_leaf_paths(body, var, layout)
        }
        Stmt::ForRange {
            var: lv,
            start,
            end,
            body,
            ..
        }
        | Stmt::ParFor {
            var: lv,
            start,
            end,
            body,
            ..
        } => {
            lv != var
                && expr_var_only_leaf_paths(start, var, layout)
                && expr_var_only_leaf_paths(end, var, layout)
                && var_only_used_via_leaf_paths(body, var, layout)
        }
        Stmt::ForIn {
            var: lv,
            iter,
            body,
            ..
        } => {
            lv != var
                && expr_var_only_leaf_paths(iter, var, layout)
                && var_only_used_via_leaf_paths(body, var, layout)
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            var_only_used_via_leaf_paths(body, var, layout)
        }
        _ => true,
    }
}

fn expr_var_only_leaf_paths(e: &Expr, var: &str, layout: &SoaStructLayout) -> bool {
    if let Some((FieldChainRoot::Var(base), path)) = extract_field_chain(e) {
        if base == var {
            return layout.columns.iter().any(|c| c.path == path);
        }
    }
    match e {
        Expr::Var(n, _) => n != var,
        Expr::Binary { lhs, rhs, .. } => {
            expr_var_only_leaf_paths(lhs, var, layout) && expr_var_only_leaf_paths(rhs, var, layout)
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => expr_var_only_leaf_paths(expr, var, layout),
        Expr::TableIndex { table, key, .. } => {
            table != var && expr_var_only_leaf_paths(key, var, layout)
        }
        Expr::Call { args, .. } => args
            .iter()
            .all(|a| expr_var_only_leaf_paths(&a.expr, var, layout)),
        Expr::MethodCall { receiver, args, .. } => {
            receiver != var
                && args
                    .iter()
                    .all(|a| expr_var_only_leaf_paths(&a.expr, var, layout))
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .all(|(_, v)| expr_var_only_leaf_paths(v, var, layout)),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_var_only_leaf_paths(cond, var, layout)
                && var_only_used_via_leaf_paths(then_blk, var, layout)
                && var_only_used_via_leaf_paths(else_blk, var, layout)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_var_only_leaf_paths(scrutinee, var, layout)
                && arms.iter().all(|a| {
                    a.guard
                        .as_ref()
                        .is_none_or(|g| expr_var_only_leaf_paths(g, var, layout))
                        && expr_var_only_leaf_paths(&a.body, var, layout)
                })
        }
        Expr::FormatStr { parts, .. } => parts.iter().all(|p| match p {
            FormatPart::Expr(ex) => expr_var_only_leaf_paths(ex, var, layout),
            FormatPart::Lit(_) => true,
        }),
        Expr::VecLit { elems, .. } => elems
            .iter()
            .all(|el| expr_var_only_leaf_paths(el, var, layout)),
        _ => true,
    }
}

fn replace_leaf_paths_block(
    blk: &mut Block,
    var: &str,
    vname: &str,
    idx_name: &str,
    layout: &SoaStructLayout,
) {
    for s in &mut blk.stmts {
        replace_leaf_paths_stmt(s, var, vname, idx_name, layout);
    }
    if let Some(t) = &mut blk.tail {
        replace_leaf_paths_expr(t, var, vname, idx_name, layout);
    }
}

fn replace_leaf_paths_stmt(
    s: &mut Stmt,
    var: &str,
    vname: &str,
    idx_name: &str,
    layout: &SoaStructLayout,
) {
    match s {
        Stmt::Let { value, .. } => replace_leaf_paths_expr(value, var, vname, idx_name, layout),
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::TableField { key, .. } => {
                    replace_leaf_paths_expr(key, var, vname, idx_name, layout)
                }
                LValue::Index { index, .. } => {
                    replace_leaf_paths_expr(index, var, vname, idx_name, layout)
                }
                _ => {}
            }
            replace_leaf_paths_expr(value, var, vname, idx_name, layout);
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => {
            replace_leaf_paths_expr(v, var, vname, idx_name, layout);
        }
        Stmt::ExprStmt { expr, .. } => replace_leaf_paths_expr(expr, var, vname, idx_name, layout),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_leaf_paths_expr(cond, var, vname, idx_name, layout);
            replace_leaf_paths_block(then_blk, var, vname, idx_name, layout);
            if let Some(eb) = else_blk {
                replace_leaf_paths_block(eb, var, vname, idx_name, layout);
            }
        }
        Stmt::While { cond, body, .. } => {
            replace_leaf_paths_expr(cond, var, vname, idx_name, layout);
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            replace_leaf_paths_expr(start, var, vname, idx_name, layout);
            replace_leaf_paths_expr(end, var, vname, idx_name, layout);
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        Stmt::ForIn { iter, body, .. } => {
            replace_leaf_paths_expr(iter, var, vname, idx_name, layout);
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            replace_leaf_paths_block(body, var, vname, idx_name, layout);
        }
        _ => {}
    }
}

fn replace_leaf_paths_expr(
    e: &mut Expr,
    var: &str,
    vname: &str,
    idx_name: &str,
    layout: &SoaStructLayout,
) {
    if let Some((FieldChainRoot::Var(base), path)) = extract_field_chain(e) {
        if base == var {
            if let Some(col) = layout.columns.iter().find(|c| c.path == path) {
                let s = e.span();
                let get_call = Expr::MethodCall {
                    receiver: col_var_name(vname, &col.col_suffix),
                    method: "get_unchecked".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var(idx_name.to_string(), s),
                        span: s,
                    }],
                    span: s,
                };
                *e = decode_field_from_col(&col.leaf_ty, get_call, s);
                return;
            }
        }
    }
    match e {
        Expr::Binary { lhs, rhs, .. } => {
            replace_leaf_paths_expr(lhs, var, vname, idx_name, layout);
            replace_leaf_paths_expr(rhs, var, vname, idx_name, layout);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => replace_leaf_paths_expr(expr, var, vname, idx_name, layout),
        Expr::TableIndex { key, .. } => replace_leaf_paths_expr(key, var, vname, idx_name, layout),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                replace_leaf_paths_expr(&mut a.expr, var, vname, idx_name, layout);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                replace_leaf_paths_expr(v, var, vname, idx_name, layout);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_leaf_paths_expr(cond, var, vname, idx_name, layout);
            replace_leaf_paths_block(then_blk, var, vname, idx_name, layout);
            replace_leaf_paths_block(else_blk, var, vname, idx_name, layout);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            replace_leaf_paths_expr(scrutinee, var, vname, idx_name, layout);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    replace_leaf_paths_expr(g, var, vname, idx_name, layout);
                }
                replace_leaf_paths_expr(&mut a.body, var, vname, idx_name, layout);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    replace_leaf_paths_expr(ex, var, vname, idx_name, layout);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                replace_leaf_paths_expr(el, var, vname, idx_name, layout);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_soa_block(
    blk: &mut Block,
    all_structs: &BTreeMap<String, StructDef>,
    layouts: &BTreeMap<String, SoaStructLayout>,
    sigs: &SoaSignatures,
    cur_ret_soa: Option<&SoaStructLayout>,
    is_fn_root: bool,
    soa_vars: &mut BTreeMap<String, SoaStructLayout>,
    counter: &mut usize,
    lowered_count: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut stmt in orig {
        let mut hoist = Vec::new();
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                // Case 1: Receiving a returned `Vec<S>` from a user function (`let ps = make_particles(10);`)!
                if let Expr::Call { callee, .. } = value {
                    if let Some(ret_layout) = sigs.ret_layouts.get(callee).cloned() {
                        let s = *span;
                        let vname = name.clone();
                        lower_soa_expr(
                            value,
                            all_structs,
                            layouts,
                            sigs,
                            soa_vars,
                            &mut hoist,
                            counter,
                            lowered_count,
                        );
                        *counter += 1;
                        let tmp = format!("__soa_ret_{}", *counter);
                        out.extend(hoist);
                        out.push(Stmt::Let {
                            mutable: false,
                            name: tmp.clone(),
                            ty: Some(TypeExpr::Named(soa_ret_struct_name(
                                &ret_layout.struct_name,
                            ))),
                            value: value.clone(),
                            span: s,
                        });
                        for col in &ret_layout.columns {
                            let (_, vty) = col_vec_ctor_and_ty(&col.leaf_ty);
                            out.push(Stmt::Let {
                                mutable: true,
                                name: col_var_name(&vname, &col.col_suffix),
                                ty: Some(TypeExpr::Named(vty.to_string())),
                                value: Expr::FieldAccess {
                                    expr: Box::new(Expr::Var(tmp.clone(), s)),
                                    field: col.col_suffix.clone(),
                                    span: s,
                                },
                                span: s,
                            });
                        }
                        soa_vars.insert(vname, ret_layout);
                        *lowered_count += 1;
                        continue;
                    }
                }
                // Case 2: Local `Vec<S>.new()` / `[S { ... }]` construction!
                if let Some(sname) = extract_vec_struct_name(ty.as_ref(), value, layouts) {
                    let layout = layouts[&sname].clone();
                    let s = *span;
                    let vname = name.clone();
                    let init_elems: Vec<Expr> = match value {
                        Expr::VecLit { elems, .. } => {
                            let mut es = std::mem::take(elems);
                            for el in &mut es {
                                lower_soa_expr(
                                    el,
                                    all_structs,
                                    layouts,
                                    sigs,
                                    soa_vars,
                                    &mut hoist,
                                    counter,
                                    lowered_count,
                                );
                            }
                            es
                        }
                        _ => Vec::new(),
                    };
                    out.extend(hoist);
                    for col in &layout.columns {
                        let (ctor, vty) = col_vec_ctor_and_ty(&col.leaf_ty);
                        out.push(Stmt::Let {
                            mutable: true,
                            name: col_var_name(&vname, &col.col_suffix),
                            ty: Some(TypeExpr::Named(vty.to_string())),
                            value: Expr::MethodCall {
                                receiver: "Vec".into(),
                                method: ctor.into(),
                                args: Vec::new(),
                                span: s,
                            },
                            span: s,
                        });
                    }
                    for el in init_elems {
                        emit_soa_push_stmts(&vname, &layout, el, s, counter, &mut out);
                    }
                    soa_vars.insert(vname, layout);
                    *lowered_count += 1;
                    continue;
                }
                lower_soa_expr(
                    value,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ExprStmt { expr, span } => {
                if let Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    ..
                } = expr
                {
                    if let Some(layout) = soa_vars.get(receiver.as_str()).cloned() {
                        let vname = receiver.clone();
                        let s = *span;
                        for a in args.iter_mut() {
                            lower_soa_expr(
                                &mut a.expr,
                                all_structs,
                                layouts,
                                sigs,
                                soa_vars,
                                &mut hoist,
                                counter,
                                lowered_count,
                            );
                        }
                        match method.as_str() {
                            "push" if !args.is_empty() => {
                                let arg = args.remove(0).expr;
                                out.extend(hoist);
                                emit_soa_push_stmts(&vname, &layout, arg, s, counter, &mut out);
                                continue;
                            }
                            "set" | "set_unchecked" if args.len() >= 2 => {
                                let unchecked = method == "set_unchecked";
                                let idx = args[0].expr.clone();
                                let val = args[1].expr.clone();
                                out.extend(hoist);
                                emit_soa_set_stmts(
                                    &vname, &layout, idx, val, unchecked, s, counter, &mut out,
                                );
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
                lower_soa_expr(
                    expr,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                lower_soa_expr(
                    value,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                if let LValue::Index { base, index, .. } = target {
                    if let Some(layout) = soa_vars.get(base.as_str()).cloned() {
                        let vname = base.clone();
                        let s = *span;
                        lower_soa_expr(
                            index,
                            all_structs,
                            layouts,
                            sigs,
                            soa_vars,
                            &mut hoist,
                            counter,
                            lowered_count,
                        );
                        let idx_e = (**index).clone();
                        let val_e = value.clone();
                        out.extend(hoist);
                        emit_soa_set_stmts(
                            &vname, &layout, idx_e, val_e, false, s, counter, &mut out,
                        );
                        continue;
                    }
                }
                match target {
                    LValue::TableField { key, .. } => {
                        lower_soa_expr(
                            key,
                            all_structs,
                            layouts,
                            sigs,
                            soa_vars,
                            &mut hoist,
                            counter,
                            lowered_count,
                        );
                    }
                    LValue::Index { index, .. } => {
                        lower_soa_expr(
                            index,
                            all_structs,
                            layouts,
                            sigs,
                            soa_vars,
                            &mut hoist,
                            counter,
                            lowered_count,
                        );
                    }
                    _ => {}
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
            } => {
                if let Expr::Var(vname, _) = iter {
                    if let Some(layout) = soa_vars.get(vname.as_str()).cloned() {
                        let s = *span;
                        let vname = vname.clone();
                        let mut child_soa = soa_vars.clone();
                        lower_soa_block(
                            body,
                            all_structs,
                            layouts,
                            sigs,
                            cur_ret_soa,
                            false,
                            &mut child_soa,
                            counter,
                            lowered_count,
                        );
                        *counter += 1;
                        let idx_name = format!("__soa_i_{}", *counter);
                        let len_name = format!("__soa_n_{}", *counter);
                        let first_col = col_var_name(&vname, &layout.columns[0].col_suffix);

                        let loop_stmts = if var_only_used_via_leaf_paths(body, var, &layout) {
                            // Zero-Materialization SoA Scalar Replacement!
                            // Replaces `p.pos.x` directly with `__soa_ps_pos__x.get_unchecked(__soa_i)`.
                            replace_leaf_paths_block(body, var, &vname, &idx_name, &layout);
                            std::mem::take(&mut body.stmts)
                        } else {
                            let mut dummy_hoist = Vec::new();
                            let elem_lit = build_soa_struct_read(
                                &vname,
                                &layout,
                                all_structs,
                                Expr::Var(idx_name.clone(), s),
                                true,
                                s,
                                counter,
                                &mut dummy_hoist,
                            );
                            let mut ls = Vec::with_capacity(1 + body.stmts.len());
                            ls.push(Stmt::Let {
                                mutable: false,
                                name: var.clone(),
                                ty: Some(TypeExpr::Named(layout.struct_name.clone())),
                                value: elem_lit,
                                span: s,
                            });
                            ls.extend(std::mem::take(&mut body.stmts));
                            ls
                        };

                        out.push(Stmt::Let {
                            mutable: false,
                            name: len_name.clone(),
                            ty: Some(TypeExpr::U64),
                            value: Expr::MethodCall {
                                receiver: first_col,
                                method: "len".into(),
                                args: Vec::new(),
                                span: s,
                            },
                            span: s,
                        });
                        out.push(Stmt::ForRange {
                            var: idx_name,
                            start: Expr::IntLit(0, s),
                            end: Expr::Var(len_name, s),
                            body: Block {
                                stmts: loop_stmts,
                                tail: body.tail.take(),
                                span: body.span,
                            },
                            span: s,
                        });
                        continue;
                    }
                }
                lower_soa_expr(
                    iter,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                let mut child_soa = soa_vars.clone();
                lower_soa_block(
                    body,
                    all_structs,
                    layouts,
                    sigs,
                    cur_ret_soa,
                    false,
                    &mut child_soa,
                    counter,
                    lowered_count,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value, span } => {
                if let Some(v) = value {
                    if let (Some(ret_layout), Expr::Var(vn, _)) = (cur_ret_soa, &*v) {
                        if soa_vars.contains_key(vn) {
                            *v = build_soa_ret_pack(vn, ret_layout, *span);
                            out.push(stmt);
                            continue;
                        }
                    }
                    lower_soa_expr(
                        v,
                        all_structs,
                        layouts,
                        sigs,
                        soa_vars,
                        &mut hoist,
                        counter,
                        lowered_count,
                    );
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Fail { message, .. } => {
                if let Some(m) = message {
                    lower_soa_expr(
                        m,
                        all_structs,
                        layouts,
                        sigs,
                        soa_vars,
                        &mut hoist,
                        counter,
                        lowered_count,
                    );
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_soa_expr(
                    cond,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                let mut c1 = soa_vars.clone();
                lower_soa_block(
                    then_blk,
                    all_structs,
                    layouts,
                    sigs,
                    cur_ret_soa,
                    false,
                    &mut c1,
                    counter,
                    lowered_count,
                );
                if let Some(eb) = else_blk {
                    let mut c2 = soa_vars.clone();
                    lower_soa_block(
                        eb,
                        all_structs,
                        layouts,
                        sigs,
                        cur_ret_soa,
                        false,
                        &mut c2,
                        counter,
                        lowered_count,
                    );
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::While { cond, body, .. } => {
                lower_soa_expr(
                    cond,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                let mut c = soa_vars.clone();
                lower_soa_block(
                    body,
                    all_structs,
                    layouts,
                    sigs,
                    cur_ret_soa,
                    false,
                    &mut c,
                    counter,
                    lowered_count,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                lower_soa_expr(
                    start,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                lower_soa_expr(
                    end,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                let mut c = soa_vars.clone();
                lower_soa_block(
                    body,
                    all_structs,
                    layouts,
                    sigs,
                    cur_ret_soa,
                    false,
                    &mut c,
                    counter,
                    lowered_count,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                let mut c = soa_vars.clone();
                lower_soa_block(
                    body,
                    all_structs,
                    layouts,
                    sigs,
                    cur_ret_soa,
                    false,
                    &mut c,
                    counter,
                    lowered_count,
                );
                out.push(stmt);
            }
        }
    }
    if let Some(ref mut tail) = blk.tail {
        if is_fn_root {
            if let (Some(ret_layout), Expr::Var(vn, vspan)) = (cur_ret_soa, tail.as_ref()) {
                if soa_vars.contains_key(vn) {
                    **tail = build_soa_ret_pack(vn, ret_layout, *vspan);
                    blk.stmts = out;
                    return;
                }
            }
        }
        let mut hoist = Vec::new();
        lower_soa_expr(
            tail,
            all_structs,
            layouts,
            sigs,
            soa_vars,
            &mut hoist,
            counter,
            lowered_count,
        );
        out.extend(hoist);
    }
    blk.stmts = out;
}

#[allow(clippy::too_many_arguments)]
fn lower_soa_expr(
    e: &mut Expr,
    all_structs: &BTreeMap<String, StructDef>,
    layouts: &BTreeMap<String, SoaStructLayout>,
    sigs: &SoaSignatures,
    soa_vars: &BTreeMap<String, SoaStructLayout>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    lowered_count: &mut usize,
) {
    // Normalize `Vec<u64>.new()` / `Vec<f64>.new()` / `Vec<str>.new()`
    if let Expr::MethodCall {
        receiver, method, ..
    } = e
    {
        if method == "new" {
            match receiver.as_str() {
                "Vec<u64>" => {
                    *receiver = "Vec".into();
                    return;
                }
                "Vec<f64>" => {
                    *receiver = "Vec".into();
                    *method = "new_f64".into();
                    return;
                }
                "Vec<str>" => {
                    *receiver = "Vec".into();
                    *method = "new_str".into();
                    return;
                }
                _ => {}
            }
        }
    }

    // Data-Oriented SoA Column Projection (including nested `ps[i].pos.x`!):
    // Reads ONLY the single targeted column without touching any other column!
    if let Some((FieldChainRoot::TableIndex(tname, key_expr), path)) = extract_field_chain(e) {
        if let Some(layout) = soa_vars.get(tname) {
            if let Some(col) = layout.columns.iter().find(|c| c.path == path) {
                let s = e.span();
                let mut key_owned = key_expr.clone();
                lower_soa_expr(
                    &mut key_owned,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
                let get_call = Expr::MethodCall {
                    receiver: col_var_name(tname, &col.col_suffix),
                    method: "get".into(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: key_owned,
                        span: s,
                    }],
                    span: s,
                };
                *e = decode_field_from_col(&col.leaf_ty, get_call, s);
                return;
            }
        }
    }

    match e {
        Expr::TableIndex { table, key, span } => {
            lower_soa_expr(
                key,
                all_structs,
                layouts,
                sigs,
                soa_vars,
                hoist,
                counter,
                lowered_count,
            );
            if let Some(layout) = soa_vars.get(table.as_str()) {
                let vname = table.clone();
                let idx_e = (**key).clone();
                let s = *span;
                *e = build_soa_struct_read(
                    &vname,
                    layout,
                    all_structs,
                    idx_e,
                    false,
                    s,
                    counter,
                    hoist,
                );
            }
        }
        Expr::Call { callee, args, .. } => {
            for a in args.iter_mut() {
                lower_soa_expr(
                    &mut a.expr,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
            // Expand any `Vec<S>` argument into its $K$ SoA column variables preserving `ParamMode` (`Read`/`Mut`/`Take`)!
            if let Some(pl) = sigs.param_layouts.get(callee) {
                let orig_args = std::mem::take(args);
                let mut new_args = Vec::with_capacity(orig_args.len() + 4);
                for (arg, slot) in orig_args.into_iter().zip(pl.iter()) {
                    if let (Some((expected_mode, layout)), Expr::Var(vname, vspan)) =
                        (slot, &arg.expr)
                    {
                        if soa_vars.contains_key(vname) {
                            let mode = if arg.mode != ParamMode::Read {
                                arg.mode
                            } else {
                                *expected_mode
                            };
                            for col in &layout.columns {
                                new_args.push(CallArg {
                                    mode,
                                    expr: Expr::Var(col_var_name(vname, &col.col_suffix), *vspan),
                                    span: arg.span,
                                });
                            }
                            continue;
                        }
                    }
                    new_args.push(arg);
                }
                *args = new_args;
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => {
            for a in args.iter_mut() {
                lower_soa_expr(
                    &mut a.expr,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
            if let Some(layout) = soa_vars.get(receiver.as_str()) {
                let vname = receiver.clone();
                let s = *span;
                match method.as_str() {
                    "len" => {
                        *receiver = col_var_name(&vname, &layout.columns[0].col_suffix);
                    }
                    "get" | "get_unchecked" if !args.is_empty() => {
                        let unchecked = method == "get_unchecked";
                        let idx_e = args[0].expr.clone();
                        *e = build_soa_struct_read(
                            &vname,
                            layout,
                            all_structs,
                            idx_e,
                            unchecked,
                            s,
                            counter,
                            hoist,
                        );
                    }
                    _ => {}
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            lower_soa_expr(
                lhs,
                all_structs,
                layouts,
                sigs,
                soa_vars,
                hoist,
                counter,
                lowered_count,
            );
            lower_soa_expr(
                rhs,
                all_structs,
                layouts,
                sigs,
                soa_vars,
                hoist,
                counter,
                lowered_count,
            );
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            lower_soa_expr(
                expr,
                all_structs,
                layouts,
                sigs,
                soa_vars,
                hoist,
                counter,
                lowered_count,
            );
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                lower_soa_expr(
                    v,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_soa_expr(
                        ex,
                        all_structs,
                        layouts,
                        sigs,
                        soa_vars,
                        hoist,
                        counter,
                        lowered_count,
                    );
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                lower_soa_expr(
                    el,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_soa_expr(
                cond,
                all_structs,
                layouts,
                sigs,
                soa_vars,
                hoist,
                counter,
                lowered_count,
            );
            let mut c1 = soa_vars.clone();
            lower_soa_block(
                then_blk,
                all_structs,
                layouts,
                sigs,
                None,
                false,
                &mut c1,
                counter,
                lowered_count,
            );
            let mut c2 = soa_vars.clone();
            lower_soa_block(
                else_blk,
                all_structs,
                layouts,
                sigs,
                None,
                false,
                &mut c2,
                counter,
                lowered_count,
            );
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_soa_expr(
                scrutinee,
                all_structs,
                layouts,
                sigs,
                soa_vars,
                hoist,
                counter,
                lowered_count,
            );
            for a in arms {
                if let Some(g) = &mut a.guard {
                    lower_soa_expr(
                        g,
                        all_structs,
                        layouts,
                        sigs,
                        soa_vars,
                        hoist,
                        counter,
                        lowered_count,
                    );
                }
                lower_soa_expr(
                    &mut a.body,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
        }
        _ => {}
    }
}
