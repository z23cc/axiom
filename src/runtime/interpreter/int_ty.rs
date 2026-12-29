//! Integer types of interpreter values.
//!
//! An integer literal has no type of its own, so `0` starts as `Value::U64` even in
//! `let x: i64 = 0`. Everything downstream (wrapping, ordering, shifts, overflow) picks its
//! semantics from the value's tag, so the invariant is: a value stored under a declared type
//! carries that type. `Interpreter::conform` establishes it at every such place.

use super::*;
use crate::check::{parse_channel_elem_ty, parse_map_kv_tys};

type Env = BTreeMap<String, Value>;

/// Containers hold untyped handles; the ones declared with `i64` elements are recorded here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Container {
    Map(usize),
    StrMap(usize),
    Chan(usize),
}

impl VirtualWorld {
    /// An element read from `container`, or the zero that a missing one reads as.
    pub(super) fn element(&self, container: Container, stored: Option<Value>) -> Value {
        match stored.unwrap_or(Value::U64(0)) {
            Value::U64(n) if self.i64_containers.contains(&container) => Value::I64(n as i64),
            v => v,
        }
    }

    /// `new` as it is held by a variable or field that held `old`.
    ///
    /// The checker lets a `u64` into an `i64` place but not the reverse. So an `i64` arriving
    /// over a `U64` proves that place `i64`: what it held was a literal.
    pub(super) fn reassign(&mut self, old: Option<&Value>, new: Value) -> Value {
        if let (Some(from), Some(to)) = (old.and_then(Value::container), new.container()) {
            if self.i64_containers.contains(&from) {
                self.i64_containers.insert(to);
            }
        }
        match (old, new) {
            (Some(Value::I64(_)), Value::U64(n)) => Value::I64(n as i64),
            (_, new) => new,
        }
    }
}

impl Value {
    fn container(&self) -> Option<Container> {
        match self {
            Value::MapHandle(id) => Some(Container::Map(*id)),
            Value::StrMapHandle(id) => Some(Container::StrMap(*id)),
            Value::ChanHandle(id) => Some(Container::Chan(*id)),
            _ => None,
        }
    }

    /// Applies a two's-complement update to an integer, keeping its type. Returns the new bits.
    pub(super) fn update_bits(&mut self, f: impl FnOnce(u64) -> u64) -> u64 {
        match self {
            Value::U64(n) => {
                *n = f(*n);
                *n
            }
            Value::I64(n) => {
                *n = f(*n as u64) as i64;
                *n as u64
            }
            _ => 0,
        }
    }

    pub(super) fn row_index(&self) -> Result<usize, RuntimeFault> {
        self.as_i128()
            .and_then(|id| usize::try_from(id).ok())
            .ok_or_else(|| RuntimeFault::RuntimeError("invalid table key".into()))
    }
}

/// `new` with the integer type of the place it is written back to: a table column, or the
/// argument of a `mut` parameter, which may be `u64` while the parameter is `i64`.
pub(super) fn keep_int_ty(old: Option<&Value>, new: Value) -> Value {
    match (old, new) {
        (Some(Value::I64(_)), Value::U64(n)) => Value::I64(n as i64),
        (Some(Value::U64(_)), Value::I64(n)) => Value::U64(n as u64),
        (_, new) => new,
    }
}

/// Both operands of an integer operator in its type. As in an assignment, a `u64` that meets
/// an `i64` becomes `i64`.
pub(super) fn same_int_ty(l: Value, r: Value) -> (Value, Value) {
    match (l, r) {
        (Value::I64(a), Value::U64(b)) => (Value::I64(a), Value::I64(b as i64)),
        (Value::U64(a), Value::I64(b)) => (Value::I64(a as i64), Value::I64(b)),
        operands => operands,
    }
}

/// Bitwise operators follow the checker: the result is `i64` if either side is.
pub(super) fn eval_bitwise(op: BinOp, l: &Value, r: &Value) -> Value {
    let a = l.as_i128().unwrap_or(0) as u64;
    let b = r.as_i128().unwrap_or(0) as u64;
    let signed = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
    let shift = b as u32 & 63;
    let bits = match op {
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Shl => a << shift,
        BinOp::Shr if signed => (a as i64 >> shift) as u64,
        BinOp::Shr => a >> shift,
        _ => unreachable!("not a bitwise operator"),
    };
    if signed {
        Value::I64(bits as i64)
    } else {
        Value::U64(bits)
    }
}

