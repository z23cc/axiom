//! Struct-of-Arrays (SoA) column layout, encoding, push/set/read/pack AST builders.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct SoaColumn {
    pub(super) col_suffix: String,
    pub(super) path: Vec<String>,
    pub(super) leaf_ty: TypeExpr,
}

#[derive(Debug, Clone)]
pub(super) struct SoaStructLayout {
    pub(super) struct_name: String,
    pub(super) columns: Vec<SoaColumn>,
}

pub(super) struct SoaSignatures {
    /// fn_name -> Vec<Option<(ParamMode, SoaStructLayout)>> aligned with original `f.params`
    pub(super) param_layouts: BTreeMap<String, Vec<Option<(ParamMode, SoaStructLayout)>>>,
    /// fn_name -> SoaStructLayout for functions returning `Vec<S>`
    pub(super) ret_layouts: BTreeMap<String, SoaStructLayout>,
}

pub(super) fn soa_ret_struct_name(sname: &str) -> String {
    format!("__SoaVec_{}", sname)
}

pub(super) fn extract_vec_inner_struct(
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

pub(super) fn flatten_struct_fields(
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
            TypeExpr::Named(compact)
                if matches!(compact.as_str(), "u8" | "u16" | "u32" | "i32" | "f32") =>
            {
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

pub(super) fn col_var_name(vec_var: &str, col_suffix: &str) -> String {
    format!("__soa_{}_{}", vec_var, col_suffix)
}

pub(super) fn col_vec_ctor_and_ty(field_ty: &TypeExpr) -> (&'static str, &'static str) {
    match field_ty {
        TypeExpr::F64 => ("new_f64", "Vec<f64>"),
        TypeExpr::Str => ("new_str", "Vec<str>"),
        TypeExpr::Named(n) if n == "u8" => ("new_u8", "Vec<u8>"),
        TypeExpr::Named(n) if n == "f32" => ("new_f32", "Vec<f32>"),
        _ => ("new", "Vec"),
    }
}

pub(super) fn col_vec_with_cap_ctor_and_ty(field_ty: &TypeExpr) -> (&'static str, &'static str) {
    match field_ty {
        TypeExpr::F64 => ("with_capacity_f64", "Vec<f64>"),
        TypeExpr::Str => ("with_capacity_str", "Vec<str>"),
        TypeExpr::Named(n) if n == "u8" => ("with_capacity_u8", "Vec<u8>"),
        TypeExpr::Named(n) if n == "f32" => ("with_capacity_f32", "Vec<f32>"),
        _ => ("with_capacity", "Vec"),
    }
}

pub(super) fn encode_field_for_col(field_ty: &TypeExpr, val: Expr, span: Span) -> Expr {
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

pub(super) fn decode_field_from_col(field_ty: &TypeExpr, get_expr: Expr, span: Span) -> Expr {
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

pub(super) fn extract_vec_struct_name(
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
        } if method == "new" || method == "with_capacity" => {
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
pub(super) fn extract_from_struct_lit<'a>(e: &'a Expr, path: &[String]) -> Option<&'a Expr> {
    if path.is_empty() {
        return Some(e);
    }
    if let Expr::StructLit { fields, .. } = e {
        let (_, sub) = fields.iter().find(|(fnm, _)| fnm == &path[0])?;
        return extract_from_struct_lit(sub, &path[1..]);
    }
    None
}

pub(super) fn build_field_chain_from_var(root_var: &str, path: &[String], span: Span) -> Expr {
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

pub(super) fn emit_soa_push_stmts(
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
pub(super) fn emit_soa_set_stmts(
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

pub(super) fn build_nested_struct_lit(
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
pub(super) fn build_soa_struct_read(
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

pub(super) fn build_soa_ret_pack(vname: &str, layout: &SoaStructLayout, span: Span) -> Expr {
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
