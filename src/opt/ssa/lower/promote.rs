//! Full-SSA `Alloca` promotion (single-store + Cytron multi-store scalar mem2reg)
//! and safe Full-SSA middle-end optimization pass entry.

use super::*;

/// Optimize a Full-SSA function uniformly across LLVM, ARM64, and x86_64:
///   1. Promote non-escaping single-store `Alloca`s (any type) directly to their stored SSA value.
///   2. Promote non-escaping multi-store scalar `Alloca`s (`u64`/`i64`/`f64`/`bool`) into real
///      SSA `Phi` nodes (Cytron mem2reg), while preserving allocas matched by `detect_ssa_simd_loops`.
///   3. Run `run_full_ssa_pipeline` (SCCP / GVN / LICM / CopyProp+DCE) on non-SIMD functions.
pub(super) fn optimize_full_ssa(ssa: &mut SsaFn) {
    promote_single_store_allocas(ssa);
    if ssa.blocks.len() <= 1 {
        if ssa.blocks.first().is_some_and(|b| b.insts.len() > 8) {
            ssa.run_full_ssa_pipeline();
        }
        return;
    }
    let simd_loops = crate::opt::ssa::simd::detect_ssa_simd_loops(ssa, true);
    let mut simd_protected: BTreeSet<ValueId> = BTreeSet::new();
    for sl in simd_loops.values() {
        simd_protected.insert(sl.iv_slot);
        simd_protected.insert(sl.acc_slot);
        if let crate::opt::ssa::simd::SsaSimdKind::VecStream {
            vec_slot: Some(vs), ..
        } = &sl.kind
        {
            simd_protected.insert(*vs);
        }
    }
    promote_multi_store_scalar_allocas(ssa, &simd_protected);
    if simd_loops.is_empty() {
        ssa.run_full_ssa_pipeline();
    }
}

