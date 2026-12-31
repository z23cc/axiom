//! Full-SSA `Alloca` promotion (single-store + Cytron multi-store scalar mem2reg)
//! and safe Full-SSA middle-end optimization pass entry.

use super::*;

/// Optimize a Full-SSA function uniformly across LLVM, ARM64, x86_64, and WASM:
///   1. Promote non-escaping single-store `Alloca`s (any type) directly to their stored SSA value.
///   2. SROA: split non-escaping local scalar-field `struct` `Alloca`s into per-field scalar allocas.
///   3. Eliminate direct self-tail calls into SSA entry-header loops (when `allow_tco`).
///   4. Promote non-escaping multi-store scalar `Alloca`s (`u64`/`i64`/`f64`/`bool`) into Pruned
///      SSA `Phi` nodes (while preserving allocas matched by `detect_ssa_simd_loops`).
///   5. Run `run_full_ssa_pipeline` (SCCP / GVN / LICM / bounds elision / Select / CopyProp+DCE).
pub(super) fn optimize_full_ssa(
    ssa: &mut SsaFn,
    structs: &HashMap<&str, &StructDef>,
    allow_tco: bool,
) {
    ssa.verify_after("lowering");
    promote_single_store_allocas(ssa);
    ssa.verify_after("promote_single_store_allocas");
    let sroa_fired = sroa_local_structs(ssa, structs);
    ssa.verify_after("sroa_local_structs");
    if sroa_fired {
        promote_single_store_allocas(ssa);
        ssa.verify_after("promote_single_store_allocas");
    }
    // A raw address passed to the recursive call can still refer to this frame.
    if allow_tco && !ssa.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        matches!(&i.op, SsaOp::ExternCall { callee, .. } if callee.starts_with("bare_stack_"))
    }) {
        ssa.eliminate_self_tail_calls();
        ssa.verify_after("eliminate_self_tail_calls");
    }
    if ssa.blocks.len() <= 1 {
        if sroa_fired || ssa.blocks.first().is_some_and(|b| b.insts.len() > 8) {
            ssa.run_full_ssa_pipeline();
        }
        return;
    }
    let simd_loops = crate::opt::ssa::simd::detect_ssa_simd_loops(ssa, true);
    let mut simd_protected: BTreeSet<ValueId> = BTreeSet::new();
    for sl in simd_loops.values() {
        simd_protected.insert(sl.iv_slot);
        simd_protected.insert(sl.acc_slot);
        match &sl.kind {
            crate::opt::ssa::simd::SsaSimdKind::VecStream {
                vec_slot: Some(vs), ..
            } => {
                simd_protected.insert(*vs);
            }
            crate::opt::ssa::simd::SsaSimdKind::VecMapReduce { a_slot, b_slot, .. } => {
                simd_protected.extend([*a_slot, *b_slot].into_iter().flatten());
            }
            crate::opt::ssa::simd::SsaSimdKind::VecMap2 {
                dst_slot,
                a_slot,
                b_slot,
                ..
            } => {
                for s in [dst_slot, a_slot, b_slot].into_iter().flatten() {
                    simd_protected.insert(*s);
                }
            }
            crate::opt::ssa::simd::SsaSimdKind::VecAxpy {
                dst_slot,
                y_slot,
                x_slot,
                scalar_slot,
                ..
            } => {
                for s in [dst_slot, y_slot, x_slot, scalar_slot]
                    .into_iter()
                    .flatten()
                {
                    simd_protected.insert(*s);
                }
            }
            crate::opt::ssa::simd::SsaSimdKind::VecAxpyReduce {
                y_slot,
                x_slot,
                scalar_slot,
                ..
            } => {
                for s in [y_slot, x_slot, scalar_slot].into_iter().flatten() {
                    simd_protected.insert(*s);
                }
            }
            _ => {}
        }
    }
    promote_multi_store_scalar_allocas(ssa, &simd_protected);
    ssa.verify_after("promote_multi_store_scalar_allocas");
    if simd_loops.is_empty() {
        cache_stable_vec_handle(ssa);
        ssa.verify_after("cache_stable_vec_handle");
        ssa.run_full_ssa_pipeline();
        ssa.merge_linear_blocks();
        ssa.verify_after("merge_linear_blocks");
    } else {
        // Still elide proven-capacity `with_capacity(n)` pushes + run edge-sensitive VRP
        // without touching any `Alloca`/CFG layout needed by `detect_ssa_simd_loops`.
        ssa.run_proven_capacity_push_elision();
        ssa.verify_after("run_proven_capacity_push_elision");
        ssa.run_value_range_propagation();
        ssa.verify_after("run_value_range_propagation");
    }
}

