//! Generic Data Types (`struct Pair<A, B>`, `enum Option<T>`, `enum Result<T, E>`)
//! Monomorphization and Data-Oriented SoA `Vec<MyStruct>` Lowering.
//!
//! 1. `monomorphize_generic_types(m)`:
//!    Instantiates concrete `StructDef` / `TypestateDef` items for every concrete type
//!    instantiation (e.g., `Pair<u64, f64>` -> `Pair$u64$f64`, `Option<u64>` -> `Option$u64`,
//!    `Result<u64, u64>` -> `Result$u64$u64`, `Box<Point>` -> `Box$Point`, and nested
//!    `Box<Option<u64>>` -> `Box$Option$24u64`), rewrites all references across types,
//!    expressions, and match patterns, and removes the generic template declarations.
//!    Zero boxing, zero vtables, zero runtime overhead.
//!
//! 2. `lower_soa_struct_vecs(m)`:
//!    Transforms `Vec<MyStruct>` (e.g. `let mut pts: Vec<Point> = Vec<Point>.new();` or
//!    `let mut pts = [new Point { ... }];`) into Data-Oriented Structure-of-Arrays (SoA) parallel
//!    column vectors (`__soa_pts_x: Vec`, `__soa_pts_y: Vec<f64>`, ...).
//!    - Cache-contiguous per-field memory layout
//!    - Column projection (`pts[i].x` only loads from the `x` column!)
//!    - Zero heap allocation per struct element
//!    - Runs before `drop_pass`, so every SoA column vector is automatically MVS-dropped with zero leaks.

use crate::ast::*;
use crate::opt::generic_growth::endless_growth;
use crate::opt::walk::each_enum;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn has_generic_adts(m: &Module) -> bool {
    m.items.iter().any(|it| match it {
        Item::Struct(s) => !s.type_params.is_empty(),
        Item::Typestate(ts) => !ts.type_params.is_empty(),
        Item::Impl(im) => !im.type_params.is_empty(),
        // The library function for a method of a container, such as `clone`.
        Item::Fn(f) => {
            !f.type_params.is_empty() && f.origin_module.as_deref() == Some("<stdlib>/std_result")
        }
        _ => false,
    })
}

pub(crate) fn monomorphize_generic_types(m: &mut Module) -> usize {
    monomorphize_with(m, &mut [])
}

/// Also writes each of `types` as the module names it afterwards.
pub(crate) fn monomorphize_with(m: &mut Module, types: &mut [TypeExpr]) -> usize {
    monomorphize_including(m, types, &mut [])
}

/// Proof templates share the concrete module's type names and may request more instances.
pub(crate) fn monomorphize_including(
    m: &mut Module,
    types: &mut [TypeExpr],
    templates: &mut [FnDef],
) -> usize {
    if !has_generic_adts(m) {
        return 0;
    }

    // Resolve unparameterized tuple literals (`(e0, e1)` parsed as `StructLit { name: "Tuple2" }`)
    // into concrete `TupleN<T0,T1,...>` instantiations before monomorphizing generic ADTs.
    resolve_tuple_literals(m);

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

    // The checker rejects these, but some commands compile without it.
    for endless in endless_growth(m) {
        gen_structs.remove(endless.type_name);
        gen_enums.remove(endless.type_name);
    }

    let mut ctx = GenericMonoCtx {
        aliases: Aliases::of(m),
        gen_structs,
        gen_enums,
        gen_impls: generic_impls(m).cloned().collect(),
        instantiated_names: BTreeSet::new(),
        new_items: Vec::new(),
    };

    // Rewrite all non-template items
    let mut kept_items = Vec::with_capacity(m.items.len());
    for mut it in std::mem::take(&mut m.items) {
        match &it {
            Item::Struct(s) if !s.type_params.is_empty() => continue,
            Item::Typestate(ts) if !ts.type_params.is_empty() => continue,
            Item::Impl(im) if !im.type_params.is_empty() => continue,
            _ => {}
        }
        ctx.rewrite_item(&mut it);
        kept_items.push(it);
    }

    for ty in types {
        ctx.rewrite_type(ty);
    }

    for f in templates {
        ctx.rewrite_fn_types(f);
    }

    // Drain newly instantiated items to a fixed point (handles nested generics & generic impl methods!)
    let mut finalized_types = Vec::new();
    let mut finalized_impls = Vec::new();
    let mut idx = 0usize;
    while idx < ctx.new_items.len() {
        let mut item = ctx.new_items[idx].clone();
        idx += 1;
        ctx.rewrite_item(&mut item);
        if matches!(item, Item::Impl(_)) {
            finalized_impls.push(item);
        } else {
            finalized_types.push(item);
        }
    }

    let created = finalized_types.len() + finalized_impls.len();
    // Place concrete type definitions first, then kept items, then concrete impls
    let mut final_items = finalized_types;
    final_items.extend(kept_items);
    final_items.extend(finalized_impls);
    m.items = final_items;
    created
}

