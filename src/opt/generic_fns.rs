//! Monomorphization of generic functions (`fn name<T>(...)`): every call gets a copy of the
//! function for the types of its arguments, with zero boxing and no vtables.

use crate::ast::*;
use crate::opt::generic_types::{subst_fn_types, unify_type_params};
use crate::verify::expr_ty::{DeclaredTypes, Takes, VarTy, hides_fn, is_open, vec_elem_ty};
use std::collections::{BTreeMap, BTreeSet};

const SPECIALIZATION_MARKER: &str = "__$";

pub(crate) fn source_callee(name: &str) -> &str {
    name.split_once(SPECIALIZATION_MARKER)
        .map_or(name, |(base, _)| base)
}

#[derive(Debug, Clone)]
pub struct BoundCheckObligation {
    pub caller_fn: String,
    pub callee_fn: String,
    pub type_param: String,
    pub concrete_ty: TypeExpr,
    pub required_trait: String,
    pub span: Span,
}

/// The most generic types that the type arguments of one call can hold.
const MAX_TYPE_NESTING: usize = 32;

/// A call that needs a larger copy of a generic function every time, as in
/// `fn f<T>(x: T) { f(new Box<T> { v: x }) }`.
#[derive(Clone)]
pub struct EndlessCall {
    /// The generic function with the call.
    pub caller: String,
    pub callee: String,
    pub span: Span,
    /// For example `f<u64> -> f<Box<u64>>`.
    pub path: String,
}

/// What to do with a call whose argument types do not decide the type arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OnUnknownType {
    /// Leave the call as it is. Its function is gone, so running or compiling it is an error,
    /// while a guess would be a wrong result.
    KeepCall,
    /// Take `u64`, so that the checker reports what is wrong with the argument.
    AssumeU64,
}

pub struct GenericFns {
    pub instances: usize,
    /// Trait bounds, to be checked after `impl<T>` blocks are instantiated.
    pub bounds: Vec<BoundCheckObligation>,
    /// The calls that would need copies without an end. They have none for their largest types.
    pub endless: Vec<EndlessCall>,
}

pub fn monomorphize_generic_fns(m: &mut Module, on_unknown: OnUnknownType) -> GenericFns {
    let mut templates = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut result_helpers = BTreeSet::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            names.insert(f.name.clone());
            if f.origin_module.as_deref() == Some("<stdlib>/std_result") {
                result_helpers.insert(f.name.clone());
            }
            if !f.type_params.is_empty() {
                templates.insert(f.name.clone(), f.clone());
            }
        }
    }
    let mut mono = GenericMonomorphizer {
        templates,
        result_helpers,
        types: DeclaredTypes::default(),
        closures: BTreeMap::new(),
        on_unknown,
        instances: BTreeMap::new(),
        names,
        generated: Vec::new(),
        bounds: Vec::new(),
        cur_caller: String::new(),
        copying: Vec::new(),
        endless: Vec::new(),
        endless_fns: BTreeSet::new(),
    };
    if !mono.result_helpers.is_empty() || !mono.templates.is_empty() {
        mono.types = DeclaredTypes::of(m);
        for item in &mut m.items {
            mono.rewrite_item(item);
        }
        m.items
            .retain(|it| !matches!(it, Item::Fn(f) if !f.type_params.is_empty()));
    }
    let instances = mono.generated.len();
    m.items.extend(mono.generated.into_iter().map(Item::Fn));
    GenericFns {
        instances,
        bounds: mono.bounds,
        endless: mono.endless,
    }
}

/// The variables in scope, with `None` for an unknown type.
pub(crate) type Env = BTreeMap<String, Option<TypeExpr>>;

pub(crate) fn lookup(env: &Env) -> impl Fn(&str) -> VarTy + '_ {
    |name| env.get(name).cloned()
}

fn args_mut(call: &mut Expr) -> &mut [CallArg] {
    match call {
        Expr::Call { args, .. }
        | Expr::MethodCall { args, .. }
        | Expr::MethodCallExpr { args, .. } => args,
        _ => &mut [],
    }
}