/// A mut parameter points to the caller's slot. Only cache its handle, never the
/// data pointer or length. A second mutable parameter could alias the slot.
fn cache_stable_vec_handle(ssa: &mut SsaFn) {
    let mut mutable = ssa
        .param_modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| **mode == ParamMode::Mut);
    let Some((index, _)) = mutable.next() else {
        return;
    };
    if mutable.next().is_some() {
        return;
    }
    let slot = ssa.params[index].2;
    let mut loads = Vec::new();
    for bb in &ssa.blocks {
        if bb
            .phis
            .iter()
            .any(|phi| phi.incoming.iter().any(|&(_, v)| v == slot))
            || matches!(bb.term, Terminator::Return(Some(v)) | Terminator::Branch { cond: v, .. } if v == slot)
        {
            return;
        }
        for (pos, inst) in bb.insts.iter().enumerate() {
            match &inst.op {
                SsaOp::Load {
                    ptr,
                    ty: TypeExpr::Named(n),
                } if *ptr == slot && matches!(n.as_str(), "Vec" | "Vec<u8>") => {
                    loads.push((bb.id, pos));
                }
                // Passing the slot unchanged to this same body preserves the invariant.
                SsaOp::Call { callee, args, .. }
                    if callee == &ssa.name
                        && args.iter().enumerate().all(|(i, &(mode, v))| {
                            v != slot || (i == index && mode == ParamMode::Mut)
                        }) => {}
                op => {
                    let mut escapes = false;
                    op.visit_operands(|v| escapes |= v == slot);
                    if escapes {
                        return;
                    }
                }
            }
        }
    }
    let Some(&(block, pos)) = loads.first() else {
        return;
    };
    if loads.len() == 1 && block == ssa.entry {
        return;
    }
    let mut handle = ssa.blocks[block].insts[pos].clone();
    handle.id = ssa.next_val;
    ssa.next_val += 1;
    for (block, pos) in loads {
        ssa.blocks[block].insts[pos].op = SsaOp::Copy(handle.id);
    }
    let entry = &mut ssa.blocks[ssa.entry].insts;
    let after_params = entry
        .iter()
        .rposition(|i| matches!(i.op, SsaOp::Param(..) | SsaOp::ParamPtr(..)))
        .unwrap()
        + 1;
    entry.insert(after_params, handle);
}