/// Resolve bare `StructLit { name: "Tuple2" | "Tuple3" | "Tuple4" }` into concrete
/// `TupleN<T0,T1,...>` names using bottom-up expression typing and top-down expected types.
fn resolve_tuple_literals(m: &mut Module) {
    let declared = crate::verify::expr_ty::DeclaredTypes::of(m);
    let mut fn_param_tys: BTreeMap<String, Vec<TypeExpr>> = BTreeMap::new();
    let mut struct_field_tys: BTreeMap<String, BTreeMap<String, TypeExpr>> = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                fn_param_tys.insert(
                    f.name.clone(),
                    f.params.iter().map(|p| p.ty.clone()).collect(),
                );
            }
            Item::Struct(s) if s.type_params.is_empty() => {
                let mut flds = BTreeMap::new();
                for fd in &s.fields {
                    flds.insert(fd.name.clone(), fd.ty.clone());
                }
                struct_field_tys.insert(s.name.clone(), flds);
            }
            _ => {}
        }
    }

    struct TupleResolver<'a> {
        declared: &'a crate::verify::expr_ty::DeclaredTypes,
        fn_param_tys: &'a BTreeMap<String, Vec<TypeExpr>>,
        struct_field_tys: &'a BTreeMap<String, BTreeMap<String, TypeExpr>>,
        /// What the function returns.
        ret_ty: TypeExpr,
    }

    impl<'a> TupleResolver<'a> {
        fn expected_tuple_args(
            &self,
            expected: Option<&TypeExpr>,
            arity: usize,
        ) -> Option<Vec<TypeExpr>> {
            let ty = expected?;
            let resolved = self.declared.resolve(ty);
            let TypeExpr::Named(n) = resolved else {
                return None;
            };
            let (base, args) = parse_generic_inst_str(n)?;
            if base == format!("Tuple{arity}") && args.len() == arity {
                Some(args)
            } else {
                None
            }
        }

        fn infer_ty(&self, e: &Expr, env: &BTreeMap<String, TypeExpr>) -> Option<TypeExpr> {
            self.declared
                .expr_ty(e, &|name| env.get(name).cloned().map(Some))
        }

        fn resolve_block(
            &self,
            blk: &mut Block,
            env: &BTreeMap<String, TypeExpr>,
            tail_expected: Option<&TypeExpr>,
        ) {
            let mut local_env = env.clone();
            for st in &mut blk.stmts {
                self.resolve_stmt(st, &mut local_env);
            }
            if let Some(ref mut t) = blk.tail {
                self.resolve_expr(t, &local_env, tail_expected);
            }
        }

        // Specialization erases refinements such as u8. Recover them from the
        // declared tuple alias while its original type arguments are available.
        fn tuple_alias_projection(
            &self,
            value: &Expr,
            env: &BTreeMap<String, TypeExpr>,
        ) -> Option<TypeExpr> {
            let Expr::FieldAccess { expr, field, .. } = value else {
                return None;
            };
            let Expr::Var(tmp, _) = expr.as_ref() else {
                return None;
            };
            let arity = tuple_binding_arity(tmp)?;
            let ty = env.get(tmp)?;
            if self.declared.resolve(ty) == ty {
                return None;
            }
            self.expected_tuple_args(Some(ty), arity)?
                .get(tuple_index(field)?)
                .cloned()
        }

        fn resolve_stmt(&self, st: &mut Stmt, env: &mut BTreeMap<String, TypeExpr>) {
            match st {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    if ty.is_none() {
                        *ty = self.tuple_alias_projection(value, env);
                    }
                    self.resolve_expr(value, env, ty.as_ref());
                    let resolved_ty = ty.clone().or_else(|| self.infer_ty(value, env));
                    if let Some(t) = resolved_ty {
                        env.insert(name.clone(), t);
                    }
                }
                Stmt::Assign { target, value, .. } => {
                    let target_ty = match target {
                        LValue::Var(vn, _) => env.get(vn).cloned(),
                        LValue::TableField { key, .. } => {
                            self.resolve_expr(key, env, None);
                            None
                        }
                        LValue::Index { index, .. } => {
                            self.resolve_expr(index, env, None);
                            None
                        }
                        _ => None,
                    };
                    self.resolve_expr(value, env, target_ty.as_ref());
                }
                Stmt::Return { value: Some(v), .. } => {
                    self.resolve_expr(v, env, Some(&self.ret_ty));
                }
                Stmt::Fail {
                    message: Some(v), ..
                }
                | Stmt::ExprStmt { expr: v, .. } => {
                    self.resolve_expr(v, env, None);
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.resolve_expr(cond, env, Some(&TypeExpr::Bool));
                    self.resolve_block(then_blk, env, None);
                    if let Some(eb) = else_blk {
                        self.resolve_block(eb, env, None);
                    }
                }
                Stmt::While {
                    cond,
                    invariants,
                    decreases,
                    body,
                    ..
                } => {
                    self.resolve_expr(cond, env, Some(&TypeExpr::Bool));
                    for inv in invariants {
                        self.resolve_expr(inv, env, Some(&TypeExpr::Bool));
                    }
                    if let Some(d) = decreases {
                        self.resolve_expr(d, env, None);
                    }
                    self.resolve_block(body, env, None);
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                }
                | Stmt::ParFor {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    self.resolve_expr(start, env, Some(&TypeExpr::U64));
                    self.resolve_expr(end, env, Some(&TypeExpr::U64));
                    let mut inner = env.clone();
                    inner.insert(var.clone(), TypeExpr::U64);
                    self.resolve_block(body, &inner, None);
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    self.resolve_expr(iter, env, None);
                    let mut inner = env.clone();
                    if let Some(TypeExpr::Named(ref n)) = self.infer_ty(iter, env)
                        && let Some(elem) = crate::verify::expr_ty::vec_elem_ty(n)
                    {
                        inner.insert(var.clone(), elem);
                    }
                    self.resolve_block(body, &inner, None);
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => {
                    self.resolve_block(body, env, None);
                }
                _ => {}
            }
        }

        fn resolve_expr(
            &self,
            e: &mut Expr,
            env: &BTreeMap<String, TypeExpr>,
            expected: Option<&TypeExpr>,
        ) {
            match e {
                Expr::StructLit { name, fields, .. }
                    if matches!(name.as_str(), "Tuple2" | "Tuple3" | "Tuple4") =>
                {
                    let exp_args = self.expected_tuple_args(expected, fields.len());
                    // Preserve initializer evaluation order while assigning types by field.
                    let mut concrete = vec![TypeExpr::U64.display(); fields.len()];
                    for (pos, (field, fe)) in fields.iter_mut().enumerate() {
                        let i = tuple_index(field)
                            .filter(|&i| i < concrete.len())
                            .unwrap_or(pos);
                        let exp_i = exp_args.as_ref().and_then(|v| v.get(i));
                        self.resolve_expr(fe, env, exp_i);
                        let inferred = || Some(self.declared.widened(self.infer_ty(fe, env)?));
                        let chosen = exp_i.cloned().or_else(inferred);
                        concrete[i] = chosen.unwrap_or(TypeExpr::U64).display();
                    }
                    *name = format!("{}<{}>", name, concrete.join(","));
                }
                Expr::StructLit { name, fields, .. } => {
                    let sfields = self.struct_field_tys.get(name.as_str());
                    for (fname, fe) in fields {
                        let fexp = sfields.and_then(|m| m.get(fname.as_str()));
                        self.resolve_expr(fe, env, fexp);
                    }
                }
                Expr::VariantLit { fields, .. } => {
                    for (_, fe) in fields {
                        self.resolve_expr(fe, env, None);
                    }
                }
                Expr::Binary { lhs, rhs, .. } => {
                    self.resolve_expr(lhs, env, None);
                    self.resolve_expr(rhs, env, None);
                }
                Expr::Unary { expr, .. }
                | Expr::FieldAccess { expr, .. }
                | Expr::TableIndex { key: expr, .. }
                | Expr::Old(expr, _)
                | Expr::Declassify { expr, .. }
                | Expr::Sanitize { expr, .. }
                | Expr::Comptime { expr, .. }
                | Expr::Try { expr, .. } => self.resolve_expr(expr, env, None),
                Expr::Call { callee, args, .. } => {
                    let ptys = self.fn_param_tys.get(callee.as_str());
                    for (i, a) in args.iter_mut().enumerate() {
                        self.resolve_expr(&mut a.expr, env, ptys.and_then(|p| p.get(i)));
                    }
                }
                Expr::MethodCall { args, .. } => {
                    for a in args {
                        self.resolve_expr(&mut a.expr, env, None);
                    }
                }
                Expr::MethodCallExpr { receiver, args, .. } => {
                    self.resolve_expr(receiver, env, None);
                    for a in args {
                        self.resolve_expr(&mut a.expr, env, None);
                    }
                }
                Expr::IfExpr {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.resolve_expr(cond, env, Some(&TypeExpr::Bool));
                    self.resolve_block(then_blk, env, expected);
                    self.resolve_block(else_blk, env, expected);
                }
                Expr::Match {
                    scrutinee, arms, ..
                } => {
                    fn bind_pat_tys(
                        declared: &crate::verify::expr_ty::DeclaredTypes,
                        pat: &Pattern,
                        pat_ty: Option<&TypeExpr>,
                        out: &mut BTreeMap<String, TypeExpr>,
                    ) {
                        match pat {
                            Pattern::Bind(b) => {
                                if let Some(t) = pat_ty {
                                    out.insert(b.clone(), t.clone());
                                }
                            }
                            Pattern::Variant {
                                typestate,
                                variant,
                                bind: Some(b),
                                ..
                            } => {
                                out.insert(
                                    b.clone(),
                                    TypeExpr::Typestate(typestate.clone(), variant.clone()),
                                );
                            }
                            Pattern::Tuple(pats) => {
                                for (i, sub) in pats.iter().enumerate() {
                                    let fty = pat_ty.and_then(|t| {
                                        let TypeExpr::Named(n) = declared.resolve(t) else {
                                            return None;
                                        };
                                        parse_generic_inst_str(n)
                                            .and_then(|(_, args)| args.get(i).cloned())
                                            .or_else(|| {
                                                declared.field(n, &format!("_{i}")).cloned()
                                            })
                                    });
                                    bind_pat_tys(declared, sub, fty.as_ref(), out);
                                }
                            }
                            Pattern::Or(pats) => {
                                for pat in pats {
                                    bind_pat_tys(declared, pat, pat_ty, out);
                                }
                            }
                            _ => {}
                        }
                    }
                    self.resolve_expr(scrutinee, env, None);
                    let sty = self.infer_ty(scrutinee, env);
                    for arm in arms {
                        let mut arm_env = env.clone();
                        bind_pat_tys(self.declared, &arm.pattern, sty.as_ref(), &mut arm_env);
                        if let Some(ref mut g) = arm.guard {
                            self.resolve_expr(g, &arm_env, Some(&TypeExpr::Bool));
                        }
                        self.resolve_expr(&mut arm.body, &arm_env, expected);
                    }
                }
                Expr::VecLit { elems, .. } => {
                    let elem_exp = expected.and_then(|t| match t {
                        TypeExpr::Named(n) => crate::verify::expr_ty::vec_elem_ty(n),
                        _ => None,
                    });
                    for el in elems {
                        self.resolve_expr(el, env, elem_exp.as_ref());
                    }
                }
                Expr::FormatStr { parts, .. } => {
                    for p in parts {
                        if let FormatPart::Expr(ex) = p {
                            self.resolve_expr(ex, env, None);
                        }
                    }
                }
                Expr::Handle { body, arms, .. } => {
                    self.resolve_expr(body, env, expected);
                    for arm in arms {
                        self.resolve_expr(&mut arm.body, env, None);
                    }
                }
                Expr::Closure { params, body, .. } => {
                    let mut cenv = env.clone();
                    for p in params {
                        cenv.insert(p.clone(), TypeExpr::U64);
                    }
                    self.resolve_expr(body, &cenv, None);
                }
                Expr::TierRpc { body, .. } => {
                    self.resolve_block(body, env, expected);
                }
                _ => {}
            }
        }
    }

    let resolver = |ret_ty: &TypeExpr| TupleResolver {
        declared: &declared,
        fn_param_tys: &fn_param_tys,
        struct_field_tys: &struct_field_tys,
        ret_ty: ret_ty.clone(),
    };

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                let mut env = BTreeMap::new();
                for p in &f.params {
                    env.insert(p.name.clone(), p.ty.clone());
                }
                let ret = f.ret_ty.clone();
                resolver(&ret).resolve_block(&mut f.body, &env, Some(&ret));
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                let self_ty = TypeExpr::Named(im.target_ty.clone());
                for mf in &mut im.methods {
                    if !mf.type_params.is_empty() {
                        continue;
                    }
                    let mut env = BTreeMap::new();
                    for p in &mf.params {
                        if p.name == "self" {
                            env.insert("self".into(), self_ty.clone());
                        } else {
                            env.insert(p.name.clone(), p.ty.clone());
                        }
                    }
                    let ret = mf.ret_ty.clone();
                    resolver(&ret).resolve_block(&mut mf.body, &env, Some(&ret));
                }
            }
            Item::Test(t) => {
                let env = BTreeMap::new();
                resolver(&TypeExpr::Unit).resolve_block(&mut t.body, &env, None);
            }
            _ => {}
        }
    }
}

