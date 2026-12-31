//! Phi-latch coalescing and Poletto-Sarkar linear-scan register allocation for SSA-Direct ARM64.

use super::*;
use crate::opt::ssa::LiveRanges;

pub(super) struct Arm64RegAlloc<'a> {
    pub(super) uses_jit_rt: bool,
    pub(super) has_calls: bool,
    pub(super) const_ints: HashMap<ValueId, i128>,
    pub(super) const_floats: HashMap<ValueId, u64>,
    pub(super) const_bools: HashMap<ValueId, bool>,
    pub(super) val_types: HashMap<ValueId, SsaType>,
    pub(super) inst_by_id: HashMap<ValueId, &'a SsaInst>,
    pub(super) fused_cmps: BTreeSet<ValueId>,
    pub(super) loc_of: BTreeMap<ValueId, PhysLoc>,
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
    // or a same-block `Select` or `Assert`!), plus single-use `BitAnd(x, 1)` feeding `Eq/Ne(_, 0)` so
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
            if let SsaOp::Select { cond, .. } | SsaOp::Assert { cond, .. } = inst.op {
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

    let live = LiveRanges::new(ssa, rpo, &fused_cmps, is_const);
    let mut calls = Vec::new();
    let mut intervals = live.intervals_with_positions(|inst, pos| {
        if matches!(
            inst.op,
            SsaOp::RuntimeCall { .. } | SsaOp::Call { .. } | SsaOp::MethodCall { .. }
        ) {
            calls.push(pos);
        }
    });

    // Phi-Latch Coalescing
    let loops = ssa.detect_natural_loops();
    let phi_coalesce_target = live.in_place_updates(&loops);
    for (next, phi) in &phi_coalesce_target {
        // `next` can live on after the loop. The register is not free before that.
        if let Some(&(_, end)) = intervals.get(next) {
            if let Some(iv) = intervals.get_mut(phi) {
                iv.1 = iv.1.max(end);
            }
        }
    }

    let mut loc_of: BTreeMap<ValueId, PhysLoc> = BTreeMap::new();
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
    sorted_gpr.sort_by_key(|&(_, s, e)| (s, e));
    sorted_fpr.sort_by_key(|&(_, s, e)| (s, e));

    for (sorted, volatile, preserved, used, is_float) in [
        (sorted_gpr, 9..=14, 19..=28, &mut used_callee_gpr, false),
        (sorted_fpr, 16..=23, 8..=15, &mut used_callee_fpr, true),
    ] {
        let location = if is_float {
            PhysLoc::Fpr as fn(u32) -> PhysLoc
        } else {
            PhysLoc::Gpr
        };
        let mut active: Vec<(usize, u32, ValueId)> = Vec::new();
        let mut free_regs: Vec<_> = volatile.clone().chain(preserved.clone()).collect();
        for (vid, start, end) in sorted {
            active.retain(|&(aend, reg, _)| {
                if aend < start {
                    free_regs.push(reg);
                }
                aend >= start
            });
            if let Some(phi) = phi_coalesce_target.get(&vid) {
                if let Some(&loc @ (PhysLoc::Gpr(_) | PhysLoc::Fpr(_))) = loc_of.get(phi) {
                    loc_of.insert(vid, loc);
                    continue;
                }
            }

            // Arguments die before the call clobbers registers, results start after it.
            let crosses_call = calls
                .get(calls.partition_point(|&p| p <= start))
                .is_some_and(|&p| p < end);
            let eligible = |reg: &u32| !crosses_call || preserved.contains(reg);
            let available = free_regs
                .iter()
                .enumerate()
                .filter(|(_, reg)| eligible(reg))
                .min_by_key(|(_, reg)| (preserved.contains(reg), **reg))
                .map(|(i, _)| i);
            let available = available.map(|i| free_regs.swap_remove(i));
            let reg = available.or_else(|| {
                // Eviction must obey the same ABI constraint as a free register.
                let (i, _) = active
                    .iter()
                    .enumerate()
                    .filter(|(_, (last, reg, _))| *last > end && eligible(reg))
                    .max_by_key(|(_, (last, _, id))| {
                        (!is_float && use_count.get(id) == Some(&1), *last)
                    })?;
                let (_, reg, evicted) = active.swap_remove(i);
                let spill = PhysLoc::Spill(next_spill_slot);
                next_spill_slot += 1;
                loc_of.insert(evicted, spill);
                for (&latch, &phi) in &phi_coalesce_target {
                    if phi == evicted && loc_of.get(&latch) == Some(&location(reg)) {
                        loc_of.insert(latch, spill);
                    }
                }
                Some(reg)
            });
            if let Some(reg) = reg {
                if preserved.contains(&reg) {
                    used.insert(reg);
                }
                loc_of.insert(vid, location(reg));
                active.push((end, reg, vid));
            } else {
                loc_of.insert(vid, PhysLoc::Spill(next_spill_slot));
                next_spill_slot += 1;
            }
        }
    }

    if cfg!(debug_assertions) {
        live.check(|v| loc_of[&v]);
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
        has_calls: !calls.is_empty(),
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
