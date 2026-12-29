//! Live-interval analysis, natural-loop range extension, Phi-latch coalescing,
//! and Poletto-Sarkar linear-scan register allocation for SSA-Direct ARM64.

use super::*;

pub(super) struct Arm64RegAlloc<'a> {
    pub(super) uses_jit_rt: bool,
    pub(super) has_calls: bool,
    pub(super) const_ints: HashMap<ValueId, i128>,
    pub(super) const_floats: HashMap<ValueId, u64>,
    pub(super) const_bools: HashMap<ValueId, bool>,
    pub(super) val_types: HashMap<ValueId, SsaType>,
    pub(super) inst_by_id: HashMap<ValueId, &'a SsaInst>,
    pub(super) fused_cmps: BTreeSet<ValueId>,
    pub(super) loc_of: HashMap<ValueId, PhysLoc>,
    pub(super) used_callee_gpr: BTreeSet<u32>,
    pub(super) used_callee_fpr: BTreeSet<u32>,
    pub(super) spill_frame: usize,
    pub(super) next_spill_slot: usize,
    pub(super) reused_regs: usize,
    pub(super) spills_avoided: usize,
    pub(super) unroll_plans: HashMap<BlockId, UnrollPlan>,
}

pub(super) fn allocate_arm64_regs<'a>(
    ssa: &'a SsaFn,
    rpo: &[BlockId],
    allow_jit_rt: bool,
) -> Option<Arm64RegAlloc<'a>> {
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

    // Collect constants & types & use counts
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

    // Identify fused comparisons (`cond = Cmp(a, b)` used ONLY by its own block's `Branch`
    // or a same-block `Select`!), plus single-use `BitAnd(x, 1)` feeding `Eq/Ne(_, 0)` so
    // ARM64 emits a single `TST Xn, #1` + `CSEL`/`B.EQ` instead of `AND + CMP + CSET + CMP`!
    let mut fused_cmps: BTreeSet<ValueId> = BTreeSet::new();
    let mark_fused_bitand1 = |cmp_inst: &SsaInst,
                              bb_insts: &[SsaInst],
                              fused: &mut BTreeSet<ValueId>| {
        if let SsaOp::BinOp {
            op: BinOp::Eq | BinOp::Ne,
            lhs,
            rhs,
        } = cmp_inst.op
        {
            let other = if const_ints.get(&rhs) == Some(&0) {
                Some(lhs)
            } else if const_ints.get(&lhs) == Some(&0) {
                Some(rhs)
            } else {
                None
            };
            if let Some(m) = other {
                if use_count.get(&m).copied().unwrap_or(0) == 1 {
                    if let Some(mi) = bb_insts.iter().find(|i| i.id == m) {
                        if let SsaOp::BinOp {
                            op: BinOp::BitAnd,
                            lhs: ml,
                            rhs: mr,
                        } = mi.op
                        {
                            if const_ints.get(&mr) == Some(&1) || const_ints.get(&ml) == Some(&1) {
                                fused.insert(m);
                            }
                        }
                    }
                }
            }
        }
    };
    for &bid in rpo {
        let bb_insts = &ssa.blocks[bid].insts;
        if let Terminator::Branch { cond, .. } = ssa.blocks[bid].term {
            if use_count.get(&cond).copied().unwrap_or(0) == 1 {
                if let Some(inst) = bb_insts.iter().find(|i| i.id == cond) {
                    if let SsaOp::BinOp { op, .. } = inst.op {
                        if matches!(
                            op,
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        ) {
                            fused_cmps.insert(cond);
                            mark_fused_bitand1(inst, bb_insts, &mut fused_cmps);
                        }
                    }
                }
            }
        }
        for inst in bb_insts {
            if let SsaOp::Select { cond, .. } = inst.op {
                if use_count.get(&cond).copied().unwrap_or(0) == 1 {
                    if let Some(cinst) = bb_insts.iter().find(|i| i.id == cond) {
                        if let SsaOp::BinOp { op, .. } = cinst.op {
                            if matches!(
                                op,
                                BinOp::Eq
                                    | BinOp::Ne
                                    | BinOp::Lt
                                    | BinOp::Le
                                    | BinOp::Gt
                                    | BinOp::Ge
                            ) {
                                fused_cmps.insert(cond);
                                mark_fused_bitand1(cinst, bb_insts, &mut fused_cmps);
                            }
                        }
                    }
                }
            }
        }
    }

    // Compute linear instruction positions & live intervals across RPO + natural loops!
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
        let extend_fused_uses =
            |v: ValueId, cur_pos: usize, intervals: &mut HashMap<ValueId, (usize, usize)>| {
                if let Some(ci) = inst_by_id.get(&v) {
                    for op in ci.op.operands() {
                        if fused_cmps.contains(&op) {
                            if let Some(mi) = inst_by_id.get(&op) {
                                for mop in mi.op.operands() {
                                    if let Some(iv) = intervals.get_mut(&mop) {
                                        iv.1 = iv.1.max(cur_pos);
                                    }
                                }
                            }
                        } else if let Some(iv) = intervals.get_mut(&op) {
                            iv.1 = iv.1.max(cur_pos);
                        }
                    }
                }
            };
        for inst in &bb.insts {
            if !is_const(inst.id) && !fused_cmps.contains(&inst.id) && inst.ty != SsaType::Unit {
                intervals.insert(inst.id, (pos, pos));
            }
            for op in inst.op.operands() {
                if fused_cmps.contains(&op) {
                    extend_fused_uses(op, pos, &mut intervals);
                } else if let Some(iv) = intervals.get_mut(&op) {
                    iv.1 = iv.1.max(pos);
                }
            }
            pos += 1;
        }
        match bb.term {
            Terminator::Branch { cond, .. } => {
                if fused_cmps.contains(&cond) {
                    extend_fused_uses(cond, pos, &mut intervals);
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

    // Extend live ranges across Phi incoming edges & natural loop bodies!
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

    // Phi-Latch Coalescing
    let phi_coalesce_target = ssa.in_place_updates(&loops, &fused_cmps);
    for (next, phi) in &phi_coalesce_target {
        // `next` can live on after the loop. The register is not free before that.
        if let Some(&(_, end)) = intervals.get(next) {
            if let Some(iv) = intervals.get_mut(phi) {
                iv.1 = iv.1.max(end);
            }
        }
    }

    // Separate Poletto–Sarkar Linear-Scan Allocation with Spilling for GPRs & FPRs!
    let gpr_pool: Vec<u32> = if has_calls {
        vec![19, 20, 21, 22, 23, 24, 25, 26, 27, 28]
    } else {
        vec![
            9, 10, 11, 12, 13, 14, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
        ]
    };
    let fpr_pool: Vec<u32> = if has_calls {
        vec![8, 9, 10, 11, 12, 13, 14, 15]
    } else {
        vec![16, 17, 18, 19, 20, 21, 22, 23, 8, 9, 10, 11, 12, 13, 14, 15]
    };

    let mut loc_of: HashMap<ValueId, PhysLoc> = HashMap::new();
    let mut used_callee_gpr: BTreeSet<u32> = BTreeSet::new();
    let mut used_callee_fpr: BTreeSet<u32> = BTreeSet::new();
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

    // Allocate GPRs with longest-end eviction spilling!
    {
        let mut active: Vec<(usize, u32, ValueId)> = Vec::new();
        let mut free_regs: Vec<u32> = gpr_pool.iter().rev().copied().collect();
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
                if reg >= 19 {
                    used_callee_gpr.insert(reg);
                }
                loc_of.insert(vid, PhysLoc::Gpr(reg));
                active.push((end, reg, vid));
            } else {
                // Evict the active interval with the furthest end point (Poletto-Sarkar!)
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
                        // If any phi-coalesced latch was sharing `ev_vid`'s reg, move it to `slot` too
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

    // Allocate FPRs (`f64`) with longest-end eviction spilling!
    {
        let mut active: Vec<(usize, u32, ValueId)> = Vec::new();
        let mut free_regs: Vec<u32> = fpr_pool.iter().rev().copied().collect();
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
                if (8..=15).contains(&reg) {
                    used_callee_fpr.insert(reg);
                }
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

    let spill_frame = (next_spill_slot * 8).div_ceil(16) * 16;
    if spill_frame > 4080 {
        return None;
    }

    let total_intervals = intervals.len();
    let unique_phys_regs: BTreeSet<PhysLoc> = loc_of
        .values()
        .copied()
        .filter(|l| !matches!(l, PhysLoc::Spill(_)))
        .collect();
    let reused_regs = total_intervals.saturating_sub(unique_phys_regs.len() + next_spill_slot);
    let spills_avoided = total_intervals.saturating_sub(8 + next_spill_slot);

    let unroll_plans = detect_unrollable_loops(
        ssa,
        &loops,
        &inst_by_id,
        &const_ints,
        &val_types,
        &fused_cmps,
    );

    Some(Arm64RegAlloc {
        uses_jit_rt,
        has_calls,
        const_ints,
        const_floats,
        const_bools,
        val_types,
        inst_by_id,
        fused_cmps,
        loc_of,
        used_callee_gpr,
        used_callee_fpr,
        spill_frame,
        next_spill_slot,
        reused_regs,
        spills_avoided,
        unroll_plans,
    })
}
