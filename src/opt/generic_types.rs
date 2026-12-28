//! Generic Data Types (`struct Pair<A, B>`, `enum Option<T>`, `enum Result<T, E>`)
//! Monomorphization and Data-Oriented SoA `Vec<MyStruct>` Lowering.
//!
//! 1. `monomorphize_generic_types(m)`:
//!    Instantiates concrete `StructDef` / `TypestateDef` items for every concrete type
//!    instantiation (e.g., `Pair<u64, f64>` -> `Pair__u64__f64`, `Option<u64>` -> `Option__u64`,
//!    `Result<u64, u64>` -> `Result__u64__u64`, `Box<Point>` -> `Box__Point`, and nested
//!    `Box<Option<u64>>` -> `Box__Option__u64`), rewrites all references across types,
//!    expressions, and match patterns, and removes the generic template declarations.
//!    Zero boxing, zero vtables, zero runtime overhead.
//!
//! 2. `lower_soa_struct_vecs(m)`:
//!    Transforms `Vec<MyStruct>` (e.g. `let mut pts: Vec<Point> = Vec<Point>.new();` or
//!    `let mut pts = [Point { ... }];`) into Data-Oriented Structure-of-Arrays (SoA) parallel
//!    column vectors (`__soa_pts_x: Vec`, `__soa_pts_y: Vec<f64>`, ...).
//!    - Cache-contiguous per-field memory layout
//!    - Column projection (`pts[i].x` only loads from the `x` column!)
//!    - Zero heap allocation per struct element
//!    - Runs before `drop_pass`, so every SoA column vector is automatically MVS-dropped with zero leaks.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

pub fn has_generic_adts(m: &Module) -> bool {
    m.items.iter().any(|it| match it {
        Item::Struct(s) => !s.type_params.is_empty(),
        Item::Typestate(ts) => !ts.type_params.is_empty(),
        _ => false,
    })
}

pub fn monomorphize_generic_types(m: &mut Module) -> usize {
    if !has_generic_adts(m) {
        return 0;
    }

    let mut gen_structs: BTreeMap<String, StructDef> = BTreeMap::new();
    let mut gen_enums: BTreeMap<String, TypestateDef> = BTreeMap::new();
    for it in &m.items {
        match it {
            Item::Struct(s) if !s.type_params.is_empty() => {
                gen_structs.insert(s.name.clone(), s.clone());
            }
            Item::Typestate(ts) if !ts.type_params.is_empty() => {
                gen_enums.insert(ts.name.clone(), ts.clone());
            }
            _ => {}
        }
    }

    let mut ctx = GenericMonoCtx {
        gen_structs,
        gen_enums,
        instantiated_names: BTreeSet::new(),
        new_items: Vec::new(),
    };

    // Rewrite all non-template items
    let mut kept_items = Vec::with_capacity(m.items.len());
    for mut it in std::mem::take(&mut m.items) {
        match &it {
            Item::Struct(s) if !s.type_params.is_empty() => continue,
            Item::Typestate(ts) if !ts.type_params.is_empty() => continue,
            _ => {}
        }
        ctx.rewrite_item(&mut it);
        kept_items.push(it);
    }

    // Drain newly instantiated items to a fixed point (handles nested generics like Box<Option<u64>>)
    let mut finalized_new = Vec::new();
    let mut idx = 0usize;
    while idx < ctx.new_items.len() {
        let mut item = ctx.new_items[idx].clone();
        idx += 1;
        ctx.rewrite_item(&mut item);
        finalized_new.push(item);
    }

    let created = finalized_new.len();
    // Place concrete type definitions before functions so all backends see them immediately
    let mut final_items = finalized_new;
    final_items.extend(kept_items);
    m.items = final_items;
    created
}

struct GenericMonoCtx {
    gen_structs: BTreeMap<String, StructDef>,
    gen_enums: BTreeMap<String, TypestateDef>,
    instantiated_names: BTreeSet<String>,
    new_items: Vec<Item>,
}

