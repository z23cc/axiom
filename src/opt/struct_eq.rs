//! `==` and `!=` on structs, tuples and enums compare the variant and every field.
//!
//! Compiled code only compares words, floats and strings. On an aggregate a word is its address or
//! its first field, so this pass turns the operator into a call of a function that it makes for the
//! type. The interpreter compares the values itself. Containers inside an aggregate still compare
//! by identity.

use crate::ast::*;
use crate::opt::generic_fns::{lookup, Env};
use crate::opt::generic_types::{map_module_types, Rewrite};
use crate::verify::expr_ty::{vec_elem_ty, DeclaredTypes};
use std::collections::{BTreeMap, BTreeSet};

/// A name in a program cannot contain a `$`.
const PREFIX: &str = "__ax_eq$";

/// Turns `assert_eq(a, b)` into `assert(a == b)`, so that both compare in the same way. The
/// interpreter keeps the call for its message.
pub(crate) fn lower_assert_eq(m: &mut Module) {
    map_module_types(m, &AssertEq);
}

struct AssertEq;

impl Rewrite for AssertEq {
    fn ty(&self, ty: &TypeExpr) -> TypeExpr {
        ty.clone()
    }

    fn expr(&self, e: &mut Expr) {
        let Expr::Call { callee, args, span } = e else {
            return;
        };
        if callee != "assert_eq" {
            return;
        }
        if let [lhs, rhs] = args.as_mut_slice() {
            let take = |arg: &mut CallArg| std::mem::replace(&mut arg.expr, Expr::UnitLit(*span));
            let same = binary(BinOp::Eq, take(lhs), take(rhs), *span);
            *callee = "assert".into();
            *args = vec![CallArg::read(same)];
        }
    }
}

pub(crate) fn lower_struct_eq(m: &mut Module) {
    let mut shapes = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Struct(s) if s.type_params.is_empty() => {
                shapes.insert(s.name.clone(), Shape::Struct(s.fields.clone()));
            }
            Item::Typestate(t) if t.type_params.is_empty() => {
                shapes.insert(t.name.clone(), Shape::Enum(t.variants.clone()));
            }
            _ => {}
        }
    }
    if shapes.is_empty() {
        return;
    }
    // A comparison can be an operand of another one, so its new form needs a type too.
    let mut types = DeclaredTypes::of(m);
    for name in shapes.keys() {
        types.record_fn(&compare_fn(name, Expr::UnitLit(Span::default())));
    }
    let mut pass = StructEq {
        types,
        shapes,
        needed: BTreeSet::new(),
    };
    for item in &mut m.items {
        pass.item(item);
    }

    let mut done = BTreeSet::new();
    while let Some(name) = pass.needed.pop_first() {
        if done.insert(name.clone()) {
            let same = pass.equal_values(&name);
            m.items.push(Item::Fn(compare_fn(&name, same)));
        }
    }
}

/// `fn __ax_eq$T(a: T, b: T) -> bool { same }`
fn compare_fn(ty: &str, same: Expr) -> FnDef {
    let span = Span::default();
    let param = |name: &str| Param {
        mode: ParamMode::Read,
        name: name.into(),
        ty: TypeExpr::Named(ty.into()),
        span,
    };
    FnDef {
        tier: Tier::Shared,
        reactive: false,
        memo: false,
        fast_math: false,
        is_priv: false,
        origin_module: None,
        name: format!("{PREFIX}{ty}"),
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        params: vec![param("a"), param("b")],
        ret_ty: TypeExpr::Bool,
        uses: Vec::new(),
        fails: Vec::new(),
        requires: Vec::new(),
        ensures_bind: None,
        ensures: Vec::new(),
        decreases: None,
        body: Block {
            stmts: Vec::new(),
            tail: Some(Box::new(same)),
            span,
        },
        span,
    }
}

#[derive(Clone)]
enum Shape {
    Struct(Vec<FieldDef>),
    Enum(Vec<StateVariant>),
}

struct StructEq {
    types: DeclaredTypes,
    shapes: BTreeMap<String, Shape>,
    /// The types that need a function to compare them.
    needed: BTreeSet<String>,
}

impl StructEq {
    /// The struct or enum that `ty` is, if it compares field by field.
    fn aggregate(&self, ty: &TypeExpr) -> Option<String> {
        match self.types.resolve(ty) {
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => {
                self.shapes.contains_key(name).then(|| name.clone())
            }
            // The states of one typestate.
            TypeExpr::Union(states) => {
                let mut names = states.iter().map(|ty| self.aggregate(ty));
                let first = names.next()??;
                names.all(|n| n.as_ref() == Some(&first)).then_some(first)
            }
            _ => None,
        }
    }

