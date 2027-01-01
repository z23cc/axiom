//! Integer types of interpreter values.
//!
//! An integer literal has no type of its own, so `0` starts as `Value::U64` even in
//! `let x: i64 = 0`. Everything downstream (wrapping, ordering, shifts, overflow) picks its
//! semantics from the value's tag, so the invariant is: a value stored under a declared type
//! carries that type. `Interpreter::conform` establishes it at every such place.

use super::*;
use crate::check::{parse_channel_elem_ty, parse_map_kv_tys};
use crate::verify::expr_ty::{VarTy, vec_elem_ty};

type Env = BTreeMap<String, Value>;

impl VirtualWorld {
    /// `new` as it is held by a variable or field that held `old`.
    ///
    /// The checker lets a `u64` into an `i64` place but not the reverse. So an `i64` arriving
    /// over a `U64` proves that place `i64`: what it held was a literal.
    pub(super) fn reassign(
        &mut self,
        old: Option<&Value>,
        new: Value,
    ) -> Result<Value, RuntimeFault> {
        if let (Some(from), Some(to)) = (old.and_then(Value::container), new.container())
            && let Some(ty) = self.elem_tys.get(&from).cloned()
        {
            self.elem_tys.insert(to, ty);
        }
        match (old, &new) {
            (Some(Value::I64(_)), Value::U64(n)) => return Ok(Value::I64(*n as i64)),
            (Some(Value::VecHandle(old)), Value::VecHandle(new)) => {
                let elem = self.vecs[*old].elem();
                self.vecs[*new].become_(elem)?;
            }
            _ => {}
        }
        Ok(new)
    }
}

impl Value {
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
pub(super) fn eval_bitwise(
    op: BinOp,
    l: &Value,
    r: &Value,
    text: impl FnOnce() -> String,
) -> Result<Value, RuntimeFault> {
    let a = l.as_i128().unwrap_or(0) as u64;
    let b = r.as_i128().unwrap_or(0) as u64;
    let signed = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
    if matches!(op, BinOp::Shl | BinOp::Shr) && b > 63 {
        return Err(RuntimeFault::Overflow(format!("shift_range on {}", text())));
    }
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
    Ok(if signed {
        Value::I64(bits as i64)
    } else {
        Value::U64(bits)
    })
}

/// Element type of the container type `name`.
fn element_ty(name: &str) -> Option<TypeExpr> {
    parse_map_kv_tys(name)
        .map(|(_, value)| value)
        .or_else(|| parse_channel_elem_ty(name))
        .or_else(|| vec_elem_ty(name))
}

impl Interpreter<'_> {
    /// An element read from `container`, or the zero that a missing one reads as.
    pub(super) fn element(
        &mut self,
        container: Container,
        stored: Option<Value>,
    ) -> Result<Value, RuntimeFault> {
        match self.world.elem_tys.get(&container).cloned() {
            Some(ty) => {
                let v = stored.unwrap_or_else(|| self.zero(&ty));
                self.conform(v, &ty)
            }
            None => Ok(stored.unwrap_or(Value::U64(0))),
        }
    }

    /// The value of `key` in the map `id`. A key that is not there has the value 0, false or "", and
    /// no other type has one.
    pub(super) fn map_value(&mut self, id: usize, key: &MapKey) -> Result<Value, RuntimeFault> {
        let map = Container::Map(id);
        let stored = self.world.maps[id].get(key).cloned();
        if stored.is_none() {
            let missing = "the key is not in the map";
            return Err(RuntimeFault::RuntimeError(missing.into()));
        }
        self.element(map, stored)
    }

    /// What native code has in a place of type `ty` that nobody wrote.
    pub(super) fn zero(&self, ty: &TypeExpr) -> Value {
        match self.types.resolve(ty) {
            TypeExpr::F64 => Value::F64(0.0),
            TypeExpr::Bool => Value::Bool(false),
            TypeExpr::Str => Value::Str(Text::default()),
            TypeExpr::Key(table) => Value::Key(table.clone(), 0),
            _ => Value::U64(0),
        }
    }

    /// `v` as it is held in a place declared `ty`.
    pub(super) fn conform(&mut self, v: Value, ty: &TypeExpr) -> Result<Value, RuntimeFault> {
        Ok(match (v, self.types.resolve(ty)) {
            (Value::U64(n), TypeExpr::I64) => Value::I64(n as i64),
            (Value::I64(n), TypeExpr::U64) => Value::U64(n as u64),
            (Value::ClosureVal(mut closure), ty) => {
                if let Some(ty) = ty.fn_signature() {
                    Arc::make_mut(&mut closure).ty = Some(ty);
                }
                Value::ClosureVal(closure)
            }
            (v, TypeExpr::Named(name)) => {
                let Some(container) = v.container() else {
                    return Ok(v);
                };
                if let Value::MapHandle(id) = v
                    && let Some((key, _)) = parse_map_kv_tys(name)
                {
                    self.world.maps[id].key_ty = Some(self.types.resolve(&key).clone());
                }
                if let Value::VecHandle(id) = v {
                    let vec = &mut self.world.vecs[id];
                    if let Some(elem) = Elem::of(&self.types, name) {
                        vec.become_(elem)?;
                    }
                    // Every other vector holds its elements in their type.
                    if vec.elem() != Elem::Other {
                        return Ok(v);
                    }
                }
                if !self.world.elem_tys.contains_key(&container) {
                    let ty = element_ty(name);
                    if let Some(ty) = ty.filter(|ty| *self.types.resolve(ty) != TypeExpr::U64) {
                        self.world.elem_tys.insert(container, Arc::new(ty));
                    }
                }
                v
            }
            (v, _) => v,
        })
    }

