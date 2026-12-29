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

mod layout;
mod lower;
mod rewrite;

use layout::*;
use lower::*;
use rewrite::*;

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
                let mut param_col_names: BTreeSet<String> = BTreeSet::new();
                for p in &f.params {
                    if let Some(sname) = extract_vec_inner_struct(&p.ty, &layouts) {
                        let layout = layouts[&sname].clone();
                        for col in &layout.columns {
                            let (_, vty) = col_vec_ctor_and_ty(&col.leaf_ty);
                            let cname = col_var_name(&p.name, &col.col_suffix);
                            param_col_names.insert(cname.clone());
                            new_params.push(Param {
                                mode: p.mode,
                                name: cname,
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
                eliminate_dead_soa_columns(&mut f.body, &layouts, &param_col_names);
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
                eliminate_dead_soa_columns(&mut t.body, &layouts, &BTreeSet::new());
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
                    eliminate_dead_soa_columns(&mut mf.body, &layouts, &BTreeSet::new());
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

fn is_vec_col_ctor(e: &Expr) -> bool {
    matches!(
        e,
        Expr::MethodCall { receiver, method, .. }
            if receiver == "Vec"
                && matches!(
                    method.as_str(),
                    "new"
                        | "new_f64"
                        | "new_str"
                        | "new_u8"
                        | "new_f32"
                        | "with_capacity"
                        | "with_capacity_f64"
                        | "with_capacity_str"
                        | "with_capacity_u8"
                        | "with_capacity_f32"
                )
    )
}

fn is_pure_col_arg(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => is_pure_col_arg(expr),
        Expr::Binary { lhs, rhs, .. } => is_pure_col_arg(lhs) && is_pure_col_arg(rhs),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            is_pure_col_arg(cond)
                && then_blk.stmts.is_empty()
                && else_blk.stmts.is_empty()
                && then_blk.tail.as_deref().is_none_or(is_pure_col_arg)
                && else_blk.tail.as_deref().is_none_or(is_pure_col_arg)
        }
        _ => false,
    }
}

fn collect_local_soa_groups(
    blk: &Block,
    layouts: &BTreeMap<String, SoaStructLayout>,
    param_cols: &BTreeSet<String>,
    let_counts: &mut BTreeMap<String, usize>,
    groups: &mut Vec<Vec<String>>,
) {
    for s in &blk.stmts {
        if let Stmt::Let { name, .. } = s {
            if name.starts_with("__soa_") {
                *let_counts.entry(name.clone()).or_insert(0) += 1;
            }
        }
    }
    let stmts = &blk.stmts;
    let mut i = 0;
    while i < stmts.len() {
        let mut matched_len = 0;
        if let Stmt::Let { name, value, .. } = &stmts[i] {
            if name.starts_with("__soa_") && !param_cols.contains(name) && is_vec_col_ctor(value) {
                'layout_loop: for layout in layouts.values() {
                    let k = layout.columns.len();
                    if k < 2 || i + k > stmts.len() {
                        continue;
                    }
                    let first_sfx = format!("_{}", layout.columns[0].col_suffix);
                    let Some(prefix) = name
                        .strip_prefix("__soa_")
                        .and_then(|r| r.strip_suffix(&first_sfx))
                    else {
                        continue;
                    };
                    if prefix.is_empty() {
                        continue;
                    }
                    let mut col_names = Vec::with_capacity(k);
                    for (off, col) in layout.columns.iter().enumerate() {
                        let expected = col_var_name(prefix, &col.col_suffix);
                        match &stmts[i + off] {
                            Stmt::Let {
                                name: n2,
                                value: v2,
                                ..
                            } if n2 == &expected
                                && !param_cols.contains(n2)
                                && is_vec_col_ctor(v2) =>
                            {
                                col_names.push(expected);
                            }
                            _ => continue 'layout_loop,
                        }
                    }
                    groups.push(col_names);
                    matched_len = k;
                    break;
                }
            }
        }
        if matched_len > 0 {
            i += matched_len;
            continue;
        }
        match &stmts[i] {
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_local_soa_groups(then_blk, layouts, param_cols, let_counts, groups);
                if let Some(eb) = else_blk {
                    collect_local_soa_groups(eb, layouts, param_cols, let_counts, groups);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                collect_local_soa_groups(body, layouts, param_cols, let_counts, groups);
            }
            _ => {}
        }
        i += 1;
    }
}

fn mark_expr_soa_reads(e: &Expr, tracked: &BTreeSet<String>, live: &mut BTreeSet<String>) {
    match e {
        Expr::Var(n, _) => {
            if tracked.contains(n) {
                live.insert(n.clone());
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            // `.len()` can be redirected to any surviving anchor column in the same group.
            if tracked.contains(receiver) && !(method == "len" && args.is_empty()) {
                live.insert(receiver.clone());
            }
            for a in args {
                mark_expr_soa_reads(&a.expr, tracked, live);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                mark_expr_soa_reads(&a.expr, tracked, live);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            mark_expr_soa_reads(lhs, tracked, live);
            mark_expr_soa_reads(rhs, tracked, live);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => mark_expr_soa_reads(expr, tracked, live),
        Expr::TableIndex { table, key, .. } => {
            if tracked.contains(table) {
                live.insert(table.clone());
            }
            mark_expr_soa_reads(key, tracked, live);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                mark_expr_soa_reads(v, tracked, live);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                mark_expr_soa_reads(el, tracked, live);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            mark_expr_soa_reads(cond, tracked, live);
            mark_block_soa_reads(then_blk, tracked, live);
            mark_block_soa_reads(else_blk, tracked, live);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            mark_expr_soa_reads(scrutinee, tracked, live);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    mark_expr_soa_reads(g, tracked, live);
                }
                mark_expr_soa_reads(&arm.body, tracked, live);
            }
        }
        Expr::Closure { body, .. } => mark_expr_soa_reads(body, tracked, live),
        Expr::Handle { body, arms, .. } => {
            mark_expr_soa_reads(body, tracked, live);
            for h in arms {
                mark_expr_soa_reads(&h.body, tracked, live);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            mark_expr_soa_reads(receiver, tracked, live);
            for a in args {
                mark_expr_soa_reads(&a.expr, tracked, live);
            }
        }
        Expr::TierRpc { body, .. } => mark_block_soa_reads(body, tracked, live),
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    mark_expr_soa_reads(ex, tracked, live);
                }
            }
        }
        Expr::Old(inner, _) => mark_expr_soa_reads(inner, tracked, live),
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Hole { .. } => {}
    }
}

fn mark_block_soa_reads(blk: &Block, tracked: &BTreeSet<String>, live: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if tracked.contains(name) && is_vec_col_ctor(value) {
                    if let Expr::MethodCall { args, .. } = value {
                        for a in args {
                            mark_expr_soa_reads(&a.expr, tracked, live);
                        }
                    }
                } else {
                    mark_expr_soa_reads(value, tracked, live);
                }
            }
            Stmt::ExprStmt { expr, .. } => {
                if let Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    ..
                } = expr
                {
                    if tracked.contains(receiver)
                        && matches!(
                            method.as_str(),
                            "push" | "set" | "set_unchecked" | "reserve"
                        )
                    {
                        for a in args {
                            mark_expr_soa_reads(&a.expr, tracked, live);
                        }
                        if !args.iter().all(|a| is_pure_col_arg(&a.expr)) {
                            live.insert(receiver.clone());
                        }
                        continue;
                    }
                }
                mark_expr_soa_reads(expr, tracked, live);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) | LValue::Field { base: v, .. } => {
                        if tracked.contains(v) {
                            live.insert(v.clone());
                        }
                    }
                    LValue::TableField { table, key, .. } => {
                        if tracked.contains(table) {
                            live.insert(table.clone());
                        }
                        mark_expr_soa_reads(key, tracked, live);
                    }
                    LValue::Index { base, index, .. } => {
                        if tracked.contains(base) {
                            live.insert(base.clone());
                        }
                        mark_expr_soa_reads(index, tracked, live);
                    }
                }
                mark_expr_soa_reads(value, tracked, live);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => mark_expr_soa_reads(v, tracked, live),
            Stmt::Return { value: None, .. } | Stmt::Fail { message: None, .. } => {}
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                mark_expr_soa_reads(cond, tracked, live);
                mark_block_soa_reads(then_blk, tracked, live);
                if let Some(eb) = else_blk {
                    mark_block_soa_reads(eb, tracked, live);
                }
            }
            Stmt::While { cond, body, .. } => {
                mark_expr_soa_reads(cond, tracked, live);
                mark_block_soa_reads(body, tracked, live);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                mark_expr_soa_reads(start, tracked, live);
                mark_expr_soa_reads(end, tracked, live);
                mark_block_soa_reads(body, tracked, live);
            }
            Stmt::ForIn { iter, body, .. } => {
                mark_expr_soa_reads(iter, tracked, live);
                mark_block_soa_reads(body, tracked, live);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                mark_block_soa_reads(body, tracked, live);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(t) = &blk.tail {
        mark_expr_soa_reads(t, tracked, live);
    }
}

