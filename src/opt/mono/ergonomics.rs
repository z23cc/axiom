use super::*;

// PART 0A: ERGONOMIC LOWERING (`[a,b,c]`, `for x in vec`, `v[i]`) + BOUNDS ELISION
// ============================================================================

pub(super) fn lower_ergonomics_and_bounds(m: &mut Module, stats: &mut MonoStats) {
    let table_names: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let mut counter = 0usize;
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut vec_kinds = BTreeMap::new();
                for p in &f.params {
                    if let TypeExpr::Named(n) = &p.ty {
                        vec_kinds.insert(p.name.clone(), n.clone());
                    }
                }
                let mut safe_bounds = BTreeMap::new();
                lower_ergo_block(
                    &mut f.body,
                    &table_names,
                    &mut vec_kinds,
                    &mut safe_bounds,
                    &mut counter,
                    stats,
                );
            }
            Item::Test(t) => {
                let mut vec_kinds = BTreeMap::new();
                let mut safe_bounds = BTreeMap::new();
                lower_ergo_block(
                    &mut t.body,
                    &table_names,
                    &mut vec_kinds,
                    &mut safe_bounds,
                    &mut counter,
                    stats,
                );
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    let mut vec_kinds = BTreeMap::new();
                    for p in &mf.params {
                        if let TypeExpr::Named(n) = &p.ty {
                            vec_kinds.insert(p.name.clone(), n.clone());
                        }
                    }
                    let mut safe_bounds = BTreeMap::new();
                    lower_ergo_block(
                        &mut mf.body,
                        &table_names,
                        &mut vec_kinds,
                        &mut safe_bounds,
                        &mut counter,
                        stats,
                    );
                }
            }
            _ => {}
        }
    }
}

fn infer_veclit_ctor(elems: &[Expr], ty_hint: Option<&TypeExpr>) -> (&'static str, &'static str) {
    if let Some(TypeExpr::Named(n)) = ty_hint {
        if n == "Vec<f64>" {
            return ("new_f64", "Vec<f64>");
        }
        if n == "Vec<str>" {
            return ("new_str", "Vec<str>");
        }
    }
    if let Some(first) = elems.first() {
        match first {
            Expr::FloatLit(_, _) => return ("new_f64", "Vec<f64>"),
            Expr::StrLit(_, _) | Expr::FormatStr { .. } => return ("new_str", "Vec<str>"),
            _ => {}
        }
    }
    ("new", "Vec")
}