    /// `conform` for a type in the signature of `f`. A type parameter says nothing about a value.
    pub(super) fn conform_in(
        &mut self,
        f: &FnDef,
        v: Value,
        ty: &TypeExpr,
    ) -> Result<Value, RuntimeFault> {
        if f.type_params.is_empty() {
            self.conform(v, ty)
        } else {
            Ok(v)
        }
    }

    pub(super) fn conform_opt(
        &mut self,
        v: Value,
        ty: Option<&TypeExpr>,
    ) -> Result<Value, RuntimeFault> {
        match ty {
            Some(ty) => self.conform(v, ty),
            None => Ok(v),
        }
    }

    /// The value of an `if` that did not run `other`. Like the checker and the native
    /// backends, a join of `u64` and `i64` branches is `i64`, whichever one ran.
    pub(super) fn join_if(&self, taken: Value, other: &Block, env: &Env) -> Value {
        self.join(taken, |vars| self.types.block_ty(other, vars), env)
    }

    /// `join_if` for a `match`.
    pub(super) fn join_match(
        &self,
        taken: Value,
        scrutinee: &Expr,
        arms: &[MatchArm],
        env: &Env,
    ) -> Value {
        self.join(
            taken,
            |vars| self.types.match_ty(scrutinee, arms, vars),
            env,
        )
    }

    fn join(
        &self,
        taken: Value,
        joined_ty: impl FnOnce(&dyn Fn(&str) -> VarTy) -> Option<TypeExpr>,
        env: &Env,
    ) -> Value {
        let Value::U64(n) = taken else { return taken };
        let joined_ty = joined_ty(&|name| env.get(name).map(|v| self.value_ty(v)));
        if joined_ty.is_some_and(|t| self.types.is_i64(&t)) {
            return Value::I64(n as i64);
        }
        taken
    }

    /// The generated arms that bind a payload are the members with work to do.
    /// An enum's name distinguishes members even when their variant names coincide.
    pub(super) fn tag_for_cleanup(
        &self,
        union: &str,
        arms: &[MatchArm],
        v: Value,
    ) -> Option<Value> {
        let member = arms.iter().find_map(|arm| {
            let Pattern::Variant {
                variant,
                bind: Some(_),
                ..
            } = &arm.pattern
            else {
                return None;
            };
            let ty = self.types.variant_field(union, variant, "value")?;
            self.is_member(&v, ty).then_some(variant)
        })?;
        let fields = BTreeMap::from([("value".into(), v)]);
        Some(Value::Variant(union.into(), member.clone(), fields))
    }

    fn is_member(&self, v: &Value, ty: &TypeExpr) -> bool {
        let ty = self.types.resolve(ty);
        let holds = |container, elem: &TypeExpr| {
            let actual = self
                .world
                .elem_tys
                .get(&container)
                .map(AsRef::as_ref)
                .unwrap_or(&TypeExpr::U64);
            self.types.without_aliases(actual) == self.types.without_aliases(elem)
        };
        match (v, ty) {
            (Value::Variant(n, ..), TypeExpr::Named(name)) => n == name,
            (Value::MapHandle(id), TypeExpr::Named(name)) => {
                parse_map_kv_tys(name).is_some_and(|(_, elem)| holds(Container::Map(*id), &elem))
            }
            (Value::ChanHandle(id), TypeExpr::Named(name)) => {
                parse_channel_elem_ty(name).is_some_and(|elem| holds(Container::Chan(*id), &elem))
            }
            (Value::VecHandle(id), TypeExpr::Named(name)) => {
                let Some(elem) = vec_elem_ty(name) else {
                    return false;
                };
                let vec = &self.world.vecs[*id];
                let container = Container::Vec(*id);
                if self.world.elem_tys.contains_key(&container) {
                    return holds(container, &elem);
                }
                // An inferred literal has no declared element type. Aggregate elements
                // share Elem::Other, but a non-empty vector shows its member in a row.
                if vec.elem() == Elem::Other {
                    return vec.at(0).is_none_or(|row| self.is_member(&row, &elem));
                }
                vec.is_empty() || Elem::of(&self.types, name) == Some(vec.elem())
            }
            _ => self.value_ty(v).as_ref() == Some(ty),
        }
    }

    /// The type of a variable that holds `v`, as far as the value shows it.
    fn value_ty(&self, v: &Value) -> Option<TypeExpr> {
        let int = |c| {
            let ty = self.world.elem_tys.get(&c);
            if ty.is_some_and(|ty| self.types.is_i64(ty)) {
                "i64"
            } else {
                "u64"
            }
        };
        let named = |n: &str| TypeExpr::Named(n.into());
        Some(match v {
            Value::I64(_) => TypeExpr::I64,
            Value::U64(_) => TypeExpr::U64,
            Value::F64(_) => TypeExpr::F64,
            Value::Bool(_) => TypeExpr::Bool,
            Value::Str(_) => TypeExpr::Str,
            Value::Unit => TypeExpr::Unit,
            Value::Key(table, _) => TypeExpr::Key(table.clone()),
            Value::Struct(n, _) => named(n),
            Value::Variant(ts, variant, _) => TypeExpr::Typestate(ts.clone(), variant.clone()),
            Value::VecHandle(id) => match self.world.vecs[*id].elem() {
                Elem::Other => return None,
                elem => named(elem.vec_name()),
            },
            Value::MapHandle(id) => named(&format!("Map<u64,{}>", int(Container::Map(*id)))),
            Value::ChanHandle(id) => named(&format!("Channel<{}>", int(Container::Chan(*id)))),
            Value::StrBufHandle(_) => named("StrBuf"),
            Value::TensorPtr(_) => named("Tensor"),
            Value::FnRef(_) | Value::Ptr(_) | Value::ClosureVal(..) => return None,
        })
    }
}