impl GenericMonoCtx {
    fn is_generic_adt(&self, base: &str) -> bool {
        self.gen_structs.contains_key(base) || self.gen_enums.contains_key(base)
    }

    fn ensure_instance(&mut self, base: &str, args: &[TypeExpr]) -> Option<String> {
        // First rewrite nested generic arguments inside `args`
        let mut norm_args: Vec<TypeExpr> = args.to_vec();
        for a in &mut norm_args {
            self.rewrite_type(a);
        }

        if let Some(sdef) = self.gen_structs.get(base).cloned() {
            if sdef.type_params.len() != norm_args.len() {
                return None;
            }
            let mangled = mangle_adt_name(base, &norm_args);
            if self.instantiated_names.insert(mangled.clone()) {
                let mut subst = BTreeMap::new();
                for (tp, arg) in sdef.type_params.iter().zip(norm_args.iter()) {
                    subst.insert(tp.clone(), arg.clone());
                }
                let fields = sdef
                    .fields
                    .iter()
                    .map(|fd| {
                        let mut ty = subst_type_expr(&fd.ty, &subst);
                        self.rewrite_type(&mut ty);
                        FieldDef {
                            name: fd.name.clone(),
                            ty,
                            span: fd.span,
                        }
                    })
                    .collect();
                self.new_items.push(Item::Struct(StructDef {
                    name: mangled.clone(),
                    type_params: Vec::new(),
                    fields,
                    span: sdef.span,
                }));
            }
            return Some(mangled);
        }

        if let Some(tdef) = self.gen_enums.get(base).cloned() {
            if tdef.type_params.len() != norm_args.len() {
                return None;
            }
            let mangled = mangle_adt_name(base, &norm_args);
            if self.instantiated_names.insert(mangled.clone()) {
                let mut subst = BTreeMap::new();
                for (tp, arg) in tdef.type_params.iter().zip(norm_args.iter()) {
                    subst.insert(tp.clone(), arg.clone());
                }
                let variants = tdef
                    .variants
                    .iter()
                    .map(|v| {
                        let fields = v
                            .fields
                            .iter()
                            .map(|fd| {
                                let mut ty = subst_type_expr(&fd.ty, &subst);
                                self.rewrite_type(&mut ty);
                                FieldDef {
                                    name: fd.name.clone(),
                                    ty,
                                    span: fd.span,
                                }
                            })
                            .collect();
                        StateVariant {
                            name: v.name.clone(),
                            fields,
                            span: v.span,
                        }
                    })
                    .collect();
                self.new_items.push(Item::Typestate(TypestateDef {
                    name: mangled.clone(),
                    type_params: Vec::new(),
                    is_linear: tdef.is_linear,
                    variants,
                    span: tdef.span,
                }));
            }
            return Some(mangled);
        }

        None
    }

    fn rewrite_generic_name_str(&mut self, raw: &str) -> String {
        if let Some((base, args)) = parse_generic_inst_str(raw) {
            if base == "Vec" && args.len() == 1 {
                let mut inner = args[0].clone();
                self.rewrite_type(&mut inner);
                return if inner == TypeExpr::U64 {
                    "Vec".into()
                } else {
                    format!("Vec<{}>", inner.display())
                };
            }
            if base == "Map" && args.len() == 2 {
                let mut k = args[0].clone();
                let mut v = args[1].clone();
                self.rewrite_type(&mut k);
                self.rewrite_type(&mut v);
                return if k == TypeExpr::U64 && v == TypeExpr::U64 {
                    "Map".into()
                } else {
                    format!("Map<{},{}>", k.display(), v.display())
                };
            }
            if let Some(mangled) = self.ensure_instance(&base, &args) {
                return mangled;
            }
        }
        raw.to_string()
    }