#[derive(Default)]
pub(super) struct DeclaredTypes {
    aliases: BTreeMap<String, TypeExpr>,
    /// Structs, and tables (a table row reads as a struct named after the table).
    fields: BTreeMap<String, Vec<FieldDef>>,
    variants: BTreeMap<String, Vec<StateVariant>>,
    effects: BTreeMap<String, Vec<EffectOpDef>>,
    externs: BTreeMap<String, ExternFnDef>,
}

impl DeclaredTypes {
    /// Records the definitions the interpreter does not execute itself.
    pub(super) fn record(&mut self, item: Item) {
        match item {
            Item::Struct(s) => {
                self.fields.insert(s.name, s.fields);
            }
            Item::Table(t) => {
                self.fields.insert(t.name, t.fields);
            }
            Item::Typestate(t) => {
                self.variants.insert(t.name, t.variants);
            }
            Item::TypeAlias(a) => {
                self.aliases.insert(a.name, a.base_ty);
            }
            Item::Effect(e) => {
                self.effects.insert(e.name, e.ops);
            }
            Item::ExternFn(f) => {
                // A program may redeclare a stdlib symbol; the trusted declaration wins.
                if !self.extern_fn(&f.name).is_some_and(|e| e.trusted_stdlib) {
                    self.externs.insert(f.name.clone(), f);
                }
            }
            Item::Fn(_) | Item::Test(_) | Item::Trait(_) | Item::Impl(_) => {}
        }
    }

    pub(super) fn extern_fn(&self, name: &str) -> Option<&ExternFnDef> {
        self.externs.get(name)
    }

    pub(super) fn effect_op(&self, effect: &str, op: &str) -> Option<&EffectOpDef> {
        self.effects.get(effect)?.iter().find(|o| o.name == op)
    }

    pub(super) fn field(&self, owner: &str, field: &str) -> Option<&TypeExpr> {
        field_ty(self.fields.get(owner)?, field)
    }

    pub(super) fn variant_field(
        &self,
        typestate: &str,
        variant: &str,
        field: &str,
    ) -> Option<&TypeExpr> {
        let variants = self.variants.get(typestate)?;
        field_ty(&variants.iter().find(|v| v.name == variant)?.fields, field)
    }

    /// The representation type behind aliases and security wrappers.
    fn resolve<'t>(&'t self, mut ty: &'t TypeExpr) -> &'t TypeExpr {
        // Bounded, so an ill-formed alias cycle cannot hang the interpreter.
        for _ in 0..=self.aliases.len() {
            ty = match ty {
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(n) => match self.aliases.get(n) {
                    Some(target) => target,
                    None => return ty,
                },
                _ => return ty,
            };
        }
        ty
    }

    fn is_i64(&self, ty: &TypeExpr) -> bool {
        self.resolve(ty) == &TypeExpr::I64
    }

    /// Element type of the container type `name`, if it is a map or a channel.
    fn element_ty(&self, name: &str) -> Option<TypeExpr> {
        parse_map_kv_tys(name)
            .map(|(_, value)| value)
            .or_else(|| parse_channel_elem_ty(name))
    }
}

fn field_ty<'f>(fields: &'f [FieldDef], name: &str) -> Option<&'f TypeExpr> {
    fields.iter().find(|f| f.name == name).map(|f| &f.ty)
}

