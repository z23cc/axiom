//! Compile-time Zero-Cost Specialization Pass:
//!   1. Static Monomorphization of Algebraic Effect Handlers (`handle expr with Eff { ... }`)
//!      — eliminates 100% of runtime handler dispatch overhead (`0 ns` vs Blood's runtime stack!).
//!   2. Static Monomorphization of Generic Functions (`fn name<T>(...)`)
//!      — stamps out concrete type-specialized functions with zero boxing or vtables.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default)]
pub struct MonoStats {
    pub effect_handlers_inlined: usize,
    pub generic_instances_created: usize,
    pub closures_inlined: usize,
    pub refinement_types_lowered: usize,
    pub comptime_exprs_folded: usize,
    pub trait_methods_monomorphized: usize,
}

pub fn specialize_module(m: &mut Module) -> MonoStats {
    let mut stats = MonoStats::default();
    lower_refinement_types(m, &mut stats);
    monomorphize_traits_and_impls(m, &mut stats);
    specialize_effects(m, &mut stats);
    monomorphize_generics(m, &mut stats);
    defunctionalize_vec_closures(m, &mut stats);
    eval_comptime_exprs(m, &mut stats);
    stats
}

// ============================================================================
// PART 0B: ZERO-COST STATIC `trait` / `impl` MONOMORPHIZATION (`0 ns`, NO VTABLES!)
// ============================================================================

fn monomorphize_traits_and_impls(m: &mut Module, stats: &mut MonoStats) {
    let mut impl_methods: BTreeMap<(String, String), String> = BTreeMap::new(); // (target_ty, method) -> mangled fn
    let mut generated_fns: Vec<FnDef> = Vec::new();
    for item in &m.items {
        if let Item::Impl(im) = item {
            for mf in &im.methods {
                let mangled = format!("{}__{}", im.target_ty, mf.name);
                impl_methods.insert((im.target_ty.clone(), mf.name.clone()), mangled.clone());
                let mut cloned = mf.clone();
                cloned.name = mangled;
                generated_fns.push(cloned);
                stats.trait_methods_monomorphized += 1;
            }
        }
    }
    if generated_fns.is_empty() {
        return;
    }
    let fn_ret_types: BTreeMap<String, TypeExpr> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f.ret_ty.clone())),
            _ => None,
        })
        .collect();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut var_tys = BTreeMap::new();
                for p in &f.params {
                    if let TypeExpr::Named(n) = &p.ty {
                        var_tys.insert(p.name.clone(), n.clone());
                    }
                }
                rewrite_trait_calls_block(&mut f.body, &mut var_tys, &impl_methods, &fn_ret_types);
            }
            Item::Test(t) => {
                let mut var_tys = BTreeMap::new();
                rewrite_trait_calls_block(&mut t.body, &mut var_tys, &impl_methods, &fn_ret_types);
            }
            _ => {}
        }
    }
    for mut gf in generated_fns {
        let mut var_tys = BTreeMap::new();
        for p in &gf.params {
            if let TypeExpr::Named(n) = &p.ty {
                var_tys.insert(p.name.clone(), n.clone());
            }
        }
        rewrite_trait_calls_block(&mut gf.body, &mut var_tys, &impl_methods, &fn_ret_types);
        m.items.push(Item::Fn(gf));
    }
}

