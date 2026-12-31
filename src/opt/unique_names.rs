//! Gives each variable of a function a name of its own, so that the passes after this one can
//! compare names without looking at scopes.

use crate::ast::*;
use crate::opt::drop_pass::{Group, group_untyped};
use crate::opt::generic_fns::{Env, lookup};
use crate::opt::operands::method_value_args;
use crate::verify::expr_ty::{
    DeclaredTypes, base_name, container_method_ty, hides_fn, is_pipeline_method, pipeline_elem_ty,
    vec_elem_ty,
};
use std::collections::{BTreeMap, BTreeSet};

/// Renames each variable that has the name of another variable of its function or of an item of the
/// module. Parameters keep their names, because callers and contracts can use them.
pub(crate) fn give_unique_names(m: &mut Module) {
    let types = DeclaredTypes::of(m);
    let mut items = Items::default();
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                items.fns.insert(f.name.clone());
            }
            Item::ExternFn(f) => {
                items.fns.insert(f.name.clone());
            }
            Item::Table(t) => {
                items.tables.insert(t.name.clone());
            }
            Item::Impl(im) => {
                let target = base_name(&im.target_ty);
                for f in &im.methods {
                    let has_self = f.params.first().is_some_and(|p| p.name == "self");
                    let methods = match has_self {
                        true => &mut items.methods,
                        false => &mut items.static_methods,
                    };
                    let of_target = methods.entry(target.to_string()).or_default();
                    of_target.insert(f.name.clone());
                }
            }
            _ => {}
        }
    }
    let rename = |body: &mut Block, params: &[Param], target: Option<&String>| {
        let mut names = Names {
            types: &types,
            items: &items,
            used: BTreeSet::new(),
            renamed: BTreeMap::new(),
            vars: Env::new(),
            counter: 0,
        };
        for p in params {
            names.used.insert(p.name.clone());
            let ty = match target {
                Some(target) if p.name == "self" => TypeExpr::Named(target.clone()),
                _ => p.ty.clone(),
            };
            names.vars.insert(p.name.clone(), Some(ty));
        }
        names.block(body);
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => rename(&mut f.body, &f.params, None),
            Item::Test(t) => rename(&mut t.body, &[], None),
            Item::Impl(im) => {
                for f in &mut im.methods {
                    rename(&mut f.body, &f.params, Some(&im.target_ty));
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Items {
    fns: BTreeSet<String>,
    tables: BTreeSet<String>,
    /// By the name of the type without its arguments.
    methods: BTreeMap<String, BTreeSet<String>>,
    static_methods: BTreeMap<String, BTreeSet<String>>,
}

/// The name in the source of a variable that has the name `unique` now.
pub(crate) fn source_name(unique: &str) -> &str {
    renamed(unique).map_or(unique, |(name, _)| name)
}

/// The place of the variable `unique` among those of its function that got a new name, or 0.
pub(crate) fn nth_renamed(unique: &str) -> usize {
    renamed(unique).map_or(0, |(_, nth)| nth.parse().unwrap_or(0))
}

fn renamed(unique: &str) -> Option<(&str, &str)> {
    unique.strip_prefix("$local_")?.rsplit_once('_')
}

/// What a variable without a known type gets if it cannot have a closure.
const NO_CLOSURE: TypeExpr = TypeExpr::U64;

struct Names<'m> {
    types: &'m DeclaredTypes,
    items: &'m Items,
    /// Parameters and locals only. Module names are shared through items.
    used: BTreeSet<String>,
    /// What the names in scope are called now.
    renamed: BTreeMap<String, String>,
    /// The types of the variables in scope, by their new names.
    vars: Env,
    counter: usize,
}

impl Names<'_> {
    fn reserve(&mut self, name: &str) -> bool {
        !self.items.fns.contains(name)
            && !self.items.tables.contains(name)
            && !self.items.static_methods.contains_key(name)
            && self.used.insert(name.to_owned())
    }

    /// Declares a variable from here to the end of the scope.
    fn declare(&mut self, name: &mut String, ty: Option<TypeExpr>) {
        if self.reserve(name) {
            self.renamed.remove(name);
        } else {
            let unique = loop {
                self.counter += 1;
                let unique = format!("$local_{name}_{}", self.counter);
                if self.reserve(&unique) {
                    break unique;
                }
            };
            self.renamed.insert(name.clone(), unique.clone());
            *name = unique;
        }
        self.vars.insert(name.clone(), ty);
    }

    /// Runs `inner` in a scope of its own.
    fn scope(&mut self, inner: impl FnOnce(&mut Self)) {
        let around = (self.renamed.clone(), self.vars.clone());
        inner(self);
        (self.renamed, self.vars) = around;
    }

    fn use_of(&self, name: &mut String) {
        if let Some(unique) = self.renamed.get(name) {
            *name = unique.clone();
        }
    }

    fn ty_of(&self, e: &Expr) -> Option<TypeExpr> {
        self.types.expr_ty(e, &lookup(&self.vars))
    }

    /// The type of what a loop over a value of type `ty` gives.
    fn elem_ty(&self, ty: &TypeExpr) -> Option<TypeExpr> {
        let ty = self.types.resolve(ty);
        pipeline_elem_ty(ty).or_else(|| match ty {
            TypeExpr::Named(container) => vec_elem_ty(container),
            _ => None,
        })
    }

    /// The types of the parameters of a closure that `method` of a value of type `ty` gets.
    fn stage_params(
        &self,
        ty: Option<&TypeExpr>,
        method: &str,
        args: &[CallArg],
    ) -> Option<Vec<TypeExpr>> {
        let elem = pipeline_elem_ty(self.types.resolve(ty?))?;
        match (method, args) {
            ("fold", [init, _]) => Some(vec![self.ty_of(&init.expr)?, elem]),
            _ => is_pipeline_method(method).then(|| vec![elem]),
        }
    }

    /// Whether `receiver.method(..)` is a call of a static method, and not of a method of the
    /// variable `receiver`, which is called `unique` now.
    fn is_static_call(&self, receiver: &str, unique: &str, method: &str) -> bool {
        let has = |methods: &BTreeMap<String, BTreeSet<String>>, ty: &str| {
            (methods.get(base_name(ty))).is_some_and(|names| names.contains(method))
        };
        if !has(&self.items.static_methods, receiver) {
            return false;
        }
        let var = self.vars.get(unique).and_then(Option::as_ref);
        !var.is_some_and(|ty| match self.types.resolve(ty) {
            TypeExpr::Str => container_method_ty("str", method).is_some(),
            TypeExpr::Named(ty) | TypeExpr::Typestate(ty, _) => {
                has(&self.items.methods, ty) || container_method_ty(ty, method).is_some()
            }
            _ => false,
        })
    }

    /// The arguments of `method`, for a receiver of type `ty`.
    fn stage_args(&mut self, ty: Option<TypeExpr>, method: &str, args: &mut [CallArg]) {
        let tys = self.stage_params(ty.as_ref(), method, args);
        for a in args {
            self.closure(&mut a.expr, tys.as_deref().unwrap_or_default());
        }
    }

    /// The closure `e` gets parameters of the types `tys`, as far as they are known.
    fn closure(&mut self, e: &mut Expr, tys: &[TypeExpr]) {
        let Expr::Closure { params, body, .. } = e else {
            return self.expr(e);
        };
        self.scope(|names| {
            for (nth, param) in params.iter_mut().enumerate() {
                let ty = tys.get(nth).unwrap_or(&NO_CLOSURE);
                names.declare(param, Some(ty.clone()));
            }
            names.expr(body);
        });
    }

    fn block(&mut self, b: &mut Block) {
        self.scope(|names| names.open_block(b));
    }

    fn open_block(&mut self, b: &mut Block) {
        // Record parser expansions before renaming their temporaries or
        // lowering an individual field into more than one statement.
        crate::opt::drop_pass::group_statement_parts(&mut b.stmts);
        for stmt in &mut b.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &mut b.tail {
            self.expr(tail);
        }
    }

    fn range_body(&mut self, var: &mut String, ty: TypeExpr, body: &mut Block) {
        self.scope(|names| {
            names.declare(var, Some(ty));
            names.open_block(body);
        });
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.expr(value);
                let ty = ty.clone().or_else(|| self.ty_of(value));
                self.declare(name, ty);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(name, _) | LValue::Field { base: name, .. } => self.use_of(name),
                    LValue::Index { base, index, .. } => {
                        self.use_of(base);
                        self.expr(index);
                    }
                    LValue::TableField { key, .. } => self.expr(key),
                }
                self.expr(value);
            }
            Stmt::Return { value: Some(e), .. }
            | Stmt::Fail {
                message: Some(e), ..
            }
            | Stmt::ExprStmt { expr: e, .. } => self.expr(e),
            Stmt::Return { value: None, .. }
            | Stmt::Fail { message: None, .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                if let Some(b) = else_blk {
                    self.block(b);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond);
                for clause in invariants.iter_mut().chain(decreases) {
                    self.expr(clause);
                }
                self.block(body);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.expr(start);
                self.expr(end);
                let ty = self.types.range_ty(start, end, &lookup(&self.vars));
                self.range_body(var, ty, body);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                reduce,
                ..
            } => {
                self.expr(start);
                self.expr(end);
                if let Some((sum, _)) = reduce {
                    self.use_of(sum);
                }
                let ty = self.types.range_ty(start, end, &lookup(&self.vars));
                self.range_body(var, ty, body);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter);
                let ty = self.ty_of(iter).and_then(|ty| self.elem_ty(&ty));
                self.range_body(var, ty.unwrap_or(NO_CLOSURE), body);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body);
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Var(name, _) => self.use_of(name),
            Expr::Call { callee, args, .. } => {
                let mut unique = callee.clone();
                self.use_of(&mut unique);
                let var = lookup(&self.vars)(&unique);
                if !self.items.fns.contains(callee) || (unique != *callee && hides_fn(&var)) {
                    *callee = unique;
                }
                for (nth, a) in args.iter_mut().enumerate() {
                    let param = self.types.param_ty(callee, nth, &lookup(&self.vars));
                    let tys = param.and_then(|ty| Some(ty.fn_signature()?.0));
                    self.closure(&mut a.expr, &tys.unwrap_or_default());
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let mut unique = receiver.clone();
                self.use_of(&mut unique);
                if !self.is_static_call(receiver, &unique, method) {
                    *receiver = unique;
                }
                let args = method_value_args(&self.items.tables, receiver, method, args);
                let ty = self.vars.get(receiver).cloned().flatten();
                self.stage_args(ty, method, args);
            }
            Expr::TableIndex { table, key, .. } => {
                if !self.items.tables.contains(table) {
                    self.use_of(table);
                }
                self.expr(key);
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                self.expr(receiver);
                let ty = self.ty_of(receiver);
                self.stage_args(ty, method, args);
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.expr(expr),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, value) in fields {
                    self.expr(value);
                }
            }
            Expr::VecLit { elems, .. } => {
                for elem in elems {
                    self.expr(elem);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.expr(e);
                    }
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                // The parser gives a literal map a dummy alternative for typing.
                // It is now an unconditional operand block, like a vector literal.
                if let (
                    Expr::BoolLit(true, span),
                    Some(Stmt::Let {
                        name, span: first, ..
                    }),
                    Some(Expr::Var(result, _)),
                ) = (
                    cond.as_ref(),
                    then_blk.stmts.first(),
                    then_blk.tail.as_deref(),
                ) && name == result
                    && name.starts_with("__map_lit_")
                    && first == span
                {
                    group_untyped(&mut then_blk.stmts, 0, Group::Tail, *span);
                    else_blk.tail = None;
                }
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    let bound: BTreeMap<String, Option<TypeExpr>> = {
                        let vars = lookup(&self.vars);
                        let bound = self.types.pattern_vars(&arm.pattern, scrutinee, &vars);
                        (bound.into_iter())
                            .map(|(name, ty)| (name.to_string(), ty))
                            .collect()
                    };
                    self.scope(|names| {
                        // The alternatives of an `|` pattern bind the same variables.
                        for (name, ty) in bound {
                            names.declare(&mut name.clone(), ty);
                        }
                        names.pattern(&mut arm.pattern);
                        for e in arm.guard.iter_mut().chain([&mut arm.body]) {
                            names.expr(e);
                        }
                    });
                }
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.expr(body);
                for arm in arms {
                    let op = self.types.effect_op(effect, &arm.op_name);
                    let tys: Vec<_> = (op.into_iter())
                        .flat_map(|op| op.params.iter().map(|p| p.ty.clone()))
                        .collect();
                    self.scope(|names| {
                        for (nth, param) in arm.params.iter_mut().enumerate() {
                            names.declare(param, tys.get(nth).cloned());
                        }
                        names.expr(&mut arm.body);
                    });
                }
            }
            Expr::Closure { .. } => self.closure(e, &[]),
            Expr::TierRpc { body, .. } => self.block(body),
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Hole { .. } => {}
        }
    }

    /// Renames what `pattern` binds. The variables are declared.
    fn pattern(&self, pattern: &mut Pattern) {
        match pattern {
            Pattern::Bind(name)
            | Pattern::Variant {
                bind: Some(name), ..
            } => self.use_of(name),
            Pattern::Tuple(parts) | Pattern::Or(parts) => {
                for part in parts {
                    self.pattern(part);
                }
            }
            Pattern::Variant { bind: None, .. }
            | Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_) => {}
        }
    }
}