struct GenericMonomorphizer {
    result_helpers: BTreeSet<String>,
    templates: BTreeMap<String, FnDef>,
    types: DeclaredTypes,
    /// The closures in variables, with the types that all calls so far give to the parameters.
    closures: BTreeMap<String, Option<Takes>>,
    on_unknown: OnUnknownType,
    /// The names of the copies, by `name<type arguments>`.
    instances: BTreeMap<String, String>,
    names: BTreeSet<String>,
    generated: Vec<FnDef>,
    bounds: Vec<BoundCheckObligation>,
    cur_caller: String,
    /// The copies being made, as function and `name<type arguments>`. Each one calls the next.
    copying: Vec<(String, String)>,
    endless: Vec<EndlessCall>,
    /// The functions that an endless call goes through. A copy of one of them gets copies of them
    /// only for names of types: with two such calls, the copies would double every time.
    endless_fns: BTreeSet<String>,
}

impl GenericMonomorphizer {
    fn rewrite_item(&mut self, item: &mut Item) {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                self.cur_caller = f.name.clone();
                self.rewrite_fn(f);
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for f in &mut im.methods {
                    self.cur_caller = format!("{}::{}", im.target_ty, f.name);
                    self.rewrite_fn(f);
                }
            }
            Item::Test(t) => {
                self.cur_caller = format!("test::{}", t.name);
                self.rewrite_block(&mut t.body, &mut Env::new());
            }
            Item::TypeAlias(a) => {
                self.cur_caller = a.name.clone();
                let env = Env::from([("self".into(), Some(a.base_ty.clone()))]);
                self.rewrite_expr(&mut a.predicate, &env);
            }
            Item::Fn(_)
            | Item::Impl(_)
            | Item::Struct(_)
            | Item::Table(_)
            | Item::Typestate(_)
            | Item::Effect(_)
            | Item::ExternFn(_)
            | Item::Trait(_) => {}
        }
    }

    fn rewrite_fn(&mut self, f: &mut FnDef) {
        let typed = |p: &Param| (p.name.clone(), Some(p.ty.clone()));
        let mut env: Env = f.params.iter().map(typed).collect();
        for e in f.requires.iter_mut().chain(&mut f.decreases) {
            self.rewrite_expr(e, &env);
        }
        if !f.ensures.is_empty() {
            let mut env = env.clone();
            if let Some(result) = &f.ensures_bind {
                env.insert(result.clone(), Some(f.ret_ty.clone()));
            }
            for e in &mut f.ensures {
                self.rewrite_expr(e, &env);
            }
        }
        self.rewrite_block(&mut f.body, &mut env);
    }
}

/// Both specialization and effect collection need the types in scope at each call.
pub(super) trait TypedWalk {
    fn types(&self) -> &DeclaredTypes;
    fn on_stmt(&mut self, _stmt: &Stmt) {}
    fn on_let(&mut self, _ty: Option<&TypeExpr>) {}

    /// Has to call `walk_expr` for the parts of `expr`.
    fn rewrite_expr(&mut self, expr: &mut Expr, env: &Env);