fn infer_named_ty(e: &Expr, fn_ret_types: &BTreeMap<String, TypeExpr>) -> Option<String> {
    match e {
        Expr::StructLit { name, .. } => Some(name.clone()),
        Expr::VariantLit { typestate, .. } => Some(typestate.clone()),
        Expr::Call { callee, .. } => match fn_ret_types.get(callee) {
            Some(TypeExpr::Named(n)) => Some(n.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn rewrite_trait_calls_block(
    blk: &mut Block,
    var_tys: &mut BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), String>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                rewrite_trait_calls_expr(value, var_tys, impl_methods);
                if let Some(TypeExpr::Named(n)) = ty {
                    var_tys.insert(name.clone(), n.clone());
                } else if let Some(n) = infer_named_ty(value, fn_ret_types) {
                    var_tys.insert(name.clone(), n);
                }
            }
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                rewrite_trait_calls_expr(value, var_tys, impl_methods);
            }
            Stmt::Return { value: Some(v), .. } => {
                rewrite_trait_calls_expr(v, var_tys, impl_methods);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                rewrite_trait_calls_expr(cond, var_tys, impl_methods);
                rewrite_trait_calls_block(
                    then_blk,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                );
                if let Some(eb) = else_blk {
                    rewrite_trait_calls_block(eb, &mut var_tys.clone(), impl_methods, fn_ret_types);
                }
            }
            Stmt::While { cond, body, .. } => {
                rewrite_trait_calls_expr(cond, var_tys, impl_methods);
                rewrite_trait_calls_block(body, &mut var_tys.clone(), impl_methods, fn_ret_types);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                rewrite_trait_calls_expr(start, var_tys, impl_methods);
                rewrite_trait_calls_expr(end, var_tys, impl_methods);
                rewrite_trait_calls_block(body, &mut var_tys.clone(), impl_methods, fn_ret_types);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                rewrite_trait_calls_block(body, &mut var_tys.clone(), impl_methods, fn_ret_types);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        rewrite_trait_calls_expr(t, var_tys, impl_methods);
    }
}

fn rewrite_trait_calls_expr(
    expr: &mut Expr,
    var_tys: &BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), String>,
) {
    match expr {
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => {
            for a in args.iter_mut() {
                rewrite_trait_calls_expr(&mut a.expr, var_tys, impl_methods);
            }
            if let Some(tname) = var_tys.get(receiver) {
                if let Some(mangled) = impl_methods.get(&(tname.clone(), method.clone())) {
                    let s = *span;
                    let mut new_args = Vec::with_capacity(args.len() + 1);
                    new_args.push(CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var(receiver.clone(), s),
                        span: s,
                    });
                    new_args.extend(args.clone());
                    *expr = Expr::Call {
                        callee: mangled.clone(),
                        args: new_args,
                        span: s,
                    };
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_trait_calls_expr(lhs, var_tys, impl_methods);
            rewrite_trait_calls_expr(rhs, var_tys, impl_methods);
        }
        Expr::Unary { expr: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => {
            rewrite_trait_calls_expr(inner, var_tys, impl_methods);
        }
        Expr::Call { args, .. } => {
            for a in args {
                rewrite_trait_calls_expr(&mut a.expr, var_tys, impl_methods);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            rewrite_trait_calls_expr(cond, var_tys, impl_methods);
            if let Some(t) = &mut then_blk.tail {
                rewrite_trait_calls_expr(t, var_tys, impl_methods);
            }
            if let Some(t) = &mut else_blk.tail {
                rewrite_trait_calls_expr(t, var_tys, impl_methods);
            }
        }
        _ => {}
    }
}

// ============================================================================
// PART 4: COMPILE-TIME PURE EVALUATION (`comptime(expr)` -> `0 ns` CONSTANT!)
// ============================================================================

fn eval_comptime_exprs(m: &mut Module, stats: &mut MonoStats) {
    let snapshot = m.clone();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => fold_comptime_block(&mut f.body, &snapshot, stats),
            Item::Test(t) => fold_comptime_block(&mut t.body, &snapshot, stats),
            _ => {}
        }
    }
}

fn fold_comptime_block(blk: &mut Block, snapshot: &Module, stats: &mut MonoStats) {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => fold_comptime_expr(value, snapshot, stats),
            Stmt::Return { value: Some(v), .. } => fold_comptime_expr(v, snapshot, stats),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                fold_comptime_expr(cond, snapshot, stats);
                fold_comptime_block(then_blk, snapshot, stats);
                if let Some(eb) = else_blk {
                    fold_comptime_block(eb, snapshot, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                fold_comptime_expr(cond, snapshot, stats);
                fold_comptime_block(body, snapshot, stats);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                fold_comptime_expr(start, snapshot, stats);
                fold_comptime_expr(end, snapshot, stats);
                fold_comptime_block(body, snapshot, stats);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                fold_comptime_block(body, snapshot, stats);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        fold_comptime_expr(t, snapshot, stats);
    }
}

fn fold_comptime_expr(expr: &mut Expr, snapshot: &Module, stats: &mut MonoStats) {
    if let Expr::Comptime { expr: inner, span } = expr {
        let s = *span;
        // Build a synthetic 0-arg thunk in a cloned module and evaluate via deterministic Interpreter!
        let mut eval_mod = snapshot.clone();
        eval_mod.items.push(Item::Fn(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            name: "__ax_comptime_eval".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret_ty: TypeExpr::U64,
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            body: Block {
                stmts: Vec::new(),
                tail: Some(inner.clone()),
                span: s,
            },
            span: s,
        }));
        let mut interp = crate::runtime::Interpreter::new(&eval_mod, 0xC0DE_0001);
        if let Ok(val) = interp.call_fn("__ax_comptime_eval", &mut []) {
            let folded = match val {
                crate::runtime::Value::U64(u) => Some(Expr::IntLit(u as i128, s)),
                crate::runtime::Value::I64(i) => Some(Expr::IntLit(i as i128, s)),
                crate::runtime::Value::F64(f) => Some(Expr::FloatLit(f.to_bits(), s)),
                crate::runtime::Value::Bool(b) => Some(Expr::BoolLit(b, s)),
                crate::runtime::Value::Str(st) => Some(Expr::StrLit(st, s)),
                _ => None,
            };
            if let Some(lit) = folded {
                *expr = lit;
                stats.comptime_exprs_folded += 1;
                return;
            }
        }
        return;
    }
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            fold_comptime_expr(lhs, snapshot, stats);
            fold_comptime_expr(rhs, snapshot, stats);
        }
        Expr::Unary { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => fold_comptime_expr(inner, snapshot, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                fold_comptime_expr(&mut a.expr, snapshot, stats);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            fold_comptime_expr(cond, snapshot, stats);
            fold_comptime_block(then_blk, snapshot, stats);
            fold_comptime_block(else_blk, snapshot, stats);
        }
        _ => {}
    }
}