    fn rewrite_type(&mut self, ty: &mut TypeExpr) {
        match ty {
            TypeExpr::Named(n) => {
                *n = self.rewrite_generic_name_str(n);
            }
            TypeExpr::Typestate(base, arg) => {
                if self.is_generic_adt(base) {
                    let arg_ty = parse_type_from_str(arg);
                    if let Some(mangled) = self.ensure_instance(base, &[arg_ty]) {
                        *ty = TypeExpr::Named(mangled);
                    }
                }
            }
            TypeExpr::Union(items) => {
                for it in items {
                    self.rewrite_type(it);
                }
            }
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.rewrite_type(inner);
            }
            _ => {}
        }
    }

    fn rewrite_item(&mut self, it: &mut Item) {
        match it {
            Item::Struct(s) => {
                for f in &mut s.fields {
                    self.rewrite_type(&mut f.ty);
                }
            }
            Item::Table(t) => {
                for f in &mut t.fields {
                    self.rewrite_type(&mut f.ty);
                }
            }
            Item::Typestate(ts) => {
                for v in &mut ts.variants {
                    for f in &mut v.fields {
                        self.rewrite_type(&mut f.ty);
                    }
                }
            }
            Item::Effect(ef) => {
                for op in &mut ef.ops {
                    for p in &mut op.params {
                        self.rewrite_type(&mut p.ty);
                    }
                    self.rewrite_type(&mut op.ret_ty);
                }
            }
            Item::ExternFn(ef) => {
                for p in &mut ef.params {
                    self.rewrite_type(&mut p.ty);
                }
                self.rewrite_type(&mut ef.ret_ty);
            }
            Item::TypeAlias(td) => {
                self.rewrite_type(&mut td.base_ty);
                self.rewrite_expr(&mut td.predicate);
            }
            Item::Trait(tr) => {
                for m in &mut tr.methods {
                    for p in &mut m.params {
                        self.rewrite_type(&mut p.ty);
                    }
                    self.rewrite_type(&mut m.ret_ty);
                }
            }
            Item::Impl(im) => {
                im.target_ty = self.rewrite_generic_name_str(&im.target_ty);
                for mf in &mut im.methods {
                    self.rewrite_fn(mf);
                }
            }
            Item::Fn(f) => self.rewrite_fn(f),
            Item::Test(t) => self.rewrite_block(&mut t.body),
        }
    }

    fn rewrite_fn(&mut self, f: &mut FnDef) {
        for p in &mut f.params {
            self.rewrite_type(&mut p.ty);
        }
        self.rewrite_type(&mut f.ret_ty);
        for req in &mut f.requires {
            self.rewrite_expr(req);
        }
        for ens in &mut f.ensures {
            self.rewrite_expr(ens);
        }
        if let Some(ref mut d) = f.decreases {
            self.rewrite_expr(d);
        }
        self.rewrite_block(&mut f.body);
    }

    fn rewrite_block(&mut self, blk: &mut Block) {
        for s in &mut blk.stmts {
            self.rewrite_stmt(s);
        }
        if let Some(ref mut tail) = blk.tail {
            self.rewrite_expr(tail);
        }
    }

    fn rewrite_stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    self.rewrite_type(t);
                }
                self.rewrite_expr(value);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => self.rewrite_expr(key),
                    LValue::Index { index, .. } => self.rewrite_expr(index),
                    _ => {}
                }
                self.rewrite_expr(value);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.rewrite_expr(v);
                }
            }
            Stmt::Fail { message, .. } => {
                if let Some(m) = message {
                    self.rewrite_expr(m);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond);
                self.rewrite_block(then_blk);
                if let Some(eb) = else_blk {
                    self.rewrite_block(eb);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.rewrite_expr(cond);
                for inv in invariants {
                    self.rewrite_expr(inv);
                }
                if let Some(d) = decreases {
                    self.rewrite_expr(d);
                }
                self.rewrite_block(body);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                self.rewrite_expr(start);
                self.rewrite_expr(end);
                self.rewrite_block(body);
            }
            Stmt::ForIn { iter, body, .. } => {
                self.rewrite_expr(iter);
                self.rewrite_block(body);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.rewrite_block(body);
            }
            Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr),
        }
    }

    fn rewrite_expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs);
                self.rewrite_expr(rhs);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.rewrite_expr(expr),
            Expr::TableIndex { key, .. } => self.rewrite_expr(key),
            Expr::StructLit { name, fields, .. } => {
                *name = self.rewrite_generic_name_str(name);
                for (_, v) in fields {
                    self.rewrite_expr(v);
                }
            }
            Expr::VariantLit {
                typestate, fields, ..
            } => {
                *typestate = self.rewrite_generic_name_str(typestate);
                for (_, v) in fields {
                    self.rewrite_expr(v);
                }
            }
            Expr::Call { args, .. } => {
                for a in args {
                    self.rewrite_expr(&mut a.expr);
                }
            }
            Expr::MethodCall { receiver, args, .. } => {
                *receiver = self.rewrite_generic_name_str(receiver);
                for a in args {
                    self.rewrite_expr(&mut a.expr);
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.rewrite_expr(scrutinee);
                for arm in arms {
                    if let Pattern::Variant { typestate, .. } = &mut arm.pattern {
                        *typestate = self.rewrite_generic_name_str(typestate);
                    }
                    if let Some(g) = &mut arm.guard {
                        self.rewrite_expr(g);
                    }
                    self.rewrite_expr(&mut arm.body);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond);
                self.rewrite_block(then_blk);
                self.rewrite_block(else_blk);
            }
            Expr::TierRpc { body, .. } => self.rewrite_block(body),
            Expr::Handle { body, arms, .. } => {
                self.rewrite_expr(body);
                for arm in arms {
                    self.rewrite_expr(&mut arm.body);
                }
            }
            Expr::Closure { body, .. } => self.rewrite_expr(body),
            Expr::FormatStr { parts, .. } => {
                for p in parts {
                    if let FormatPart::Expr(ex) = p {
                        self.rewrite_expr(ex);
                    }
                }
            }
            Expr::VecLit { elems, .. } => {
                for el in elems {
                    self.rewrite_expr(el);
                }
            }
            _ => {}
        }
    }
}