    fn rewrite_block(&mut self, blk: &mut Block, env: &mut Env) {
        for stmt in &mut blk.stmts {
            self.on_stmt(stmt);
            self.rewrite_stmt(stmt, env);
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, env);
        }
    }

    fn rewrite_stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.rewrite_expr(value, env);
                let ty = ty
                    .clone()
                    .or_else(|| self.types().expr_ty(value, &lookup(env)));
                self.on_let(ty.as_ref());
                env.insert(name.clone(), ty);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key: at, .. } | LValue::Index { index: at, .. } => {
                        self.rewrite_expr(at, env);
                    }
                    LValue::Var(..) | LValue::Field { .. } => {}
                }
                self.rewrite_expr(value, env);
            }
            Stmt::Return { value: e, .. } | Stmt::Fail { message: e, .. } => {
                if let Some(e) = e {
                    self.rewrite_expr(e, env);
                }
            }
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
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.rewrite_expr(cond, env);
                for e in invariants.iter_mut().chain(decreases) {
                    self.rewrite_expr(e, env);
                }
                self.rewrite_block(body, &mut env.clone());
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
                self.rewrite_expr(start, env);
                self.rewrite_expr(end, env);
                let var_ty = self.types().range_ty(start, end, &lookup(env));
                let mut env = env.clone();
                env.insert(var.clone(), Some(var_ty));
                self.rewrite_block(body, &mut env);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.rewrite_expr(iter, env);
                let elem = match self.types().expr_ty(iter, &lookup(env)) {
                    Some(TypeExpr::Named(container)) => vec_elem_ty(&container),
                    _ => None,
                };
                let mut env = env.clone();
                env.insert(var.clone(), elem);
                self.rewrite_block(body, &mut env);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.rewrite_block(body, &mut env.clone());
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr, env),
        }
    }

    fn walk_expr(&mut self, expr: &mut Expr, env: &Env) {
        match expr {
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                for a in args {
                    self.rewrite_expr(&mut a.expr, env);
                }
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.rewrite_expr(receiver, env);
                for a in args {
                    self.rewrite_expr(&mut a.expr, env);
                }
            }
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::TableIndex { key: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. }
            | Expr::Old(inner, _) => self.rewrite_expr(inner, env),
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, env);
                self.rewrite_expr(rhs, env);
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
                    let bound = self
                        .types()
                        .bound_ty(&arm.pattern, scrutinee, &lookup(env))
                        .map(|(name, ty)| (name.to_string(), ty));
                    let mut arm_env;
                    let env = match bound {
                        Some((name, ty)) => {
                            arm_env = env.clone();
                            arm_env.insert(name, ty);
                            &arm_env
                        }
                        None => env,
                    };
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite_expr(guard, env);
                    }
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
            Expr::TierRpc { body, .. } => self.rewrite_block(body, &mut env.clone()),
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.rewrite_expr(body, env);
                for arm in arms {
                    let mut env = env.clone();
                    let op = self.types().effect_op(effect, &arm.op_name);
                    let params = op.into_iter().flat_map(|op| &op.params);
                    for (name, p) in arm.params.iter().zip(params) {
                        env.insert(name.clone(), Some(p.ty.clone()));
                    }
                    self.rewrite_expr(&mut arm.body, &env);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.rewrite_expr(e, env);
                    }
                }
            }
            Expr::VecLit { elems, .. } => {
                for e in elems {
                    self.rewrite_expr(e, env);
                }
            }
            // Its call decides the types of its parameters.
            Expr::Closure { .. } => {}
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Hole { .. } => {}
        }
    }
}

impl TypedWalk for GenericMonomorphizer {
    fn types(&self) -> &DeclaredTypes {
        &self.types
    }

    fn rewrite_block(&mut self, blk: &mut Block, env: &mut Env) {
        let mut closures = Vec::new();
        for (at, stmt) in blk.stmts.iter_mut().enumerate() {
            if let Stmt::Let {
                name,
                value: Expr::Closure { .. },
                ..
            } = stmt
            {
                let hidden = self.closures.insert(name.clone(), None);
                closures.push((at, env.clone(), hidden));
            }
            self.rewrite_stmt(stmt, env);
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, env);
        }
        // All calls of these closures are done. A closure can call the ones before it.
        for (at, env, hidden) in closures.into_iter().rev() {
            let Stmt::Let { name, value, .. } = &mut blk.stmts[at] else {
                unreachable!("only the value of the variable changes");
            };
            let args = self.closures.remove(name).flatten().unwrap_or_default();
            self.rewrite_closure(value, args, &env);
            self.closures
                .extend(hidden.map(|hidden| (name.clone(), hidden)));
        }
    }

    fn rewrite_expr(&mut self, expr: &mut Expr, env: &Env) {
        match expr {
            Expr::Call { .. } => self.rewrite_call(expr, 0, env),
            Expr::MethodCall { .. } => {
                self.result_method(expr, env);
                self.rewrite_call(expr, 0, env);
            }
            Expr::MethodCallExpr { receiver, .. } => {
                self.rewrite_expr(receiver, env);
                self.result_method(expr, env);
                let receivers = usize::from(matches!(expr, Expr::Call { .. }));
                self.rewrite_call(expr, receivers, env);
            }
            _ => self.walk_expr(expr, env),
        }
    }
}