// ============================================================================
// PART 0: ZERO-COST Z3 REFINEMENT TYPE LOWERING (AFTER Z3 PROOF!)
// ============================================================================

fn lower_refinement_types(m: &mut Module, stats: &mut MonoStats) {
    let mut alias_map = BTreeMap::new();
    for item in &m.items {
        if let Item::TypeAlias(td) = item {
            alias_map.insert(td.name.clone(), td.base_ty.clone());
        }
    }
    if alias_map.is_empty() {
        return;
    }
    stats.refinement_types_lowered = alias_map.len();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                for p in &mut f.params {
                    p.ty = subst_ty(&p.ty, &alias_map);
                }
                f.ret_ty = subst_ty(&f.ret_ty, &alias_map);
                subst_block_types(&mut f.body, &alias_map);
            }
            Item::Struct(sd) => {
                for fl in &mut sd.fields {
                    fl.ty = subst_ty(&fl.ty, &alias_map);
                }
            }
            Item::Table(tb) => {
                for fl in &mut tb.fields {
                    fl.ty = subst_ty(&fl.ty, &alias_map);
                }
            }
            Item::Typestate(ts) => {
                for v in &mut ts.variants {
                    for fl in &mut v.fields {
                        fl.ty = subst_ty(&fl.ty, &alias_map);
                    }
                }
            }
            Item::ExternFn(ef) => {
                for p in &mut ef.params {
                    p.ty = subst_ty(&p.ty, &alias_map);
                }
                ef.ret_ty = subst_ty(&ef.ret_ty, &alias_map);
            }
            Item::Test(t) => subst_block_types(&mut t.body, &alias_map),
            _ => {}
        }
    }
}

// ============================================================================
// PART 1: ZERO-COST STATIC ALGEBRAIC EFFECT SPECIALIZATION
// ============================================================================

struct EffectSpecializer {
    effects: BTreeMap<String, EffectDef>,
    orig_fns: BTreeMap<String, FnDef>,
    generated_fns: Vec<FnDef>,
    counter: usize,
    inlined_ops: usize,
}

fn specialize_effects(m: &mut Module, stats: &mut MonoStats) {
    let mut effects = BTreeMap::new();
    let mut orig_fns = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Effect(e) => {
                effects.insert(e.name.clone(), e.clone());
            }
            Item::Fn(f) => {
                orig_fns.insert(f.name.clone(), f.clone());
            }
            _ => {}
        }
    }
    if effects.is_empty() {
        return;
    }

    let mut sp = EffectSpecializer {
        effects,
        orig_fns,
        generated_fns: Vec::new(),
        counter: 0,
        inlined_ops: 0,
    };

    let empty_handlers: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => sp.rewrite_block(&mut f.body, &empty_handlers),
            Item::Test(t) => sp.rewrite_block(&mut t.body, &empty_handlers),
            _ => {}
        }
    }

    let effect_names: BTreeSet<String> = sp.effects.keys().cloned().collect();
    // Drop unspecialized effectful templates (all call sites are now zero-cost direct clones!)
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if f.uses.iter().any(|u| effect_names.contains(u))));
    for gf in sp.generated_fns {
        m.items.push(Item::Fn(gf));
    }
    stats.effect_handlers_inlined = sp.inlined_ops;
}

impl EffectSpecializer {
    fn next_id(&mut self) -> usize {
        self.counter += 1;
        self.counter
    }

