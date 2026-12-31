//! Cache AxVec.data only where a preheader already dereferences the handle.
//! Never speculate a pointer load on the zero-trip path.
use super::*;
use crate::backend::layout::FullSsaRegCache;

const DATA: u32 = 19;

#[derive(Default)]
pub(super) struct VecData {
    init: BTreeSet<ValueId>,
    uses: BTreeSet<ValueId>,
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
        self.vec_data.uses.contains(&id).then_some(DATA)
    }

    pub(super) fn init_vec_data(&self, id: ValueId) -> Option<u32> {
        self.vec_data.init.contains(&id).then_some(DATA)
    }

    pub(super) fn plan_vec_data(&mut self, ssa: &SsaFn, regs: &mut FullSsaRegCache) {
        let mut occupied = BTreeSet::new();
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
                let mut uses = body
                    .iter()
                    .flat_map(|&bb| &ssa.blocks[bb].insts)
                    .filter(|i| access(i, handle))
                    .map(|i| i.id)
                    .peekable();
                if uses.peek().is_none() {
                    continue;
                }
                if self.vec_data.init.is_empty() && !regs.reserve_cache_reg(DATA) {
                    return;
                }
                self.vec_data.init.insert(init.id);
                self.vec_data.uses.extend(uses);
                occupied.insert(pre);
                occupied.extend(&body);
                break;
            }
        }
    }
}