impl GenericMonomorphizer {
    /// Rewrites the body of `closure`, which gets arguments of types `args`.
    fn rewrite_closure(&mut self, closure: &mut Expr, args: Takes, env: &Env) {
        let Expr::Closure { params, body, .. } = closure else {
            return;
        };
        let mut env = env.clone();
        let args = args.into_iter().chain(std::iter::repeat(None));
        env.extend(params.iter().cloned().zip(args));
        self.rewrite_expr(body, &env);
    }

    /// Rewrites the arguments of `call` from number `first` on. A closure gets its types from the
    /// call.
    fn rewrite_args(&mut self, call: &mut Expr, first: usize, env: &Env) {
        for arg in args_mut(call).iter_mut().skip(first) {
            self.rewrite_expr(&mut arg.expr, env);
        }
        if let Expr::Call { callee, args, .. } = &*call
            && self.closures.contains_key(callee)
        {
            let ty = |a: &CallArg| self.types.expr_ty(&a.expr, &lookup(env));
            let types = args.iter().map(ty).collect();
            self.record_call(callee, types);
        }
        let callbacks = self.types.callbacks(call, &lookup(env));
        let callbacks = callbacks.into_iter().chain(std::iter::repeat(None));
        for (arg, takes) in args_mut(call).iter_mut().zip(callbacks).skip(first) {
            let takes = takes.unwrap_or_default();
            match &mut arg.expr {
                closure @ Expr::Closure { .. } => self.rewrite_closure(closure, takes, env),
                Expr::Var(name, _) if self.closures.contains_key(name) => {
                    self.record_call(name, takes);
                }
                _ => {}
            }
        }
    }

    /// Adds a call of the closure in the variable `name`. A parameter that gets two types has none
    /// of them.
    fn record_call(&mut self, name: &str, args: Takes) {
        let Some(calls) = self.closures.get_mut(name) else {
            return;
        };
        *calls = Some(match calls.take() {
            None => args,
            Some(known) => {
                let same = |(a, b)| if a == b { a } else { None };
                known.into_iter().zip(args).map(same).collect()
            }
        });
    }