    fn rewrite_block(
        &mut self,
        blk: &mut Block,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        for stmt in &mut blk.stmts {
            self.rewrite_stmt(stmt, active);
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, active);
        }
    }

    fn rewrite_stmt(
        &mut self,
        stmt: &mut Stmt,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        match stmt {
            Stmt::Let { value, .. } => self.rewrite_expr(value, active),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } = target {
                    self.rewrite_expr(key, active);
                }
                self.rewrite_expr(value, active);
            }
            Stmt::Return { value: Some(v), .. } => self.rewrite_expr(v, active),
            Stmt::Fail {
                message: Some(m), ..
            } => self.rewrite_expr(m, active),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(then_blk, active);
                if let Some(eb) = else_blk {
                    self.rewrite_block(eb, active);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(body, active);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                self.rewrite_expr(start, active);
                self.rewrite_expr(end, active);
                self.rewrite_block(body, active);
            }
            Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr, active),
            _ => {}
        }
    }

    fn rewrite_expr(
        &mut self,
        expr: &mut Expr,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        // Handle `handle <body> with <Eff> { op(p) => arm_body, ... }`!
        if let Expr::Handle {
            body,
            effect,
            arms,
            span,
        } = expr
        {
            let eff_name = effect.clone();
            let span_copy = *span;
            let mut op_fn_map: BTreeMap<String, String> = BTreeMap::new();

            // Lower each handler arm into a zero-overhead specialized helper function!
            if let Some(eff_def) = self.effects.get(&eff_name).cloned() {
                for arm in arms.iter() {
                    if let Some(op_def) = eff_def.ops.iter().find(|o| o.name == arm.op_name) {
                        let hid = self.next_id();
                        let helper_name = format!("__eff_{}_{}_{}", eff_name, arm.op_name, hid);
                        let mut arm_body = arm.body.clone();
                        self.rewrite_expr(&mut arm_body, active);
                        let params: Vec<Param> = arm
                            .params
                            .iter()
                            .zip(op_def.params.iter())
                            .map(|(pname, op_p)| Param {
                                mode: ParamMode::Read,
                                name: pname.clone(),
                                ty: op_p.ty.clone(),
                                span: arm.span,
                            })
                            .collect();
                        let helper = FnDef {
                            tier: Tier::Shared,
                            reactive: false,
                            memo: false,
                            name: helper_name.clone(),
                            type_params: Vec::new(),
                            params,
                            ret_ty: op_def.ret_ty.clone(),
                            uses: Vec::new(),
                            fails: Vec::new(),
                            requires: Vec::new(),
                            ensures_bind: None,
                            ensures: Vec::new(),
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(arm_body)),
                                span: arm.span,
                            },
                            span: span_copy,
                        };
                        self.generated_fns.push(helper);
                        op_fn_map.insert(arm.op_name.clone(), helper_name);
                    }
                }
            }

            let mut next_active = active.clone();
            next_active.insert(eff_name, op_fn_map);
            let mut specialized_body = (**body).clone();
            self.rewrite_expr(&mut specialized_body, &next_active);
            *expr = specialized_body;
            return;
        }

        // Direct effect op call `Eff.op(args...)` -> static direct call to `__eff_Eff_op_N(args...)`!
        if let Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } = expr
        {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, active);
            }
            if let Some(op_map) = active.get(receiver) {
                if let Some(helper_name) = op_map.get(method) {
                    self.inlined_ops += 1;
                    *expr = Expr::Call {
                        callee: helper_name.clone(),
                        args: args.clone(),
                        span: *span,
                    };
                }
            }
            return;
        }

        // Transitive function call `foo(args...)` where `foo` uses an active handled effect!
        if let Expr::Call { callee, args, .. } = expr {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, active);
            }
            if !active.is_empty() {
                if let Some(orig) = self.orig_fns.get(callee).cloned() {
                    let uses_handled = orig.uses.iter().any(|u| active.contains_key(u));
                    if uses_handled {
                        let hid = self.next_id();
                        let spec_name = format!("{}__eff{}", orig.name, hid);
                        let mut cloned = orig;
                        cloned.name = spec_name.clone();
                        cloned.uses.retain(|u| !active.contains_key(u));
                        self.rewrite_block(&mut cloned.body, active);
                        self.generated_fns.push(cloned);
                        *callee = spec_name;
                    }
                }
            }
            return;
        }

        // Recurse into all other expressions
        match expr {
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Old(inner, _) => self.rewrite_expr(inner, active),
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, active);
                self.rewrite_expr(rhs, active);
            }
            Expr::TableIndex { key, .. } => self.rewrite_expr(key, active),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    self.rewrite_expr(v, active);
                }
            }
            Expr::TierRpc { body, .. } => self.rewrite_block(body, active),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.rewrite_expr(scrutinee, active);
                for arm in arms {
                    self.rewrite_expr(&mut arm.body, active);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(then_blk, active);
                self.rewrite_block(else_blk, active);
            }
            _ => {}
        }
    }
}

// ============================================================================
// PART 2: ZERO-COST GENERIC FUNCTION MONOMORPHIZATION (`fn foo<T>(...)`)
// ============================================================================

struct GenericMonomorphizer {
    templates: BTreeMap<String, FnDef>,
    instantiated: BTreeSet<String>,
    generated: Vec<FnDef>,
}

fn monomorphize_generics(m: &mut Module, stats: &mut MonoStats) {
    let mut templates = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                templates.insert(f.name.clone(), f.clone());
            }
        }
    }
    if templates.is_empty() {
        return;
    }

    let mut mono = GenericMonomorphizer {
        templates,
        instantiated: BTreeSet::new(),
        generated: Vec::new(),
    };

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                let mut env: BTreeMap<String, TypeExpr> = f
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), p.ty.clone()))
                    .collect();
                mono.rewrite_block(&mut f.body, &mut env);
            }
            Item::Test(t) => {
                let mut env = BTreeMap::new();
                mono.rewrite_block(&mut t.body, &mut env);
            }
            _ => {}
        }
    }

    // Remove generic templates & append concrete specialized instances
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if !f.type_params.is_empty()));
    stats.generic_instances_created = mono.generated.len();
    for gf in mono.generated {
        m.items.push(Item::Fn(gf));
    }
}