/// Generic impls to match against each concrete instance.
pub(super) fn generic_impls(m: &Module) -> impl Iterator<Item = &ImplDef> {
    m.items.iter().filter_map(|item| match item {
        Item::Impl(im) if !im.type_params.is_empty() => Some(im),
        _ => None,
    })
}

struct GenericMonoCtx {
    /// `Box<Id>` is the type `Box<u64>` if `Id` is an alias of `u64`.
    aliases: Aliases,
    gen_structs: BTreeMap<String, StructDef>,
    gen_enums: BTreeMap<String, TypestateDef>,
    gen_impls: Vec<ImplDef>,
    instantiated_names: BTreeSet<String>,
    new_items: Vec<Item>,
}

impl GenericMonoCtx {
    fn is_generic_adt(&self, base: &str) -> bool {
        self.gen_structs.contains_key(base) || self.gen_enums.contains_key(base)
    }

    fn instantiate_matching_impls(&mut self, base: &str, args: &[TypeExpr], mangled: &str) {
        let impls = self.gen_impls.clone();
        for im in impls {
            let Some((im_base, im_args)) = parse_generic_inst_str(&im.target_ty) else {
                continue;
            };
            if im_base != base || im_args.len() != args.len() {
                continue;
            }
            // Match before nested ADTs lose their arguments to name mangling.
            let actual: Vec<_> = args.iter().map(|arg| self.aliases.expand(arg)).collect();
            let mut subst = BTreeMap::new();
            for (pattern, arg) in im_args.iter().zip(&actual) {
                unify_type_params(pattern, arg, &im.type_params, &mut subst);
            }
            // Inference keeps the first binding. Check fixed arguments and repeated uses too.
            if im.type_params.iter().any(|tp| !subst.contains_key(tp))
                || im_args.iter().zip(&actual).any(|(pattern, arg)| {
                    self.aliases.expand(&subst_type_expr(pattern, &subst)) != *arg
                })
            {
                continue;
            }
            let mut concrete_methods = Vec::with_capacity(im.methods.len());
            for mf in &im.methods {
                let mut cmf = mf.clone();
                subst_fn_types(&mut cmf, &subst);
                concrete_methods.push(cmf);
            }
            self.new_items.push(Item::Impl(ImplDef {
                type_params: Vec::new(),
                trait_name: im.trait_name.clone(),
                target_ty: mangled.to_string(),
                methods: concrete_methods,
                span: im.span,
            }));
        }
    }

