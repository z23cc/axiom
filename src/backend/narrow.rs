//! Proof shared by native emitters for packing an unsigned affine remainder sum.
use crate::ast::BinOp;
use crate::opt::ssa::{BlockId, SsaFn, SsaOp, SsaType, Terminator, ValueId};

pub(super) struct Plan {
    pub iv: ValueId,
    pub acc: ValueId,
    pub offset: ValueId,
    pub limit: ValueId,
    pub count: u32,
    pub scale: u32,
    pub divisor: u32,
    pub multiplier: u32,
    pub shift: u32,
}

pub(super) fn plan(ssa: &SsaFn, header: BlockId) -> Option<Plan> {
    let h = &ssa.blocks[header];
    let [cmp] = h.insts.as_slice() else {
        return None;
    };
    let Terminator::Branch {
        cond,
        then_bb,
        else_bb,
    } = h.term
    else {
        return None;
    };
    let SsaOp::BinOp {
        op: BinOp::Lt,
        lhs: iv,
        rhs: limit,
    } = cmp.op
    else {
        return None;
    };
    let b = &ssa.blocks[then_bb];
    if cond != cmp.id
        || then_bb == else_bb
        || b.preds.as_slice() != [header]
        || !b.phis.is_empty()
        || !matches!(b.term, Terminator::Jump(to) if to==header)
        || h.phis.len() != 2
        || h.preds.len() != 2
        || b.insts.len() != 5
        || h.phis.iter().any(|p| p.ty != SsaType::U64)
        || b.insts.iter().any(|i| i.ty != SsaType::U64)
    {
        return None;
    }
    let induction = h.phis.iter().find(|p| p.id == iv)?;
    let sum = h.phis.iter().find(|p| p.id != iv)?;
    let constant = |v| {
        ssa.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|i| match i.op {
                SsaOp::ConstInt(n) if i.id == v && i.ty == SsaType::U64 => u32::try_from(n).ok(),
                _ => None,
            })
    };
    let args = |v, kind| {
        b.insts.iter().find_map(|i| match i.op {
            SsaOp::BinOp { op, lhs, rhs } if i.id == v && op == kind => Some((lhs, rhs)),
            _ => None,
        })
    };
    for p in [induction, sum] {
        let init = p.incoming.iter().find(|(bb, _)| *bb != then_bb)?.1;
        if constant(init)? != 0 {
            return None;
        }
    }
    let inc = induction.incoming.iter().find(|(bb, _)| *bb == then_bb)?.1;
    let update = sum.incoming.iter().find(|(bb, _)| *bb == then_bb)?.1;
    let (counter, one) = args(inc, BinOp::WrapAdd)?;
    let (acc, rem) = args(update, BinOp::WrapAdd)?;
    let (numerator, d) = args(rem, BinOp::Mod)?;
    let (product, offset) = args(numerator, BinOp::WrapAdd)?;
    let (index, s) = args(product, BinOp::WrapMul)?;
    // All five instructions must be accounted for, with no carried dependence
    // except the counter and the sum. In particular, offset cannot be a phi here.
    let ids = [inc, update, rem, numerator, product];
    if counter != iv
        || index != iv
        || constant(one)? != 1
        || acc != sum.id
        || offset == iv
        || offset == acc
        || ids.contains(&offset)
        || !b.insts.iter().all(|i| ids.contains(&i.id))
    {
        return None;
    }
    let count = constant(limit)?;
    let divisor = constant(d)?;
    let scale = constant(s)?;
    if count < 16
        || divisor < 2
        || divisor.is_power_of_two()
        || count.checked_mul(divisor - 1).is_none()
    {
        return None;
    }
    let bias = u32::try_from(ssa.unsigned_max_at_entry(header, offset)?).ok()?;
    let max = (count - 1).checked_mul(scale)?.checked_add(bias)?;
    // For M = ceil(P/d), x*M/P exceeds x/d by x*(M*d-P)/(P*d).
    // Less than 1/d of error cannot cross the next integer quotient.
    let shift = divisor.ilog2();
    let power = 1u64 << (32 + shift);
    let multiplier = u32::try_from(power.div_ceil(divisor as u64)).ok()?;
    let error = multiplier as u64 * divisor as u64 - power;
    if max as u64 * error >= power {
        return None;
    }
    Some(Plan {
        iv,
        acc,
        offset,
        limit,
        count,
        scale,
        divisor,
        multiplier,
        shift,
    })
}