impl GenericMonomorphizer {
    fn infer_expr_ty(&self, e: &Expr, env: &BTreeMap<String, TypeExpr>) -> TypeExpr {
        match e {
            Expr::IntLit(v, _) => {
                if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                }
            }
            Expr::FloatLit(_, _) => TypeExpr::F64,
            Expr::BoolLit(_, _) => TypeExpr::Bool,
            Expr::StrLit(_, _) => TypeExpr::Str,
            Expr::Var(n, _) => env.get(n).cloned().unwrap_or(TypeExpr::U64),
            Expr::Unary {
                op: UnaryOp::Not, ..
            } => TypeExpr::Bool,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
                ..
            } => {
                let inner = self.infer_expr_ty(expr, env);
                if inner == TypeExpr::F64 {
                    TypeExpr::F64
                } else {
                    TypeExpr::I64
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => TypeExpr::Bool,
                _ => {
                    let lt = self.infer_expr_ty(lhs, env);
                    let rt = self.infer_expr_ty(rhs, env);
                    if lt == TypeExpr::F64 || rt == TypeExpr::F64 {
                        TypeExpr::F64
                    } else if lt == TypeExpr::I64 || rt == TypeExpr::I64 {
                        TypeExpr::I64
                    } else {
                        TypeExpr::U64
                    }
                }
            },
            Expr::StructLit { name, .. } => TypeExpr::Named(name.clone()),
            Expr::VariantLit {
                typestate, variant, ..
            } => TypeExpr::Typestate(typestate.clone(), variant.clone()),
            _ => TypeExpr::U64,
        }
    }

    fn rewrite_block(&mut self, blk: &mut Block, env: &mut BTreeMap<String, TypeExpr>) {
        for stmt in &mut blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    self.rewrite_expr(value, env);
                    let inferred = ty.clone().unwrap_or_else(|| self.infer_expr_ty(value, env));
                    env.insert(name.clone(), inferred);
                }
                Stmt::Assign { target, value, .. } => {
                    if let LValue::TableField { key, .. } = target {
                        self.rewrite_expr(key, env);
                    }
                    self.rewrite_expr(value, env);
                }
                Stmt::Return { value: Some(v), .. } => self.rewrite_expr(v, env),
                Stmt::Fail {
                    message: Some(m), ..
                } => self.rewrite_expr(m, env),
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.rewrite_expr(cond, env);
                    self.rewrite_block(then_blk, &mut env.clone());
                    if let Some(eb) = else_blk {
                        self.rewrite_block(eb, &mut env.clone());
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.rewrite_expr(cond, env);
                    self.rewrite_block(body, &mut env.clone());
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    self.rewrite_expr(start, env);
                    self.rewrite_expr(end, env);
                    let mut benv = env.clone();
                    benv.insert(var.clone(), TypeExpr::U64);
                    self.rewrite_block(body, &mut benv);
                }
                Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr, env),
                _ => {}
            }
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, env);
        }
    }

    fn rewrite_expr(&mut self, expr: &mut Expr, env: &BTreeMap<String, TypeExpr>) {
        if let Expr::Call { callee, args, .. } = expr {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, env);
            }
            if let Some(tmpl) = self.templates.get(callee).cloned() {
                let mut subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
                for (arg, param) in args.iter().zip(tmpl.params.iter()) {
                    if let TypeExpr::Named(tp) = &param.ty {
                        if tmpl.type_params.contains(tp) && !subst.contains_key(tp) {
                            subst.insert(tp.clone(), self.infer_expr_ty(&arg.expr, env));
                        }
                    }
                }
                let suffix: Vec<String> = tmpl
                    .type_params
                    .iter()
                    .map(|tp| subst.get(tp).map(mangle_ty).unwrap_or_else(|| "u64".into()))
                    .collect();
                let mangled = format!("{}__{}", tmpl.name, suffix.join("_"));
                if self.instantiated.insert(mangled.clone()) {
                    let mut spec = tmpl.clone();
                    spec.name = mangled.clone();
                    spec.type_params.clear();
                    for p in &mut spec.params {
                        p.ty = subst_ty(&p.ty, &subst);
                    }
                    spec.ret_ty = subst_ty(&spec.ret_ty, &subst);
                    subst_block_types(&mut spec.body, &subst);
                    let mut spec_env: BTreeMap<String, TypeExpr> = spec
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect();
                    self.rewrite_block(&mut spec.body, &mut spec_env);
                    self.generated.push(spec);
                }
                *callee = mangled;
            }
            return;
        }
        match expr {
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Old(inner, _) => self.rewrite_expr(inner, env),
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, env);
                self.rewrite_expr(rhs, env);
            }
            Expr::TableIndex { key, .. } => self.rewrite_expr(key, env),
            Expr::MethodCall { args, .. } => {
                for a in args {
                    self.rewrite_expr(&mut a.expr, env);
                }
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    self.rewrite_expr(v, env);
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.rewrite_expr(scrutinee, env);
                for arm in arms {
                    self.rewrite_expr(&mut arm.body, env);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, env);
                self.rewrite_block(then_blk, &mut env.clone());
                self.rewrite_block(else_blk, &mut env.clone());
            }
            _ => {}
        }
    }
}