    /// `lhs == rhs` for operands of type `ty`.
    fn equal(&mut self, ty: &TypeExpr, lhs: Expr, rhs: Expr, span: Span) -> Expr {
        let Some(name) = self.aggregate(ty) else {
            if self.types.resolve(ty) == &TypeExpr::Unit {
                return Expr::BoolLit(true, span);
            }
            return binary(BinOp::Eq, lhs, rhs, span);
        };
        // `state == State.Done` only has to look at the variant.
        let is_unit = |e: &Expr| matches!(e, Expr::VariantLit { fields, .. } if fields.is_empty());
        let (lhs, rhs) = if is_unit(&lhs) {
            (rhs, lhs)
        } else {
            (lhs, rhs)
        };
        if let (true, Expr::VariantLit { variant, .. }) = (is_unit(&rhs), &rhs) {
            let is_variant = Pattern::Variant {
                typestate: name,
                variant: variant.clone(),
                bind: None,
            };
            return Expr::Match {
                scrutinee: Box::new(lhs),
                arms: [(is_variant, true), (Pattern::Wildcard, false)]
                    .map(|(pattern, same)| MatchArm {
                        pattern,
                        guard: None,
                        body: Expr::BoolLit(same, span),
                        span,
                    })
                    .into(),
                span,
            };
        }
        let callee = format!("{PREFIX}{name}");
        self.needed.insert(name);
        Expr::Call {
            callee,
            args: vec![CallArg::read(lhs), CallArg::read(rhs)],
            span,
        }
    }

    /// Whether the variables `a` and `b` agree on `fields`.
    fn equal_fields(&mut self, fields: &[FieldDef], a: &str, b: &str, span: Span) -> Expr {
        let of = |var: &str, field: &FieldDef| Expr::FieldAccess {
            expr: Box::new(Expr::Var(var.into(), span)),
            field: field.name.clone(),
            span,
        };
        let same = fields
            .iter()
            .map(|f| self.equal(&f.ty, of(a, f), of(b, f), span));
        same.reduce(|all, next| binary(BinOp::And, all, next, span))
            .unwrap_or(Expr::BoolLit(true, span))
    }

    /// Whether the variables `a` and `b` of type `name` are equal.
    fn equal_values(&mut self, name: &str) -> Expr {
        let span = Span::default();
        match self.shapes[name].clone() {
            Shape::Struct(fields) => self.equal_fields(&fields, "a", "b", span),
            Shape::Enum(variants) => self.equal_variants(name, &variants, span),
        }
    }

    fn equal_variants(&mut self, name: &str, variants: &[StateVariant], span: Span) -> Expr {
        let arm = |variant: &StateVariant, bind: &str, body: Expr| MatchArm {
            pattern: Pattern::Variant {
                typestate: name.into(),
                variant: variant.name.clone(),
                bind: (!variant.fields.is_empty()).then(|| bind.into()),
            },
            guard: None,
            body,
            span,
        };
        let on = |var: &str, arms: Vec<MatchArm>| Expr::Match {
            scrutinee: Box::new(Expr::Var(var.into(), span)),
            arms,
            span,
        };
        let mut arms = Vec::with_capacity(variants.len());
        for variant in variants {
            let same = self.equal_fields(&variant.fields, "x", "y", span);
            let mut inner = vec![arm(variant, "y", same)];
            if variants.len() > 1 {
                inner.push(MatchArm {
                    pattern: Pattern::Wildcard,
                    guard: None,
                    body: Expr::BoolLit(false, span),
                    span,
                });
            }
            arms.push(arm(variant, "x", on("b", inner)));
        }
        on("a", arms)
    }