/// Scalar Replacement of Aggregates (SROA) for non-escaping local structs whose fields are all
/// 1-word scalars (`u64`/`i64`/`f64`/`bool`, up to 8 fields). Splits the aggregate `Alloca` into
/// per-field scalar `Alloca`s so `promote_single_store_allocas` & `promote_multi_store_scalar_allocas`
/// lift hot mutable local structs completely into registers / loop Phi nodes with zero stack traffic.
fn sroa_local_structs(ssa: &mut SsaFn, structs: &HashMap<&str, &StructDef>) -> bool {
    if structs.is_empty() {
        return false;
    }
    let scalar_ssa_ty = |ty: &TypeExpr| -> Option<(TypeExpr, SsaType)> {
        let u = unwrap_ty(ty);
        match u {
            TypeExpr::U64 => Some((u, SsaType::U64)),
            TypeExpr::I64 => Some((u, SsaType::I64)),
            TypeExpr::F64 => Some((u, SsaType::F64)),
            TypeExpr::Bool => Some((u, SsaType::Bool)),
            _ => None,
        }
    };

    // 1. Collect candidate struct allocas.
    let mut cands: BTreeMap<ValueId, (String, Vec<(TypeExpr, SsaType)>)> = BTreeMap::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            if let SsaOp::Alloca(aty) = &inst.op {
                if let TypeExpr::Named(sname) = unwrap_ty(aty) {
                    if let Some(sdef) = structs.get(sname.as_str()) {
                        if !sdef.fields.is_empty() && sdef.fields.len() <= 8 {
                            let mut f_tys = Vec::with_capacity(sdef.fields.len());
                            let mut ok = true;
                            for f in &sdef.fields {
                                if let Some(pair) = scalar_ssa_ty(&f.ty) {
                                    f_tys.push(pair);
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if ok {
                                cands.insert(inst.id, (sname, f_tys));
                            }
                        }
                    }
                }
            }
        }
    }
    if cands.is_empty() {
        return false;
    }

    // 2. Escape & usage analysis across all blocks.
    let mut escaped: BTreeSet<ValueId> = BTreeSet::new();
    let mut struct_init_fields: HashMap<ValueId, (String, Vec<ValueId>)> = HashMap::new();
    let mut loads_of: HashMap<ValueId, ValueId> = HashMap::new();
    let mut field_addrs: HashMap<ValueId, (ValueId, usize)> = HashMap::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            match &inst.op {
                SsaOp::StructInit { name, fields } => {
                    struct_init_fields.insert(inst.id, (name.clone(), fields.clone()));
                }
                SsaOp::Load { ptr, .. } if cands.contains_key(ptr) => {
                    loads_of.insert(inst.id, *ptr);
                }
                SsaOp::FieldAddr {
                    ptr,
                    struct_name,
                    field_idx,
                    ..
                } if cands.contains_key(ptr) => {
                    let (sname, ftys) = &cands[ptr];
                    if struct_name == sname && *field_idx < ftys.len() {
                        field_addrs.insert(inst.id, (*ptr, *field_idx));
                    } else {
                        escaped.insert(*ptr);
                    }
                }
                _ => {}
            }
        }
    }

    let mut load_fields_used: HashMap<ValueId, BTreeSet<usize>> = HashMap::new();
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            for &(_, v) in &phi.incoming {
                if cands.contains_key(&v) {
                    escaped.insert(v);
                }
                if let Some(&aid) = loads_of.get(&v) {
                    escaped.insert(aid);
                }
                if let Some(&(aid, _)) = field_addrs.get(&v) {
                    escaped.insert(aid);
                }
            }
        }
        for inst in &bb.insts {
            match &inst.op {
                SsaOp::Store { ptr, val } => {
                    if cands.contains_key(val) {
                        escaped.insert(*val);
                    }
                    if let Some(&aid) = loads_of.get(val) {
                        escaped.insert(aid);
                    }
                    if let Some(&(aid, _)) = field_addrs.get(val) {
                        escaped.insert(aid);
                    }
                    if let Some(&aid) = loads_of.get(ptr) {
                        escaped.insert(aid);
                    }
                }
                SsaOp::Load { ptr, .. } => {
                    if let Some(&aid) = loads_of.get(ptr) {
                        escaped.insert(aid);
                    }
                }
                SsaOp::FieldAddr { ptr, .. } => {
                    if let Some(&aid) = loads_of.get(ptr) {
                        escaped.insert(aid);
                    }
                    if let Some(&(aid, _)) = field_addrs.get(ptr) {
                        escaped.insert(aid);
                    }
                }
                SsaOp::FieldGet {
                    base,
                    struct_name,
                    field_idx,
                } => {
                    if cands.contains_key(base) {
                        escaped.insert(*base);
                    }
                    if let Some(&(aid, _)) = field_addrs.get(base) {
                        escaped.insert(aid);
                    }
                    if let Some(&aid) = loads_of.get(base) {
                        let (sname, ftys) = &cands[&aid];
                        if struct_name == sname && *field_idx < ftys.len() {
                            load_fields_used
                                .entry(*base)
                                .or_default()
                                .insert(*field_idx);
                        } else {
                            escaped.insert(aid);
                        }
                    }
                }
                other => {
                    other.visit_operands(|opnd| {
                        if cands.contains_key(&opnd) {
                            escaped.insert(opnd);
                        }
                        if let Some(&aid) = loads_of.get(&opnd) {
                            escaped.insert(aid);
                        }
                        if let Some(&(aid, _)) = field_addrs.get(&opnd) {
                            escaped.insert(aid);
                        }
                    });
                }
            }
        }
        let check_term = |v: ValueId, escaped: &mut BTreeSet<ValueId>| {
            if cands.contains_key(&v) {
                escaped.insert(v);
            }
            if let Some(&aid) = loads_of.get(&v) {
                escaped.insert(aid);
            }
            if let Some(&(aid, _)) = field_addrs.get(&v) {
                escaped.insert(aid);
            }
        };
        match bb.term {
            Terminator::Branch { cond, .. } => check_term(cond, &mut escaped),
            Terminator::Return(Some(v)) => check_term(v, &mut escaped),
            _ => {}
        }
    }

    let eligible: BTreeMap<ValueId, (String, Vec<(TypeExpr, SsaType)>)> = cands
        .into_iter()
        .filter(|(aid, _)| !escaped.contains(aid))
        .collect();
    if eligible.is_empty() {
        return false;
    }

    // 3. Allocate fresh per-field scalar alloca IDs for each eligible struct alloca.
    let mut field_allocas: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
    for (&aid, (_, ftys)) in &eligible {
        let mut slots = Vec::with_capacity(ftys.len());
        for _ in 0..ftys.len() {
            let id = ssa.next_val;
            ssa.next_val += 1;
            slots.push(id);
        }
        field_allocas.insert(aid, slots);
    }

    // 4. Rewrite instructions in one pass, snapshotting field loads at the exact `Load(aid)` point.
    let mut remap: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut load_snaps: HashMap<(ValueId, usize), ValueId> = HashMap::new();

    for bb in &mut ssa.blocks {
        let old_insts = std::mem::take(&mut bb.insts);
        let mut new_insts = Vec::with_capacity(old_insts.len() + 4);
        for inst in old_insts {
            if let Some((_, ftys)) = eligible.get(&inst.id) {
                let slots = &field_allocas[&inst.id];
                for (i, (fty, _)) in ftys.iter().enumerate() {
                    new_insts.push(SsaInst {
                        id: slots[i],
                        ty: SsaType::Ptr("__slot".into()),
                        op: SsaOp::Alloca(fty.clone()),
                        span: inst.span,
                    });
                }
                continue;
            }
            if let Some(&(aid, fidx)) = field_addrs.get(&inst.id) {
                if eligible.contains_key(&aid) {
                    remap.insert(inst.id, field_allocas[&aid][fidx]);
                    continue;
                }
            }
            if let SsaOp::Store { ptr, val } = &inst.op {
                if let Some((sname, ftys)) = eligible.get(ptr) {
                    let slots = &field_allocas[ptr];
                    if let Some((init_name, init_fields)) = struct_init_fields.get(val) {
                        if init_name == sname && init_fields.len() == ftys.len() {
                            for (i, &fv) in init_fields.iter().enumerate() {
                                let sid = ssa.next_val;
                                ssa.next_val += 1;
                                new_insts.push(SsaInst {
                                    id: sid,
                                    ty: SsaType::Unit,
                                    op: SsaOp::Store {
                                        ptr: slots[i],
                                        val: fv,
                                    },
                                    span: inst.span,
                                });
                            }
                            continue;
                        }
                    }
                    for (i, (_, sty)) in ftys.iter().enumerate() {
                        let fg_id = ssa.next_val;
                        ssa.next_val += 1;
                        new_insts.push(SsaInst {
                            id: fg_id,
                            ty: sty.clone(),
                            op: SsaOp::FieldGet {
                                base: *val,
                                struct_name: sname.clone(),
                                field_idx: i,
                            },
                            span: inst.span,
                        });
                        let sid = ssa.next_val;
                        ssa.next_val += 1;
                        new_insts.push(SsaInst {
                            id: sid,
                            ty: SsaType::Unit,
                            op: SsaOp::Store {
                                ptr: slots[i],
                                val: fg_id,
                            },
                            span: inst.span,
                        });
                    }
                    continue;
                }
            }
            if let Some(&aid) = loads_of.get(&inst.id) {
                if let Some((_, ftys)) = eligible.get(&aid) {
                    let slots = &field_allocas[&aid];
                    if let Some(used_fields) = load_fields_used.get(&inst.id) {
                        for &fidx in used_fields {
                            let snap_id = ssa.next_val;
                            ssa.next_val += 1;
                            let (fty, sty) = &ftys[fidx];
                            new_insts.push(SsaInst {
                                id: snap_id,
                                ty: sty.clone(),
                                op: SsaOp::Load {
                                    ptr: slots[fidx],
                                    ty: fty.clone(),
                                },
                                span: inst.span,
                            });
                            load_snaps.insert((inst.id, fidx), snap_id);
                        }
                    }
                    continue;
                }
            }
            if let SsaOp::FieldGet {
                base, field_idx, ..
            } = &inst.op
            {
                if let Some(&snap) = load_snaps.get(&(*base, *field_idx)) {
                    remap.insert(inst.id, snap);
                    continue;
                }
            }
            new_insts.push(inst);
        }
        bb.insts = new_insts;
    }

    // Resolve any remaining `FieldGet`s that appeared in blocks iterated before their `Load`
    // (rare CFG orders where block ID of use < block ID of def) and apply full operand remap.
    for bb in &mut ssa.blocks {
        bb.insts.retain(|inst| {
            if let SsaOp::FieldGet {
                base, field_idx, ..
            } = &inst.op
            {
                if let Some(&snap) = load_snaps.get(&(*base, *field_idx)) {
                    remap.insert(inst.id, snap);
                    return false;
                }
            }
            true
        });
    }

    if !remap.is_empty() {
        let resolve = |mut v: ValueId| -> ValueId {
            for _ in 0..32 {
                match remap.get(&v) {
                    Some(&next) if next != v => v = next,
                    _ => break,
                }
            }
            v
        };
        let flat_remap: HashMap<ValueId, ValueId> =
            remap.keys().map(|&k| (k, resolve(k))).collect();
        for bb in &mut ssa.blocks {
            for phi in &mut bb.phis {
                for (_, v) in &mut phi.incoming {
                    *v = resolve(*v);
                }
            }
            for inst in &mut bb.insts {
                inst.op.remap_operands(&flat_remap);
            }
            match &mut bb.term {
                Terminator::Branch { cond, .. } => *cond = resolve(*cond),
                Terminator::Return(Some(v)) => *v = resolve(*v),
                _ => {}
            }
        }
    }

    true
}

