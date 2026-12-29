//! Block and expression lowering for Struct-of-Arrays (SoA) `Vec<MyStruct>` rewriting.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn lower_soa_block(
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
    let mut orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    let mut stmt_idx = 0usize;
    while stmt_idx < orig.len() {
        // Case 0: Zero-materialization local SoA element binding (`let p = ps.get[_unchecked](i)` or `let p = ps[i]`)
        // when `p` is immutable and only projected to leaf fields (`p.x`, `p.pos.x`) in the rest of this block!
        let local_soa_bind = match &orig[stmt_idx] {
            Stmt::Let {
                mutable: false,
                name,
                value:
                    Expr::MethodCall {
                        receiver,
                        method,
                        args,
                        ..
                    },
                span,
                ..
            } if matches!(method.as_str(), "get" | "get_unchecked") && args.len() == 1 => {
                soa_vars.get(receiver.as_str()).cloned().map(|layout| {
                    (
                        name.clone(),
                        receiver.clone(),
                        args[0].expr.clone(),
                        method.clone(),
                        *span,
                        layout,
                    )
                })
            }
            Stmt::Let {
                mutable: false,
                name,
                value: Expr::TableIndex { table, key, .. },
                span,
                ..
            } => soa_vars.get(table.as_str()).cloned().map(|layout| {
                (
                    name.clone(),
                    table.clone(),
                    (**key).clone(),
                    "get".to_string(),
                    *span,
                    layout,
                )
            }),
            _ => None,
        };
        if let Some((p_name, vname, mut idx_expr, get_method, s, layout)) = local_soa_bind {
            let rem_stmts = &orig[stmt_idx + 1..];
            let tail_ref = blk.tail.as_deref();
            let leaf_only = rem_stmts
                .iter()
                .all(|rs| stmt_var_only_leaf_paths(rs, &p_name, &layout))
                && tail_ref.is_none_or(|t| expr_var_only_leaf_paths(t, &p_name, &layout));
            if leaf_only && !slice_mutates_soa_var(rem_stmts, tail_ref, &vname) {
                let mut hoist = Vec::new();
                lower_soa_expr(
                    &mut idx_expr,
                    all_structs,
                    layouts,
                    sigs,
                    soa_vars,
                    &mut hoist,
                    counter,
                    lowered_count,
                );
                out.extend(hoist);
                *counter += 1;
                let idx_var = format!("__soa_bind_i_{}", *counter);
                out.push(Stmt::Let {
                    mutable: false,
                    name: idx_var.clone(),
                    ty: Some(TypeExpr::U64),
                    value: idx_expr,
                    span: s,
                });
                for rs in &mut orig[stmt_idx + 1..] {
                    replace_leaf_paths_stmt_with_method(
                        rs,
                        &p_name,
                        &vname,
                        &idx_var,
                        &layout,
                        &get_method,
                    );
                }
                if let Some(t) = &mut blk.tail {
                    replace_leaf_paths_expr_with_method(
                        t,
                        &p_name,
                        &vname,
                        &idx_var,
                        &layout,
                        &get_method,
                    );
                }
                *lowered_count += 1;
                stmt_idx += 1;
                continue;
            }
        }
        let mut stmt = std::mem::replace(
            &mut orig[stmt_idx],
            Stmt::ExprStmt {
                expr: Expr::UnitLit(Span::default()),
                span: Span::default(),
            },
        );
        stmt_idx += 1;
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
                    let mut cap_arg: Option<Expr> = None;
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
                        Expr::MethodCall { method, args, .. }
                            if method == "with_capacity" && !args.is_empty() =>
                        {
                            let mut c = args[0].expr.clone();
                            lower_soa_expr(
                                &mut c,
                                all_structs,
                                layouts,
                                sigs,
                                soa_vars,
                                &mut hoist,
                                counter,
                                lowered_count,
                            );
                            cap_arg = Some(c);
                            Vec::new()
                        }
                        _ => Vec::new(),
                    };
                    out.extend(hoist);
                    let cap_var = if let Some(cap_e) = cap_arg {
                        *counter += 1;
                        let cname = format!("__soa_cap_{}", *counter);
                        out.push(Stmt::Let {
                            mutable: false,
                            name: cname.clone(),
                            ty: Some(TypeExpr::U64),
                            value: cap_e,
                            span: s,
                        });
                        Some(cname)
                    } else {
                        None
                    };
                    for col in &layout.columns {
                        let (ctor, vty, ctor_args) = if let Some(ref cname) = cap_var {
                            let (wc, vt) = col_vec_with_cap_ctor_and_ty(&col.leaf_ty);
                            (
                                wc,
                                vt,
                                vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(cname.clone(), s),
                                    span: s,
                                }],
                            )
                        } else {
                            let (nc, vt) = col_vec_ctor_and_ty(&col.leaf_ty);
                            (nc, vt, Vec::new())
                        };
                        out.push(Stmt::Let {
                            mutable: true,
                            name: col_var_name(&vname, &col.col_suffix),
                            ty: Some(TypeExpr::Named(vty.to_string())),
                            value: Expr::MethodCall {
                                receiver: "Vec".into(),
                                method: ctor.into(),
                                args: ctor_args,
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
                            "reserve" if !args.is_empty() => {
                                let cap_e = args.remove(0).expr;
                                out.extend(hoist);
                                *counter += 1;
                                let cname = format!("__soa_cap_{}", *counter);
                                out.push(Stmt::Let {
                                    mutable: false,
                                    name: cname.clone(),
                                    ty: Some(TypeExpr::U64),
                                    value: cap_e,
                                    span: s,
                                });
                                for col in &layout.columns {
                                    out.push(Stmt::ExprStmt {
                                        expr: Expr::MethodCall {
                                            receiver: col_var_name(&vname, &col.col_suffix),
                                            method: "reserve".into(),
                                            args: vec![CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::Var(cname.clone(), s),
                                                span: s,
                                            }],
                                            span: s,
                                        },
                                        span: s,
                                    });
                                }
                                continue;
                            }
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
            Stmt::Break(_) | Stmt::Continue(_) => {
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
pub(super) fn lower_soa_expr(
    e: &mut Expr,
    all_structs: &BTreeMap<String, StructDef>,
    layouts: &BTreeMap<String, SoaStructLayout>,
    sigs: &SoaSignatures,
    soa_vars: &BTreeMap<String, SoaStructLayout>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    lowered_count: &mut usize,
) {
    // Normalize `Vec<u64|f64|str|u8|f32>.new()` and `.with_capacity(n)`
    if let Expr::MethodCall {
        receiver,
        method,
        args,
        ..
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
                "Vec<u8>" => {
                    *receiver = "Vec".into();
                    *method = "new_u8".into();
                    return;
                }
                "Vec<f32>" => {
                    *receiver = "Vec".into();
                    *method = "new_f32".into();
                    return;
                }
                _ => {}
            }
        } else if method == "with_capacity" {
            let mapped = match receiver.as_str() {
                "Vec<u64>" => Some("with_capacity"),
                "Vec<f64>" => Some("with_capacity_f64"),
                "Vec<str>" => Some("with_capacity_str"),
                "Vec<u8>" => Some("with_capacity_u8"),
                "Vec<f32>" => Some("with_capacity_f32"),
                _ => None,
            };
            if let Some(m) = mapped {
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
                *receiver = "Vec".into();
                *method = m.into();
                return;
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