fn rewrite_expr_len_redirect(e: &mut Expr, len_redirect: &BTreeMap<String, String>) {
    match e {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if method == "len" && args.is_empty() {
                if let Some(anchor) = len_redirect.get(receiver.as_str()) {
                    *receiver = anchor.clone();
                }
            }
            for a in args {
                rewrite_expr_len_redirect(&mut a.expr, len_redirect);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                rewrite_expr_len_redirect(&mut a.expr, len_redirect);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_expr_len_redirect(lhs, len_redirect);
            rewrite_expr_len_redirect(rhs, len_redirect);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => rewrite_expr_len_redirect(expr, len_redirect),
        Expr::TableIndex { key, .. } => rewrite_expr_len_redirect(key, len_redirect),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                rewrite_expr_len_redirect(v, len_redirect);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                rewrite_expr_len_redirect(el, len_redirect);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            rewrite_expr_len_redirect(cond, len_redirect);
            strip_dead_cols_block(then_blk, &BTreeSet::new(), len_redirect);
            strip_dead_cols_block(else_blk, &BTreeSet::new(), len_redirect);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            rewrite_expr_len_redirect(scrutinee, len_redirect);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    rewrite_expr_len_redirect(g, len_redirect);
                }
                rewrite_expr_len_redirect(&mut arm.body, len_redirect);
            }
        }
        Expr::Closure { body, .. } => rewrite_expr_len_redirect(body, len_redirect),
        Expr::Handle { body, arms, .. } => {
            rewrite_expr_len_redirect(body, len_redirect);
            for h in arms {
                rewrite_expr_len_redirect(&mut h.body, len_redirect);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            rewrite_expr_len_redirect(receiver, len_redirect);
            for a in args {
                rewrite_expr_len_redirect(&mut a.expr, len_redirect);
            }
        }
        Expr::TierRpc { body, .. } => {
            strip_dead_cols_block(body, &BTreeSet::new(), len_redirect);
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    rewrite_expr_len_redirect(ex, len_redirect);
                }
            }
        }
        _ => {}
    }
}