    fn ensure_instance(&mut self, base: &str, args: &[TypeExpr]) -> Option<String> {
        // First rewrite nested generic arguments inside `args`
        let mut norm_args = args.to_vec();
        if self.aliases.brackets.hold_types(base) {
            for arg in &mut norm_args {
                *arg = self.aliases.expand(arg);
                self.rewrite_type(arg);
            }
        }

        if let Some(sdef) = self.gen_structs.get(base) {
            if sdef.type_params.len() != norm_args.len() {
                return None;
            }
            let mangled = instance_name(base, &norm_args);
            if self.instantiated_names.insert(mangled.clone()) {
                let sdef = sdef.clone();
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
                            is_priv: fd.is_priv,
                            span: fd.span,
                        }
                    })
                    .collect();
                self.new_items.push(Item::Struct(StructDef {
                    repr: sdef.repr,
                    name: mangled.clone(),
                    type_params: Vec::new(),
                    fields,
                    origin_module: sdef.origin_module.clone(),
                    span: sdef.span,
                }));
                self.instantiate_matching_impls(base, args, &mangled);
            }
            return Some(mangled);
        }

        if let Some(tdef) = self.gen_enums.get(base) {
            if tdef.type_params.len() != norm_args.len() {
                return None;
            }
            let mangled = instance_name(base, &norm_args);
            if self.instantiated_names.insert(mangled.clone()) {
                let tdef = tdef.clone();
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
                                    is_priv: fd.is_priv,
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
                self.instantiate_matching_impls(base, args, &mangled);
            }
            return Some(mangled);
        }

        None
    }

    fn rewrite_generic_name_str(&mut self, raw: &str) -> String {
        // Preserve the physical element type just as Aliases::expand does.
        if matches!(raw, "Vec<u8>" | "Vec<f32>") {
            return raw.to_owned();
        }
        let Some((base, args)) = parse_generic_inst_str(raw) else {
            return raw.to_string();
        };
        if let Some(mangled) = self.ensure_instance(&base, &args) {
            return mangled;
        }
        if self.is_generic_adt(&base) || !self.aliases.brackets.hold_types(&base) {
            return raw.to_string();
        }
        let args: Vec<_> = args
            .iter()
            .map(|arg| {
                let mut arg = self.aliases.expand(arg);
                self.rewrite_type(&mut arg);
                arg.display()
            })
            .collect();
        generic_instance(&base, &args.join(",")).display()
    }

    fn rewrite_type(&mut self, ty: &mut TypeExpr) {
        match ty {
            TypeExpr::Fn { params, ret, .. } => {
                for param in params {
                    self.rewrite_type(param);
                }
                self.rewrite_type(ret);
            }
            TypeExpr::Named(n) => {
                *n = self.rewrite_generic_name_str(n);
                // The state of an enum, which was text in the brackets of another type.
                let state = parse_generic_inst_str(n)
                    .filter(|(base, _)| !self.aliases.brackets.hold_types(base));
                if let Some((base, args)) = state
                    && let [TypeExpr::Named(variant)] = args.as_slice()
                {
                    *ty = TypeExpr::Typestate(base, variant.clone());
                }
            }
            TypeExpr::Typestate(base, arg) => {
                if self.is_generic_adt(base) {
                    let arg_ty = TypeExpr::parse(arg);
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
        if f.type_params.is_empty() {
            self.rewrite_fn_types(f);
        }
    }

    fn rewrite_fn_types(&mut self, f: &mut FnDef) {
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
            Stmt::Break(_) | Stmt::Continue(_) => {}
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
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.rewrite_expr(receiver);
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
                    each_enum(&mut arm.pattern, &mut |name| {
                        *name = self.rewrite_generic_name_str(name);
                    });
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

/// The name of the copy of `base` for `args`. No name in a program has a `$`, and two different
/// lists of arguments never give the same name.
fn instance_name(base: &str, args: &[TypeExpr]) -> String {
    let mut name = base.to_string();
    for arg in args {
        name.push('$');
        for c in arg.display().chars() {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
            } else {
                name.push_str(&format!("${:02x}", c as u32));
            }
        }
    }
    name
}

/// `text` with every `instance_name` in it as a program writes that type.
pub fn written_types(text: &str) -> String {
    let in_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let mut written = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(in_name) {
        written.push_str(&rest[..start]);
        rest = &rest[start..];
        let (name, tail) = rest.split_at(rest.find(|c| !in_name(c)).unwrap_or(rest.len()));
        written.push_str(&written_type(name).unwrap_or_else(|| name.into()));
        rest = tail;
    }
    written + rest
}

fn written_type(name: &str) -> Option<String> {
    let (base, tail) = name.split_once('$').filter(|(base, _)| !base.is_empty())?;
    let mut args: Vec<String> = Vec::new();
    for part in tail.split('$') {
        if !part.starts_with(|c: char| c.is_ascii_digit()) {
            args.push(part.into());
            continue;
        }
        let code = u8::from_str_radix(part.get(..2)?, 16).ok()?;
        let arg = args.last_mut()?;
        arg.push(char::from(code));
        arg.push_str(&part[2..]);
    }
    let args: Vec<_> = args.iter().map(|arg| written_types(arg)).collect();
    Some(format!("{base}<{}>", args.join(",")))
}

/// The base and the arguments of `raw` if it is the text of one generic type, not of a union.
pub fn parse_generic_inst_str(raw: &str) -> Option<(String, Vec<TypeExpr>)> {
    let lt = raw.find('<')?;
    if !raw.ends_with('>') || split_top_level(raw, '|').len() > 1 {
        return None;
    }
    let base = raw[..lt].trim().to_string();
    let inner = &raw[lt + 1..raw.len() - 1];
    let args = split_top_level(inner, ',')
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .map(TypeExpr::parse)
        .collect::<Vec<_>>();
    if args.is_empty() {
        None
    } else {
        Some((base, args))
    }
}

/// The type `base<args>`. A container of `u64` is written without arguments.
pub(crate) fn generic_instance(base: &str, args: &str) -> TypeExpr {
    TypeExpr::Named(match (base, args) {
        ("Vec" | "Channel", "u64") | ("Map", "u64,u64") => base.into(),
        _ => format!("{base}<{args}>"),
    })
}

pub fn subst_type_expr(ty: &TypeExpr, subst: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Fn { params, ret, uses } => TypeExpr::Fn {
            params: params.iter().map(|p| subst_type_expr(p, subst)).collect(),
            ret: Box::new(subst_type_expr(ret, subst)),
            uses: uses.clone(),
        },
        TypeExpr::Named(n) => {
            if let Some(rep) = subst.get(n) {
                return rep.clone();
            }
            if let Some((base, args)) = parse_generic_inst_str(n) {
                let new_args: Vec<String> = args
                    .iter()
                    .map(|a| subst_type_expr(a, subst).display())
                    .collect();
                return generic_instance(&base, &new_args.join(","));
            }
            ty.clone()
        }
        TypeExpr::Typestate(base, arg) => {
            if let Some(rep) = subst.get(arg) {
                return generic_instance(base, &rep.display());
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
        TypeExpr::Key(table) => match subst.get(table) {
            Some(rep) => TypeExpr::Key(rep.display()),
            None => ty.clone(),
        },
        other => other.clone(),
    }
}

/// `ty` without `Secret` and `Tainted`.
pub(crate) fn unlabelled(ty: &TypeExpr) -> TypeExpr {
    match ty {
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => unlabelled(inner),
        TypeExpr::Union(alts) => TypeExpr::Union(alts.iter().map(unlabelled).collect()),
        TypeExpr::Named(n) if n.contains("Secret<") || n.contains("Tainted<") => {
            match parse_generic_inst_str(n) {
                Some((base, args)) => {
                    let args: Vec<_> = args.iter().map(|a| unlabelled(a).display()).collect();
                    generic_instance(&base, &args.join(","))
                }
                None => ty.clone(),
            }
        }
        _ => ty.clone(),
    }
}

/// `m` with `Secret<owner, str>` in the place of each alias of it, and the same for every other
/// type that holds a label. The rules for labels look at the type and not behind its name.
pub(crate) fn with_labels_in_view(m: &Module) -> Cow<'_, Module> {
    let mut aliases = Aliases::of(m);
    aliases.targets.retain(|_, ty| {
        let text = ty.display();
        text.contains("Secret<") || text.contains("Tainted<")
    });
    if aliases.len() == 0 {
        return Cow::Borrowed(m);
    }
    let mut m = m.clone();
    map_module_types(&mut m, &aliases);
    Cow::Owned(m)
}

/// Takes `Secret` and `Tainted` out of every type written in `m`, and `taint(e)` and the like out
/// of every expression. Only the checker uses them. A value holds no trace of them, so that
/// `Map<Tainted<str>, u64>` must run as `Map<str, u64>` does, and `taint(v)` must move `v`.
pub(crate) fn erase_labels(m: &mut Module) {
    map_module_types(m, &Unlabelled);
}

struct Unlabelled;

impl Rewrite for Unlabelled {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr {
        unlabelled(ty)
    }

    fn expr(&self, e: &mut Expr) {
        while let Some(inner) = e.relabelled() {
            *e = inner.clone();
        }
        // The parser writes a call on a variable in this way.
        if let Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } = e
        {
            if receiver.relabelled().is_none() {
                return;
            }
            self.expr(receiver);
            if let Expr::Var(name, _) = receiver.as_ref() {
                *e = Expr::MethodCall {
                    receiver: name.clone(),
                    method: std::mem::take(method),
                    args: std::mem::take(args),
                    span: *span,
                };
            }
        }
    }
}

/// The aliases that are defined by themselves, such as `A` and `B` in `type A = B; type B = Vec<A>`.
/// In each result an alias names the next one, and the last names the first. An alias starts at
/// most one result, and every cycle of `m` goes through an alias that starts one.
pub(crate) fn alias_cycles(m: &Module) -> Vec<Vec<&RefinementTypeDef>> {
    AliasSearch::of(m).cycles
}

/// Tells the types in `Base<..>` from the other names there. A variant or an owner may have the
/// name of an alias, as in `type Open = Conn<Open>`, and does not stand for it.
#[derive(Clone, Default)]
pub(super) struct Brackets {
    generic_types: BTreeSet<String>,
    /// The enums without type parameters. `Conn` is one if `type Open = Conn<Open>` is in the
    /// module and `Conn` is not, because its import is not loaded.
    enums: BTreeSet<String>,
}

impl Brackets {
    pub(super) fn of(m: &Module) -> Self {
        AliasSearch::of(m).brackets
    }

    fn declared(m: &Module) -> Self {
        let mut brackets = Brackets::default();
        for item in &m.items {
            match item {
                Item::Struct(s) if !s.type_params.is_empty() => {
                    brackets.generic_types.insert(s.name.clone());
                }
                Item::Typestate(ts) if ts.type_params.is_empty() => {
                    brackets.enums.insert(ts.name.clone());
                }
                Item::Typestate(ts) => {
                    brackets.generic_types.insert(ts.name.clone());
                }
                _ => {}
            }
        }
        brackets
    }

    pub(super) fn hold_types(&self, base: &str) -> bool {
        matches!(base, "Vec" | "Map" | "Channel") || !self.enums.contains(base)
    }

    fn can_be_enum(&self, base: &str) -> bool {
        !matches!(base, "Vec" | "Map" | "Channel") && !self.generic_types.contains(base)
    }
}

#[derive(Default)]
struct AliasSearch<'m> {
    aliases: BTreeMap<&'m str, &'m RefinementTypeDef>,
    brackets: Brackets,
    visited: BTreeSet<&'m str>,
    /// Each alias with the `Conn` of the `Conn<..>` that named it, if that can be an enum.
    path: Vec<(&'m RefinementTypeDef, Option<String>)>,
    cycles: Vec<Vec<&'m RefinementTypeDef>>,
}

impl<'m> AliasSearch<'m> {
    fn of(m: &'m Module) -> Self {
        let mut search = AliasSearch {
            brackets: Brackets::declared(m),
            ..AliasSearch::default()
        };
        for item in &m.items {
            if let Item::TypeAlias(td) = item {
                search.aliases.insert(&td.name, td);
            }
        }
        loop {
            let enums = search.brackets.enums.len();
            for item in &m.items {
                if let Item::TypeAlias(td) = item {
                    search.visit(&td.name, None);
                }
            }
            if search.brackets.enums.len() == enums {
                return search;
            }
            // A cycle through a new enum can have hidden another one.
            search.visited.clear();
            search.cycles.clear();
        }
    }

    fn visit(&mut self, name: &str, in_brackets_of: Option<&str>) {
        let Some(&td) = self.aliases.get(name) else {
            return;
        };
        let in_brackets_of = in_brackets_of.map(String::from);
        if let Some(start) = self.path.iter().position(|(td, _)| td.name == name) {
            let on_cycle = self.path[start + 1..].iter().map(|(_, base)| base);
            let enums: Vec<_> = on_cycle.chain([&in_brackets_of]).flatten().collect();
            if !enums.is_empty() {
                self.brackets.enums.extend(enums.into_iter().cloned());
            } else if self.cycles.iter().all(|cycle| cycle[0].name != name) {
                let cycle = self.path[start..].iter().map(|(td, _)| *td);
                self.cycles.push(cycle.collect());
            }
        } else if self.visited.insert(&td.name) {
            self.path.push((td, in_brackets_of));
            self.follow(&td.base_ty);
            self.path.pop();
        }
    }

    fn follow(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Named(n) if self.aliases.contains_key(n.as_str()) => self.visit(n, None),
            TypeExpr::Named(n) => {
                if let Some((base, args)) = parse_generic_inst_str(n) {
                    self.follow_args(&base, &args);
                    // `Vec<I>` is `Vec` if `I` is an alias of `u64`, and `Vec` can be an alias.
                    let args: Vec<_> = args.iter().map(|a| self.target(a).display()).collect();
                    if generic_instance(&base, &args.join(",")).display() == base {
                        self.visit(&base, None);
                    }
                }
            }
            TypeExpr::Typestate(base, arg) => self.follow_args(base, &[TypeExpr::parse(arg)]),
            TypeExpr::Union(alts) => alts.iter().for_each(|t| self.follow(t)),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.follow(inner),
            _ => {}
        }
    }

    fn follow_args(&mut self, base: &str, args: &[TypeExpr]) {
        if !self.brackets.hold_types(base) {
            return;
        }
        for arg in args {
            match arg {
                TypeExpr::Named(n) if self.aliases.contains_key(n.as_str()) => {
                    let can_be_enum = args.len() == 1 && self.brackets.can_be_enum(base);
                    self.visit(n, can_be_enum.then_some(base));
                }
                _ => self.follow(arg),
            }
        }
    }

    /// The type behind `ty` if that is an alias. Bounded, because the alias can be on a cycle.
    fn target<'t>(&'t self, mut ty: &'t TypeExpr) -> &'t TypeExpr {
        for _ in 0..self.aliases.len() {
            match ty {
                TypeExpr::Named(n) => match self.aliases.get(n.as_str()) {
                    Some(td) => ty = &td.base_ty,
                    None => break,
                },
                _ => break,
            }
        }
        ty
    }
}

/// The type behind every alias of a module. An alias may name another one. One that is defined
/// by itself has no such type, so it is left out.
#[derive(Clone, Default)]
pub(crate) struct Aliases {
    constrained: BTreeSet<String>,
    /// Without the names of other aliases.
    targets: BTreeMap<String, TypeExpr>,
    /// As the program declares them.
    declared: BTreeMap<String, TypeExpr>,
    brackets: Brackets,
}

impl Aliases {
    pub(crate) fn of(m: &Module) -> Self {
        let search = AliasSearch::of(m);
        let target = |td: &&RefinementTypeDef| (td.name.clone(), td.base_ty.clone());
        let mut aliases = Aliases {
            constrained: search
                .aliases
                .values()
                .filter(|td| !matches!(td.predicate, Expr::BoolLit(true, _)))
                .map(|td| td.name.clone())
                .collect(),
            targets: search.aliases.values().map(target).collect(),
            declared: BTreeMap::new(),
            brackets: search.brackets,
        };
        for td in search.cycles.into_iter().flatten() {
            aliases.targets.remove(&td.name);
        }
        let mut targets = aliases.targets.clone();
        // Each round follows one more name; stop early as soon as expansion converges.
        for _ in 1..targets.len() {
            let mut changed = false;
            for ty in targets.values_mut() {
                let next = aliases.expand(ty);
                if next != *ty {
                    *ty = next;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        aliases.declared = std::mem::replace(&mut aliases.targets, targets);
        aliases
    }

    pub(crate) fn len(&self) -> usize {
        self.targets.len()
    }

    pub(crate) fn strip_plain<'a>(&'a self, mut ty: &'a TypeExpr) -> &'a TypeExpr {
        while let TypeExpr::Named(name) = ty {
            if self.constrained.contains(name) {
                break;
            }
            let Some(base) = self.declared(name) else {
                break;
            };
            ty = base;
        }
        ty
    }

    pub(crate) fn target(&self, name: &str) -> Option<&TypeExpr> {
        self.targets.get(name)
    }

    /// The type that the program gives the alias `name`, which can name other aliases.
    pub(crate) fn declared(&self, name: &str) -> Option<&TypeExpr> {
        self.declared.get(name)
    }

    /// `ty` with the type behind every alias that it names.
    pub(crate) fn expand(&self, ty: &TypeExpr) -> TypeExpr {
        match ty {
            TypeExpr::Secret(o, i) => TypeExpr::Secret(o.clone(), Box::new(self.expand(i))),
            TypeExpr::Tainted(i) => TypeExpr::Tainted(Box::new(self.expand(i))),
            TypeExpr::Union(v) => TypeExpr::Union(v.iter().map(|t| self.expand(t)).collect()),
            TypeExpr::Fn { params, ret, uses } => TypeExpr::Fn {
                params: params.iter().map(|p| self.expand(p)).collect(),
                ret: Box::new(self.expand(ret)),
                uses: uses.clone(),
            },
            TypeExpr::Named(n) => {
                if matches!(n.as_str(), "Vec<u8>" | "Vec<f32>") {
                    return ty.clone();
                }
                if let Some(target) = self.target(n) {
                    return target.clone();
                }
                let Some((base, args)) = parse_generic_inst_str(n) else {
                    return ty.clone();
                };
                if !self.brackets.hold_types(&base) {
                    return ty.clone();
                }
                let args: Vec<_> = args.iter().map(|a| self.expand(a).display()).collect();
                generic_instance(&base, &args.join(","))
            }
            // The parser reads every `Base<Name>` as a state of an enum.
            TypeExpr::Typestate(base, arg) if self.brackets.hold_types(base) => {
                if base == "Vec" && matches!(arg.as_str(), "u8" | "f32") {
                    return TypeExpr::Named(format!("Vec<{arg}>"));
                }
                match self.target(arg) {
                    Some(target) => generic_instance(base, &target.display()),
                    None => ty.clone(),
                }
            }
            _ => ty.clone(),
        }
    }
}

/// The names that a program gives to `u8` and `f32` without a condition of its own. A `Vec` stores
/// these two in fewer bytes, so the name has to mean the same type there.
struct PackedNames(BTreeMap<String, TypeExpr>);

impl PackedNames {
    fn of(m: &Module) -> Self {
        let aliases = m.items.iter().filter_map(|item| match item {
            Item::TypeAlias(td) if matches!(td.predicate, Expr::BoolLit(true, _)) => {
                Some((td.name.as_str(), &td.base_ty))
            }
            _ => None,
        });
        let aliases: BTreeMap<_, _> = aliases.collect();
        let is_packed = |name: &str| matches!(name, "u8" | "f32");
        let packed = |name: &str| {
            let mut ty = *aliases.get(name)?;
            // An alias that names itself has no type.
            for _ in 0..aliases.len() {
                match ty {
                    TypeExpr::Named(next) if is_packed(next) => return Some(ty.clone()),
                    TypeExpr::Named(next) => ty = aliases.get(next.as_str())?,
                    _ => break,
                }
            }
            None
        };
        let names = aliases.keys().filter(|name| !is_packed(name));
        PackedNames(
            names
                .filter_map(|name| Some(((*name).to_owned(), packed(name)?)))
                .collect(),
        )
    }
}

impl Rewrite for PackedNames {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr {
        subst_type_expr(ty, &self.0)
    }

    fn inside(&self, type_params: &[String]) -> Option<Box<dyn Rewrite>> {
        let hides = |name: &String| type_params.contains(name);
        self.0.keys().any(hides).then(|| {
            let visible = self.0.iter().filter(|(name, _)| !hides(name));
            let visible = visible.map(|(name, ty)| (name.clone(), ty.clone()));
            Box::new(PackedNames(visible.collect())) as Box<dyn Rewrite>
        })
    }
}

/// Whether the program gives a name to `u8` or `f32`.
pub(crate) fn names_packed_type(m: &Module) -> bool {
    !PackedNames::of(m).0.is_empty()
}

/// Writes `u8` or `f32` for each name that the program gives to it.
pub(crate) fn expand_packed_names(m: &mut Module) {
    let names = PackedNames::of(m);
    if !names.0.is_empty() {
        map_module_types(m, &names);
    }
}

pub(crate) fn subst_fn_types(f: &mut FnDef, subst: &BTreeMap<String, TypeExpr>) {
    map_fn_types(f, &|ty: &TypeExpr| subst_type_expr(ty, subst));
}

/// What to put in the place of the types, and of the expressions, of a module.
pub(super) trait Rewrite {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr;

    /// Called before the types in `e`.
    fn expr(&self, _e: &mut Expr) {}

    /// What to use instead in a definition with these type parameters.
    fn inside(&self, _type_params: &[String]) -> Option<Box<dyn Rewrite>> {
        None
    }
}

/// A type parameter hides the alias with its name.
impl Rewrite for Aliases {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr {
        self.expand(ty)
    }

    fn inside(&self, type_params: &[String]) -> Option<Box<dyn Rewrite>> {
        if !type_params.iter().any(|p| self.targets.contains_key(p)) {
            return None;
        }
        let mut visible = self.clone();
        visible
            .targets
            .retain(|name, _| !type_params.contains(name));
        Some(Box::new(visible))
    }
}

impl<F: Fn(&TypeExpr) -> TypeExpr> Rewrite for F {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr {
        self(ty)
    }
}

type TypeMap<'a> = &'a dyn Rewrite;

/// Replaces every type written in `m`.
pub(super) fn map_module_types(m: &mut Module, subst: TypeMap<'_>) {
    let map = |ty: &mut TypeExpr| *ty = subst.ty(ty);
    let map_params = |params: &mut Vec<Param>| params.iter_mut().for_each(|p| map(&mut p.ty));
    let map_fields = |fs: &mut Vec<FieldDef>, subst: TypeMap<'_>| {
        fs.iter_mut().for_each(|f| f.ty = subst.ty(&f.ty));
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => map_fn_types(f, subst),
            Item::Impl(im) => {
                let own = subst.inside(&im.type_params);
                let subst = own.as_deref().unwrap_or(subst);
                im.methods.iter_mut().for_each(|f| map_fn_types(f, subst));
            }
            Item::Test(t) => subst_block_types(&mut t.body, subst),
            Item::Struct(s) => {
                let own = subst.inside(&s.type_params);
                map_fields(&mut s.fields, own.as_deref().unwrap_or(subst));
            }
            Item::Table(t) => map_fields(&mut t.fields, subst),
            Item::Typestate(ts) => {
                let own = subst.inside(&ts.type_params);
                for v in &mut ts.variants {
                    map_fields(&mut v.fields, own.as_deref().unwrap_or(subst));
                }
            }
            Item::ExternFn(f) => {
                map_params(&mut f.params);
                map(&mut f.ret_ty);
            }
            Item::Effect(e) => {
                for op in &mut e.ops {
                    map_params(&mut op.params);
                    map(&mut op.ret_ty);
                }
            }
            Item::Trait(t) => {
                for method in &mut t.methods {
                    map_params(&mut method.params);
                    map(&mut method.ret_ty);
                }
            }
            Item::TypeAlias(td) => map(&mut td.base_ty),
        }
    }
}

/// Replaces every type written in `f`.
pub(super) fn map_fn_types(f: &mut FnDef, subst: TypeMap<'_>) {
    let own = subst.inside(&f.type_params);
    let subst = own.as_deref().unwrap_or(subst);
    for p in &mut f.params {
        p.ty = subst.ty(&p.ty);
    }
    f.ret_ty = subst.ty(&f.ret_ty);
    for e in f.requires.iter_mut().chain(&mut f.ensures) {
        subst_expr_types(e, subst);
    }
    if let Some(ref mut d) = f.decreases {
        subst_expr_types(d, subst);
    }
    subst_block_types(&mut f.body, subst);
}

/// Replaces a type that an expression holds by name.
fn subst_name(name: &mut String, subst: TypeMap<'_>) {
    *name = subst.ty(&TypeExpr::Named(std::mem::take(name))).display();
}

/// Replaces every type written in `blk`.
fn subst_block_types(blk: &mut Block, subst: TypeMap<'_>) {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    *t = subst.ty(t);
                }
                subst_expr_types(value, subst);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => subst_expr_types(key, subst),
                    LValue::Index { index, .. } => subst_expr_types(index, subst),
                    LValue::Var(..) | LValue::Field { .. } => {}
                }
                subst_expr_types(value, subst);
            }
            Stmt::Return { value: v, .. } | Stmt::Fail { message: v, .. } => {
                if let Some(v) = v {
                    subst_expr_types(v, subst);
                }
            }
            Stmt::ExprStmt { expr, .. } => subst_expr_types(expr, subst),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                subst_expr_types(cond, subst);
                subst_block_types(then_blk, subst);
                if let Some(eb) = else_blk {
                    subst_block_types(eb, subst);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                subst_expr_types(cond, subst);
                for e in invariants.iter_mut().chain(decreases) {
                    subst_expr_types(e, subst);
                }
                subst_block_types(body, subst);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                subst_expr_types(start, subst);
                subst_expr_types(end, subst);
                subst_block_types(body, subst);
            }
            Stmt::ForIn { iter, body, .. } => {
                subst_expr_types(iter, subst);
                subst_block_types(body, subst);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                subst_block_types(body, subst);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(ref mut t) = blk.tail {
        subst_expr_types(t, subst);
    }
}