impl Interpreter<'_> {
    /// `v` as it is held in a place declared `ty`.
    pub(super) fn conform(&mut self, v: Value, ty: &TypeExpr) -> Value {
        match (v, self.types.resolve(ty)) {
            (Value::U64(n), TypeExpr::I64) => Value::I64(n as i64),
            (Value::I64(n), TypeExpr::U64) => Value::U64(n as u64),
            (v, TypeExpr::Named(name)) => {
                if let Some(container) = v.container() {
                    let elem = self.types.element_ty(name);
                    if elem.is_some_and(|t| self.types.is_i64(&t)) {
                        self.world.i64_containers.insert(container);
                    }
                }
                v
            }
            (v, _) => v,
        }
    }

    pub(super) fn conform_opt(&mut self, v: Value, ty: Option<&TypeExpr>) -> Value {
        match ty {
            Some(ty) => self.conform(v, ty),
            None => v,
        }
    }

    /// The value of an `if` that did not run `other`. Like the checker and the native
    /// backends, a join of `u64` and `i64` branches is `i64`, whichever one ran.
    pub(super) fn join_if(&self, taken: Value, other: &Block, env: &Env) -> Value {
        let Value::U64(n) = taken else { return taken };
        let ty = self.block_ty(other, env, &mut Locals::new());
        if ty.is_some_and(|t| self.types.is_i64(&t)) {
            return Value::I64(n as i64);
        }
        taken
    }

    /// `join_if` for a `match`.
    pub(super) fn join_match(
        &self,
        taken: Value,
        scrutinee: &Expr,
        arms: &[MatchArm],
        env: &Env,
    ) -> Value {
        let Value::U64(n) = taken else { return taken };
        let ty = self.arms_ty(scrutinee, arms, env, &mut Locals::new());
        if ty.is_some_and(|t| self.types.is_i64(&t)) {
            return Value::I64(n as i64);
        }
        taken
    }

    fn arms_ty<'e>(
        &self,
        scrutinee: &'e Expr,
        arms: &'e [MatchArm],
        env: &Env,
        locals: &mut Locals<'e>,
    ) -> Option<TypeExpr> {
        arms.iter().fold(None, |acc, arm| {
            if expr_always_terminates(&arm.body) {
                return acc;
            }
            let outer = locals.len();
            self.bind_pattern(&arm.pattern, scrutinee, env, locals);
            let ty = self.expr_ty(&arm.body, env, locals);
            locals.truncate(outer);
            self.join_ty(acc, ty)
        })
    }

    fn bind_pattern<'e>(
        &self,
        pattern: &'e Pattern,
        scrutinee: &'e Expr,
        env: &Env,
        locals: &mut Locals<'e>,
    ) {
        match pattern {
            Pattern::Bind(name) => {
                let ty = self.expr_ty(scrutinee, env, locals);
                locals.push((name, ty));
            }
            Pattern::Variant {
                typestate,
                variant,
                bind: Some(name),
            } => locals.push((
                name,
                Some(TypeExpr::Typestate(typestate.clone(), variant.clone())),
            )),
            _ => {}
        }
    }

    fn block_ty<'e>(
        &self,
        block: &'e Block,
        env: &Env,
        locals: &mut Locals<'e>,
    ) -> Option<TypeExpr> {
        // A branch that leaves the function gives the join no value.
        if block_always_terminates(block) {
            return None;
        }
        let outer = locals.len();
        for stmt in &block.stmts {
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                let ty = ty.clone().or_else(|| self.expr_ty(value, env, locals));
                locals.push((name, ty));
            }
        }
        let ty = block
            .tail
            .as_deref()
            .and_then(|tail| self.expr_ty(tail, env, locals));
        locals.truncate(outer);
        ty
    }

    /// Static type of an expression that is not going to run, as far as it can decide whether
    /// a join is `i64`. `None` means "not an integer, or unknown".
    fn expr_ty<'e>(&self, e: &'e Expr, env: &Env, locals: &mut Locals<'e>) -> Option<TypeExpr> {
        match e {
            Expr::IntLit(n, _) if *n < 0 => Some(TypeExpr::I64),
            Expr::IntLit(..) => Some(TypeExpr::U64),
            Expr::FloatLit(..) => Some(TypeExpr::F64),
            Expr::Var(name, _) => self.var_ty(name, env, locals),
            Expr::Old(inner, _)
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. }
            | Expr::Handle { body: inner, .. } => self.expr_ty(inner, env, locals),
            Expr::Unary {
                op: UnaryOp::Neg,
                expr: inner,
                ..
            } => match self.expr_ty(inner, env, locals) {
                Some(TypeExpr::F64) => Some(TypeExpr::F64),
                _ => Some(TypeExpr::I64),
            },
            Expr::Binary {
                op:
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or,
                ..
            } => Some(TypeExpr::Bool),
            Expr::Binary { lhs, rhs, .. } => {
                let l = self.expr_ty(lhs, env, locals);
                let r = self.expr_ty(rhs, env, locals);
                self.join_ty(l, r)
            }
            Expr::FieldAccess {
                expr: base, field, ..
            } => {
                let base = self.expr_ty(base, env, locals)?;
                match self.types.resolve(&base) {
                    TypeExpr::Named(owner) => self.types.field(owner, field),
                    TypeExpr::Typestate(ts, variant) => {
                        self.types.variant_field(ts, variant, field)
                    }
                    _ => None,
                }
                .cloned()
            }
            Expr::TableIndex { table, .. } => match self.var_ty(table, env, locals) {
                Some(TypeExpr::Named(container)) => self.types.element_ty(&container),
                _ => Some(TypeExpr::Named(table.clone())),
            },
            Expr::StructLit { name, .. } => Some(TypeExpr::Named(name.clone())),
            Expr::Call { callee, args, .. } => match (callee.as_str(), args.as_slice()) {
                ("secret" | "taint", [arg]) => self.expr_ty(&arg.expr, env, locals),
                _ if may_be_closure(callee, env, locals) => None,
                _ => self.callable_ret_ty(callee),
            },
            Expr::MethodCall {
                receiver, method, ..
            } => {
                let owner = match self.var_ty(receiver, env, locals) {
                    Some(ty) => match self.types.resolve(&ty) {
                        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => n.clone(),
                        _ => return None,
                    },
                    None => receiver.clone(),
                };
                if matches!(method.as_str(), "get" | "recv") {
                    if let Some(elem) = self.types.element_ty(&owner) {
                        return Some(elem);
                    }
                }
                self.fns
                    .get(&format!("{owner}__{method}"))
                    .map(|f| f.ret_ty.clone())
                    .or_else(|| Some(self.types.effect_op(&owner, method)?.ret_ty.clone()))
            }
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                let t = self.block_ty(then_blk, env, locals);
                let e = self.block_ty(else_blk, env, locals);
                self.join_ty(t, e)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => self.arms_ty(scrutinee, arms, env, locals),
            _ => None,
        }
    }

    fn join_ty(&self, a: Option<TypeExpr>, b: Option<TypeExpr>) -> Option<TypeExpr> {
        match (a, b) {
            (_, Some(b)) if self.types.is_i64(&b) => Some(TypeExpr::I64),
            (Some(a), _) => Some(a),
            (None, b) => b,
        }
    }

    fn var_ty(&self, name: &str, env: &Env, locals: &Locals<'_>) -> Option<TypeExpr> {
        if let Some((_, ty)) = locals.iter().rev().find(|(n, _)| *n == name) {
            return ty.clone();
        }
        let elem = |c| {
            if self.world.i64_containers.contains(&c) {
                "i64"
            } else {
                "u64"
            }
        };
        Some(match env.get(name)? {
            Value::I64(_) => TypeExpr::I64,
            Value::U64(_) => TypeExpr::U64,
            Value::F64(_) => TypeExpr::F64,
            Value::Struct(n, _) => TypeExpr::Named(n.clone()),
            Value::Variant(ts, variant, _) => TypeExpr::Typestate(ts.clone(), variant.clone()),
            Value::MapHandle(id) => {
                TypeExpr::Named(format!("Map<u64,{}>", elem(Container::Map(*id))))
            }
            Value::StrMapHandle(id) => {
                TypeExpr::Named(format!("Map<str,{}>", elem(Container::StrMap(*id))))
            }
            Value::ChanHandle(id) => {
                TypeExpr::Named(format!("Channel<{}>", elem(Container::Chan(*id))))
            }
            _ => return None,
        })
    }

    fn callable_ret_ty(&self, callee: &str) -> Option<TypeExpr> {
        if let Some(f) = self.fns.get(callee) {
            return Some(f.ret_ty.clone());
        }
        if let Some(f) = self.types.extern_fn(callee) {
            return Some(f.ret_ty.clone());
        }
        matches!(callee, "abs" | "labs").then_some(TypeExpr::I64)
    }
}

/// Bindings of the branch being typed, innermost last.
type Locals<'e> = Vec<(&'e String, Option<TypeExpr>)>;

/// A closure hides the function of the same name in a call. Any other variable does not.
fn may_be_closure(name: &str, env: &Env, locals: &Locals<'_>) -> bool {
    match locals.iter().rev().find(|(n, _)| *n == name) {
        Some((_, ty)) => ty.is_none(),
        None => matches!(env.get(name), Some(Value::ClosureVal(..))),
    }
}
