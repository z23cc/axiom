//! Cache AxVec.data only where a preheader already dereferences the handle.
//! Never speculate a pointer load on the zero-trip path.
use super::*;
use crate::backend::layout::FullSsaRegCache;

use std::collections::BTreeMap;

const DATA: [u32; 2] = [19, 20];

#[derive(Default)]
pub(super) struct VecData {
    init: BTreeMap<ValueId, u32>,
    uses: BTreeMap<ValueId, u32>,
}

fn stable(inst: &SsaInst) -> bool {
    // A call, store or resize through any alias invalidates the proof.
    match inst.op {
        SsaOp::Call { .. } | SsaOp::MethodCall { .. } => false,
        SsaOp::VecSet { .. } | SsaOp::Load { .. } => true,
        _ => inst.op.is_pure(),
    }
}

fn access(inst: &SsaInst, handle: ValueId) -> bool {
    matches!(inst.op,
        SsaOp::VecGet { vec_val, unchecked:true, .. } |
        SsaOp::VecSet { vec_val, unchecked:true, .. } if vec_val == handle)
}

impl FullSsaLayout {
    pub(super) fn cached_vec_data(&self, id: ValueId) -> Option<u32> {
        self.vec_data.uses.get(&id).copied()
    }

    pub(super) fn init_vec_data(&self, id: ValueId) -> Option<u32> {
        self.vec_data.init.get(&id).copied()
    }

    pub(super) fn plan_vec_data(&mut self, ssa: &SsaFn, regs: &mut FullSsaRegCache) {
        let mut occupied = BTreeSet::new();
        let mut reserved = 0;
        for (pre, header, body) in ssa.detect_natural_loops() {
            // Nested regions must not overwrite a live outer base.
            if occupied.contains(&pre)
                || !body.is_disjoint(&occupied)
                || !ssa.dominates(pre, header)
                || body.iter().any(|&bb| {
                    !ssa.dominates(header, bb) || !ssa.blocks[bb].insts.iter().all(stable)
                })
            {
                continue;
            }
            let mut handles = Vec::new();
            let candidates = ssa.blocks[pre].insts.iter().rev().take_while(|i| stable(i));
            for init in candidates {
                let handle = match init.op {
                    SsaOp::VecGet {
                        vec_val,
                        unchecked: false,
                        ..
                    }
                    | SsaOp::VecLen { vec_val, .. } => vec_val,
                    _ => continue,
                };
                if handles.contains(&handle) {
                    continue;
                }
                let mut uses = body
                    .iter()
                    .flat_map(|&bb| &ssa.blocks[bb].insts)
                    .filter(|i| access(i, handle))
                    .map(|i| i.id)
                    .peekable();
                if uses.peek().is_none() {
                    continue;
                }
                let slot = handles.len();
                let reg = DATA[slot];
                if slot == reserved {
                    if !regs.reserve_cache_reg(reg) {
                        break;
                    }
                    reserved += 1;
                }
                self.vec_data.init.insert(init.id, reg);
                self.vec_data.uses.extend(uses.map(|id| (id, reg)));
                // Preserve the existing single-base plan for mutating loops.
                handles.push(handle);
                if handles.len() == DATA.len()
                    || body.iter().any(|&bb| {
                        ssa.blocks[bb]
                            .insts
                            .iter()
                            .any(|i| matches!(i.op, SsaOp::VecSet { .. }))
                    })
                {
                    break;
                }
            }
            if !handles.is_empty() {
                occupied.insert(pre);
                occupied.extend(&body);
            }
        }
    }
}