/// Cytron et al. SSA promotion (`mem2reg`) for non-escaping multi-store scalar `Alloca`s
/// (`U64` / `I64` / `F64` / `Bool`) in Full-SSA functions, turning loop counters and
/// accumulators into real `Phi` nodes eligible for LICM/GVN/SCCP and register pinning.
fn promote_multi_store_scalar_allocas(ssa: &mut SsaFn, protected: &BTreeSet<ValueId>) {
    let mut alloca_tys: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    let mut val_tys: HashMap<ValueId, SsaType> = HashMap::new();
    for (_, pty, pid) in &ssa.params {
        val_tys.insert(*pid, pty.clone());
    }
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            val_tys.insert(inst.id, inst.ty.clone());
            if let SsaOp::Alloca(aty) = &inst.op {
                if !protected.contains(&inst.id) {
                    let scalar = match unwrap_ty(aty) {
                        TypeExpr::U64 => Some(SsaType::U64),
                        TypeExpr::I64 => Some(SsaType::I64),
                        TypeExpr::F64 => Some(SsaType::F64),
                        TypeExpr::Bool => Some(SsaType::Bool),
                        _ => None,
                    };
                    if let Some(st) = scalar {
                        alloca_tys.insert(inst.id, st);
                    }
                }
            }
        }
    }
    if alloca_tys.is_empty() {
        return;
    }

    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    ssa.compute_dominance_frontiers();

    let reachable: BTreeSet<BlockId> = ssa.compute_rpo().into_iter().collect();
    let mut escaped: BTreeSet<ValueId> = BTreeSet::new();
    let mut def_blocks: HashMap<ValueId, BTreeSet<BlockId>> = HashMap::new();
    let mut has_load: BTreeSet<ValueId> = BTreeSet::new();

    for bb in &ssa.blocks {
        for phi in &bb.phis {
            for &(_, v) in &phi.incoming {
                if alloca_tys.contains_key(&v) {
                    escaped.insert(v);
                }
            }
        }
        for inst in &bb.insts {
            match &inst.op {
                SsaOp::Store { ptr, val } => {
                    if alloca_tys.contains_key(val) {
                        escaped.insert(*val);
                    }
                    if let Some(aty) = alloca_tys.get(ptr) {
                        if val_tys.get(val) != Some(aty) {
                            escaped.insert(*ptr);
                        } else if reachable.contains(&bb.id) {
                            def_blocks.entry(*ptr).or_default().insert(bb.id);
                        }
                    }
                }
                SsaOp::Load { ptr, .. } => {
                    if let Some(aty) = alloca_tys.get(ptr) {
                        if &inst.ty != aty {
                            escaped.insert(*ptr);
                        } else if reachable.contains(&bb.id) {
                            has_load.insert(*ptr);
                        }
                    }
                }
                other => {
                    for opnd in other.operands() {
                        if alloca_tys.contains_key(&opnd) {
                            escaped.insert(opnd);
                        }
                    }
                }
            }
        }
        match bb.term {
            Terminator::Branch { cond, .. } if alloca_tys.contains_key(&cond) => {
                escaped.insert(cond);
            }
            Terminator::Return(Some(v)) if alloca_tys.contains_key(&v) => {
                escaped.insert(v);
            }
            _ => {}
        }
    }

    let candidates: Vec<(ValueId, SsaType)> = alloca_tys
        .into_iter()
        .filter(|(aid, _)| {
            !escaped.contains(aid) && has_load.contains(aid) && def_blocks.contains_key(aid)
        })
        .collect();
    if candidates.is_empty() {
        return;
    }

    let mut promoted_allocas: BTreeSet<ValueId> = BTreeSet::new();
    let mut global_remap: HashMap<ValueId, ValueId> = HashMap::new();
    let mut new_phis_by_bb: HashMap<BlockId, Vec<PhiNode>> = HashMap::new();

    for (aid, aty) in candidates {
        // 0. Compute single-variable `live_in` blocks for Pruned SSA so loop-local
        //    allocas (e.g. `IfExpr` temps inside loops) never get dead Phis at loop headers!
        let mut live_in: BTreeSet<BlockId> = BTreeSet::new();
        let mut killed_before_use: BTreeSet<BlockId> = BTreeSet::new();
        let mut live_work: Vec<BlockId> = Vec::new();
        for bb in &ssa.blocks {
            if !reachable.contains(&bb.id) {
                continue;
            }
            let mut saw_store = false;
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::Load { ptr, .. } if *ptr == aid => {
                        if !saw_store && live_in.insert(bb.id) {
                            live_work.push(bb.id);
                        }
                    }
                    SsaOp::Store { ptr, .. } if *ptr == aid => {
                        saw_store = true;
                    }
                    _ => {}
                }
            }
            if saw_store && !live_in.contains(&bb.id) {
                killed_before_use.insert(bb.id);
            }
        }
        while let Some(b) = live_work.pop() {
            for &pred in &ssa.blocks[b].preds {
                if reachable.contains(&pred)
                    && !killed_before_use.contains(&pred)
                    && live_in.insert(pred)
                {
                    live_work.push(pred);
                }
            }
        }

        // 1. Pruned iterative dominance-frontier phi placement for `aid`.
        let defs = &def_blocks[&aid];
        let mut phi_blocks: BTreeSet<BlockId> = BTreeSet::new();
        let mut work: Vec<BlockId> = defs.iter().copied().collect();
        while let Some(b) = work.pop() {
            if let Some(df) = ssa.dom_frontiers.get(b) {
                for &y in df {
                    if reachable.contains(&y)
                        && live_in.contains(&y)
                        && phi_blocks.insert(y)
                        && !defs.contains(&y)
                    {
                        work.push(y);
                    }
                }
            }
        }

        let mut phi_ids: BTreeMap<BlockId, ValueId> = BTreeMap::new();
        let saved_next_val = ssa.next_val;
        for &pb in &phi_blocks {
            let pid = ssa.next_val;
            ssa.next_val += 1;
            phi_ids.insert(pb, pid);
        }

        // 2. Dominator-tree rename dry run for `aid`.
        let mut load_remap: HashMap<ValueId, ValueId> = HashMap::new();
        let mut phi_incomings: HashMap<BlockId, Vec<(BlockId, ValueId)>> = HashMap::new();
        let mut stack: Vec<ValueId> = Vec::new();
        let mut aborted = false;

        #[allow(clippy::too_many_arguments)]
        fn rename_alloca(
            bb: BlockId,
            ssa: &SsaFn,
            aid: ValueId,
            phi_ids: &BTreeMap<BlockId, ValueId>,
            stack: &mut Vec<ValueId>,
            load_remap: &mut HashMap<ValueId, ValueId>,
            phi_incomings: &mut HashMap<BlockId, Vec<(BlockId, ValueId)>>,
            aborted: &mut bool,
        ) {
            if *aborted {
                return;
            }
            let saved_len = stack.len();
            if let Some(&pid) = phi_ids.get(&bb) {
                stack.push(pid);
            }
            for inst in &ssa.blocks[bb].insts {
                match &inst.op {
                    SsaOp::Load { ptr, .. } if *ptr == aid => {
                        if let Some(&cur) = stack.last() {
                            load_remap.insert(inst.id, cur);
                        } else {
                            *aborted = true;
                            return;
                        }
                    }
                    SsaOp::Store { ptr, val } if *ptr == aid => {
                        let resolved = load_remap.get(val).copied().unwrap_or(*val);
                        stack.push(resolved);
                    }
                    _ => {}
                }
            }
            for &succ in &ssa.blocks[bb].succs {
                if phi_ids.contains_key(&succ) {
                    if let Some(&cur) = stack.last() {
                        phi_incomings.entry(succ).or_default().push((bb, cur));
                    } else {
                        *aborted = true;
                        return;
                    }
                }
            }
            for &child in &ssa.dom_children[bb] {
                rename_alloca(
                    child,
                    ssa,
                    aid,
                    phi_ids,
                    stack,
                    load_remap,
                    phi_incomings,
                    aborted,
                );
                if *aborted {
                    return;
                }
            }
            stack.truncate(saved_len);
        }

        rename_alloca(
            ssa.entry,
            ssa,
            aid,
            &phi_ids,
            &mut stack,
            &mut load_remap,
            &mut phi_incomings,
            &mut aborted,
        );

        // Verify every placed phi received all live predecessor edges.
        if !aborted {
            for &pb in &phi_blocks {
                let expected = ssa.blocks[pb].preds.len();
                let got = phi_incomings.get(&pb).map_or(0, Vec::len);
                if expected == 0 || got != expected {
                    aborted = true;
                    break;
                }
            }
        }

        if aborted {
            ssa.next_val = saved_next_val;
            continue;
        }

        promoted_allocas.insert(aid);
        global_remap.extend(load_remap);
        for (&pb, &pid) in &phi_ids {
            let incoming = phi_incomings.remove(&pb).unwrap_or_default();
            new_phis_by_bb.entry(pb).or_default().push(PhiNode {
                id: pid,
                var_name: format!("__alloca_{aid}"),
                ty: aty.clone(),
                incoming,
            });
        }
    }

    if promoted_allocas.is_empty() {
        return;
    }

    let resolve = |mut v: ValueId| -> ValueId {
        for _ in 0..32 {
            match global_remap.get(&v) {
                Some(&next) if next != v => v = next,
                _ => break,
            }
        }
        v
    };

    for bb in &mut ssa.blocks {
        if let Some(mut phis) = new_phis_by_bb.remove(&bb.id) {
            bb.phis.append(&mut phis);
        }
        for phi in &mut bb.phis {
            for (_, v) in &mut phi.incoming {
                *v = resolve(*v);
            }
        }
        let mut kept = Vec::with_capacity(bb.insts.len());
        for mut inst in bb.insts.drain(..) {
            if promoted_allocas.contains(&inst.id) {
                continue;
            }
            match &inst.op {
                SsaOp::Load { ptr, .. } if promoted_allocas.contains(ptr) => continue,
                SsaOp::Store { ptr, .. } if promoted_allocas.contains(ptr) => continue,
                _ => {}
            }
            inst.op.remap_operands(&global_remap);
            kept.push(inst);
        }
        bb.insts = kept;
        match &mut bb.term {
            Terminator::Branch { cond, .. } => *cond = resolve(*cond),
            Terminator::Return(Some(v)) => *v = resolve(*v),
            _ => {}
        }
    }
}