fn sanitize_type_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_string()
}

fn mangle_adt_name(base: &str, args: &[TypeExpr]) -> String {
    let parts: Vec<String> = args
        .iter()
        .map(|a| sanitize_type_ident(&a.display()))
        .collect();
    format!("{}__{}", base, parts.join("__"))
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= s.len() {
        parts.push(&s[start..]);
    }
    parts
}

fn parse_type_from_str(raw: &str) -> TypeExpr {
    let s = raw.trim();
    match s {
        "u64" => TypeExpr::U64,
        "i64" => TypeExpr::I64,
        "f64" => TypeExpr::F64,
        "bool" => TypeExpr::Bool,
        "str" => TypeExpr::Str,
        "unit" => TypeExpr::Unit,
        _ => TypeExpr::Named(s.to_string()),
    }
}

fn parse_generic_inst_str(raw: &str) -> Option<(String, Vec<TypeExpr>)> {
    let lt = raw.find('<')?;
    if !raw.ends_with('>') {
        return None;
    }
    let base = raw[..lt].trim().to_string();
    let inner = &raw[lt + 1..raw.len() - 1];
    let args = split_top_level_commas(inner)
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .map(parse_type_from_str)
        .collect::<Vec<_>>();
    if args.is_empty() {
        None
    } else {
        Some((base, args))
    }
}

fn subst_type_expr(ty: &TypeExpr, subst: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Named(n) => {
            if let Some(rep) = subst.get(n) {
                return rep.clone();
            }
            if let Some((base, args)) = parse_generic_inst_str(n) {
                let new_args: Vec<String> = args
                    .iter()
                    .map(|a| subst_type_expr(a, subst).display())
                    .collect();
                return TypeExpr::Named(format!("{}<{}>", base, new_args.join(",")));
            }
            ty.clone()
        }
        TypeExpr::Typestate(base, arg) => {
            if let Some(rep) = subst.get(arg) {
                return TypeExpr::Named(format!("{}<{}>", base, rep.display()));
            }
            ty.clone()
        }
        TypeExpr::Union(alts) => {
            TypeExpr::Union(alts.iter().map(|a| subst_type_expr(a, subst)).collect())
        }
        TypeExpr::Secret(o, inner) => {
            TypeExpr::Secret(o.clone(), Box::new(subst_type_expr(inner, subst)))
        }
        TypeExpr::Tainted(inner) => TypeExpr::Tainted(Box::new(subst_type_expr(inner, subst))),
        other => other.clone(),
    }
}