    fn item(&mut self, item: &mut Item) {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => self.function(f),
            Item::Impl(im) if im.type_params.is_empty() => {
                for f in &mut im.methods {
                    self.function(f);
                }
            }
            Item::Test(t) => self.block(&mut t.body, &Env::new()),
            Item::TypeAlias(a) => {
                let env = Env::from([("self".into(), Some(a.base_ty.clone()))]);
                self.expr(&mut a.predicate, &env);
            }
            _ => {}
        }
    }

    fn function(&mut self, f: &mut FnDef) {
        let params = f.params.iter();
        let mut env: Env = params
            .map(|p| (p.name.clone(), Some(p.ty.clone())))
            .collect();
        self.exprs(f.requires.iter_mut().chain(&mut f.decreases), &env);
        self.block(&mut f.body, &env);
        if let Some(result) = &f.ensures_bind {
            env.insert(result.clone(), Some(f.ret_ty.clone()));
        }
        self.exprs(&mut f.ensures, &env);
    }

    fn block(&mut self, blk: &mut Block, outer: &Env) {
        let mut env = outer.clone();
        for stmt in &mut blk.stmts {
            self.stmt(stmt, &mut env);
        }
        self.exprs(blk.tail.as_deref_mut(), &env);
    }

    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.expr(value, env);
                let ty = ty.clone();
                let ty = ty.or_else(|| self.types.expr_ty(value, &lookup(env)));
                env.insert(name.clone(), ty);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key: at, .. } | LValue::Index { index: at, .. } = target
                {
                    self.expr(at, env);
                }
                self.expr(value, env);
            }
            Stmt::Return { value: e, .. } | Stmt::Fail { message: e, .. } => self.exprs(e, env),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, env);
                self.block(then_blk, env);
                if let Some(else_blk) = else_blk {
                    self.block(else_blk, env);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond, env);
                self.exprs(invariants.iter_mut().chain(decreases), env);
                self.block(body, env);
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
                self.expr(start, env);
                self.expr(end, env);
                let ty = self.types.range_ty(start, end, &lookup(env));
                let mut env = env.clone();
                env.insert(var.clone(), Some(ty));
                self.block(body, &env);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter, env);
                let elem = match self.types.expr_ty(iter, &lookup(env)) {
                    Some(TypeExpr::Named(container)) => vec_elem_ty(&container),
                    _ => None,
                };
                let mut env = env.clone();
                env.insert(var.clone(), elem);
                self.block(body, &env);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body, env);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => self.expr(expr, env),
        }
    }

    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e mut Expr>, env: &Env) {
        for e in exprs {
            self.expr(e, env);
        }
    }

    fn expr(&mut self, expr: &mut Expr, env: &Env) {
        match expr {
            Expr::Binary { op, lhs, rhs, span } => {
                self.expr(lhs, env);
                self.expr(rhs, env);
                if !matches!(op, BinOp::Eq | BinOp::Ne) {
                    return;
                }
                let operand = |e| {
                    let ty = self.types.expr_ty(e, &lookup(env))?;
                    Some((self.aggregate(&ty)?, ty))
                };
                // Code generation refuses the operands that this leaves alone.
                let ty = match (operand(lhs), operand(rhs)) {
                    (Some((a, ty)), Some((b, _))) if a == b => ty,
                    _ => return,
                };
                let (op, span) = (*op, *span);
                let take = |e: &mut Box<Expr>| std::mem::replace(&mut **e, Expr::UnitLit(span));
                let (lhs, rhs) = (take(lhs), take(rhs));
                *expr = self.equal(&ty, lhs, rhs, span);
                if op == BinOp::Ne {
                    *expr = Expr::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(std::mem::replace(expr, Expr::UnitLit(span))),
                        span,
                    };
                }
            }
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                self.exprs(args.iter_mut().map(|a| &mut a.expr), env);
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver, env);
                self.exprs(args.iter_mut().map(|a| &mut a.expr), env);
            }
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::TableIndex { key: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. }
            | Expr::Old(inner, _) => self.expr(inner, env),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                self.exprs(fields.iter_mut().map(|(_, value)| value), env);
            }
            Expr::VecLit { elems, .. } => self.exprs(elems, env),
            Expr::FormatStr { parts, .. } => {
                let exprs = parts.iter_mut().filter_map(|part| match part {
                    FormatPart::Expr(e) => Some(e),
                    FormatPart::Lit(_) => None,
                });
                self.exprs(exprs, env);
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, env);
                self.block(then_blk, env);
                self.block(else_blk, env);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, env);
                for arm in arms {
                    let bound = self
                        .types
                        .pattern_vars(&arm.pattern, scrutinee, &lookup(env));
                    let bound = bound.into_iter().map(|(name, ty)| (name.to_string(), ty));
                    let mut arm_env = env.clone();
                    arm_env.extend(bound);
                    self.exprs(&mut arm.guard, &arm_env);
                    self.expr(&mut arm.body, &arm_env);
                }
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.expr(body, env);
                for arm in arms {
                    let op = self.types.effect_op(effect, &arm.op_name);
                    let tys = op.into_iter().flat_map(|op| &op.params);
                    let params = arm.params.iter().zip(tys);
                    let mut arm_env = env.clone();
                    arm_env.extend(params.map(|(name, p)| (name.clone(), Some(p.ty.clone()))));
                    self.expr(&mut arm.body, &arm_env);
                }
            }
            Expr::Closure { params, body, .. } => {
                let mut body_env = env.clone();
                body_env.extend(params.iter().map(|p| (p.clone(), None)));
                self.expr(body, &body_env);
            }
            Expr::TierRpc { body, .. } => self.block(body, env),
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

fn binary(op: BinOp, lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span,
    }
}
