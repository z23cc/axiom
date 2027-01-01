//! The checks of integer operations that no backend does itself: the count of a shift, `I64.MIN`
//! divided by -1, and a value for a `Vec<u8>`. Each one is an `Assert` in front of the operation.
//! The operation stays defined for every operand, so a pass can move it, but not the check.

use super::passes::NaturalLoop;
use super::*;

/// What a lowering needs for the checks.
pub(super) trait Guards {
    fn push(&mut self, ty: SsaType, op: SsaOp, span: Span) -> ValueId;
    /// The instructions of the current block so far.
    fn block(&self) -> &[SsaInst];

    fn constant(&mut self, ty: SsaType, n: i128, span: Span) -> ValueId {
        self.push(ty, SsaOp::ConstInt(n), span)
    }

    fn op(
        &mut self,
        ty: SsaType,
        op: BinOp,
        (lhs, rhs): (ValueId, ValueId),
        span: Span,
    ) -> ValueId {
        self.push(ty, SsaOp::BinOp { op, lhs, rhs }, span)
    }

    /// `-v` for an `i64`, as the difference that stops in the same place.
    fn negate(&mut self, v: ValueId, span: Span) -> ValueId {
        let zero = self.constant(SsaType::I64, 0, span);
        self.op(SsaType::I64, BinOp::Sub, (zero, v), span)
    }

    fn assert_in_range(&mut self, cond: ValueId, span: Span) {
        let fault = Fault::Overflow;
        self.push(SsaType::Unit, SsaOp::Assert { cond, fault }, span);
    }

    /// The program goes on only if the word `v` is below `end`.
    fn assert_below(&mut self, v: ValueId, end: u64, span: Span) {
        if most(self.block(), v, 4) >= end {
            let end = self.constant(SsaType::U64, end.into(), span);
            let cond = self.op(SsaType::Bool, BinOp::Lt, (v, end), span);
            self.assert_in_range(cond, span);
        }
    }

    /// Checks the operands of `op`, which are words. `signed` says which of them are `i64`.
    fn check_operands(
        &mut self,
        op: BinOp,
        (l, r): (ValueId, ValueId),
        signed: (bool, bool),
        span: Span,
    ) {
        let divides = matches!(op, BinOp::Div | BinOp::Mod);
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            if !signed.1 {
                self.assert_below(r, 64, span);
            } else if most(self.block(), r, 4) >= 64 {
                // No comparison of two `i64` refuses a negative count too.
                let mask = self.constant(SsaType::I64, -64, span);
                let high = self.op(SsaType::I64, BinOp::BitAnd, (r, mask), span);
                let zero = self.constant(SsaType::I64, 0, span);
                let cond = self.op(SsaType::Bool, BinOp::Eq, (high, zero), span);
                self.assert_in_range(cond, span);
            }
        } else if divides
            && (signed.0 || signed.1)
            && !self
                .block()
                .iter()
                .rev()
                .any(|i| i.id == r && matches!(i.op, SsaOp::ConstInt(n) if n as i64 != -1))
        {
            let min = self.constant(SsaType::I64, i64::MIN.into(), span);
            let not_min = self.op(SsaType::I64, BinOp::BitXor, (l, min), span);
            let minus = self.constant(SsaType::I64, -1, span);
            let not_minus = self.op(SsaType::I64, BinOp::BitXor, (r, minus), span);
            let either = self.op(SsaType::I64, BinOp::BitOr, (not_min, not_minus), span);
            let zero = self.constant(SsaType::I64, 0, span);
            let cond = self.op(SsaType::Bool, BinOp::Ne, (either, zero), span);
            self.assert_in_range(cond, span);
        }
    }
}

/// A limit of the word `v` that its calculation in `block` shows. The loops that become vector
/// code are found before the range analysis runs, and a check in one would hide it.
fn most(block: &[SsaInst], v: ValueId, depth: usize) -> u64 {
    let Some(inst) = block.iter().rev().find(|i| i.id == v).filter(|_| depth > 0) else {
        return u64::MAX;
    };
    let of = |v: ValueId| most(block, v, depth - 1);
    match &inst.op {
        SsaOp::ConstInt(n) => u64::try_from(*n).unwrap_or(u64::MAX),
        SsaOp::Copy(v) => of(*v),
        SsaOp::Coerce { val, .. } if inst.ty == SsaType::U64 => of(*val),
        SsaOp::RuntimeCall { callee, .. } if gives_byte(callee) => u8::MAX.into(),
        SsaOp::BinOp { op, lhs, rhs } => match op {
            // Also for an `i64`: a limit below `I64.MAX` has no sign bit.
            BinOp::BitAnd => of(*lhs).min(of(*rhs)),
            BinOp::Mod if inst.ty == SsaType::U64 => of(*lhs).min(of(*rhs).saturating_sub(1)),
            BinOp::Shr if inst.ty == SsaType::U64 => match of(*rhs) {
                n @ 0..64 if is_const(block, *rhs) => of(*lhs) >> n,
                _ => of(*lhs),
            },
            _ => u64::MAX,
        },
        _ => u64::MAX,
    }
}