fn strip_dead_cols_block(
    blk: &mut Block,
    dead: &BTreeSet<String>,
    len_redirect: &BTreeMap<String, String>,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut s in orig {
        match &mut s {
            Stmt::Let { name, value, .. } => {
                if dead.contains(name) && is_vec_col_ctor(value) {
                    continue;
                }
                rewrite_expr_len_redirect(value, len_redirect);
            }
            Stmt::ExprStmt { expr, .. } => {
                if let Expr::MethodCall {
                    receiver, method, ..
                } = expr
                {
                    if dead.contains(receiver)
                        && matches!(
                            method.as_str(),
                            "push" | "set" | "set_unchecked" | "reserve"
                        )
                    {
                        continue;
                    }
                }
                rewrite_expr_len_redirect(expr, len_redirect);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => rewrite_expr_len_redirect(key, len_redirect),
                    LValue::Index { index, .. } => rewrite_expr_len_redirect(index, len_redirect),
                    _ => {}
                }
                rewrite_expr_len_redirect(value, len_redirect);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => rewrite_expr_len_redirect(v, len_redirect),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                rewrite_expr_len_redirect(cond, len_redirect);
                strip_dead_cols_block(then_blk, dead, len_redirect);
                if let Some(eb) = else_blk {
                    strip_dead_cols_block(eb, dead, len_redirect);
                }
            }
            Stmt::While { cond, body, .. } => {
                rewrite_expr_len_redirect(cond, len_redirect);
                strip_dead_cols_block(body, dead, len_redirect);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                rewrite_expr_len_redirect(start, len_redirect);
                rewrite_expr_len_redirect(end, len_redirect);
                strip_dead_cols_block(body, dead, len_redirect);
            }
            Stmt::ForIn { iter, body, .. } => {
                rewrite_expr_len_redirect(iter, len_redirect);
                strip_dead_cols_block(body, dead, len_redirect);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                strip_dead_cols_block(body, dead, len_redirect);
            }
            _ => {}
        }
        out.push(s);
    }
    blk.stmts = out;
    if let Some(t) = &mut blk.tail {
        rewrite_expr_len_redirect(t, len_redirect);
    }
}

/// Auto-SoA Dead-Column Elimination (DCE):
/// Drops write-only, non-escaping columns of local `Vec<Struct>` variables (redirecting `.len()`
/// queries to a surviving live anchor column) so unread struct fields cost 0 bytes and 0 cycles!
fn eliminate_dead_soa_columns(
    blk: &mut Block,
    layouts: &BTreeMap<String, SoaStructLayout>,
    param_cols: &BTreeSet<String>,
) {
    let mut let_counts = BTreeMap::new();
    let mut groups = Vec::new();
    collect_local_soa_groups(blk, layouts, param_cols, &mut let_counts, &mut groups);
    if groups.is_empty() {
        return;
    }
    // Skip any group whose column names are shadowed in multiple sibling blocks.
    groups.retain(|g| {
        g.iter()
            .all(|c| let_counts.get(c).copied().unwrap_or(0) == 1)
    });
    if groups.is_empty() {
        return;
    }
    let tracked: BTreeSet<String> = groups.iter().flatten().cloned().collect();
    let mut live = BTreeSet::new();
    mark_block_soa_reads(blk, &tracked, &mut live);

    let mut dead = BTreeSet::new();
    let mut len_redirect = BTreeMap::new();
    for g in &groups {
        let anchor = g
            .iter()
            .find(|c| live.contains(*c))
            .cloned()
            .unwrap_or_else(|| g[0].clone());
        for c in g {
            if c != &anchor && !live.contains(c) {
                dead.insert(c.clone());
                len_redirect.insert(c.clone(), anchor.clone());
            }
        }
    }
    if !dead.is_empty() {
        strip_dead_cols_block(blk, &dead, &len_redirect);
    }
}
