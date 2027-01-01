//! Vectors of structs, enums and containers. The words of an element are side by side in the
//! vector, as `Store` writes them.

use super::*;
use crate::verify::expr_ty::{vec_elem_ty, wrong_elem_in_closure};

fn plain_vec(ty: TypeExpr) -> TypeExpr {
    match ty {
        TypeExpr::Named(n) if n == "Vec<u64>" => TypeExpr::Named("Vec".into()),
        ty => ty,
    }
}

impl FullLowerCtx<'_, '_> {
    /// The type of the elements of a vector `vec` whose elements are not plain words.
    pub(super) fn wide_elem(&self, vec: &str) -> Option<TypeExpr> {
        let elem = plain_vec(unwrap_ty(&vec_elem_ty(vec)?));
        let TypeExpr::Named(name) = &elem else {
            return None;
        };
        let is_wide = self.module.is_aggregate(name) || crate::opt::drop_pass::is_container(name);
        is_wide.then_some(elem)
    }

    pub(super) fn lower_wide_vec_new(
        &mut self,
        vec: &str,
        elem: &TypeExpr,
        capacity: Option<ValueId>,
        span: Span,
    ) -> Result<ValueId, String> {
        self.check_element_drop(vec, elem, span)?;
        let new = self.emit_rt("axiom_vec_new", &[], TypeExpr::Named(vec.into()), span);
        if let Some(count) = capacity {
            let words = self.elem_words(elem, span);
            let args = [new, count, words];
            self.emit_rt("axiom_vec_reserve_wide", &args, TypeExpr::Unit, span);
        }
        Ok(new)
    }

    pub(super) fn lower_wide_vec_method(
        &mut self,
        (h, vec, elem): (ValueId, &str, &TypeExpr),
        method: &str,
        args: &[ValueId],
        span: Span,
    ) -> Result<ValueId, String> {
        // `Vec.new()` does not name the elements.
        self.check_element_drop(vec, elem, span)?;
        match (method, args) {
            ("push", &[val]) => {
                let val = self.wide_elem_value(vec, val, elem, span)?;
                let words = self.elem_words(elem, span);
                let at = self.emit_elem_addr("axiom_vec_push_wide", &[h, words], span);
                self.emit_store(at, val, span);
                Ok(self.emit_unit(span))
            }
            ("get" | "get_unchecked", &[idx]) => {
                let idx = self.coerce(idx, &TypeExpr::U64, span);
                let words = self.elem_words(elem, span);
                let at = self.emit_elem_addr("axiom_vec_get_wide", &[h, idx, words], span);
                Ok(self.emit_load(at, elem, span))
            }
            ("set" | "set_unchecked", &[idx, val]) => {
                let idx = self.coerce(idx, &TypeExpr::U64, span);
                let val = self.wide_elem_value(vec, val, elem, span)?;
                let words = self.elem_words(elem, span);
                let at = self.emit_elem_addr("axiom_vec_set_wide", &[h, idx, words], span);
                self.emit_store(at, val, span);
                Ok(self.emit_unit(span))
            }
            ("len", []) => {
                let vec_len = SsaOp::VecLen {
                    vec_name: vec.into(),
                    vec_val: h,
                };
                let lhs = self.emit_ty(TypeExpr::U64, vec_len, span);
                let rhs = self.elem_words(elem, span);
                let op = BinOp::Div;
                Ok(self.emit_ty(TypeExpr::U64, SsaOp::BinOp { op, lhs, rhs }, span))
            }
            // The drop pass takes the last value off a work list, and `Vec.pop` of the library the
            // last element off a vector. Both look first whether there is one.
            ("__pop" | "pop", []) => {
                let len = self.lower_wide_vec_method((h, vec, elem), "len", &[], span)?;
                let one = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(1), span);
                let last = SsaOp::BinOp {
                    op: BinOp::WrapSub,
                    lhs: len,
                    rhs: one,
                };
                let last = self.emit_ty(TypeExpr::U64, last, span);
                let value = self.lower_wide_vec_method((h, vec, elem), "get", &[last], span)?;
                for _ in 0..self.packet_words(elem).unwrap_or(1).max(1) {
                    self.emit_rt("axiom_vec_pop", &[h], TypeExpr::U64, span);
                }
                Ok(value)
            }
            ("reserve", &[count]) => {
                let count = self.coerce(count, &TypeExpr::U64, span);
                let words = self.elem_words(elem, span);
                let args = [h, count, words];
                Ok(self.emit_rt("axiom_vec_reserve_wide", &args, TypeExpr::Unit, span))
            }
            // Only a loop has this, for the elements that were there at its start. They still
            // belong to `h`.
            ("slice", &[start, end]) => {
                let words = self.elem_words(elem, span);
                let [start, end] = [start, end].map(|count| {
                    let lhs = self.coerce(count, &TypeExpr::U64, span);
                    let (op, rhs) = (BinOp::WrapMul, words);
                    self.emit_ty(TypeExpr::U64, SsaOp::BinOp { op, lhs, rhs }, span)
                });
                let ty = TypeExpr::Named(vec.into());
                Ok(self.emit_rt("axiom_vec_slice", &[h, start, end], ty, span))
            }
            _ => Err(format!(
                "[UNKNOWN_METHOD] line {}: only the interpreter runs `{method}` of a `{vec}` so far",
                span.line
            )),
        }
    }

    /// `val` as an element. The checker does not know the types of all values that a closure gets
    /// or returns, or that a generic function gets.
    fn wide_elem_value(
        &mut self,
        vec: &str,
        val: ValueId,
        elem: &TypeExpr,
        span: Span,
    ) -> Result<ValueId, String> {
        let found = plain_vec(unwrap_ty(&self.val_ty(val)));
        let TypeExpr::Named(name) = elem else {
            unreachable!("not the name of an element");
        };
        let is_state = |ty: &TypeExpr| matches!(ty, TypeExpr::Typestate(of, _) if of == name);
        let fits = match &found {
            TypeExpr::Union(states) => states.iter().all(is_state),
            found => found == elem || is_state(found),
        };
        if !fits {
            let wrong = wrong_elem_in_closure(vec, &written(&found));
            return Err(format!("[TYPE_MISMATCH] line {}: {wrong}", span.line));
        }
        Ok(self.coerce(val, elem, span))
    }

    fn emit_elem_addr(&mut self, callee: &str, args: &[ValueId], span: Span) -> ValueId {
        self.emit_rt(callee, args, TypeExpr::Named("Ptr".into()), span)
    }

    fn elem_words(&mut self, elem: &TypeExpr, span: Span) -> ValueId {
        let words = self.packet_words(elem).unwrap_or(1).max(1);
        self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(words as i128), span)
    }

    fn check_element_drop(&self, vec: &str, elem: &TypeExpr, span: Span) -> Result<(), String> {
        if !self.module.types.has_custom_drop(elem) {
            return Ok(());
        }
        if let TypeExpr::Named(name) = elem {
            if crate::opt::drop_pass::is_release_work(name) {
                return Ok(());
            }
            let def = |name: &str| self.module.structs.get(name).copied();
            let drop = |name: &str| {
                self.module
                    .fns
                    .get(format!("{name}__drop").as_str())
                    .copied()
            };
            if def(name).is_some_and(|s| {
                crate::verify::check::simple_vec_resource(s, drop, def, Clone::clone)
            }) {
                return Ok(());
            }
        }
        Err(format!(
            "[DROP_IN_VEC] line {}: `{vec}` cannot own this resource type",
            span.line
        ))
    }
}