fn is_const(block: &[SsaInst], v: ValueId) -> bool {
    let def = block.iter().rev().find(|i| i.id == v);
    def.is_some_and(|i| matches!(i.op, SsaOp::ConstInt(_)))
}

/// Whether the runtime function `callee` gives a byte.
pub(super) fn gives_byte(callee: &str) -> bool {
    matches!(
        callee,
        "axiom_vec_u8_get"
            | "axiom_vec_u8_get_unchecked"
            | "axiom_vec_u8_pop"
            | "axiom_str_byte_at"
    )
}

impl SsaFn {
    /// Moves a check whose answer no turn of a loop changes in front of the loop, where it only
    /// counts if the loop has a first turn. Nothing that a program can see runs before the check.
    pub(super) fn hoist_checks(&mut self, loops: &[NaturalLoop]) {
        let is_check = |op: &SsaOp| {
            matches!(
                op,
                SsaOp::Assert {
                    fault: Fault::Overflow,
                    ..
                }
            )
        };
        for &(preheader, header, ref body) in loops {
            let Terminator::Branch {
                cond: enters,
                then_bb,
                else_bb,
            } = self.blocks[header].term
            else {
                continue;
            };
            let holds = body.contains(&then_bb);
            let first = if holds { then_bb } else { else_bb };
            let (head, turn) = (&self.blocks[header], &self.blocks[first]);
            if holds == body.contains(&else_bb)
                || first == header
                || turn.preds != [header]
                || self.blocks[preheader].succs != [header]
                || self.blocks[preheader]
                    .insts
                    .iter()
                    .any(|i| matches!(i.op, SsaOp::Trap))
                || !turn.insts.iter().any(|i| is_check(&i.op))
                || !head
                    .insts
                    .iter()
                    .all(|i| i.op.is_hoistable_pure() && !i.may_overflow())
            {
                continue;
            }
            let blocks = || body.iter().map(|&bb| &self.blocks[bb]);
            let mut defined: HashSet<ValueId> = blocks()
                .flat_map(|bb| bb.insts.iter().map(|i| i.id))
                .collect();
            defined.extend(blocks().flat_map(|bb| bb.phis.iter().map(|phi| phi.id)));
            let silent = |i: &SsaInst| match i.op {
                SsaOp::VecGet { unchecked, .. } => unchecked,
                SsaOp::Coerce { .. } => true,
                _ => i.op.is_hoistable_pure() && !i.may_overflow(),
            };
            let fixed = |i: &SsaInst| {
                is_check(&i.op) && i.op.operands().iter().all(|v| !defined.contains(v))
            };
            let before = turn.insts.iter().take_while(|i| silent(i) || fixed(i));
            let checks: Vec<SsaInst> = before.filter(|i| is_check(&i.op)).cloned().collect();
            if checks.is_empty() {
                continue;
            }

            // The condition of the loop as its first turn finds it.
            let mut first_turn: HashMap<ValueId, ValueId> = HashMap::new();
            for phi in &head.phis {
                let from = phi.incoming.iter().find(|(pred, _)| *pred == preheader);
                first_turn.insert(phi.id, from.expect("a value from each predecessor").1);
            }
            let moved: HashSet<ValueId> = checks.iter().map(|i| i.id).collect();
            let copies = head.insts.clone();
            self.blocks[first].insts.retain(|i| !moved.contains(&i.id));
            let add = |f: &mut Self, mut inst: SsaInst| {
                inst.id = f.next_val;
                f.next_val += 1;
                let id = inst.id;
                f.blocks[preheader].insts.push(inst);
                id
            };
            for mut inst in copies {
                let old = inst.id;
                inst.op.remap_operands(&first_turn);
                let new = add(self, inst);
                first_turn.insert(old, new);
            }
            let enters = first_turn.get(&enters).copied().unwrap_or(enters);
            for check in checks {
                let SsaOp::Assert { cond, fault } = check.op else {
                    continue;
                };
                let (span, ty) = (check.span, SsaType::Bool);
                let op = SsaOp::ConstBool(true);
                let skipped = add(
                    self,
                    SsaInst {
                        id: 0,
                        ty: ty.clone(),
                        op,
                        span,
                    },
                );
                let (then_val, else_val) = if holds {
                    (cond, skipped)
                } else {
                    (skipped, cond)
                };
                let op = SsaOp::Select {
                    cond: enters,
                    then_val,
                    else_val,
                };
                let cond = add(
                    self,
                    SsaInst {
                        id: 0,
                        ty,
                        op,
                        span,
                    },
                );
                let op = SsaOp::Assert { cond, fault };
                add(
                    self,
                    SsaInst {
                        id: 0,
                        ty: check.ty,
                        op,
                        span,
                    },
                );
                self.stats.licm_hoisted += 1;
            }
        }
    }
}
