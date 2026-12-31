//! A successful checked read at limit proves every unsigned index <= limit valid.
//! Keep that read in place, including on paths where the loop never runs.
use super::passes::NaturalLoop;
use super::*;

fn preserves_length(op: &SsaOp) -> bool {
    // Reject calls, slot writes and resizing through *any* alias.
    match op {
        SsaOp::Call { .. } | SsaOp::MethodCall { .. } => false,
        SsaOp::VecSet { .. } | SsaOp::Load { .. } => true,
        _ => op.is_pure(),
    }
}

struct Proof<'a> {
    f: &'a SsaFn,
    defs: &'a [Option<(BlockId, usize)>],
}

impl Proof<'_> {
    fn op(&self, id: ValueId) -> Option<&SsaOp> {
        let (bb, pos) = self.defs[id]?;
        Some(&self.f.blocks[bb].insts[pos].op)
    }

    fn plus_one(&self, value: ValueId, base: ValueId) -> bool {
        matches!(self.op(value), Some(&SsaOp::BinOp {
            op: BinOp::Add | BinOp::WrapAdd, lhs, rhs
        }) if lhs == base && matches!(self.op(rhs), Some(SsaOp::ConstInt(1))))
    }

    // The exit may be reached without taking the backedge. In that case we
    // need a separate proof of start <= limit from the entry guard.
    fn starts_in_range(&self, pre: BlockId, start: ValueId, limit: ValueId) -> bool {
        if start == limit || matches!(self.op(start), Some(SsaOp::ConstInt(0))) {
            return true;
        }
        let [guard] = self.f.blocks[pre].preds[..] else {
            return false;
        };
        let Terminator::Branch {
            cond,
            then_bb,
            else_bb,
        } = self.f.blocks[guard].term
        else {
            return false;
        };
        if then_bb != pre || else_bb == pre {
            return false;
        }
        let Some(&SsaOp::BinOp {
            op: BinOp::Lt,
            lhs,
            rhs,
        }) = self.op(cond)
        else {
            return false;
        };
        let types = self.f.value_types_map();
        if types[lhs] != Some(&SsaType::U64) || types[rhs] != Some(&SsaType::U64) {
            return false;
        }
        if lhs == start && rhs == limit {
            return true;
        }
        // start + 1 < end implies start <= end - 1. Only a checked
        // addition establishes this implication for arbitrary inputs.
        matches!(self.op(limit), Some(&SsaOp::BinOp {
            op: BinOp::Sub | BinOp::WrapSub, lhs: end, rhs: one
        }) if end == rhs && matches!(self.op(one), Some(SsaOp::ConstInt(1))))
            && (lhs == start
                || (matches!(self.op(lhs), Some(SsaOp::BinOp { op: BinOp::Add, .. }))
                    && self.plus_one(lhs, start)))
    }

    fn indices(
        &self,
        &(pre, header, ref body): &NaturalLoop,
        scan: ValueId,
        limit: ValueId,
    ) -> Option<(BTreeSet<ValueId>, bool)> {
        let h = &self.f.blocks[header];
        if h.preds.len() != 2 {
            return None;
        }
        let latch = *h.preds.iter().find(|&&bb| bb != pre)?;
        let incoming = |phi: &PhiNode, pred| {
            phi.incoming
                .iter()
                .find(|(bb, _)| *bb == pred)
                .map(|(_, v)| *v)
        };
        let counter = h
            .phis
            .iter()
            .find(|p| p.id == scan && p.ty == SsaType::U64)?;
        let start = incoming(counter, pre)?;
        if !self.plus_one(incoming(counter, latch)?, scan) || !body.contains(&latch) {
            return None;
        }
        // On the true edge j < limit, hence j+1 cannot wrap. A second
        // counter starting equal and advancing by zero or one stays <= j.
        let mut indices = BTreeSet::from([scan]);
        for phi in &h.phis {
            if phi.ty != SsaType::U64 || incoming(phi, pre) != Some(start) {
                continue;
            }
            let next = incoming(phi, latch)?;
            let step = |v| v == phi.id || self.plus_one(v, phi.id);
            if step(next)
                || self.f.blocks[latch]
                    .phis
                    .iter()
                    .any(|merge| merge.id == next && merge.incoming.iter().all(|&(_, v)| step(v)))
            {
                indices.insert(phi.id);
            }
        }
        Some((indices, self.starts_in_range(pre, start, limit)))
    }
}

impl SsaFn {
    pub(super) fn elide_relational_checks(
        &mut self,
        natural_loop: &NaturalLoop,
        defs: &[Option<(BlockId, usize)>],
    ) {
        let &(pre, header, ref body) = natural_loop;
        let proof = Proof { f: self, defs };
        let Terminator::Branch {
            cond,
            then_bb,
            else_bb,
        } = self.blocks[header].term
        else {
            return;
        };
        let Some(&SsaOp::BinOp {
            op: BinOp::Lt,
            lhs: scan,
            rhs: limit,
        }) = proof.op(cond)
        else {
            return;
        };
        let preheader = &self.blocks[pre];
        let Some((pos, vec)) =
            preheader
                .insts
                .iter()
                .enumerate()
                .rev()
                .find_map(|(pos, i)| match i.op {
                    SsaOp::VecGet {
                        vec_val,
                        idx,
                        unchecked: false,
                        ..
                    } if idx == limit => Some((pos, vec_val)),
                    _ => None,
                })
        else {
            return;
        };
        if then_bb == header
            || !self.dominates(pre, header)
            || self.value_types_map()[limit] != Some(&SsaType::U64)
            || preheader.insts[pos + 1..]
                .iter()
                .any(|i| !preserves_length(&i.op))
            || body.iter().any(|&bb| {
                !self.dominates(header, bb)
                    || self.blocks[bb]
                        .insts
                        .iter()
                        .any(|i| !preserves_length(&i.op))
            })
        {
            return;
        }
        let Some((indices, exit_safe)) = proof.indices(natural_loop, scan, limit) else {
            return;
        };
        for bb in body.iter().copied().chain([else_bb]) {
            let exit = bb == else_bb;
            if exit && self.blocks[bb].preds != [header] {
                continue;
            }
            if !exit && (bb == header || !self.dominates(then_bb, bb)) {
                continue;
            }
            for inst in &mut self.blocks[bb].insts {
                if exit && !preserves_length(&inst.op) {
                    break;
                }
                match &mut inst.op {
                    SsaOp::VecGet {
                        vec_val,
                        idx,
                        unchecked,
                        ..
                    }
                    | SsaOp::VecSet {
                        vec_val,
                        idx,
                        unchecked,
                        ..
                    } if *vec_val == vec
                        && !*unchecked
                        && (*idx == limit || ((!exit || exit_safe) && indices.contains(idx))) =>
                    {
                        *unchecked = true;
                        self.stats.bounds_elided += 1;
                    }
                    _ => {}
                }
            }
        }
    }
}