/// Cytron et al. SSA promotion (`mem2reg`) for non-escaping multi-store scalar `Alloca`s
/// (`U64` / `I64` / `F64` / `Bool`) in Full-SSA functions, turning loop counters and
/// accumulators into real `Phi` nodes eligible for LICM/GVN/SCCP and register pinning.
fn promote_multi_store_scalar_allocas(ssa: &mut SsaFn, protected: &BTreeSet<ValueId>) {
    let mut alloca_tys: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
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
    let val_tys = ssa.value_types_map();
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
                        if val_tys[*val] != Some(aty) {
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
                    other.visit_operands(|opnd| {
                        if alloca_tys.contains_key(&opnd) {
                            escaped.insert(opnd);
                        }
                    });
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
        bb.insts.retain_mut(|inst| {
            if promoted_allocas.contains(&inst.id)
                || matches!(&inst.op, SsaOp::Load { ptr, .. } | SsaOp::Store { ptr, .. }
                    if promoted_allocas.contains(ptr))
            {
                return false;
            }
            inst.op.remap_operands(&global_remap);
            true
        });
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
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            if matches!(inst.op, SsaOp::Alloca(_)) {
                alloca_ids.insert(inst.id);
            }
        }
    }
    if alloca_ids.is_empty() {
        return;
    }

    let val_tys = ssa.value_types_map();
    let mut escaped: BTreeSet<ValueId> = BTreeSet::new();
    let mut stores: HashMap<ValueId, Vec<(BlockId, usize, ValueId)>> = HashMap::new();
    let mut loads: HashMap<ValueId, Vec<(BlockId, usize, ValueId)>> = HashMap::new();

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
                        loads.entry(*ptr).or_default().push((bb.id, idx, inst.id));
                    }
                }
                other => {
                    other.visit_operands(|opnd| {
                        if alloca_ids.contains(&opnd) {
                            escaped.insert(opnd);
                        }
                    });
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
        let Some(sty) = val_tys[sval] else {
            continue;
        };
        let empty = Vec::new();
        let ld_list = loads.get(&aid).unwrap_or(&empty);
        let all_dominated_and_same_ty = ld_list.iter().all(|(lbb, lidx, lid)| {
            if val_tys[*lid] != Some(sty) {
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
        for &(_, _, lid) in ld_list {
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
        let mut original_idx = 0;
        bb.insts.retain_mut(|inst| {
            let idx = original_idx;
            original_idx += 1;
            if dead_insts.contains(&inst.id) || dead_stores.contains(&(bb.id, idx)) {
                return false;
            }
            inst.op.remap_operands(&remap);
            true
        });
        match &mut bb.term {
            Terminator::Branch { cond, .. } => *cond = resolve(*cond),
            Terminator::Return(Some(v)) => *v = resolve(*v),
            _ => {}
        }
    }
}
