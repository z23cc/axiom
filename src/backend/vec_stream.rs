//! Shared proof for the four-lane SSA-Direct loops. The caller has already
//! verified a straight-line body, an invariant bound and a unit IV step.
use crate::opt::ssa::{BlockId, SsaFn, SsaOp, ValueId};

pub(super) fn stable_data(
    ssa: &SsaFn,
    header: BlockId,
    chain: &[BlockId],
    iv: ValueId,
) -> Option<ValueId> {
    let mut base = None;
    for inst in chain.iter().flat_map(|&b| &ssa.blocks[b].insts) {
        match inst.op {
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked: true,
                ..
            }
            | SsaOp::VecSet {
                vec_val,
                idx,
                unchecked: true,
                ..
            } if idx == iv && base.is_none_or(|v| v == vec_val) => {
                base = Some(vec_val);
            }
            // These operations preserve both the allocation and the reserved
            // cursor (X3 / RSI). Even a call via another handle may reallocate.
            SsaOp::ConstInt(_)
            | SsaOp::ConstBool(_)
            | SsaOp::ConstFloat(_)
            | SsaOp::Copy(_)
            | SsaOp::BinOp { .. }
            | SsaOp::UnaryOp { .. }
            | SsaOp::Select { .. }
            | SsaOp::VecLen { .. } => {}
            _ => return None,
        }
    }
    let base = base?;
    for &b in std::iter::once(&header).chain(chain) {
        let block = &ssa.blocks[b];
        if block.phis.iter().any(|p| p.id == base) || block.insts.iter().any(|i| i.id == base) {
            return None;
        }
    }
    Some(base)
}

#[derive(Clone, Copy)]
pub(super) enum Fill {
    Index,
    Constant(u64),
}

/// The unroll detector has proved that the IV backedge adds exactly one.
/// Replacing the whole body is safe only when this is its only recurrence.
pub(super) fn pure_fill(
    ssa: &SsaFn,
    header: BlockId,
    chain: &[BlockId],
    ints: &std::collections::HashMap<ValueId, i128>,
    floats: &std::collections::HashMap<ValueId, u64>,
) -> Option<(ValueId, Fill)> {
    let [iv] = ssa.blocks[header].phis.as_slice() else {
        return None;
    };
    let base = stable_data(ssa, header, chain, iv.id)?;
    let latch = *chain.last()?;
    let next = iv.incoming.iter().find(|(b, _)| *b == latch)?.1;
    let mut fill = None;
    for inst in chain.iter().flat_map(|&b| &ssa.blocks[b].insts) {
        match inst.op {
            SsaOp::BinOp { .. } if inst.id == next => {}
            SsaOp::ConstInt(_) | SsaOp::ConstFloat(_) => {}
            SsaOp::VecSet { val, .. } if fill.is_none() => {
                fill = Some(if val == iv.id {
                    Fill::Index
                } else {
                    Fill::Constant(
                        ints.get(&val)
                            .map(|&n| n as u64)
                            .or_else(|| floats.get(&val).copied())?,
                    )
                });
            }
            _ => return None,
        }
    }
    Some((base, fill?))
}

/// Full SSA can select a reduction elsewhere in the same function. Run the
/// vector prefix at a canonical fill header, then let the ordinary CFG handle
/// the remaining iterations, including the final value of the induction phi.
pub(super) fn full_fill(
    ssa: &SsaFn,
    header: BlockId,
    ints: &std::collections::HashMap<ValueId, i128>,
    types: &std::collections::HashMap<ValueId, crate::opt::ssa::SsaType>,
) -> Option<(ValueId, ValueId, ValueId, Fill)> {
    use crate::ast::BinOp;
    use crate::opt::ssa::{SsaType, Terminator};
    let bb = &ssa.blocks[header];
    let [iv] = bb.phis.as_slice() else {
        return None;
    };
    let [cmp] = bb.insts.as_slice() else {
        return None;
    };
    let Terminator::Branch {
        cond,
        then_bb,
        else_bb,
    } = bb.term
    else {
        return None;
    };
    let SsaOp::BinOp {
        op: BinOp::Lt,
        lhs,
        rhs: limit,
    } = cmp.op
    else {
        return None;
    };
    if cond != cmp.id
        || iv.id != lhs
        || limit == lhs
        || iv.ty != SsaType::U64
        || types.get(&limit) != Some(&SsaType::U64)
        || then_bb == else_bb
        || ints.get(&limit).is_some_and(|&n| n < 8)
    {
        return None;
    }
    let body = &ssa.blocks[then_bb];
    if !body.phis.is_empty()
        || body.preds.as_slice() != [header]
        || !matches!(body.term, Terminator::Jump(to) if to == header)
    {
        return None;
    }
    let next = iv.incoming.iter().find(|(b, _)| *b == then_bb)?.1;
    let inc = body.insts.iter().find(|i| i.id == next)?;
    let SsaOp::BinOp {
        op: BinOp::WrapAdd | BinOp::Add,
        lhs: index,
        rhs: step,
    } = inc.op
    else {
        return None;
    };
    if index != iv.id || ints.get(&step) != Some(&1) {
        return None;
    }
    let (base, fill) = pure_fill(ssa, header, &[then_bb], ints, &Default::default())?;
    Some((base, iv.id, limit, fill))
}