// ============================================================================
// PART 2: DATA-ORIENTED SoA `Vec<MyStruct>` LOWERING
// ============================================================================

/// Lowers `Vec<MyStruct>` local containers into parallel SoA column `Vec`s (`__soa_<v>_<field>`)
/// and normalizes `Vec<u64>.new()` / `Vec<f64>.new()` / `Vec<str>.new()`.
pub fn lower_soa_struct_vecs(m: &mut Module) -> usize {
    let mut structs: BTreeMap<String, StructDef> = BTreeMap::new();
    for it in &m.items {
        if let Item::Struct(s) = it {
            if s.type_params.is_empty() && !s.fields.is_empty() && struct_is_soa_eligible(s) {
                structs.insert(s.name.clone(), s.clone());
            }
        }
    }

    let mut lowered_count = 0usize;
    let mut counter = 0usize;

    for it in &mut m.items {
        match it {
            Item::Fn(f) => {
                let mut soa_vars: BTreeMap<String, StructDef> = BTreeMap::new();
                lower_soa_block(
                    &mut f.body,
                    &structs,
                    &mut soa_vars,
                    &mut counter,
                    &mut lowered_count,
                );
            }
            Item::Test(t) => {
                let mut soa_vars: BTreeMap<String, StructDef> = BTreeMap::new();
                lower_soa_block(
                    &mut t.body,
                    &structs,
                    &mut soa_vars,
                    &mut counter,
                    &mut lowered_count,
                );
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    let mut soa_vars: BTreeMap<String, StructDef> = BTreeMap::new();
                    lower_soa_block(
                        &mut mf.body,
                        &structs,
                        &mut soa_vars,
                        &mut counter,
                        &mut lowered_count,
                    );
                }
            }
            _ => {}
        }
    }

    lowered_count
}

fn struct_is_soa_eligible(s: &StructDef) -> bool {
    s.fields.iter().all(|f| {
        matches!(
            f.ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str
        )
    })
}

fn col_var_name(vec_var: &str, field_name: &str) -> String {
    format!("__soa_{}_{}", vec_var, field_name)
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
    structs: &BTreeMap<String, StructDef>,
) -> Option<String> {
    if let Some(TypeExpr::Named(n)) = ty {
        if let Some(inner) = n.strip_prefix("Vec<").and_then(|r| r.strip_suffix('>')) {
            if structs.contains_key(inner) {
                return Some(inner.to_string());
            }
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
                if structs.contains_key(inner) {
                    return Some(inner.to_string());
                }
            }
            None
        }
        Expr::VecLit { elems, .. } => {
            if let Some(Expr::StructLit { name, .. }) = elems.first() {
                if structs.contains_key(name) {
                    return Some(name.clone());
                }
            }
            None
        }
        _ => None,
    }
}

