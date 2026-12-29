//! Live-interval analysis, natural-loop range extension, Phi-latch coalescing,
//! and Poletto-Sarkar linear-scan register allocation for SSA-Direct x86_64.

use super::*;

pub(super) struct X86RegAlloc<'a> {
    pub(super) uses_jit_rt: bool,
    pub(super) has_calls: bool,
    pub(super) const_ints: HashMap<ValueId, i128>,
    pub(super) const_floats: HashMap<ValueId, u64>,
    pub(super) const_bools: HashMap<ValueId, bool>,
    pub(super) val_types: HashMap<ValueId, SsaType>,
    pub(super) inst_by_id: HashMap<ValueId, &'a SsaInst>,
    pub(super) fused_cmps: BTreeSet<ValueId>,
    pub(super) loc_of: HashMap<ValueId, PhysLoc>,
    pub(super) used_callee: Vec<u8>,
    pub(super) next_spill_slot: usize,
    pub(super) reused_regs: usize,
    pub(super) spills_avoided: usize,
    pub(super) unroll_plans: HashMap<BlockId, X86UnrollPlan>,
}

pub(super) fn allocate_x86_regs<'a>(
    ssa: &'a SsaFn,
    rpo: &[BlockId],
    allow_jit_rt: bool,
) -> X86RegAlloc<'a> {
    let uses_jit_rt = allow_jit_rt
        && rpo.iter().any(|&b| {
            ssa.blocks[b].insts.iter().any(|i| {
                matches!(
                    i.op,
                    SsaOp::RuntimeCall { .. }
                        | SsaOp::VecGet { .. }
                        | SsaOp::VecSet { .. }
                        | SsaOp::VecLen { .. }
                        | SsaOp::MethodCall { .. }
                )
            })
        });
    let has_calls = rpo.iter().any(|&b| {
        ssa.blocks[b].insts.iter().any(|i| {
            matches!(
                i.op,
                SsaOp::RuntimeCall { .. } | SsaOp::Call { .. } | SsaOp::MethodCall { .. }
            )
        })
    });

    let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
    let mut const_floats: HashMap<ValueId, u64> = HashMap::new();
    let mut const_bools: HashMap<ValueId, bool> = HashMap::new();
    let mut val_types: HashMap<ValueId, SsaType> = HashMap::new();
    let mut inst_by_id: HashMap<ValueId, &SsaInst> = HashMap::new();
    let mut use_count: HashMap<ValueId, usize> = HashMap::new();

    for &bid in rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            val_types.insert(phi.id, phi.ty.clone());
            for &(_, v) in &phi.incoming {
                *use_count.entry(v).or_insert(0) += 1;
            }
        }
        for inst in &bb.insts {
            val_types.insert(inst.id, inst.ty.clone());
            inst_by_id.insert(inst.id, inst);
            match inst.op {
                SsaOp::ConstInt(c) => {
                    const_ints.insert(inst.id, c);
                }
                SsaOp::ConstFloat(fv) => {
                    const_floats.insert(inst.id, fv.to_bits());
                }
                SsaOp::ConstBool(b) => {
                    const_bools.insert(inst.id, b);
                }
                _ => {}
            }
            for op in inst.op.operands() {
                *use_count.entry(op).or_insert(0) += 1;
            }
        }
        match bb.term {
            Terminator::Branch { cond, .. } => {
                *use_count.entry(cond).or_insert(0) += 1;
            }
            Terminator::Return(Some(v)) => {
                *use_count.entry(v).or_insert(0) += 1;
            }
            _ => {}
        }
    }

    let is_const = |vid: ValueId| -> bool {
        const_ints.contains_key(&vid)
            || const_floats.contains_key(&vid)
            || const_bools.contains_key(&vid)
    };

    let mut fused_cmps: BTreeSet<ValueId> = BTreeSet::new();
    for &bid in rpo {
        if let Terminator::Branch { cond, .. } = ssa.blocks[bid].term {
            if use_count.get(&cond).copied().unwrap_or(0) == 1 {
                if let Some(inst) = ssa.blocks[bid].insts.iter().find(|i| i.id == cond) {
                    if let SsaOp::BinOp { op, .. } = inst.op {
                        if matches!(
                            op,
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        ) {
                            fused_cmps.insert(cond);
                        }
                    }
                }
            }
        }
    }

    let mut block_start: HashMap<BlockId, usize> = HashMap::new();
    let mut block_end: HashMap<BlockId, usize> = HashMap::new();
    let mut intervals: HashMap<ValueId, (usize, usize)> = HashMap::new();
    let mut pos = 0usize;

    for &bid in rpo {
        block_start.insert(bid, pos);
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            intervals.insert(phi.id, (pos, pos));
        }
        pos += 1;
        for inst in &bb.insts {
            if !is_const(inst.id) && !fused_cmps.contains(&inst.id) && inst.ty != SsaType::Unit {
                intervals.insert(inst.id, (pos, pos));
            }
            for op in inst.op.operands() {
                if let Some(iv) = intervals.get_mut(&op) {
                    iv.1 = iv.1.max(pos);
                }
            }
            pos += 1;
        }
        match bb.term {
            Terminator::Branch { cond, .. } => {
                if fused_cmps.contains(&cond) {
                    if let Some(ci) = inst_by_id.get(&cond) {
                        for op in ci.op.operands() {
                            if let Some(iv) = intervals.get_mut(&op) {
                                iv.1 = iv.1.max(pos);
                            }
                        }
                    }
                } else if let Some(iv) = intervals.get_mut(&cond) {
                    iv.1 = iv.1.max(pos);
                }
            }
            Terminator::Return(Some(v)) => {
                if let Some(iv) = intervals.get_mut(&v) {
                    iv.1 = iv.1.max(pos);
                }
            }
            _ => {}
        }
        block_end.insert(bid, pos);
        pos += 1;
    }

    let loops = ssa.detect_natural_loops();
    for &bid in rpo {
        for phi in &ssa.blocks[bid].phis {
            for &(pred, val) in &phi.incoming {
                if let Some(&pend) = block_end.get(&pred) {
                    if let Some(iv) = intervals.get_mut(&val) {
                        iv.1 = iv.1.max(pend);
                    }
                }
            }
        }
    }
    for (_pre, header, lbody) in &loops {
        let Some(&h_start) = block_start.get(header) else {
            continue;
        };
        let max_end = lbody
            .iter()
            .filter_map(|b| block_end.get(b).copied())
            .max()
            .unwrap_or(h_start);
        for iv in intervals.values_mut() {
            if iv.0 <= h_start && iv.1 >= h_start {
                iv.1 = iv.1.max(max_end);
            }
        }
    }

    let mut phi_coalesce_target: HashMap<ValueId, ValueId> = HashMap::new();
    for (_pre, header, lbody) in &loops {
        for phi in &ssa.blocks[*header].phis {
            for &(pred, src_v) in &phi.incoming {
                if lbody.contains(&pred) && src_v != phi.id && !is_const(src_v) {
                    if let Some(&(src_def_pos, _)) = intervals.get(&src_v) {
                        let used_after = lbody.iter().any(|&lb| {
                            let bs = block_start.get(&lb).copied().unwrap_or(0);
                            let be = block_end.get(&lb).copied().unwrap_or(bs);
                            let in_inst =
                                ssa.blocks[lb].insts.iter().enumerate().any(|(ii, inst)| {
                                    let ipos = bs + 1 + ii;
                                    ipos > src_def_pos && inst.op.operands().contains(&phi.id)
                                });
                            let in_term = be > src_def_pos
                                && match ssa.blocks[lb].term {
                                    Terminator::Branch { cond, .. } => cond == phi.id,
                                    Terminator::Return(Some(rv)) => rv == phi.id,
                                    _ => false,
                                };
                            in_inst || in_term
                        });
                        let cross_phi_read = ssa.blocks[*header].phis.iter().any(|op| {
                            op.id != phi.id
                                && op.incoming.iter().any(|&(p, v)| p == pred && v == phi.id)
                        });
                        if !used_after && !cross_phi_read {
                            phi_coalesce_target.insert(src_v, phi.id);
                        }
                    }
                }
            }
        }
    }

    // GPR & FPR register pools (SysV AMD64 XMM regs are caller-saved, so use XMM8..XMM15 in leaf fns!)
    let gpr_pool: Vec<u8> = if has_calls {
        vec![RBX, R12, R13, R14, R15]
    } else {
        vec![R8, R9, R10, R11, RBX, R12, R13, R14, R15]
    };
    let fpr_pool: Vec<u8> = if has_calls {
        vec![] // caller-saved across calls -> spill cleanly to [RBP + disp]
    } else {
        vec![8, 9, 10, 11, 12, 13, 14, 15]
    };

    let mut loc_of: HashMap<ValueId, PhysLoc> = HashMap::new();
    let mut used_callee: Vec<u8> = Vec::new();
    let mut next_spill_slot = 0usize;

    let mut sorted_gpr: Vec<(ValueId, usize, usize)> = Vec::new();
    let mut sorted_fpr: Vec<(ValueId, usize, usize)> = Vec::new();
    for (&vid, &(s, e)) in &intervals {
        if val_types.get(&vid) == Some(&SsaType::F64) {
            sorted_fpr.push((vid, s, e));
        } else {
            sorted_gpr.push((vid, s, e));
        }
    }
    // `intervals` iterates in random order; the id breaks ties so equal input gives equal code.
    sorted_gpr.sort_by_key(|&(vid, s, e)| (s, e, vid));
    sorted_fpr.sort_by_key(|&(vid, s, e)| (s, e, vid));

    // Allocate GPRs with Poletto-Sarkar longest-end eviction spilling!
    {
        let mut active: Vec<(usize, u8, ValueId)> = Vec::new();
        let mut free_regs: Vec<u8> = gpr_pool.iter().rev().copied().collect();
        for (vid, start, end) in sorted_gpr {
            active.retain(|&(aend, areg, _)| {
                if aend < start {
                    free_regs.push(areg);
                    false
                } else {
                    true
                }
            });
            if let Some(&phi_id) = phi_coalesce_target.get(&vid) {
                if let Some(&PhysLoc::Gpr(phi_reg)) = loc_of.get(&phi_id) {
                    loc_of.insert(vid, PhysLoc::Gpr(phi_reg));
                    continue;
                }
            }
            if let Some(reg) = free_regs.pop() {
                if matches!(reg, RBX | R12 | R13 | R14 | R15) && !used_callee.contains(&reg) {
                    used_callee.push(reg);
                }
                loc_of.insert(vid, PhysLoc::Gpr(reg));
                active.push((end, reg, vid));
            } else {
                let spill_idx = active
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, &(aend, _, _))| aend)
                    .map(|(i, _)| i);
                if let Some(si) = spill_idx {
                    if active[si].0 > end {
                        let (_ev_end, ev_reg, ev_vid) = active.remove(si);
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(ev_vid, PhysLoc::Spill(slot));
                        for (&latch_v, &target_phi) in &phi_coalesce_target {
                            if target_phi == ev_vid
                                && loc_of.get(&latch_v) == Some(&PhysLoc::Gpr(ev_reg))
                            {
                                loc_of.insert(latch_v, PhysLoc::Spill(slot));
                            }
                        }
                        loc_of.insert(vid, PhysLoc::Gpr(ev_reg));
                        active.push((end, ev_reg, vid));
                    } else {
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(vid, PhysLoc::Spill(slot));
                    }
                } else {
                    let slot = next_spill_slot;
                    next_spill_slot += 1;
                    loc_of.insert(vid, PhysLoc::Spill(slot));
                }
            }
        }
    }

    // Allocate SSE2 FPRs (`f64`) with Poletto-Sarkar spilling!
    {
        let mut active: Vec<(usize, u8, ValueId)> = Vec::new();
        let mut free_regs: Vec<u8> = fpr_pool.iter().rev().copied().collect();
        for (vid, start, end) in sorted_fpr {
            active.retain(|&(aend, areg, _)| {
                if aend < start {
                    free_regs.push(areg);
                    false
                } else {
                    true
                }
            });
            if let Some(&phi_id) = phi_coalesce_target.get(&vid) {
                if let Some(&PhysLoc::Fpr(phi_reg)) = loc_of.get(&phi_id) {
                    loc_of.insert(vid, PhysLoc::Fpr(phi_reg));
                    continue;
                }
            }
            if let Some(reg) = free_regs.pop() {
                loc_of.insert(vid, PhysLoc::Fpr(reg));
                active.push((end, reg, vid));
            } else {
                let spill_idx = active
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, &(aend, _, _))| aend)
                    .map(|(i, _)| i);
                if let Some(si) = spill_idx {
                    if active[si].0 > end {
                        let (_ev_end, ev_reg, ev_vid) = active.remove(si);
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(ev_vid, PhysLoc::Spill(slot));
                        for (&latch_v, &target_phi) in &phi_coalesce_target {
                            if target_phi == ev_vid
                                && loc_of.get(&latch_v) == Some(&PhysLoc::Fpr(ev_reg))
                            {
                                loc_of.insert(latch_v, PhysLoc::Spill(slot));
                            }
                        }
                        loc_of.insert(vid, PhysLoc::Fpr(ev_reg));
                        active.push((end, ev_reg, vid));
                    } else {
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(vid, PhysLoc::Spill(slot));
                    }
                } else {
                    let slot = next_spill_slot;
                    next_spill_slot += 1;
                    loc_of.insert(vid, PhysLoc::Spill(slot));
                }
            }
        }
    }

    let total_intervals = intervals.len();
    let unique_phys_regs: BTreeSet<PhysLoc> = loc_of
        .values()
        .copied()
        .filter(|l| !matches!(l, PhysLoc::Spill(_)))
        .collect();
    let reused_regs = total_intervals.saturating_sub(unique_phys_regs.len() + next_spill_slot);
    let spills_avoided = total_intervals.saturating_sub(5 + next_spill_slot);

    let unroll_plans = detect_unrollable_loops_x86(
        ssa,
        &loops,
        &inst_by_id,
        &const_ints,
        &val_types,
        &fused_cmps,
    );

    X86RegAlloc {
        uses_jit_rt,
        has_calls,
        const_ints,
        const_floats,
        const_bools,
        val_types,
        inst_by_id,
        fused_cmps,
        loc_of,
        used_callee,
        next_spill_slot,
        reused_regs,
        spills_avoided,
        unroll_plans,
    }
}