fn subst_expr_types(e: &mut Expr, subst: TypeMap<'_>) {
    subst.expr(e);
    match e {
        Expr::Binary { lhs, rhs, .. } => {
            subst_expr_types(lhs, subst);
            subst_expr_types(rhs, subst);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => subst_expr_types(expr, subst),
        Expr::TableIndex { key, .. } => subst_expr_types(key, subst),
        Expr::StructLit { name, fields, .. } => {
            subst_name(name, subst);
            for (_, v) in fields {
                subst_expr_types(v, subst);
            }
        }
        Expr::VariantLit {
            typestate, fields, ..
        } => {
            subst_name(typestate, subst);
            for (_, v) in fields {
                subst_expr_types(v, subst);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                subst_expr_types(&mut a.expr, subst);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if receiver.contains('<') {
                subst_name(receiver, subst);
            }
            for a in args {
                subst_expr_types(&mut a.expr, subst);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            subst_expr_types(receiver, subst);
            for a in args {
                subst_expr_types(&mut a.expr, subst);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            subst_expr_types(scrutinee, subst);
            for arm in arms {
                each_enum(&mut arm.pattern, &mut |name| subst_name(name, subst));
                if let Some(g) = &mut arm.guard {
                    subst_expr_types(g, subst);
                }
                subst_expr_types(&mut arm.body, subst);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            subst_expr_types(cond, subst);
            subst_block_types(then_blk, subst);
            subst_block_types(else_blk, subst);
        }
        Expr::TierRpc { body, .. } => subst_block_types(body, subst),
        Expr::Handle { body, arms, .. } => {
            subst_expr_types(body, subst);
            for arm in arms {
                subst_expr_types(&mut arm.body, subst);
            }
        }
        Expr::Closure { body, .. } => subst_expr_types(body, subst),
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    subst_expr_types(ex, subst);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                subst_expr_types(el, subst);
            }
        }
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
    }
}

/// The type arguments in the name of a type. A container of `u64` can leave them out.
fn type_arguments(name: &str) -> Option<(String, Vec<TypeExpr>)> {
    match name {
        "Vec" | "Channel" => Some((name.into(), vec![TypeExpr::U64])),
        "Map" => Some((name.into(), vec![TypeExpr::U64, TypeExpr::U64])),
        _ => parse_generic_inst_str(name),
    }
}

pub(crate) fn unify_type_params(
    param_ty: &TypeExpr,
    arg_ty: &TypeExpr,
    type_params: &[String],
    subst: &mut BTreeMap<String, TypeExpr>,
) {
    match param_ty {
        TypeExpr::Named(tp) if type_params.contains(tp) => {
            subst.entry(tp.clone()).or_insert_with(|| arg_ty.clone());
        }
        TypeExpr::Typestate(pb, pa) if type_params.contains(pa) => match arg_ty {
            TypeExpr::Named(an) => {
                if let Some((ab, aargs)) = type_arguments(an)
                    && ab == *pb
                    && aargs.len() == 1
                {
                    subst.entry(pa.clone()).or_insert_with(|| aargs[0].clone());
                }
            }
            TypeExpr::Typestate(ab, aa) if ab == pb => {
                subst
                    .entry(pa.clone())
                    .or_insert_with(|| TypeExpr::Named(aa.clone()));
            }
            _ => {}
        },
        TypeExpr::Named(pn) => {
            if let Some((pb, pargs)) = parse_generic_inst_str(pn) {
                match arg_ty {
                    TypeExpr::Named(an) => {
                        if let Some((ab, aargs)) = type_arguments(an)
                            && ab == pb
                            && aargs.len() == pargs.len()
                        {
                            for (p, a) in pargs.iter().zip(aargs.iter()) {
                                unify_type_params(p, a, type_params, subst);
                            }
                        }
                    }
                    TypeExpr::Typestate(ab, aa) if *ab == pb && pargs.len() == 1 => {
                        unify_type_params(
                            &pargs[0],
                            &TypeExpr::Named(aa.clone()),
                            type_params,
                            subst,
                        );
                    }
                    _ => {}
                }
            }
        }
        TypeExpr::Secret(_, param) => {
            if let TypeExpr::Secret(_, arg) = arg_ty {
                unify_type_params(param, arg, type_params, subst);
            }
        }
        TypeExpr::Tainted(param) => {
            if let TypeExpr::Tainted(arg) = arg_ty {
                unify_type_params(param, arg, type_params, subst);
            }
        }
        TypeExpr::Key(tp) if type_params.contains(tp) => {
            if let TypeExpr::Key(table) = arg_ty {
                subst
                    .entry(tp.clone())
                    .or_insert_with(|| TypeExpr::Named(table.clone()));
            }
        }
        _ => {}
    }
}