fn emit_soa_push_stmts(
    vname: &str,
    sdef: &StructDef,
    elem_expr: Expr,
    span: Span,
    counter: &mut usize,
    out: &mut Vec<Stmt>,
) {
    if let Expr::StructLit { fields, .. } = elem_expr {
        for fd in &sdef.fields {
            if let Some((_, fexpr)) = fields.iter().find(|(fnm, _)| fnm == &fd.name) {
                let encoded = encode_field_for_col(&fd.ty, fexpr.clone(), span);
                out.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: col_var_name(vname, &fd.name),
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
    } else {
        *counter += 1;
        let tmp = format!("__soa_elem_{}", *counter);
        out.push(Stmt::Let {
            mutable: false,
            name: tmp.clone(),
            ty: Some(TypeExpr::Named(sdef.name.clone())),
            value: elem_expr,
            span,
        });
        for fd in &sdef.fields {
            let fval = Expr::FieldAccess {
                expr: Box::new(Expr::Var(tmp.clone(), span)),
                field: fd.name.clone(),
                span,
            };
            let encoded = encode_field_for_col(&fd.ty, fval, span);
            out.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: col_var_name(vname, &fd.name),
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
    sdef: &StructDef,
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
    if let Expr::StructLit { fields, .. } = val_expr {
        for fd in &sdef.fields {
            if let Some((_, fexpr)) = fields.iter().find(|(fnm, _)| fnm == &fd.name) {
                let encoded = encode_field_for_col(&fd.ty, fexpr.clone(), span);
                out.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: col_var_name(vname, &fd.name),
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
    } else {
        *counter += 1;
        let tmp = format!("__soa_val_{}", *counter);
        out.push(Stmt::Let {
            mutable: false,
            name: tmp.clone(),
            ty: Some(TypeExpr::Named(sdef.name.clone())),
            value: val_expr,
            span,
        });
        for fd in &sdef.fields {
            let fval = Expr::FieldAccess {
                expr: Box::new(Expr::Var(tmp.clone(), span)),
                field: fd.name.clone(),
                span,
            };
            let encoded = encode_field_for_col(&fd.ty, fval, span);
            out.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: col_var_name(vname, &fd.name),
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

fn build_soa_struct_read(
    vname: &str,
    sdef: &StructDef,
    idx_expr: Expr,
    unchecked: bool,
    span: Span,
    counter: &mut usize,
    hoist: &mut Vec<Stmt>,
) -> Expr {
    let idx_ref = match &idx_expr {
        Expr::Var(_, _) | Expr::IntLit(_, _) => idx_expr,
        _ => {
            *counter += 1;
            let idx_tmp = format!("__soa_idx_{}", *counter);
            hoist.push(Stmt::Let {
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
    let fields = sdef
        .fields
        .iter()
        .map(|fd| {
            let get_call = Expr::MethodCall {
                receiver: col_var_name(vname, &fd.name),
                method: get_method.into(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: idx_ref.clone(),
                    span,
                }],
                span,
            };
            (
                fd.name.clone(),
                decode_field_from_col(&fd.ty, get_call, span),
            )
        })
        .collect();
    Expr::StructLit {
        name: sdef.name.clone(),
        fields,
        span,
    }
}

fn lower_soa_block(
    blk: &mut Block,
    structs: &BTreeMap<String, StructDef>,
    soa_vars: &mut BTreeMap<String, StructDef>,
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
                if let Some(sname) = extract_vec_struct_name(ty.as_ref(), value, structs) {
                    let sdef = structs[&sname].clone();
                    let s = *span;
                    let vname = name.clone();
                    let init_elems: Vec<Expr> = match value {
                        Expr::VecLit { elems, .. } => {
                            let mut es = std::mem::take(elems);
                            for el in &mut es {
                                lower_soa_expr(
                                    el,
                                    structs,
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
                    for fd in &sdef.fields {
                        let (ctor, vty) = col_vec_ctor_and_ty(&fd.ty);
                        out.push(Stmt::Let {
                            mutable: true,
                            name: col_var_name(&vname, &fd.name),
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
                        emit_soa_push_stmts(&vname, &sdef, el, s, counter, &mut out);
                    }
                    soa_vars.insert(vname, sdef);
                    *lowered_count += 1;
                    continue;
                }
                lower_soa_expr(value, structs, soa_vars, &mut hoist, counter, lowered_count);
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
                    if let Some(sdef) = soa_vars.get(receiver.as_str()).cloned() {
                        let vname = receiver.clone();
                        let s = *span;
                        for a in args.iter_mut() {
                            lower_soa_expr(
                                &mut a.expr,
                                structs,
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
                                emit_soa_push_stmts(&vname, &sdef, arg, s, counter, &mut out);
                                continue;
                            }
                            "set" | "set_unchecked" if args.len() >= 2 => {
                                let unchecked = method == "set_unchecked";
                                let idx = args[0].expr.clone();
                                let val = args[1].expr.clone();
                                out.extend(hoist);
                                emit_soa_set_stmts(
                                    &vname, &sdef, idx, val, unchecked, s, counter, &mut out,
                                );
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
                lower_soa_expr(expr, structs, soa_vars, &mut hoist, counter, lowered_count);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                lower_soa_expr(value, structs, soa_vars, &mut hoist, counter, lowered_count);
                if let LValue::Index { base, index, .. } = target {
                    if let Some(sdef) = soa_vars.get(base.as_str()).cloned() {
                        let vname = base.clone();
                        let s = *span;
                        lower_soa_expr(
                            index,
                            structs,
                            soa_vars,
                            &mut hoist,
                            counter,
                            lowered_count,
                        );
                        let idx_e = (**index).clone();
                        let val_e = value.clone();
                        out.extend(hoist);
                        emit_soa_set_stmts(
                            &vname, &sdef, idx_e, val_e, false, s, counter, &mut out,
                        );
                        continue;
                    }
                }
                match target {
                    LValue::TableField { key, .. } => {
                        lower_soa_expr(key, structs, soa_vars, &mut hoist, counter, lowered_count);
                    }
                    LValue::Index { index, .. } => {
                        lower_soa_expr(
                            index,
                            structs,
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
                    if let Some(sdef) = soa_vars.get(vname.as_str()).cloned() {
                        let s = *span;
                        let vname = vname.clone();
                        let mut child_soa = soa_vars.clone();
                        lower_soa_block(body, structs, &mut child_soa, counter, lowered_count);
                        *counter += 1;
                        let idx_name = format!("__soa_i_{}", *counter);
                        let len_name = format!("__soa_n_{}", *counter);
                        let first_col = col_var_name(&vname, &sdef.fields[0].name);
                        let mut dummy_hoist = Vec::new();
                        let elem_lit = build_soa_struct_read(
                            &vname,
                            &sdef,
                            Expr::Var(idx_name.clone(), s),
                            true,
                            s,
                            counter,
                            &mut dummy_hoist,
                        );
                        let mut loop_stmts = Vec::with_capacity(1 + body.stmts.len());
                        loop_stmts.push(Stmt::Let {
                            mutable: false,
                            name: var.clone(),
                            ty: Some(TypeExpr::Named(sdef.name.clone())),
                            value: elem_lit,
                            span: s,
                        });
                        loop_stmts.extend(std::mem::take(&mut body.stmts));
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
                lower_soa_expr(iter, structs, soa_vars, &mut hoist, counter, lowered_count);
                let mut child_soa = soa_vars.clone();
                lower_soa_block(body, structs, &mut child_soa, counter, lowered_count);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    lower_soa_expr(v, structs, soa_vars, &mut hoist, counter, lowered_count);
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Fail { message, .. } => {
                if let Some(m) = message {
                    lower_soa_expr(m, structs, soa_vars, &mut hoist, counter, lowered_count);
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
                lower_soa_expr(cond, structs, soa_vars, &mut hoist, counter, lowered_count);
                let mut c1 = soa_vars.clone();
                lower_soa_block(then_blk, structs, &mut c1, counter, lowered_count);
                if let Some(eb) = else_blk {
                    let mut c2 = soa_vars.clone();
                    lower_soa_block(eb, structs, &mut c2, counter, lowered_count);
                }
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::While { cond, body, .. } => {
                lower_soa_expr(cond, structs, soa_vars, &mut hoist, counter, lowered_count);
                let mut c = soa_vars.clone();
                lower_soa_block(body, structs, &mut c, counter, lowered_count);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                lower_soa_expr(start, structs, soa_vars, &mut hoist, counter, lowered_count);
                lower_soa_expr(end, structs, soa_vars, &mut hoist, counter, lowered_count);
                let mut c = soa_vars.clone();
                lower_soa_block(body, structs, &mut c, counter, lowered_count);
                out.extend(hoist);
                out.push(stmt);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                let mut c = soa_vars.clone();
                lower_soa_block(body, structs, &mut c, counter, lowered_count);
                out.push(stmt);
            }
        }
    }
    if let Some(ref mut tail) = blk.tail {
        let mut hoist = Vec::new();
        lower_soa_expr(tail, structs, soa_vars, &mut hoist, counter, lowered_count);
        out.extend(hoist);
    }
    blk.stmts = out;
}

fn lower_soa_expr(
    e: &mut Expr,
    structs: &BTreeMap<String, StructDef>,
    soa_vars: &BTreeMap<String, StructDef>,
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

    // Data-Oriented SoA Column Projection: `pts[i].field` reads ONLY the `field` column!
    if let Expr::FieldAccess { expr, field, span } = e {
        if let Expr::TableIndex { table, key, .. } = expr.as_mut() {
            if let Some(sdef) = soa_vars.get(table.as_str()) {
                if let Some(fd) = sdef.fields.iter().find(|f| f.name == *field) {
                    let s = *span;
                    lower_soa_expr(key, structs, soa_vars, hoist, counter, lowered_count);
                    let get_call = Expr::MethodCall {
                        receiver: col_var_name(table, &fd.name),
                        method: "get".into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: (**key).clone(),
                            span: s,
                        }],
                        span: s,
                    };
                    *e = decode_field_from_col(&fd.ty, get_call, s);
                    return;
                }
            }
        }
    }

    match e {
        Expr::TableIndex { table, key, span } => {
            lower_soa_expr(key, structs, soa_vars, hoist, counter, lowered_count);
            if let Some(sdef) = soa_vars.get(table.as_str()) {
                let vname = table.clone();
                let idx_e = (**key).clone();
                let s = *span;
                *e = build_soa_struct_read(&vname, sdef, idx_e, false, s, counter, hoist);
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
                    structs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
            if let Some(sdef) = soa_vars.get(receiver.as_str()) {
                let vname = receiver.clone();
                let s = *span;
                match method.as_str() {
                    "len" => {
                        *receiver = col_var_name(&vname, &sdef.fields[0].name);
                    }
                    "get" | "get_unchecked" if !args.is_empty() => {
                        let unchecked = method == "get_unchecked";
                        let idx_e = args[0].expr.clone();
                        *e = build_soa_struct_read(
                            &vname, sdef, idx_e, unchecked, s, counter, hoist,
                        );
                    }
                    _ => {}
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            lower_soa_expr(lhs, structs, soa_vars, hoist, counter, lowered_count);
            lower_soa_expr(rhs, structs, soa_vars, hoist, counter, lowered_count);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            lower_soa_expr(expr, structs, soa_vars, hoist, counter, lowered_count);
        }
        Expr::Call { args, .. } => {
            for a in args {
                lower_soa_expr(
                    &mut a.expr,
                    structs,
                    soa_vars,
                    hoist,
                    counter,
                    lowered_count,
                );
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                lower_soa_expr(v, structs, soa_vars, hoist, counter, lowered_count);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    lower_soa_expr(ex, structs, soa_vars, hoist, counter, lowered_count);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                lower_soa_expr(el, structs, soa_vars, hoist, counter, lowered_count);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            lower_soa_expr(cond, structs, soa_vars, hoist, counter, lowered_count);
            let mut c1 = soa_vars.clone();
            lower_soa_block(then_blk, structs, &mut c1, counter, lowered_count);
            let mut c2 = soa_vars.clone();
            lower_soa_block(else_blk, structs, &mut c2, counter, lowered_count);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            lower_soa_expr(scrutinee, structs, soa_vars, hoist, counter, lowered_count);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    lower_soa_expr(g, structs, soa_vars, hoist, counter, lowered_count);
                }
                lower_soa_expr(
                    &mut a.body,
                    structs,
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