    // Resolve these methods before generic ADTs lose their type arguments.
    // Ordinary function specialization then handles the callback's return type.
    fn result_method(&mut self, expr: &mut Expr, env: &Env) {
        let (Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. }) = &*expr else {
            return;
        };
        let read = option_read(method);
        if self.result_helpers.is_empty() && read.is_none() {
            return;
        }
        if !matches!(
            method.as_str(),
            "map"
                | "map_err"
                | "and_then"
                | "$get"
                | "$pop"
                | "find_opt"
                | "find_byte_opt"
                | "clone"
        ) {
            return;
        }
        let ty;
        let owner = if matches!(&*expr, Expr::MethodCall { receiver, .. } if receiver == "Str" && !env.contains_key(receiver))
        {
            "Str"
        } else {
            ty = match &*expr {
                Expr::MethodCall { receiver, .. } => env.get(receiver).cloned().flatten(),
                Expr::MethodCallExpr { receiver, .. } => self.types.expr_ty(receiver, &lookup(env)),
                _ => unreachable!(),
            };
            let Some(ty) = &ty else { return };
            let (TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) = self.types.resolve(ty)
            else {
                return;
            };
            match name.split('<').next() {
                // The checker gives the reason for a container that has no `clone`.
                Some("Vec" | "Map" | "StrBuf")
                    if method == "clone" && !self.types.can_clone(ty) =>
                {
                    return;
                }
                // The same is true for taking an element out of its container.
                Some("Vec" | "Map") if read.is_some() && !self.types.can_clone(ty) => return,
                Some("StrBuf") if method == "clone" => "StrBuf",
                Some(owner) if read.is_some() && !matches!(owner, "Vec" | "Map") => {
                    let (Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. }) =
                        expr
                    else {
                        unreachable!()
                    };
                    *method = read.unwrap_or_default().into();
                    return;
                }
                Some(owner @ ("Option" | "Result" | "Vec" | "Map")) => owner,
                _ => return,
            }
        };
        let name = source_method(method);
        let callee = format!("__axiom_{}_{name}", owner.to_ascii_lowercase());
        if !self.result_helpers.contains(&callee) {
            return;
        }
        let span = expr.span();
        let (receiver, method, mut args) = match std::mem::replace(expr, Expr::UnitLit(span)) {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => (
                (owner != "Str").then_some(Expr::Var(receiver, span)),
                method,
                args,
            ),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => (Some(*receiver), method, args),
            _ => unreachable!(),
        };
        if method != "$get"
            && let [arg] = args.as_mut_slice()
            && let Expr::Var(name, sp) = &arg.expr
            && !env.contains_key(name)
        {
            let (params, body) = arg.expr.as_closure::<1>().unwrap();
            arg.expr = Expr::Closure {
                params: params.into(),
                body: Box::new(body),
                span: *sp,
            };
        }
        if let Some(receiver) = receiver {
            let mut receiver = CallArg::read(receiver);
            if method == "$pop" {
                receiver.mode = ParamMode::Mut;
            }
            args.insert(0, receiver);
        }
        *expr = Expr::Call { callee, args, span };
    }

    /// Rewrites the arguments of `call` from number `first` on, and the name of its function.
    fn rewrite_call(&mut self, call: &mut Expr, first: usize, env: &Env) {
        self.rewrite_args(call, first, env);
        if let Expr::Call { callee, args, span } = call
            && let Some(copy) = self.copy_for(callee, args, env, *span)
        {
            *callee = copy;
        }
    }

    /// The name of the copy of `callee` for the arguments `args`, if `callee` is generic and they
    /// decide its types.
    fn copy_for(
        &mut self,
        callee: &str,
        args: &[CallArg],
        env: &Env,
        span: Span,
    ) -> Option<String> {
        let template = self.templates.get(callee)?;
        if hides_fn(&lookup(env)(callee)) {
            return None;
        }
        let params: Vec<_> = template.params.iter().map(|p| p.ty.clone()).collect();
        let (type_params, sig) = (&template.type_params, (&params[..], &template.ret_ty));
        let known = (self.types).type_args(type_params, sig, args, &lookup(env));
        let mut subst = match known {
            Ok(subst) => subst,
            Err(partial) if self.on_unknown == OnUnknownType::AssumeU64 => partial,
            Err(_) => return None,
        };
        // A copy has the type of its source, also if an alias puts a condition on the elements.
        if self.result_helpers.contains(callee)
            && callee.ends_with("_clone")
            && let Some(ty) = self.types.expr_ty(&args.first()?.expr, &lookup(env))
        {
            let source = self.types.resolve(&ty).clone();
            subst.clear();
            unify_type_params(
                &template.params[0].ty,
                &source,
                &template.type_params,
                &mut subst,
            );
        }
        // C fixes the storage layout. T is the value a read produces, which
        // can be wider than the storage element (u8 -> u64, f32 -> f64).
        if self.result_helpers.contains(callee) && callee.starts_with("__axiom_vec_") {
            let TypeExpr::Named(container) = subst.get("C")? else {
                return None;
            };
            let element = vec_elem_ty(container)?;
            subst.insert("T".into(), element);
        }
        for (type_param, required_trait) in &template.type_bounds {
            if let Some(concrete_ty) = subst.get(type_param) {
                self.bounds.push(BoundCheckObligation {
                    caller_fn: self.cur_caller.clone(),
                    callee_fn: callee.to_string(),
                    type_param: type_param.clone(),
                    concrete_ty: concrete_ty.clone(),
                    required_trait: required_trait.clone(),
                    span,
                });
            }
        }
        for tp in &template.type_params {
            subst.entry(tp.clone()).or_insert(TypeExpr::U64);
        }

        let type_args = |f: fn(&TypeExpr) -> String, sep| {
            let args: Vec<_> = template
                .type_params
                .iter()
                .map(|tp| f(&subst[tp]))
                .collect();
            args.join(sep)
        };
        let instance = format!("{callee}<{}>", type_args(TypeExpr::display, ","));
        if let Some(name) = self.instances.get(&instance) {
            return Some(name.clone());
        }
        if self.endless_fns.contains(callee)
            && (self.copying.iter()).any(|(f, _)| self.endless_fns.contains(f))
            && size(&instance) > size("f<u64>")
        {
            return None;
        }
        if let Some(call) = self.endless_call(callee, &instance, span) {
            self.endless.push(call);
            let cycle = self.copying.iter().skip_while(|(f, _)| f != callee);
            self.endless_fns.extend(cycle.map(|(f, _)| f.clone()));
            return None;
        }
        if instance.matches('<').count() > MAX_TYPE_NESTING {
            return None;
        }
        // Keep the module's family prefix, but exclude source bindings in every caller.
        let mut name = format!(
            "{callee}{SPECIALIZATION_MARKER}{}",
            type_args(mangle_ty, "_")
        );
        while !self.names.insert(name.clone()) {
            name.push('_');
        }
        self.instances.insert(instance.clone(), name.clone());

        let mut spec = template.clone();
        spec.name = name.clone();
        spec.type_params.clear();
        spec.type_bounds.clear();
        // The template does not know the types of the values that it drops: it can take them, or a
        // callback can make them.
        let owned = |p: &Param| match &p.ty {
            TypeExpr::Fn { ret, .. } => Some((**ret).clone()),
            ty => (p.mode != ParamMode::Read).then(|| ty.clone()),
        };
        let owned: Vec<_> = spec.params.iter().filter_map(owned).collect();
        for (tp, ty) in &subst {
            let this = std::slice::from_ref(tp);
            if !owned.iter().any(|ty| is_open(ty, this, &BTreeMap::new())) {
                continue;
            }
            for effect in self.types.drop_effects(ty) {
                if !spec.uses.contains(&effect) {
                    spec.uses.push(effect);
                }
            }
        }
        subst_fn_types(&mut spec, &subst);
        self.types.record_fn(&spec);
        let caller = std::mem::replace(&mut self.cur_caller, name.clone());
        self.copying.push((callee.into(), instance));
        self.rewrite_fn(&mut spec);
        self.copying.pop();
        self.cur_caller = caller;
        self.generated.push(spec);
        Some(name)
    }

    /// The call of `callee` at `span` if its copy `instance` is too large, and is made for a
    /// smaller copy of the same function.
    fn endless_call(&self, callee: &str, instance: &str, span: Span) -> Option<EndlessCall> {
        if size(instance) <= MAX_TYPE_NESTING {
            return None;
        }
        let this = (callee.to_string(), instance.to_string());
        let first = self.copying.iter().position(|(f, _)| f == callee)?;
        let copies: Vec<_> = self.copying[first..].iter().chain([&this]).collect();
        let grows = |(f, i): &&(String, String)| f == callee && size(i) > size(&copies[0].1);
        let next = copies.iter().position(grows)?;
        let mut path = copies[0].1.clone();
        for (_, copy) in &copies[1..=next] {
            // Each type can be twice as long as the one before.
            if path.len() < 200 {
                path = format!("{path} -> {copy}");
            }
        }
        Some(EndlessCall {
            caller: self.copying.last()?.0.clone(),
            callee: callee.into(),
            span,
            path,
        })
    }
}

/// How much `name<type arguments>` holds. A union can grow, too.
fn size(instance: &str) -> usize {
    instance.matches(['<', '|']).count()
}

fn mangle_ty(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::U64
        | TypeExpr::I64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Str
        | TypeExpr::Unit => ty.display(),
        TypeExpr::Named(_) | TypeExpr::Fn { .. } => {
            let n = ty.display();
            let mut s = String::with_capacity(n.len());
            for ch in n.chars() {
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    s.push(ch);
                } else if !s.ends_with('_') {
                    s.push('_');
                }
            }
            s.trim_end_matches('_').to_string()
        }
        TypeExpr::Key(t) => format!("Key_{t}"),
        TypeExpr::Typestate(ts, v) => format!("{ts}_{v}"),
        TypeExpr::Secret(_, inner) => format!("Secret_{}", mangle_ty(inner)),
        TypeExpr::Tainted(inner) => format!("Tainted_{}", mangle_ty(inner)),
        TypeExpr::Union(types) => types.iter().map(mangle_ty).collect::<Vec<_>>().join("_or_"),
    }
}