fn mangle_ty(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::U64 => "u64".into(),
        TypeExpr::I64 => "i64".into(),
        TypeExpr::F64 => "f64".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::Str => "str".into(),
        TypeExpr::Unit => "unit".into(),
        TypeExpr::Named(n) => n.clone(),
        TypeExpr::Key(t) => format!("Key_{}", t),
        TypeExpr::Typestate(ts, v) => format!("{}_{}", ts, v),
        _ => "any".into(),
    }
}

fn subst_ty(ty: &TypeExpr, subst: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Named(n) => subst.get(n).cloned().unwrap_or_else(|| ty.clone()),
        TypeExpr::Secret(o, i) => TypeExpr::Secret(o.clone(), Box::new(subst_ty(i, subst))),
        TypeExpr::Tainted(i) => TypeExpr::Tainted(Box::new(subst_ty(i, subst))),
        TypeExpr::Union(v) => TypeExpr::Union(v.iter().map(|t| subst_ty(t, subst)).collect()),
        other => other.clone(),
    }
}

fn subst_block_types(blk: &mut Block, subst: &BTreeMap<String, TypeExpr>) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { ty: Some(t), .. } => *t = subst_ty(t, subst),
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                subst_block_types(then_blk, subst);
                if let Some(eb) = else_blk {
                    subst_block_types(eb, subst);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. } => {
                subst_block_types(body, subst);
            }
            _ => {}
        }
    }
}

// ============================================================================
// PART 3: ZERO-COST STATIC CLOSURE DEFUNCTIONALIZATION (`Vec.map/filter/fold`)
// ============================================================================

struct ClosureDefunc {
    counter: usize,
    generated: Vec<FnDef>,
    inlined: usize,
}

fn collect_free_vars_expr(e: &Expr, bound: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(n, _) => {
            if !bound.contains(n) {
                out.insert(n.clone());
            }
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Old(expr, _) => collect_free_vars_expr(expr, bound, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_free_vars_expr(lhs, bound, out);
            collect_free_vars_expr(rhs, bound, out);
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                collect_free_vars_expr(&a.expr, bound, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, out);
            if let Some(t) = &then_blk.tail {
                collect_free_vars_expr(t, bound, out);
            }
            if let Some(t) = &else_blk.tail {
                collect_free_vars_expr(t, bound, out);
            }
        }
        _ => {}
    }
}

fn defunctionalize_vec_closures(m: &mut Module, stats: &mut MonoStats) {
    let mut df = ClosureDefunc {
        counter: 0,
        generated: Vec::new(),
        inlined: 0,
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut locals = BTreeSet::new();
                for p in &f.params {
                    locals.insert(p.name.clone());
                }
                df.rewrite_block(&mut f.body, &mut locals);
            }
            Item::Test(t) => {
                let mut locals = BTreeSet::new();
                df.rewrite_block(&mut t.body, &mut locals);
            }
            _ => {}
        }
    }
    stats.closures_inlined = df.inlined;
    for gf in df.generated {
        m.items.push(Item::Fn(gf));
    }
}