/// Promote non-escaping single-store `Alloca`s (immutable parameters and `let` bindings)
/// directly to their stored SSA `ValueId`, eliminating redundant `alloca`/`store`/`load`
/// traffic across LLVM, ARM64 Full-SSA, and x86_64 Full-SSA uniformly.
fn promote_single_store_allocas(ssa: &mut SsaFn) {
    let mut alloca_ids: BTreeSet<ValueId> = BTreeSet::new();
    let mut val_tys: HashMap<ValueId, SsaType> = HashMap::new();
    for (_, pty, pid) in &ssa.params {
        val_tys.insert(*pid, pty.clone());
    }
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            val_tys.insert(inst.id, inst.ty.clone());
            if matches!(inst.op, SsaOp::Alloca(_)) {
                alloca_ids.insert(inst.id);
            }
        }
    }
    if alloca_ids.is_empty() {
        return;
    }

    let mut escaped: BTreeSet<ValueId> = BTreeSet::new();
    let mut stores: HashMap<ValueId, Vec<(BlockId, usize, ValueId)>> = HashMap::new();
    let mut loads: HashMap<ValueId, Vec<(BlockId, usize, ValueId, SsaType)>> = HashMap::new();

    for bb in &ssa.blocks {
        for phi in &bb.phis {
            for &(_, v) in &phi.incoming {
                if alloca_ids.contains(&v) {
                    escaped.insert(v);
                }
            }
        }
        for (idx, inst) in bb.insts.iter().enumerate() {
            match &inst.op {
                SsaOp::Store { ptr, val } => {
                    if alloca_ids.contains(val) {
                        escaped.insert(*val);
                    }
                    if alloca_ids.contains(ptr) {
                        stores.entry(*ptr).or_default().push((bb.id, idx, *val));
                    }
                }
                SsaOp::Load { ptr, .. } => {
                    if alloca_ids.contains(ptr) {
                        loads
                            .entry(*ptr)
                            .or_default()
                            .push((bb.id, idx, inst.id, inst.ty.clone()));
                    }
                }
                other => {
                    for opnd in other.operands() {
                        if alloca_ids.contains(&opnd) {
                            escaped.insert(opnd);
                        }
                    }
                }
            }
        }
        match bb.term {
            Terminator::Branch { cond, .. } if alloca_ids.contains(&cond) => {
                escaped.insert(cond);
            }
            Terminator::Return(Some(v)) if alloca_ids.contains(&v) => {
                escaped.insert(v);
            }
            _ => {}
        }
    }

    let mut remap: HashMap<ValueId, ValueId> = HashMap::new();
    let mut dead_insts: BTreeSet<ValueId> = BTreeSet::new();
    let mut dead_stores: BTreeSet<(BlockId, usize)> = BTreeSet::new();

    for &aid in &alloca_ids {
        if escaped.contains(&aid) {
            continue;
        }
        let Some(st_list) = stores.get(&aid) else {
            continue;
        };
        if st_list.len() != 1 {
            continue;
        }
        let (sbb, sidx, sval) = st_list[0];
        if sbb != ssa.entry && ssa.idom.get(sbb).copied().flatten().is_none() {
            continue;
        }
        let Some(sty) = val_tys.get(&sval) else {
            continue;
        };
        let empty = Vec::new();
        let ld_list = loads.get(&aid).unwrap_or(&empty);
        let all_dominated_and_same_ty = ld_list.iter().all(|(lbb, lidx, _, lty)| {
            if lty != sty {
                return false;
            }
            if *lbb != ssa.entry && ssa.idom.get(*lbb).copied().flatten().is_none() {
                return false;
            }
            if *lbb == sbb {
                sidx < *lidx
            } else {
                ssa.dominates(sbb, *lbb)
            }
        });
        if !all_dominated_and_same_ty {
            continue;
        }
        dead_insts.insert(aid);
        dead_stores.insert((sbb, sidx));
        for &(_, _, lid, _) in ld_list {
            remap.insert(lid, sval);
            dead_insts.insert(lid);
        }
    }

    if dead_insts.is_empty() {
        return;
    }

    let resolve = |mut v: ValueId| -> ValueId {
        for _ in 0..32 {
            match remap.get(&v) {
                Some(&next) if next != v => v = next,
                _ => break,
            }
        }
        v
    };

    for bb in &mut ssa.blocks {
        for phi in &mut bb.phis {
            for (_, v) in &mut phi.incoming {
                *v = resolve(*v);
            }
        }
        let mut kept = Vec::with_capacity(bb.insts.len());
        for (idx, mut inst) in bb.insts.drain(..).enumerate() {
            if dead_insts.contains(&inst.id) || dead_stores.contains(&(bb.id, idx)) {
                continue;
            }
            inst.op.remap_operands(&remap);
            kept.push(inst);
        }
        bb.insts = kept;
        match &mut bb.term {
            Terminator::Branch { cond, .. } => *cond = resolve(*cond),
            Terminator::Return(Some(v)) => *v = resolve(*v),
            _ => {}
        }
    }
}