fn block_resizes_vec(blk: &Block, vname: &str) -> bool {
    for s in &blk.stmts {
        match s {
            Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver, method, ..
                },
                ..
            } if receiver == vname && matches!(method.as_str(), "push" | "pop") => return true,
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                if block_resizes_vec(then_blk, vname)
                    || else_blk
                        .as_ref()
                        .is_some_and(|e| block_resizes_vec(e, vname))
                {
                    return true;
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. }
                if block_resizes_vec(body, vname) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn lower_ergo_expr(
    e: &mut Expr,
    table_names: &BTreeSet<String>,
    vec_kinds: &mut BTreeMap<String, String>,
    safe_bounds: &BTreeMap<String, String>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    stats: &mut MonoStats,
) {
    match e {
        Expr::VecLit { elems, span } => {
            let s = *span;
            for el in elems.iter_mut() {
                lower_ergo_expr(
                    el,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
            let (ctor, vty) = infer_veclit_ctor(elems, None);
            *counter += 1;
            let tmp = format!("__veclit_{}", *counter);
            vec_kinds.insert(tmp.clone(), vty.to_string());
            hoist.push(Stmt::Let {
                mutable: true,
                name: tmp.clone(),
                ty: Some(TypeExpr::Named(vty.to_string())),
                value: Expr::MethodCall {
                    receiver: "Vec".into(),
                    method: ctor.into(),
                    args: Vec::new(),
                    span: s,
                },
                span: s,
            });
            for el in elems.iter() {
                hoist.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: tmp.clone(),
                        method: "push".into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: el.clone(),
                            span: s,
                        }],
                        span: s,
                    },
                    span: s,
                });
            }
            *e = Expr::Var(tmp, s);
        }
        Expr::TableIndex { table, key, span } if !table_names.contains(table) => {
            let tname = table.clone();
            let s = *span;
            lower_ergo_expr(
                key,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            let is_vec = vec_kinds
                .get(&tname)
                .is_some_and(|k| matches!(k.as_str(), "Vec" | "Vec<f64>" | "Vec<str>"));
            let is_safe = is_vec
                && matches!(key.as_ref(), Expr::Var(kv, _) if safe_bounds.get(kv) == Some(&tname));
            let method = if is_safe {
                stats.bounds_checks_elided += 1;
                "get_unchecked"
            } else {
                "get"
            };
            *e = Expr::MethodCall {
                receiver: tname,
                method: method.into(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: (**key).clone(),
                    span: s,
                }],
                span: s,
            };
        }
        Expr::Binary { lhs, rhs, .. } => {
            lower_ergo_expr(
                lhs,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            lower_ergo_expr(
                rhs,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
        }
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. } => {
            lower_ergo_expr(
                inner,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                lower_ergo_expr(
                    &mut a.expr,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                lower_ergo_expr(
                    v,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_ergo_expr(
                        ex,
                        table_names,
                        vec_kinds,
                        safe_bounds,
                        hoist,
                        counter,
                        stats,
                    );
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_ergo_expr(
                cond,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            let mut sb1 = safe_bounds.clone();
            lower_ergo_block(then_blk, table_names, vec_kinds, &mut sb1, counter, stats);
            let mut sb2 = safe_bounds.clone();
            lower_ergo_block(else_blk, table_names, vec_kinds, &mut sb2, counter, stats);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_ergo_expr(
                scrutinee,
                table_names,
                vec_kinds,
                safe_bounds,
                hoist,
                counter,
                stats,
            );
            for a in arms {
                if let Some(g) = &mut a.guard {
                    lower_ergo_expr(
                        g,
                        table_names,
                        vec_kinds,
                        safe_bounds,
                        hoist,
                        counter,
                        stats,
                    );
                }
                lower_ergo_expr(
                    &mut a.body,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    hoist,
                    counter,
                    stats,
                );
            }
        }
        _ => {}
    }
}

fn lower_ergo_block(
    blk: &mut Block,
    table_names: &BTreeSet<String>,
    vec_kinds: &mut BTreeMap<String, String>,
    safe_bounds: &mut BTreeMap<String, String>,
    counter: &mut usize,
    stats: &mut MonoStats,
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
                if let Expr::VecLit { elems, .. } = value {
                    let s = *span;
                    for el in elems.iter_mut() {
                        lower_ergo_expr(
                            el,
                            table_names,
                            vec_kinds,
                            safe_bounds,
                            &mut hoist,
                            counter,
                            stats,
                        );
                    }
                    let (ctor, vty) = infer_veclit_ctor(elems, ty.as_ref());
                    let vname = name.clone();
                    let pushes: Vec<Stmt> = elems
                        .iter()
                        .map(|el| Stmt::ExprStmt {
                            expr: Expr::MethodCall {
                                receiver: vname.clone(),
                                method: "push".into(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: el.clone(),
                                    span: s,
                                }],
                                span: s,
                            },
                            span: s,
                        })
                        .collect();
                    vec_kinds.insert(vname, vty.to_string());
                    if ty.is_none() {
                        *ty = Some(TypeExpr::Named(vty.to_string()));
                    }
                    *value = Expr::MethodCall {
                        receiver: "Vec".into(),
                        method: ctor.into(),
                        args: Vec::new(),
                        span: s,
                    };
                    out.extend(hoist);
                    out.push(stmt);
                    out.extend(pushes);
                    continue;
                }
                lower_ergo_expr(
                    value,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                if let Some(TypeExpr::Named(n)) = ty {
                    vec_kinds.insert(name.clone(), n.clone());
                } else if let Expr::MethodCall {
                    receiver, method, ..
                } = value
                {
                    if receiver == "Vec" {
                        let k = match method.as_str() {
                            "new_f64" => "Vec<f64>",
                            "new_str" => "Vec<str>",
                            _ => "Vec",
                        };
                        vec_kinds.insert(name.clone(), k.into());
                    }
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                lower_ergo_expr(
                    value,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                if let LValue::Index { base, index, .. } = target {
                    let s = *span;
                    lower_ergo_expr(
                        index,
                        table_names,
                        vec_kinds,
                        safe_bounds,
                        &mut hoist,
                        counter,
                        stats,
                    );
                    let bname = base.clone();
                    let idx_expr = (**index).clone();
                    let is_vec = vec_kinds
                        .get(&bname)
                        .is_some_and(|k| matches!(k.as_str(), "Vec" | "Vec<f64>" | "Vec<str>"));
                    let is_safe = is_vec
                        && matches!(&idx_expr, Expr::Var(kv, _) if safe_bounds.get(kv) == Some(&bname));
                    let new_val = match op {
                        AssignOp::Assign => value.clone(),
                        AssignOp::AddAssign | AssignOp::SubAssign => Expr::Binary {
                            op: if *op == AssignOp::AddAssign {
                                BinOp::Add
                            } else {
                                BinOp::Sub
                            },
                            lhs: Box::new(Expr::MethodCall {
                                receiver: bname.clone(),
                                method: if is_safe { "get_unchecked" } else { "get" }.into(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: idx_expr.clone(),
                                    span: s,
                                }],
                                span: s,
                            }),
                            rhs: Box::new(value.clone()),
                            span: s,
                        },
                    };
                    let set_m = if is_safe {
                        stats.bounds_checks_elided += 1;
                        "set_unchecked"
                    } else {
                        "set"
                    };
                    out.extend(hoist);
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: bname,
                            method: set_m.into(),
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: idx_expr,
                                    span: s,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: new_val,
                                    span: s,
                                },
                            ],
                            span: s,
                        },
                        span: s,
                    });
                    continue;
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
                let s = *span;
                lower_ergo_expr(
                    iter,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                *counter += 1;
                let idx_name = format!("__forin_i_{}", *counter);
                let len_name = format!("__forin_n_{}", *counter);
                let recv_name = if let Expr::Var(vn, _) = iter {
                    vn.clone()
                } else {
                    let vn = format!("__forin_v_{}", *counter);
                    hoist.push(Stmt::Let {
                        mutable: false,
                        name: vn.clone(),
                        ty: None,
                        value: iter.clone(),
                        span: s,
                    });
                    vn
                };
                let elem_ty = match vec_kinds.get(&recv_name).map(|x| x.as_str()) {
                    Some("Vec<f64>") => TypeExpr::F64,
                    Some("Vec<str>") => TypeExpr::Str,
                    _ => TypeExpr::U64,
                };
                let mut child_sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut child_sb, counter, stats);
                let use_unchecked = !block_resizes_vec(body, &recv_name);
                if use_unchecked {
                    stats.bounds_checks_elided += 1;
                }
                let mut loop_stmts = Vec::with_capacity(1 + body.stmts.len());
                loop_stmts.push(Stmt::Let {
                    mutable: false,
                    name: var.clone(),
                    ty: Some(elem_ty),
                    value: Expr::MethodCall {
                        receiver: recv_name.clone(),
                        method: if use_unchecked {
                            "get_unchecked"
                        } else {
                            "get"
                        }
                        .into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(idx_name.clone(), s),
                            span: s,
                        }],
                        span: s,
                    },
                    span: s,
                });
                loop_stmts.extend(std::mem::take(&mut body.stmts));
                out.extend(hoist);
                out.push(Stmt::Let {
                    mutable: false,
                    name: len_name.clone(),
                    ty: Some(TypeExpr::U64),
                    value: Expr::MethodCall {
                        receiver: recv_name,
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
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                lower_ergo_expr(
                    start,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                lower_ergo_expr(
                    end,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut child_sb = safe_bounds.clone();
                if matches!(start, Expr::IntLit(0, _)) {
                    if let Expr::MethodCall {
                        receiver, method, ..
                    } = end
                    {
                        if method == "len" && !block_resizes_vec(body, receiver) {
                            child_sb.insert(var.clone(), receiver.clone());
                        }
                    }
                }
                lower_ergo_block(body, table_names, vec_kinds, &mut child_sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ParFor {
                start, end, body, ..
            } => {
                lower_ergo_expr(
                    start,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                lower_ergo_expr(
                    end,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut child_sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut child_sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                lower_ergo_expr(
                    cond,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut sb1 = safe_bounds.clone();
                lower_ergo_block(then_blk, table_names, vec_kinds, &mut sb1, counter, stats);
                if let Some(eb) = else_blk {
                    let mut sb2 = safe_bounds.clone();
                    lower_ergo_block(eb, table_names, vec_kinds, &mut sb2, counter, stats);
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::While { cond, body, .. } => {
                lower_ergo_expr(
                    cond,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                let mut sb = safe_bounds.clone();
                lower_ergo_block(body, table_names, vec_kinds, &mut sb, counter, stats);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value: Some(v), .. } => {
                lower_ergo_expr(
                    v,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ExprStmt { expr, .. } => {
                lower_ergo_expr(
                    expr,
                    table_names,
                    vec_kinds,
                    safe_bounds,
                    &mut hoist,
                    counter,
                    stats,
                );
                out.extend(hoist);
                out.push(stmt);
            }
            _ => {
                out.extend(hoist);
                out.push(stmt);
            }
        }
    }
    if let Some(tail) = &mut blk.tail {
        let mut hoist = Vec::new();
        lower_ergo_expr(
            tail,
            table_names,
            vec_kinds,
            safe_bounds,
            &mut hoist,
            counter,
            stats,
        );
        out.extend(hoist);
    }
    blk.stmts = out;
}

// ============================================================================
// PART 0B: ZERO-COST STATIC `trait` / `impl` MONOMORPHIZATION (`0 ns`, NO VTABLES!)