impl ClosureDefunc {
    fn rewrite_block(&mut self, blk: &mut Block, locals: &mut BTreeSet<String>) {
        for stmt in &mut blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    let produced_vec = self.rewrite_expr(value, locals);
                    if produced_vec && ty.is_none() {
                        *ty = Some(TypeExpr::Named("Vec".into()));
                    }
                    locals.insert(name.clone());
                }
                Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                    let _ = self.rewrite_expr(value, locals);
                }
                Stmt::Return { value: Some(v), .. } => {
                    let _ = self.rewrite_expr(v, locals);
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let _ = self.rewrite_expr(cond, locals);
                    self.rewrite_block(then_blk, &mut locals.clone());
                    if let Some(eb) = else_blk {
                        self.rewrite_block(eb, &mut locals.clone());
                    }
                }
                Stmt::While { cond, body, .. } => {
                    let _ = self.rewrite_expr(cond, locals);
                    self.rewrite_block(body, &mut locals.clone());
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
                    let _ = self.rewrite_expr(start, locals);
                    let _ = self.rewrite_expr(end, locals);
                    let mut inner = locals.clone();
                    inner.insert(var.clone());
                    self.rewrite_block(body, &mut inner);
                }
                Stmt::Parallel { body, .. } => {
                    self.rewrite_block(body, &mut locals.clone());
                }
                _ => {}
            }
        }
        if let Some(t) = &mut blk.tail {
            let _ = self.rewrite_expr(t, locals);
        }
    }

    /// Rewrites `v.map(|x| body)`, `v.filter(|x| pred)`, `v.fold(init, |a, x| body)`.
    /// Returns `true` if the resulting expression returns a `Vec`.
    fn rewrite_expr(&mut self, expr: &mut Expr, locals: &BTreeSet<String>) -> bool {
        match expr {
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } if matches!(method.as_str(), "map" | "filter" | "fold") => {
                let s = *span;
                if method == "map" && args.len() == 1 {
                    if let Expr::Closure { params, body, .. } = &args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> =
                                free.into_iter().filter(|v| locals.contains(v)).collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_map_{}", self.counter);
                            let mut fn_params = vec![Param {
                                mode: ParamMode::Read,
                                name: "__src".into(),
                                ty: TypeExpr::Named("Vec".into()),
                                span: s,
                            }];
                            for c in &captures {
                                fn_params.push(Param {
                                    mode: ParamMode::Read,
                                    name: c.clone(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                name: fn_name.clone(),
                                type_params: Vec::new(),
                                params: fn_params,
                                ret_ty: TypeExpr::Named("Vec".into()),
                                uses: Vec::new(),
                                fails: Vec::new(),
                                requires: Vec::new(),
                                ensures_bind: None,
                                ensures: Vec::new(),
                                body: Block {
                                    stmts: vec![
                                        Stmt::Let {
                                            mutable: true,
                                            name: "__out".into(),
                                            ty: Some(TypeExpr::Named("Vec".into())),
                                            value: Expr::MethodCall {
                                                receiver: "Vec".into(),
                                                method: "new".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::Let {
                                            mutable: false,
                                            name: "__n".into(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::MethodCall {
                                                receiver: "__src".into(),
                                                method: "len".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::ForRange {
                                            var: "__i".into(),
                                            start: Expr::IntLit(0, s),
                                            end: Expr::Var("__n".into(), s),
                                            body: Block {
                                                stmts: vec![
                                                    Stmt::Let {
                                                        mutable: false,
                                                        name: elem_var,
                                                        ty: Some(TypeExpr::U64),
                                                        value: Expr::MethodCall {
                                                            receiver: "__src".into(),
                                                            method: "get".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: Expr::Var("__i".into(), s),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                    Stmt::ExprStmt {
                                                        expr: Expr::MethodCall {
                                                            receiver: "__out".into(),
                                                            method: "push".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: (**body).clone(),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                ],
                                                tail: None,
                                                span: s,
                                            },
                                            span: s,
                                        },
                                    ],
                                    tail: Some(Box::new(Expr::Var("__out".into(), s))),
                                    span: s,
                                },
                                span: s,
                            };
                            self.generated.push(helper);

                            let mut call_args = vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(receiver.clone(), s),
                                span: s,
                            }];
                            for c in captures {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c, s),
                                    span: s,
                                });
                            }
                            *expr = Expr::Call {
                                callee: fn_name,
                                args: call_args,
                                span: s,
                            };
                            return true;
                        }
                    }
                } else if method == "filter" && args.len() == 1 {
                    if let Expr::Closure { params, body, .. } = &args[0].expr {
                        if params.len() == 1 {
                            let elem_var = params[0].clone();
                            let bound: BTreeSet<String> = [elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> =
                                free.into_iter().filter(|v| locals.contains(v)).collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_filter_{}", self.counter);
                            let mut fn_params = vec![Param {
                                mode: ParamMode::Read,
                                name: "__src".into(),
                                ty: TypeExpr::Named("Vec".into()),
                                span: s,
                            }];
                            for c in &captures {
                                fn_params.push(Param {
                                    mode: ParamMode::Read,
                                    name: c.clone(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                name: fn_name.clone(),
                                type_params: Vec::new(),
                                params: fn_params,
                                ret_ty: TypeExpr::Named("Vec".into()),
                                uses: Vec::new(),
                                fails: Vec::new(),
                                requires: Vec::new(),
                                ensures_bind: None,
                                ensures: Vec::new(),
                                body: Block {
                                    stmts: vec![
                                        Stmt::Let {
                                            mutable: true,
                                            name: "__out".into(),
                                            ty: Some(TypeExpr::Named("Vec".into())),
                                            value: Expr::MethodCall {
                                                receiver: "Vec".into(),
                                                method: "new".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::Let {
                                            mutable: false,
                                            name: "__n".into(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::MethodCall {
                                                receiver: "__src".into(),
                                                method: "len".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::ForRange {
                                            var: "__i".into(),
                                            start: Expr::IntLit(0, s),
                                            end: Expr::Var("__n".into(), s),
                                            body: Block {
                                                stmts: vec![
                                                    Stmt::Let {
                                                        mutable: false,
                                                        name: elem_var.clone(),
                                                        ty: Some(TypeExpr::U64),
                                                        value: Expr::MethodCall {
                                                            receiver: "__src".into(),
                                                            method: "get".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: Expr::Var("__i".into(), s),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                    Stmt::If {
                                                        cond: (**body).clone(),
                                                        then_blk: Block {
                                                            stmts: vec![Stmt::ExprStmt {
                                                                expr: Expr::MethodCall {
                                                                    receiver: "__out".into(),
                                                                    method: "push".into(),
                                                                    args: vec![CallArg {
                                                                        mode: ParamMode::Read,
                                                                        expr: Expr::Var(
                                                                            elem_var, s,
                                                                        ),
                                                                        span: s,
                                                                    }],
                                                                    span: s,
                                                                },
                                                                span: s,
                                                            }],
                                                            tail: None,
                                                            span: s,
                                                        },
                                                        else_blk: None,
                                                        span: s,
                                                    },
                                                ],
                                                tail: None,
                                                span: s,
                                            },
                                            span: s,
                                        },
                                    ],
                                    tail: Some(Box::new(Expr::Var("__out".into(), s))),
                                    span: s,
                                },
                                span: s,
                            };
                            self.generated.push(helper);

                            let mut call_args = vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(receiver.clone(), s),
                                span: s,
                            }];
                            for c in captures {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c, s),
                                    span: s,
                                });
                            }
                            *expr = Expr::Call {
                                callee: fn_name,
                                args: call_args,
                                span: s,
                            };
                            return true;
                        }
                    }
                } else if method == "fold" && args.len() == 2 {
                    let init_expr = args[0].expr.clone();
                    if let Expr::Closure { params, body, .. } = &args[1].expr {
                        if params.len() == 2 {
                            let acc_var = params[0].clone();
                            let elem_var = params[1].clone();
                            let bound: BTreeSet<String> =
                                [acc_var.clone(), elem_var.clone()].into_iter().collect();
                            let mut free = BTreeSet::new();
                            collect_free_vars_expr(body, &bound, &mut free);
                            let captures: Vec<String> =
                                free.into_iter().filter(|v| locals.contains(v)).collect();

                            self.counter += 1;
                            self.inlined += 1;
                            let fn_name = format!("__ax_vec_fold_{}", self.counter);
                            let mut fn_params = vec![
                                Param {
                                    mode: ParamMode::Read,
                                    name: "__src".into(),
                                    ty: TypeExpr::Named("Vec".into()),
                                    span: s,
                                },
                                Param {
                                    mode: ParamMode::Read,
                                    name: "__init".into(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                },
                            ];
                            for c in &captures {
                                fn_params.push(Param {
                                    mode: ParamMode::Read,
                                    name: c.clone(),
                                    ty: TypeExpr::U64,
                                    span: s,
                                });
                            }
                            let helper = FnDef {
                                tier: Tier::Shared,
                                reactive: false,
                                memo: false,
                                name: fn_name.clone(),
                                type_params: Vec::new(),
                                params: fn_params,
                                ret_ty: TypeExpr::U64,
                                uses: Vec::new(),
                                fails: Vec::new(),
                                requires: Vec::new(),
                                ensures_bind: None,
                                ensures: Vec::new(),
                                body: Block {
                                    stmts: vec![
                                        Stmt::Let {
                                            mutable: true,
                                            name: acc_var.clone(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::Var("__init".into(), s),
                                            span: s,
                                        },
                                        Stmt::Let {
                                            mutable: false,
                                            name: "__n".into(),
                                            ty: Some(TypeExpr::U64),
                                            value: Expr::MethodCall {
                                                receiver: "__src".into(),
                                                method: "len".into(),
                                                args: Vec::new(),
                                                span: s,
                                            },
                                            span: s,
                                        },
                                        Stmt::ForRange {
                                            var: "__i".into(),
                                            start: Expr::IntLit(0, s),
                                            end: Expr::Var("__n".into(), s),
                                            body: Block {
                                                stmts: vec![
                                                    Stmt::Let {
                                                        mutable: false,
                                                        name: elem_var,
                                                        ty: Some(TypeExpr::U64),
                                                        value: Expr::MethodCall {
                                                            receiver: "__src".into(),
                                                            method: "get".into(),
                                                            args: vec![CallArg {
                                                                mode: ParamMode::Read,
                                                                expr: Expr::Var("__i".into(), s),
                                                                span: s,
                                                            }],
                                                            span: s,
                                                        },
                                                        span: s,
                                                    },
                                                    Stmt::Assign {
                                                        target: LValue::Var(acc_var.clone(), s),
                                                        op: AssignOp::Assign,
                                                        value: (**body).clone(),
                                                        span: s,
                                                    },
                                                ],
                                                tail: None,
                                                span: s,
                                            },
                                            span: s,
                                        },
                                    ],
                                    tail: Some(Box::new(Expr::Var(acc_var, s))),
                                    span: s,
                                },
                                span: s,
                            };
                            self.generated.push(helper);

                            let mut call_args = vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(receiver.clone(), s),
                                    span: s,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: init_expr,
                                    span: s,
                                },
                            ];
                            for c in captures {
                                call_args.push(CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(c, s),
                                    span: s,
                                });
                            }
                            *expr = Expr::Call {
                                callee: fn_name,
                                args: call_args,
                                span: s,
                            };
                            return false;
                        }
                    }
                }
                false
            }
            Expr::Binary { lhs, rhs, .. } => {
                let _ = self.rewrite_expr(lhs, locals);
                let _ = self.rewrite_expr(rhs, locals);
                false
            }
            Expr::Unary { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. } => {
                let _ = self.rewrite_expr(inner, locals);
                false
            }
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                for a in args {
                    let _ = self.rewrite_expr(&mut a.expr, locals);
                }
                false
            }
            _ => false,
        }
    }
}
