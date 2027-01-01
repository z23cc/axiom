//! Acyclic, dominator-scoped value numbering. Each class is represented by an
//! existing SSA definition. We look through at most one operand on each side,
//! so discovering an equivalent tree never requires building it or iterating
//! to saturation. Phi inputs from a backedge are patched after the traversal.

use super::*;
use std::collections::hash_map::Entry;

/// Value IDs are dense and independent of dominance order. Intern the few
/// named types by reference so we can mutate the CFG without cloning types.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Kind {
    U64,
    I64,
    Float,
    Bool,
    Other(usize),
}

impl Kind {
    fn integer(self) -> bool {
        matches!(self, Kind::U64 | Kind::I64)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum ExprKey {
    Int(i128),
    Float(u64),
    Bool(bool),
    Unary(UnaryOp, ValueId),
    Binary(BinOp, ValueId, ValueId),
    Associative(BinOp, [ValueId; 3]),
    Field(ValueId, usize),
    NotNull(ValueId),
    TextLen(ValueId),
    Select(ValueId, ValueId, ValueId),
}

#[derive(Clone, Copy, Default)]
enum Shape {
    #[default]
    Opaque,
    Bits(u64),
    Binary(BinOp, ValueId, ValueId),
}

struct ValueNumbering {
    kinds: Vec<Kind>,
    shapes: Vec<Shape>,
    available: HashMap<(Kind, ExprKey), ValueId>,
    // Only keys introduced below the entry must be undone before a sibling.
    undo: Vec<(Kind, ExprKey)>,
    aliases: HashMap<ValueId, ValueId>,
    hits: usize,
    fixed_texts: bool,
}

impl SsaFn {
    pub(super) fn run_gvn(&mut self) {
        let mut other = HashMap::new();
        let mut kinds = vec![Kind::Other(usize::MAX); self.next_val];
        for (id, ty) in self.value_types() {
            kinds[id] = match ty {
                SsaType::U64 => Kind::U64,
                SsaType::I64 => Kind::I64,
                SsaType::F64 => Kind::Float,
                SsaType::Bool => Kind::Bool,
                _ => {
                    let next = other.len();
                    Kind::Other(*other.entry(ty).or_insert(next))
                }
            }
        }
        let mut gvn = ValueNumbering {
            kinds,
            shapes: vec![Shape::Opaque; self.next_val],
            available: HashMap::with_capacity(self.blocks[self.entry].insts.len()),
            undo: Vec::new(),
            aliases: HashMap::new(),
            hits: 0,
            fixed_texts: self.texts_are_fixed(),
        };
        gvn.visit(&mut self.blocks, &self.dom_children, self.entry, false);
        if !gvn.aliases.is_empty() {
            for bb in &mut self.blocks {
                for phi in &mut bb.phis {
                    for (_, v) in &mut phi.incoming {
                        *v = resolve_remap(*v, &gvn.aliases);
                    }
                }
            }
            remap_region_vals(&mut self.region, &gvn.aliases);
        }
        self.stats.gvn_eliminated += gvn.hits;
    }
}

impl ValueNumbering {
    fn visit(
        &mut self,
        blocks: &mut [BasicBlock],
        children: &[Vec<BlockId>],
        id: BlockId,
        scoped: bool,
    ) {
        let checkpoint = self.undo.len();
        let block = &mut blocks[id];
        block.phis.retain_mut(|phi| {
            for (_, v) in &mut phi.incoming {
                *v = resolve_remap(*v, &self.aliases);
            }
            if let Some(&(_, first)) = phi.incoming.first()
                && first != phi.id
                && self.kinds[first] == self.kinds[phi.id]
                && phi.incoming.iter().all(|&(_, v)| v == first)
            {
                self.aliases.insert(phi.id, first);
                return false;
            }
            true
        });
        for inst in &mut block.insts {
            if !self.aliases.is_empty() {
                inst.op.remap_operands(&self.aliases);
            }
            self.number(inst, scoped);
        }
        match &mut block.term {
            Terminator::Branch { cond: v, .. } | Terminator::Return(Some(v)) => {
                *v = resolve_remap(*v, &self.aliases)
            }
            _ => {}
        }
        for &child in &children[id] {
            self.visit(blocks, children, child, true);
        }
        for key in self.undo.drain(checkpoint..) {
            self.available.remove(&key);
        }
    }

    fn number(&mut self, inst: &mut SsaInst, scoped: bool) {
        let kind = self.kinds[inst.id];
        let rewrite = match inst.op {
            SsaOp::BinOp { op, lhs, rhs } if kind.integer() => self.simplify(op, lhs, rhs, kind),
            SsaOp::Select {
                then_val, else_val, ..
            } if then_val == else_val => Some(SsaOp::Copy(then_val)),
            _ => None,
        };
        if let Some(rewrite) = rewrite {
            inst.op = rewrite;
            self.hits += 1;
        }
        let expr = match inst.op {
            SsaOp::Copy(v) => {
                if self.kinds[v] == kind {
                    self.aliases.insert(inst.id, v);
                }
                return;
            }
            SsaOp::ConstInt(n) => {
                self.shapes[inst.id] = Shape::Bits(n as u64);
                ExprKey::Int(n)
            }
            SsaOp::ConstFloat(f) => ExprKey::Float(f.to_bits()),
            SsaOp::ConstBool(b) => ExprKey::Bool(b),
            SsaOp::UnaryOp { op, val } => ExprKey::Unary(op, val),
            SsaOp::BinOp {
                op: BinOp::Div,
                lhs,
                rhs,
            } if kind == Kind::U64
                && self.kinds[lhs] == kind
                && self.kinds[rhs] == kind
                && matches!(self.shapes[rhs], Shape::Bits(1..)) =>
            {
                ExprKey::Binary(BinOp::Div, lhs, rhs)
            }
            SsaOp::BinOp { op, lhs, rhs } if !matches!(op, BinOp::Div | BinOp::Mod) => {
                if kind.integer() && self.kinds[lhs] == kind && self.kinds[rhs] == kind {
                    self.shapes[inst.id] = Shape::Binary(op, lhs, rhs);
                }
                self.binary_key(op, lhs, rhs, kind)
            }
            SsaOp::FieldGet {
                base, field_idx, ..
            } => ExprKey::Field(base, field_idx),
            SsaOp::IntToBool(val) => ExprKey::NotNull(val),
            ref op
                if self.fixed_texts
                    && let Some(text) = op.text_len() =>
            {
                ExprKey::TextLen(text)
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => ExprKey::Select(cond, then_val, else_val),
            // A vector handle can be unchanged while a call changes its length.
            // Loads, calls, VecLen and other memory reads need memory versions.
            _ => return,
        };
        match self.available.entry((kind, expr)) {
            Entry::Occupied(e) => {
                self.aliases.insert(inst.id, *e.get());
                inst.op = SsaOp::Copy(*e.get());
                if !matches!(expr, ExprKey::Int(_) | ExprKey::Float(_) | ExprKey::Bool(_)) {
                    self.hits += 1;
                }
            }
            Entry::Vacant(e) => {
                if scoped {
                    self.undo.push(*e.key());
                }
                e.insert(inst.id);
            }
        }
    }

    fn binary_key(&self, op: BinOp, mut a: ValueId, mut b: ValueId, ty: Kind) -> ExprKey {
        use BinOp::*;
        if ty != Kind::Float
            && a > b
            && matches!(
                op,
                Add | WrapAdd | Mul | WrapMul | BitAnd | BitOr | BitXor | Eq | Ne
            )
        {
            std::mem::swap(&mut a, &mut b);
        }
        // An associative key represents all permutations and both bracketings
        // of a three-leaf tree. Checked arithmetic may trap at the inner node.
        if ty.integer()
            && self.kinds[a] == ty
            && self.kinds[b] == ty
            && matches!(op, WrapAdd | WrapMul | BitAnd | BitOr | BitXor)
        {
            for (child, other) in [(a, b), (b, a)] {
                if let Shape::Binary(inner, x, y) = self.shapes[child]
                    && op == inner
                {
                    let mut leaves = [x, y, other];
                    leaves.sort_unstable();
                    return ExprKey::Associative(op, leaves);
                }
            }
        }
        ExprKey::Binary(op, a, b)
    }

    fn simplify(&self, op: BinOp, a: ValueId, b: ValueId, ty: Kind) -> Option<SsaOp> {
        use BinOp::*;
        use SsaOp::{ConstInt, Copy};
        let bits = |v: ValueId| match self.shapes[v] {
            Shape::Bits(n) => Some(n),
            _ => None,
        };
        let (left, right) = (bits(a), bits(b));
        let result = match (op, left, right) {
            (Add | WrapAdd | Sub | WrapSub | BitXor | BitOr, _, Some(0))
            | (Mul | WrapMul | Div, _, Some(1))
            | (BitAnd, _, Some(u64::MAX)) => Copy(a),
            (Add | WrapAdd | BitXor | BitOr, Some(0), _)
            | (Mul | WrapMul, Some(1), _)
            | (BitAnd, Some(u64::MAX), _) => Copy(b),
            (Shl | Shr, _, Some(n)) if n & 63 == 0 => Copy(a),
            (Mul | WrapMul | BitAnd, _, Some(0))
            | (Mul | WrapMul | BitAnd, Some(0), _)
            | (Mod, _, Some(1)) => ConstInt(0),
            (BitXor | Sub | WrapSub, _, _) if a == b => ConstInt(0),
            (BitAnd | BitOr, _, _) if a == b => Copy(a),
            _ => {
                if self.kinds[a] != ty || self.kinds[b] != ty {
                    return None;
                }
                let id = self.cancel(op, a, b).or_else(|| {
                    if op == WrapSub {
                        None
                    } else {
                        self.cancel(op, b, a)
                    }
                })?;
                Copy(id)
            }
        };
        match result {
            Copy(v) if self.kinds[v] != ty => None,
            _ => Some(result),
        }
    }

    /// Try (x op y) outer y. Every result already dominates the use. The
    /// eliminated expression can still feed another use, or die in DCE.
    fn cancel(&self, outer: BinOp, child: ValueId, other: ValueId) -> Option<ValueId> {
        use BinOp::*;
        let Shape::Binary(inner, x, y) = self.shapes[child] else {
            return None;
        };
        match (outer, inner) {
            (WrapAdd, WrapSub) if y == other => Some(x),
            (BitXor, BitXor) | (WrapSub, WrapAdd) if x == other => Some(y),
            (BitXor, BitXor) | (WrapSub, WrapAdd) if y == other => Some(x),
            (BitAnd, BitOr) | (BitOr, BitAnd) if x == other || y == other => Some(other),
            (BitAnd, BitAnd) | (BitOr, BitOr) if x == other || y == other => Some(child),
            _ => None,
        }
    }
}
