//! The accumulator of `par_for .. reduce(op: t)`. A `+` of integers faults if and only if the exact
//! sum does not fit the type. So no part of the sum may fault for itself, except a part of a sum of
//! `u64`, which is never more than the total.

use super::*;

const LOW_HALF: i128 = 0xffff_ffff;
const TWO_POW_32: i128 = 1 << 32;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Wrapping(BinOp),
    Float,
    Unsigned,
    /// The sum is `parts[1] * 2^64 + parts[0]`, where `parts[0]` is an `i64`.
    Signed,
}

impl Kind {
    fn of(op: BinOp, ty: &TypeExpr) -> Option<Self> {
        match (op, ty) {
            (BinOp::WrapAdd | BinOp::BitXor, TypeExpr::U64 | TypeExpr::I64) => {
                Some(Self::Wrapping(op))
            }
            (BinOp::Add, TypeExpr::F64) => Some(Self::Float),
            (BinOp::Add, TypeExpr::U64) => Some(Self::Unsigned),
            (BinOp::Add, TypeExpr::I64) => Some(Self::Signed),
            _ => None,
        }
    }
}

/// A sum in slots of the function that adds to it.
#[derive(Clone)]
pub(super) struct Reduction {
    pub(super) name: String,
    op: BinOp,
    ty: TypeExpr,
    kind: Kind,
    parts: Vec<ValueId>,
}

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    /// The accumulator `name` as the body of a `par_for` finds it: a variable, or the sum of the
    /// `par_for` around this one.
    pub(super) fn reduction_of(
        &mut self,
        (name, op): &(String, BinOp),
        env: &BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<Reduction, String> {
        let outer = self.reduction.as_ref();
        let (ty, first) = match (env.get(name).cloned(), outer) {
            (Some(slot), _) => (slot.ty.clone(), Some(slot)),
            (None, Some(outer)) if outer.name == *name && outer.op == *op => {
                return Ok(outer.clone());
            }
            (None, _) => return Err(self.unknown_var(name, span)),
        };
        let kind = Kind::of(*op, &ty).ok_or_else(|| {
            format!(
                "ssa lower: line {}: `reduce({}: {name})` does not take a `{}`",
                span.line,
                op.as_str(),
                ty.display()
            )
        })?;
        let first = first.map(|slot| self.emit_load(slot.ptr, &ty, span));
        Ok(self.new_reduction(name, *op, &ty, kind, first, span))
    }

    fn new_reduction(
        &mut self,
        name: &str,
        op: BinOp,
        ty: &TypeExpr,
        kind: Kind,
        first: Option<ValueId>,
        span: Span,
    ) -> Reduction {
        let first = first.unwrap_or_else(|| self.default_val(ty, span));
        let mut parts = vec![self.new_slot(ty, first, span)];
        if kind == Kind::Signed {
            let zero = self.int(0, span);
            parts.push(self.new_slot(&TypeExpr::U64, zero, span));
        }
        Reduction {
            name: name.to_string(),
            op,
            ty: ty.clone(),
            kind,
            parts,
        }
    }

    /// The part of a chunk, which starts empty.
    pub(super) fn empty_part(&mut self, of: &Reduction, span: Span) -> Reduction {
        self.new_reduction(&of.name, of.op, &of.ty, of.kind, None, span)
    }

    /// `t = t op term`, as `name_terms` leaves it.
    pub(super) fn lower_term(
        &mut self,
        total: &str,
        value: &Expr,
        env: &mut BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<(), String> {
        let sum = match (&self.reduction, value) {
            (Some(sum), Expr::Binary { op, lhs, .. })
                if sum.name == total
                    && sum.op == *op
                    && matches!(lhs.as_ref(), Expr::Var(name, _) if name == total) =>
            {
                sum.clone()
            }
            _ => return Err(self.unknown_var(total, span)),
        };
        let Expr::Binary { rhs, .. } = value else {
            return Err(self.unknown_var(total, span));
        };
        let term = self.lower_expr(rhs, env)?;
        self.add_term(&sum, term, span);
        Ok(())
    }

    fn add_term(&mut self, sum: &Reduction, term: ValueId, span: Span) {
        let is_unsigned = self.val_ty(term) == TypeExpr::U64;
        let term = self.coerce(term, &sum.ty, span);
        let before = self.emit_load(sum.parts[0], &sum.ty, span);
        let op = if sum.kind == Kind::Signed {
            BinOp::WrapAdd
        } else {
            sum.op
        };
        let after = self.binary(&sum.ty, op, before, term, span);
        self.emit_store(sum.parts[0], after, span);
        if sum.kind == Kind::Signed {
            // One too many if a sum of positive numbers wraps, one too few for negative numbers.
            let less = self.binary(&TypeExpr::Bool, BinOp::Lt, after, before, span);
            let less = self.coerce(less, &TypeExpr::U64, span);
            let step = if is_unsigned {
                less
            } else {
                let negative = self.is_negative(term, span);
                self.word(BinOp::WrapSub, less, negative, span)
            };
            self.add_carry(sum, step, span);
        }
    }

    fn add_carry(&mut self, sum: &Reduction, step: ValueId, span: Span) {
        let before = self.emit_load(sum.parts[1], &TypeExpr::U64, span);
        let after = self.word(BinOp::WrapAdd, before, step, span);
        self.emit_store(sum.parts[1], after, span);
    }

    /// The slots into which every chunk adds its part.
    pub(super) fn shared_words(&mut self, sum: &Reduction, span: Span) -> Vec<ValueId> {
        let ty = match sum.kind {
            Kind::Float => TypeExpr::F64,
            _ => TypeExpr::U64,
        };
        let words = match sum.kind {
            Kind::Wrapping(_) | Kind::Float => 1,
            Kind::Unsigned => 2,
            Kind::Signed => 3,
        };
        (0..words)
            .map(|_| {
                let zero = self.default_val(&ty, span);
                self.new_slot(&ty, zero, span)
            })
            .collect()
    }

    /// Runs at the end of a chunk. A half of a word cannot wrap a shared word.
    pub(super) fn publish_part(&mut self, part: &Reduction, shared: &[ValueId], span: Span) {
        let low = self.emit_load(part.parts[0], &part.ty, span);
        let add = match part.kind {
            Kind::Wrapping(BinOp::BitXor) => "axiom_atomic_xor_u64",
            Kind::Wrapping(_) => "axiom_atomic_add_u64",
            Kind::Float => {
                self.emit_rt(
                    "axiom_atomic_add_f64",
                    &[shared[0], low],
                    TypeExpr::Unit,
                    span,
                );
                return;
            }
            Kind::Unsigned | Kind::Signed => "axiom_atomic_add_u64",
        };
        let word = self.coerce(low, &TypeExpr::U64, span);
        let mut words = vec![word];
        if matches!(part.kind, Kind::Unsigned | Kind::Signed) {
            let half = self.int(LOW_HALF, span);
            let shift = self.int(32, span);
            words = vec![
                self.word(BinOp::BitAnd, word, half, span),
                self.word(BinOp::Shr, word, shift, span),
            ];
        }
        if part.kind == Kind::Signed {
            let carry = self.emit_load(part.parts[1], &TypeExpr::U64, span);
            let negative = self.is_negative(low, span);
            words.push(self.word(BinOp::WrapSub, carry, negative, span));
        }
        for (&slot, word) in shared.iter().zip(words) {
            self.emit_rt(add, &[slot, word], TypeExpr::Unit, span);
        }
    }

    /// Adds what the chunks published to `sum`.
    pub(super) fn take_parts(&mut self, sum: &Reduction, shared: &[ValueId], span: Span) {
        if let Kind::Wrapping(_) | Kind::Float = sum.kind {
            let part = self.emit_load(shared[0], &sum.ty, span);
            self.add_term(sum, part, span);
            return;
        }
        let low = self.emit_load(shared[0], &TypeExpr::U64, span);
        let high = self.emit_load(shared[1], &TypeExpr::U64, span);
        let shift = self.int(32, span);
        let from_low = self.word(BinOp::Shr, low, shift, span);
        let high = self.word(BinOp::WrapAdd, high, from_low, span);
        let half = self.int(LOW_HALF, span);
        let low = self.word(BinOp::BitAnd, low, half, span);
        let factor = self.int(TWO_POW_32, span);
        let signed = sum.kind == Kind::Signed;
        let shift_up = if signed { BinOp::WrapMul } else { BinOp::Mul };
        let up = self.word(shift_up, high, factor, span);
        let word = self.word(BinOp::WrapAdd, up, low, span);
        let part = self.coerce(word, &sum.ty, span);
        self.add_term(sum, part, span);
        if signed {
            let carry = self.emit_load(shared[2], &TypeExpr::U64, span);
            let from_high = self.word(BinOp::Shr, high, shift, span);
            let carry = self.word(BinOp::WrapAdd, carry, from_high, span);
            let negative = self.is_negative(part, span);
            let carry = self.word(BinOp::WrapAdd, carry, negative, span);
            self.add_carry(sum, carry, span);
        }
    }

    /// Gives the total to the variable. Faults if it does not fit.
    pub(super) fn store_total(
        &mut self,
        sum: &Reduction,
        env: &BTreeMap<String, VarSlot>,
        span: Span,
    ) {
        let Some(slot) = env.get(&sum.name) else {
            return;
        };
        if sum.kind == Kind::Signed {
            let carry = self.emit_load(sum.parts[1], &TypeExpr::U64, span);
            let zero = self.int(0, span);
            let spills = self.binary(&TypeExpr::Bool, BinOp::Ne, carry, zero, span);
            let spills = self.coerce(spills, &TypeExpr::U64, span);
            let most = self.int(u64::MAX as i128, span);
            self.word(BinOp::Add, most, spills, span);
        }
        let total = self.emit_load(sum.parts[0], &sum.ty, span);
        self.emit_store(slot.ptr, total, span);
    }

    /// `name` is the accumulator of the `par_for` around this code.
    pub(super) fn is_total(&self, name: &str) -> bool {
        self.reduction.as_ref().is_some_and(|sum| sum.name == name)
    }

    pub(super) fn unknown_var(&self, name: &str, span: Span) -> String {
        let line = span.line;
        match self.totals.iter().rfind(|(total, _)| total == name) {
            Some((_, op)) => format!(
                "ssa lower: line {line}: the body of `reduce({op}: {name})` can only add to `{name}`: `{name} = {name} {op} term`, not in a `parallel` or in a `par_for` without `reduce({op}: {name})`",
                op = op.as_str()
            ),
            None => format!("ssa lower: line {line}: unknown var '{name}'"),
        }
    }

    fn is_negative(&mut self, val: ValueId, span: Span) -> ValueId {
        let zero = self.default_val(&TypeExpr::I64, span);
        let negative = self.binary(&TypeExpr::Bool, BinOp::Lt, val, zero, span);
        self.coerce(negative, &TypeExpr::U64, span)
    }

    fn int(&mut self, value: i128, span: Span) -> ValueId {
        self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(value), span)
    }

    fn word(&mut self, op: BinOp, lhs: ValueId, rhs: ValueId, span: Span) -> ValueId {
        self.binary(&TypeExpr::U64, op, lhs, rhs, span)
    }

    fn binary(
        &mut self,
        ty: &TypeExpr,
        op: BinOp,
        lhs: ValueId,
        rhs: ValueId,
        span: Span,
    ) -> ValueId {
        self.emit_ty(ty.clone(), SsaOp::BinOp { op, lhs, rhs }, span)
    }
}
