use super::*;

/// The value `n` has once it is held in a register of type `ty`.
fn wrap_int(ty: &SsaType, n: i128) -> i128 {
    match ty {
        SsaType::U64 => n as u64 as i128,
        SsaType::I64 => n as i64 as i128,
        _ => n,
    }
}

impl SsaInst {
    /// An integer exception is observable even when the result is unused.
    pub(crate) fn may_overflow(&self, proven: &BTreeSet<ValueId>) -> bool {
        matches!(self.ty, SsaType::U64 | SsaType::I64)
            && matches!(
                self.op,
                SsaOp::BinOp {
                    op: BinOp::Add | BinOp::Sub | BinOp::Mul,
                    ..
                }
            )
            && !proven.contains(&self.id)
    }
}

impl SsaFn {
    /// Values of type `i64`. Comparisons, division and shifts pick signed or unsigned from
    /// their operands' types, so a pass may only replace a value by one of the same type.
    pub(super) fn i64_values(&self) -> HashSet<ValueId> {
        let params = self.params.iter().map(|(_, ty, id)| (ty, *id));
        let phis = self.blocks.iter().flat_map(|bb| &bb.phis);
        let insts = self.blocks.iter().flat_map(|bb| &bb.insts);
        params
            .chain(phis.map(|p| (&p.ty, p.id)))
            .chain(insts.map(|i| (&i.ty, i.id)))
            .filter(|(ty, _)| **ty == SsaType::I64)
            .map(|(_, id)| id)
            .collect()
    }

    /// Proof-Guided Optimization (PGO-SMT): when Z3 mathematically verified every safety
    /// obligation in this function (`VerifyStatus::Proven`), every `VecGet`/`VecSet` bounds check
    /// and arithmetic overflow check is statically proven unreachable — elide them in SSA so
    /// LLVM, ARM64 JIT, x86_64 JIT, and SIMD loops all benefit automatically.
    pub fn apply_smt_proof_facts(&mut self) {
        for bb in &mut self.blocks {
            for inst in &mut bb.insts {
                match &mut inst.op {
                    SsaOp::VecGet { unchecked, .. } | SsaOp::VecSet { unchecked, .. }
                        if !*unchecked =>
                    {
                        *unchecked = true;
                        self.stats.bounds_elided += 1;
                    }
                    SsaOp::RuntimeCall { callee, .. } => match callee.as_str() {
                        "axiom_vec_u8_get" => {
                            *callee = "axiom_vec_u8_get_unchecked".into();
                            self.stats.bounds_elided += 1;
                        }
                        "axiom_vec_u8_set" => {
                            *callee = "axiom_vec_u8_set_unchecked".into();
                            self.stats.bounds_elided += 1;
                        }
                        "axiom_vec_f32_get" => {
                            *callee = "axiom_vec_f32_get_unchecked".into();
                            self.stats.bounds_elided += 1;
                        }
                        "axiom_vec_f32_set" => {
                            *callee = "axiom_vec_f32_set_unchecked".into();
                            self.stats.bounds_elided += 1;
                        }
                        _ => {}
                    },
                    SsaOp::BinOp {
                        op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod,
                        ..
                    } => {
                        self.proven_ops.insert(inst.id);
                    }
                    _ => {}
                }
            }
        }
    }

    // ========================================================================
    // UNIFIED SSA OPTIMIZATION PIPELINE
    // ========================================================================

    pub fn run_pipeline(&mut self) {
        for _round in 0..2 {
            let before = (
                self.stats.constants_folded,
                self.stats.branches_pruned,
                self.stats.gvn_eliminated,
                self.stats.licm_hoisted,
                self.stats.bounds_elided,
                self.stats.dce_removed,
            );
            self.run_sccp();
            self.run_gvn();
            self.run_value_range_propagation();
            self.run_licm();
            self.run_ssa_bounds_elision();
            self.run_proven_capacity_push_elision();
            self.run_copy_prop_and_dce();
            let after = (
                self.stats.constants_folded,
                self.stats.branches_pruned,
                self.stats.gvn_eliminated,
                self.stats.licm_hoisted,
                self.stats.bounds_elided,
                self.stats.dce_removed,
            );
            if after == before {
                break;
            }
            self.modified = true;
        }
    }

    /// Safe middle-end SSA optimization pipeline for `Full-SSA` functions (structs, Vec, Map,
    /// strings, extern calls, concurrency). Preserves all side-effecting ops, traps, and
    /// signed/unsigned/aggregate types while running SCCP, GVN, LICM, and CopyProp+DCE.
    pub fn run_full_ssa_pipeline(&mut self) {
        if self.dom_frontiers.len() != self.blocks.len() {
            self.rebuild_cfg_edges();
            self.compute_dominators();
            self.compute_dominance_frontiers();
        }
        for _round in 0..2 {
            let before = (
                self.stats.constants_folded,
                self.stats.branches_pruned,
                self.stats.gvn_eliminated,
                self.stats.licm_hoisted,
                self.stats.bounds_elided,
                self.stats.dce_removed,
            );
            self.run_sccp();
            self.run_gvn();
            self.run_value_range_propagation();
            if self.blocks.len() > 1 {
                self.run_licm();
                self.run_ssa_bounds_elision();
                self.run_proven_capacity_push_elision();
                self.if_convert_diamonds();
            }
            self.run_copy_prop_and_dce();
            let after = (
                self.stats.constants_folded,
                self.stats.branches_pruned,
                self.stats.gvn_eliminated,
                self.stats.licm_hoisted,
                self.stats.bounds_elided,
                self.stats.dce_removed,
            );
            if after == before {
                break;
            }
            self.modified = true;
        }
    }

    fn value_types_map(&self) -> HashMap<ValueId, SsaType> {
        let mut out = HashMap::new();
        for (_, ty, id) in &self.params {
            out.insert(*id, ty.clone());
        }
        for bb in &self.blocks {
            for phi in &bb.phis {
                out.insert(phi.id, phi.ty.clone());
            }
            for inst in &bb.insts {
                out.insert(inst.id, inst.ty.clone());
            }
        }
        out
    }

    // ========================================================================
    // PASS 1: SPARSE CONDITIONAL CONSTANT PROPAGATION (SCCP — WEGMAN & ZADECK)
    // ========================================================================

    fn run_sccp(&mut self) {
        #[derive(Debug, Clone, PartialEq)]
        enum Lat {
            Top,
            Int(i128),
            Float(f64),
            Bool(bool),
            Overdefined,
        }

        let meet = |a: &Lat, b: &Lat| -> Lat {
            match (a, b) {
                (Lat::Top, x) | (x, Lat::Top) => x.clone(),
                (Lat::Int(x), Lat::Int(y)) if x == y => Lat::Int(*x),
                (Lat::Float(x), Lat::Float(y)) if x.to_bits() == y.to_bits() => Lat::Float(*x),
                (Lat::Bool(x), Lat::Bool(y)) if x == y => Lat::Bool(*x),
                _ => Lat::Overdefined,
            }
        };

        let linear = self.blocks.len() == 1
            && self.blocks[0].phis.is_empty()
            && matches!(
                self.blocks[0].term,
                Terminator::Return(_) | Terminator::Unreachable
            );
        let mut lat: HashMap<ValueId, Lat> =
            HashMap::with_capacity(self.blocks[self.entry].insts.len());
        let mut exec_edges: BTreeSet<(BlockId, BlockId)> = BTreeSet::new();
        let mut exec_blocks = vec![false; self.blocks.len()];
        let mut cfg_wl: VecDeque<BlockId> = VecDeque::new();
        let mut in_cfg_wl: Vec<bool> = vec![false; self.blocks.len()];
        let mut ssa_wl = Vec::new();

        // Build deduplicated def-use map (`ValueId -> unique BlockIds`)
        let mut uses: HashMap<ValueId, Vec<BlockId>> = HashMap::new();
        // SSA definitions precede their uses in a straight-line function.
        // No backedge can revise them, so one forward evaluation suffices.
        if !linear {
            for bb in &self.blocks {
                let mut add_use = |v: ValueId, bid: BlockId| {
                    let entry = uses.entry(v).or_default();
                    if entry.last().copied() != Some(bid) {
                        entry.push(bid);
                    }
                };
                for phi in &bb.phis {
                    for &(_, v) in &phi.incoming {
                        add_use(v, bb.id);
                    }
                }
                for inst in &bb.insts {
                    for opv in inst.op.operands() {
                        add_use(opv, bb.id);
                    }
                }
                if let Terminator::Branch { cond, .. } = bb.term {
                    add_use(cond, bb.id);
                }
            }
        }
        exec_blocks[self.entry] = true;
        cfg_wl.push_back(self.entry);
        in_cfg_wl[self.entry] = true;

        let eval_inst = |inst: &SsaInst, lat: &HashMap<ValueId, Lat>| -> Lat {
            let get = |v: ValueId| lat.get(&v).cloned().unwrap_or(Lat::Top);
            match &inst.op {
                SsaOp::ConstInt(c) => Lat::Int(wrap_int(&inst.ty, *c)),
                SsaOp::ConstFloat(f) => Lat::Float(*f),
                SsaOp::ConstBool(b) => Lat::Bool(*b),
                SsaOp::Copy(v) => match get(*v) {
                    Lat::Int(x) => Lat::Int(wrap_int(&inst.ty, x)),
                    other => other,
                },
                SsaOp::UnaryOp { op, val } => match (op, get(*val)) {
                    (UnaryOp::Neg, Lat::Int(x)) => Lat::Int(wrap_int(&inst.ty, x.wrapping_neg())),
                    (UnaryOp::Neg, Lat::Float(x)) => Lat::Float(-x),
                    (UnaryOp::Not, Lat::Bool(b)) => Lat::Bool(!b),
                    (_, Lat::Top) => Lat::Top,
                    _ => Lat::Overdefined,
                },
                SsaOp::BinOp { op, lhs, rhs } => {
                    let (a, b) = (get(*lhs), get(*rhs));
                    if matches!(a, Lat::Overdefined) || matches!(b, Lat::Overdefined) {
                        return Lat::Overdefined;
                    }
                    match (a, b) {
                        (Lat::Int(x), Lat::Int(y)) => {
                            // Operands may have another integer type than the result.
                            let wrap = |n: i128| wrap_int(&inst.ty, n);
                            let (x, y) = (wrap(x), wrap(y));
                            let exact = |r: Option<i128>| match r {
                                Some(r) if wrap(r) == r => Lat::Int(r),
                                _ => Lat::Overdefined,
                            };
                            match op {
                                BinOp::Add => exact(x.checked_add(y)),
                                BinOp::Sub => exact(x.checked_sub(y)),
                                BinOp::Mul => exact(x.checked_mul(y)),
                                BinOp::WrapAdd => Lat::Int(wrap(x.wrapping_add(y))),
                                BinOp::WrapSub => Lat::Int(wrap(x.wrapping_sub(y))),
                                BinOp::WrapMul => Lat::Int(wrap(x.wrapping_mul(y))),
                                BinOp::Div if y != 0 => Lat::Int(wrap(x / y)),
                                BinOp::Mod if y != 0 => Lat::Int(x % y),
                                BinOp::BitAnd => Lat::Int(x & y),
                                BinOp::BitOr => Lat::Int(x | y),
                                BinOp::BitXor => Lat::Int(x ^ y),
                                BinOp::Shl => Lat::Int(wrap(x << (y & 63))),
                                BinOp::Shr => Lat::Int(x >> (y & 63)),
                                BinOp::Eq => Lat::Bool(x == y),
                                BinOp::Ne => Lat::Bool(x != y),
                                BinOp::Lt => Lat::Bool(x < y),
                                BinOp::Le => Lat::Bool(x <= y),
                                BinOp::Gt => Lat::Bool(x > y),
                                BinOp::Ge => Lat::Bool(x >= y),
                                _ => Lat::Overdefined,
                            }
                        }
                        (Lat::Float(x), Lat::Float(y)) => match op {
                            BinOp::Add => Lat::Float(x + y),
                            BinOp::Sub => Lat::Float(x - y),
                            BinOp::Mul => Lat::Float(x * y),
                            BinOp::Div if y != 0.0 => Lat::Float(x / y),
                            BinOp::Lt => Lat::Bool(x < y),
                            BinOp::Le => Lat::Bool(x <= y),
                            BinOp::Gt => Lat::Bool(x > y),
                            BinOp::Ge => Lat::Bool(x >= y),
                            _ => Lat::Overdefined,
                        },
                        (Lat::Bool(x), Lat::Bool(y)) => match op {
                            BinOp::And => Lat::Bool(x && y),
                            BinOp::Or => Lat::Bool(x || y),
                            BinOp::Eq => Lat::Bool(x == y),
                            BinOp::Ne => Lat::Bool(x != y),
                            _ => Lat::Overdefined,
                        },
                        (Lat::Top, _) | (_, Lat::Top) => Lat::Top,
                        _ => Lat::Overdefined,
                    }
                }
                _ => Lat::Overdefined,
            }
        };

        let mut iter_guard = 0usize;
        loop {
            // Batch changed values so a long block is not rescanned once per
            // instruction. Each live user block enters the next batch once.
            if cfg_wl.is_empty() {
                for v in ssa_wl.drain(..) {
                    if let Some(ubbs) = uses.get(&v) {
                        for &ub in ubbs {
                            if exec_blocks[ub] && !in_cfg_wl[ub] {
                                in_cfg_wl[ub] = true;
                                cfg_wl.push_back(ub);
                            }
                        }
                    }
                }
            }
            let Some(b_id) = cfg_wl.pop_front() else {
                break;
            };
            if iter_guard >= 10_000 {
                // Never fold from a partial fixed point.
                return;
            }
            iter_guard += 1;
            in_cfg_wl[b_id] = false;

            // Evaluate Phis (ONLY from executable incoming edges!)
            for phi in &self.blocks[b_id].phis {
                let mut acc = Lat::Top;
                for &(pred, v) in &phi.incoming {
                    if exec_edges.contains(&(pred, b_id)) {
                        let vl = lat.get(&v).cloned().unwrap_or(Lat::Top);
                        acc = meet(&acc, &vl);
                    }
                }
                let prev = lat.get(&phi.id).cloned().unwrap_or(Lat::Top);
                if acc != prev {
                    lat.insert(phi.id, acc);
                    ssa_wl.push(phi.id);
                }
            }

            // Evaluate instructions
            for inst in &self.blocks[b_id].insts {
                let nv = eval_inst(inst, &lat);
                let prev = lat.get(&inst.id).cloned().unwrap_or(Lat::Top);
                if nv != prev {
                    lat.insert(inst.id, nv);
                    if !linear {
                        ssa_wl.push(inst.id);
                    }
                }
            }

            // Record each incoming edge for phi evaluation, but schedule
            // the successor only once if several predecessors reached it.
            let mut visit = |target: BlockId| {
                if exec_edges.insert((b_id, target)) && !in_cfg_wl[target] {
                    exec_blocks[target] = true;
                    in_cfg_wl[target] = true;
                    cfg_wl.push_back(target);
                }
            };
            match self.blocks[b_id].term {
                Terminator::Jump(t) => visit(t),
                Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => match lat.get(&cond) {
                    Some(Lat::Bool(true)) => visit(then_bb),
                    Some(Lat::Bool(false)) => visit(else_bb),
                    Some(Lat::Overdefined) => {
                        visit(then_bb);
                        visit(else_bb);
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // Materialize folded constants & prune constant branches!
        let mut cfg_changed = false;
        for bb in &mut self.blocks {
            if !exec_blocks[bb.id] {
                continue;
            }
            for inst in &mut bb.insts {
                if !matches!(
                    inst.op,
                    SsaOp::ConstInt(_)
                        | SsaOp::ConstFloat(_)
                        | SsaOp::ConstBool(_)
                        | SsaOp::ConstStr(_)
                        | SsaOp::Param(_, _)
                        | SsaOp::ParamPtr(_, _)
                ) && inst.op.is_pure()
                {
                    match lat.get(&inst.id) {
                        Some(Lat::Int(c)) if matches!(inst.ty, SsaType::U64 | SsaType::I64) => {
                            inst.op = SsaOp::ConstInt(*c);
                            self.stats.constants_folded += 1;
                        }
                        Some(Lat::Float(f)) if inst.ty == SsaType::F64 => {
                            inst.op = SsaOp::ConstFloat(*f);
                            self.stats.constants_folded += 1;
                        }
                        Some(Lat::Bool(b)) if inst.ty == SsaType::Bool => {
                            inst.op = SsaOp::ConstBool(*b);
                            self.stats.constants_folded += 1;
                        }
                        _ => {}
                    }
                }
            }
            if let Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } = bb.term
            {
                if let Some(Lat::Bool(b)) = lat.get(&cond) {
                    bb.term = Terminator::Jump(if *b { then_bb } else { else_bb });
                    self.stats.branches_pruned += 1;
                    cfg_changed = true;
                }
            }
        }

        if cfg_changed {
            self.rebuild_cfg_edges();
            if self.is_full_ssa {
                let reachable: BTreeSet<BlockId> = self.compute_rpo().into_iter().collect();
                for bb in &mut self.blocks {
                    if !reachable.contains(&bb.id) {
                        bb.phis.clear();
                        bb.insts.clear();
                        bb.term = Terminator::Unreachable;
                    }
                }
            }
            // Prune dead incoming phi entries from newly unreachable predecessors
            for bb in &mut self.blocks {
                let live_preds: BTreeSet<BlockId> = bb.preds.iter().copied().collect();
                for phi in &mut bb.phis {
                    phi.incoming.retain(|(p, _)| live_preds.contains(p));
                }
            }
            self.compute_dominators();
            self.compute_dominance_frontiers();
        }
    }

    // ========================================================================
    // PASS 2: DOMINATOR-SCOPED GLOBAL VALUE NUMBERING / CSE (GVN)
    // ========================================================================

    fn run_gvn(&mut self) {
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        enum GvnKey {
            Int(i128, SsaType),
            Float(u64),
            Bool(bool),
            Bin(BinOp, ValueId, ValueId, SsaType),
            Un(UnaryOp, ValueId, SsaType),
            FieldGet(ValueId, usize, SsaType),
            VecLen(ValueId),
        }

        // Precompute constant integers for algebraic identities (`x + 0`, `x * 1`, etc.)
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::ConstInt(c) = inst.op {
                    const_ints.insert(inst.id, c);
                }
            }
        }

        let i64_vals = self.i64_values();
        let val_tys = self.value_types_map();
        let is_full_ssa = self.is_full_ssa;
        let mut remap: HashMap<ValueId, ValueId> = HashMap::new();
        let mut gvn_hits = 0usize;

        #[allow(clippy::too_many_arguments)]
        fn dfs_gvn(
            ssa: &mut SsaFn,
            bb: BlockId,
            table: &mut HashMap<GvnKey, ValueId>,
            const_ints: &HashMap<ValueId, i128>,
            i64_vals: &HashSet<ValueId>,
            val_tys: &HashMap<ValueId, SsaType>,
            is_full_ssa: bool,
            remap: &mut HashMap<ValueId, ValueId>,
            gvn_hits: &mut usize,
        ) {
            let mut inserted_keys: Vec<GvnKey> = Vec::new();
            let same_ty = |a, b| {
                if is_full_ssa {
                    val_tys.get(&a) == val_tys.get(&b)
                } else {
                    i64_vals.contains(&a) == i64_vals.contains(&b)
                }
            };

            // Simplify single-incoming or identical-operand phis
            let mut phi_keep = Vec::with_capacity(ssa.blocks[bb].phis.len());
            let old_phis = std::mem::take(&mut ssa.blocks[bb].phis);
            for mut phi in old_phis {
                for (_, v) in &mut phi.incoming {
                    *v = resolve_remap(*v, remap);
                }
                if phi.incoming.len() == 1 {
                    let only = phi.incoming[0].1;
                    if only != phi.id && same_ty(phi.id, only) {
                        remap.insert(phi.id, only);
                        continue;
                    }
                } else if !phi.incoming.is_empty() {
                    let first = phi.incoming[0].1;
                    if phi.incoming.iter().all(|(_, v)| *v == first)
                        && first != phi.id
                        && same_ty(phi.id, first)
                    {
                        remap.insert(phi.id, first);
                        continue;
                    }
                }
                phi_keep.push(phi);
            }
            ssa.blocks[bb].phis = phi_keep;

            for inst in &mut ssa.blocks[bb].insts {
                inst.op.remap_operands(remap);

                // Algebraic identity simplification before value numbering (integers only)
                if let SsaOp::BinOp { op, lhs, rhs } = inst.op {
                    if matches!(inst.ty, SsaType::U64 | SsaType::I64) {
                        let lc = const_ints.get(&lhs).copied();
                        let rc = const_ints.get(&rhs).copied();
                        let simplified = match (op, lc, rc) {
                            (BinOp::Add | BinOp::WrapAdd, _, Some(0))
                            | (BinOp::Sub | BinOp::WrapSub, _, Some(0)) => Some(SsaOp::Copy(lhs)),
                            (BinOp::Add | BinOp::WrapAdd, Some(0), _) => Some(SsaOp::Copy(rhs)),
                            (BinOp::Mul | BinOp::WrapMul, _, Some(1)) => Some(SsaOp::Copy(lhs)),
                            (BinOp::Mul | BinOp::WrapMul, Some(1), _) => Some(SsaOp::Copy(rhs)),
                            (BinOp::Mul | BinOp::WrapMul, _, Some(0))
                            | (BinOp::Mul | BinOp::WrapMul, Some(0), _) => Some(SsaOp::ConstInt(0)),
                            (BinOp::BitXor, _, _) if lhs == rhs => Some(SsaOp::ConstInt(0)),
                            (BinOp::Sub | BinOp::WrapSub, _, _) if lhs == rhs => {
                                Some(SsaOp::ConstInt(0))
                            }
                            (BinOp::BitAnd, _, _) | (BinOp::BitOr, _, _) if lhs == rhs => {
                                Some(SsaOp::Copy(lhs))
                            }
                            _ => None,
                        };
                        if let Some(new_op) = simplified {
                            inst.op = new_op;
                            *gvn_hits += 1;
                        }
                    }
                }

                if let SsaOp::Copy(src) = inst.op {
                    if same_ty(inst.id, src) {
                        remap.insert(inst.id, resolve_remap(src, remap));
                    }
                    continue;
                }

                let key = match &inst.op {
                    SsaOp::ConstInt(c) => Some(GvnKey::Int(*c, inst.ty.clone())),
                    SsaOp::ConstFloat(f) => Some(GvnKey::Float(f.to_bits())),
                    SsaOp::ConstBool(b) => Some(GvnKey::Bool(*b)),
                    SsaOp::BinOp { op, lhs, rhs } if !matches!(op, BinOp::Div | BinOp::Mod) => {
                        let (a, b) = if matches!(
                            op,
                            BinOp::Add
                                | BinOp::WrapAdd
                                | BinOp::Mul
                                | BinOp::WrapMul
                                | BinOp::BitAnd
                                | BinOp::BitOr
                                | BinOp::BitXor
                                | BinOp::Eq
                                | BinOp::Ne
                        ) && lhs > rhs
                        {
                            (*rhs, *lhs)
                        } else {
                            (*lhs, *rhs)
                        };
                        Some(GvnKey::Bin(*op, a, b, inst.ty.clone()))
                    }
                    SsaOp::UnaryOp { op, val } => Some(GvnKey::Un(*op, *val, inst.ty.clone())),
                    SsaOp::FieldGet {
                        base, field_idx, ..
                    } => Some(GvnKey::FieldGet(*base, *field_idx, inst.ty.clone())),
                    SsaOp::VecLen { vec_val, .. } if !is_full_ssa => Some(GvnKey::VecLen(*vec_val)),
                    _ => None,
                };

                if let Some(k) = key {
                    let is_nontrivial =
                        !matches!(k, GvnKey::Int(_, _) | GvnKey::Float(_) | GvnKey::Bool(_));
                    if let Some(&prev_id) = table.get(&k) {
                        if same_ty(inst.id, prev_id) {
                            remap.insert(inst.id, prev_id);
                            inst.op = SsaOp::Copy(prev_id);
                            if is_nontrivial {
                                *gvn_hits += 1;
                            }
                        }
                    } else {
                        table.insert(k.clone(), inst.id);
                        inserted_keys.push(k);
                    }
                }
            }

            match &mut ssa.blocks[bb].term {
                Terminator::Branch { cond, .. } => *cond = resolve_remap(*cond, remap),
                Terminator::Return(Some(v)) => *v = resolve_remap(*v, remap),
                _ => {}
            }

            let children = ssa.dom_children[bb].clone();
            for c in children {
                dfs_gvn(
                    ssa,
                    c,
                    table,
                    const_ints,
                    i64_vals,
                    val_tys,
                    is_full_ssa,
                    remap,
                    gvn_hits,
                );
            }

            for k in inserted_keys {
                table.remove(&k);
            }
        }

        let mut table = HashMap::new();
        dfs_gvn(
            self,
            self.entry,
            &mut table,
            &const_ints,
            &i64_vals,
            &val_tys,
            is_full_ssa,
            &mut remap,
            &mut gvn_hits,
        );

        // Patch phi operands across all blocks after dominator DFS
        for bb in &mut self.blocks {
            for phi in &mut bb.phis {
                for (_, v) in &mut phi.incoming {
                    *v = resolve_remap(*v, &remap);
                }
            }
        }
        remap_region_vals(&mut self.region, &remap);
        self.stats.gvn_eliminated += gvn_hits;
    }

    // ========================================================================
    // PASS 2b: UNSIGNED VALUE-RANGE PROPAGATION (VRP) & POW2 STRENGTH REDUCTION
    // ========================================================================

    /// Track `[lo, hi]` `u64` value intervals across constants, bitmasks (`&`), shifts,
    /// remainders, interval arithmetic, and locally populated `Vec` element bounds.
    /// Proves overflow/underflow/div-by-zero impossible (`proven_ops`) so `if_convert_diamonds`
    /// flattens filtered iterator loops into branchless `Select`/`CSEL` and LLVM auto-vectorizes!
    pub fn run_value_range_propagation(&mut self) {
        // Phase 1: Strength-reduce unsigned `x % (2^k)` -> `x & (2^k - 1)` and `x / (2^k)` -> `x >> k`.
        let mut const_u64: HashMap<ValueId, u64> = HashMap::new();
        let mut max_vid: ValueId = 0;
        for &(_, _, pid) in &self.params {
            max_vid = max_vid.max(pid);
        }
        for bb in &self.blocks {
            for phi in &bb.phis {
                max_vid = max_vid.max(phi.id);
            }
            for inst in &bb.insts {
                max_vid = max_vid.max(inst.id);
                if inst.ty == SsaType::U64 {
                    if let SsaOp::ConstInt(c) = inst.op {
                        if c >= 0 && c <= u64::MAX as i128 {
                            const_u64.insert(inst.id, c as u64);
                        }
                    }
                }
            }
        }
        let mut next_vid = max_vid + 1;
        for bb in &mut self.blocks {
            let mut rewritten = Vec::with_capacity(bb.insts.len());
            for mut inst in std::mem::take(&mut bb.insts) {
                if inst.ty == SsaType::U64 {
                    if let SsaOp::BinOp {
                        op: BinOp::Mod,
                        lhs,
                        rhs,
                    } = inst.op
                    {
                        if let Some(&c) = const_u64.get(&rhs) {
                            if c > 0 && c.is_power_of_two() {
                                let mask_id = next_vid;
                                next_vid += 1;
                                const_u64.insert(mask_id, c - 1);
                                rewritten.push(SsaInst {
                                    id: mask_id,
                                    ty: SsaType::U64,
                                    op: SsaOp::ConstInt((c - 1) as i128),
                                    span: inst.span,
                                });
                                inst.op = SsaOp::BinOp {
                                    op: BinOp::BitAnd,
                                    lhs,
                                    rhs: mask_id,
                                };
                                self.stats.constants_folded += 1;
                            }
                        }
                    } else if let SsaOp::BinOp {
                        op: BinOp::Div,
                        lhs,
                        rhs,
                    } = inst.op
                    {
                        if let Some(&c) = const_u64.get(&rhs) {
                            if c > 0 && c.is_power_of_two() {
                                let sh = c.trailing_zeros() as u64;
                                let sh_id = next_vid;
                                next_vid += 1;
                                const_u64.insert(sh_id, sh);
                                rewritten.push(SsaInst {
                                    id: sh_id,
                                    ty: SsaType::U64,
                                    op: SsaOp::ConstInt(sh as i128),
                                    span: inst.span,
                                });
                                inst.op = SsaOp::BinOp {
                                    op: BinOp::Shr,
                                    lhs,
                                    rhs: sh_id,
                                };
                                self.stats.constants_folded += 1;
                            }
                        }
                    }
                }
                rewritten.push(inst);
            }
            bb.insts = rewritten;
        }
        if next_vid > self.next_val {
            self.next_val = next_vid;
        }

        // Phase 2: Identify locally created `Vec` handles whose elements are ONLY written inside
        // this function via `push`/`push_unchecked`/`VecSet` (never escaped to mutating calls).
        let mut local_vecs: BTreeSet<ValueId> = BTreeSet::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::MethodCall {
                        receiver_val: None,
                        receiver_name,
                        method,
                        ..
                    } if receiver_name == "Vec"
                        && matches!(method.as_str(), "new" | "with_capacity") =>
                    {
                        local_vecs.insert(inst.id);
                    }
                    SsaOp::RuntimeCall { callee, .. }
                        if matches!(
                            callee.as_str(),
                            "axiom_vec_new" | "axiom_vec_with_capacity"
                        ) && inst.ty == SsaType::Ptr("Vec".into()) =>
                    {
                        local_vecs.insert(inst.id);
                    }
                    _ => {}
                }
            }
        }
        let mut vec_writes: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        let mut escaped_vecs: BTreeSet<ValueId> = BTreeSet::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::MethodCall {
                        receiver_val: Some(rv),
                        method,
                        args,
                        ..
                    } if local_vecs.contains(rv) => {
                        if matches!(method.as_str(), "push" | "push_unchecked") && args.len() == 1 {
                            vec_writes.entry(*rv).or_default().push(args[0].1);
                        } else if !matches!(
                            method.as_str(),
                            "len"
                                | "get"
                                | "get_unchecked"
                                | "sum"
                                | "reserve"
                                | "__set_len"
                                | "__drop"
                        ) {
                            escaped_vecs.insert(*rv);
                        }
                    }
                    SsaOp::VecSet { vec_val, val, .. } if local_vecs.contains(vec_val) => {
                        vec_writes.entry(*vec_val).or_default().push(*val);
                    }
                    SsaOp::VecGet { .. } | SsaOp::VecLen { .. } => {}
                    SsaOp::RuntimeCall { callee, args }
                        if !args.is_empty()
                            && local_vecs.contains(&args[0].1)
                            && matches!(
                                callee.as_str(),
                                "axiom_vec_len"
                                    | "axiom_vec_sum"
                                    | "axiom_vec_bytes"
                                    | "axiom_vec_reserve"
                                    | "axiom_vec_drop"
                            ) => {}
                    _ => {
                        for op in inst.op.operands() {
                            if local_vecs.contains(&op) {
                                escaped_vecs.insert(op);
                            }
                        }
                    }
                }
            }
        }
        for ev in escaped_vecs {
            local_vecs.remove(&ev);
        }

        // Phase 3: Edge-sensitive fixpoint interval propagation `[lo, hi]` for `U64` values
        // + tracked `Vec` elements + dominating branch predicate narrowing (`i < n` -> `i <= n - 1`).
        let rpo = self.compute_rpo();
        if self.idom.len() != self.blocks.len() {
            self.rebuild_cfg_edges();
            self.compute_dominators();
        }
        let mut ranges: HashMap<ValueId, (u64, u64)> = HashMap::new();
        let mut vec_elem_ranges: HashMap<ValueId, (u64, u64)> = HashMap::new();

        let val_tys = self.value_types_map();
        // Collect all branch condition comparisons `(branch_bb, then_bb, else_bb, op, lhs, rhs)`
        // where both `lhs` and `rhs` are `U64`.
        let mut cmp_defs: HashMap<ValueId, (BinOp, ValueId, ValueId)> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::BinOp { op, lhs, rhs } = inst.op {
                    if matches!(
                        op,
                        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
                    ) && val_tys.get(&lhs) == Some(&SsaType::U64)
                        && val_tys.get(&rhs) == Some(&SsaType::U64)
                    {
                        cmp_defs.insert(inst.id, (op, lhs, rhs));
                    }
                }
            }
        }
        let mut guarded_edges: Vec<(BlockId, BinOp, ValueId, ValueId)> = Vec::new();
        for bb in &self.blocks {
            if let Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } = bb.term
            {
                if then_bb != else_bb {
                    if let Some(&(op, lhs, rhs)) = cmp_defs.get(&cond) {
                        if self.blocks[then_bb].preds == [bb.id] {
                            guarded_edges.push((then_bb, op, lhs, rhs));
                        }
                        if self.blocks[else_bb].preds == [bb.id] {
                            let inv_op = match op {
                                BinOp::Lt => BinOp::Ge,
                                BinOp::Le => BinOp::Gt,
                                BinOp::Gt => BinOp::Le,
                                BinOp::Ge => BinOp::Lt,
                                BinOp::Eq => BinOp::Ne,
                                BinOp::Ne => BinOp::Eq,
                                _ => continue,
                            };
                            guarded_edges.push((else_bb, inv_op, lhs, rhs));
                        }
                    }
                }
            }
        }

        let join = |a: Option<(u64, u64)>, b: Option<(u64, u64)>| -> Option<(u64, u64)> {
            match (a, b) {
                (None, x) | (x, None) => x,
                (Some((l1, h1)), Some((l2, h2))) => Some((l1.min(l2), h1.max(h2))),
            }
        };

        // Compute narrowed interval for `v` at block `bid` using all dominating branch guards.
        let effective_range = |v: ValueId,
                               bid: BlockId,
                               ranges: &HashMap<ValueId, (u64, u64)>,
                               facts: &[(BlockId, ValueId, u64, u64)]|
         -> (u64, u64) {
            let (mut lo, mut hi) = ranges.get(&v).copied().unwrap_or((0, u64::MAX));
            for &(guard_bb, fv, flo, fhi) in facts {
                if fv == v && self.dominates(guard_bb, bid) {
                    let nlo = lo.max(flo);
                    let nhi = hi.min(fhi);
                    if nlo <= nhi {
                        lo = nlo;
                        hi = nhi;
                    }
                }
            }
            (lo, hi)
        };

        let mut branch_facts: Vec<(BlockId, ValueId, u64, u64)> = Vec::new();

        for round in 0..5 {
            let mut changed = false;
            // Rebuild dominating-branch narrowing facts from current ranges.
            branch_facts.clear();
            for &(guard_bb, op, lhs, rhs) in &guarded_edges {
                let (l1, h1) = ranges.get(&lhs).copied().unwrap_or((0, u64::MAX));
                let (l2, h2) = ranges.get(&rhs).copied().unwrap_or((0, u64::MAX));
                match op {
                    BinOp::Lt => {
                        if h2 > 0 {
                            branch_facts.push((guard_bb, lhs, 0, h2 - 1));
                        }
                        if l1 < u64::MAX {
                            branch_facts.push((guard_bb, rhs, l1 + 1, u64::MAX));
                        }
                    }
                    BinOp::Le => {
                        branch_facts.push((guard_bb, lhs, 0, h2));
                        branch_facts.push((guard_bb, rhs, l1, u64::MAX));
                    }
                    BinOp::Gt => {
                        if h1 > 0 {
                            branch_facts.push((guard_bb, rhs, 0, h1 - 1));
                        }
                        if l2 < u64::MAX {
                            branch_facts.push((guard_bb, lhs, l2 + 1, u64::MAX));
                        }
                    }
                    BinOp::Ge => {
                        branch_facts.push((guard_bb, rhs, 0, h1));
                        branch_facts.push((guard_bb, lhs, l2, u64::MAX));
                    }
                    BinOp::Eq => {
                        let lo = l1.max(l2);
                        let hi = h1.min(h2);
                        if lo <= hi {
                            branch_facts.push((guard_bb, lhs, lo, hi));
                            branch_facts.push((guard_bb, rhs, lo, hi));
                        }
                    }
                    BinOp::Ne => {
                        if l2 == 0 && h2 == 0 {
                            branch_facts.push((guard_bb, lhs, 1, u64::MAX));
                        }
                        if l1 == 0 && h1 == 0 {
                            branch_facts.push((guard_bb, rhs, 1, u64::MAX));
                        }
                    }
                    _ => {}
                }
            }

            // Update tracked Vec element ranges from current write value ranges.
            for &vv in &local_vecs {
                let mut acc: Option<(u64, u64)> = None;
                let mut unknown = false;
                if let Some(ws) = vec_writes.get(&vv) {
                    for &w in ws {
                        if let Some(&r) = ranges.get(&w) {
                            acc = join(acc, Some(r));
                        } else {
                            unknown = true;
                            break;
                        }
                    }
                }
                let next = if unknown {
                    (0, u64::MAX)
                } else {
                    acc.unwrap_or((0, 0))
                };
                if vec_elem_ranges.get(&vv) != Some(&next) {
                    vec_elem_ranges.insert(vv, next);
                    changed = true;
                }
            }

            for &bid in &rpo {
                for phi in &self.blocks[bid].phis {
                    if phi.ty != SsaType::U64 {
                        continue;
                    }
                    let mut acc: Option<(u64, u64)> = None;
                    let mut any_top = false;
                    for &(pred, inv) in &phi.incoming {
                        if inv == phi.id {
                            continue;
                        }
                        if ranges.contains_key(&inv) {
                            let r = effective_range(inv, pred, &ranges, &branch_facts);
                            acc = join(acc, Some(r));
                        } else if round >= 1 {
                            any_top = true;
                        }
                    }
                    let mut next = if any_top {
                        (0, u64::MAX)
                    } else if let Some(r) = acc {
                        r
                    } else {
                        continue;
                    };
                    // Sound widening for loop-carried Phis: if a Phi's interval strictly grows
                    // on a subsequent fixpoint round, immediately widen the growing endpoint(s).
                    if let Some(&(old_lo, old_hi)) = ranges.get(&phi.id) {
                        if next.0 < old_lo {
                            next.0 = 0;
                        }
                        if next.1 > old_hi {
                            next.1 = u64::MAX;
                        }
                    }
                    if ranges.get(&phi.id) != Some(&next) {
                        ranges.insert(phi.id, next);
                        changed = true;
                    }
                }

                for inst in &self.blocks[bid].insts {
                    if inst.ty != SsaType::U64 {
                        continue;
                    }
                    let get_r = |v: ValueId| -> (u64, u64) {
                        effective_range(v, bid, &ranges, &branch_facts)
                    };
                    let next = match &inst.op {
                        SsaOp::ConstInt(c) if *c >= 0 && *c <= u64::MAX as i128 => {
                            let v = *c as u64;
                            (v, v)
                        }
                        SsaOp::Copy(v) => get_r(*v),
                        SsaOp::Coerce { val, .. } => get_r(*val),
                        SsaOp::Select {
                            then_val, else_val, ..
                        } => {
                            let (l1, h1) = get_r(*then_val);
                            let (l2, h2) = get_r(*else_val);
                            (l1.min(l2), h1.max(h2))
                        }
                        SsaOp::VecGet { vec_val, .. } if local_vecs.contains(vec_val) => {
                            vec_elem_ranges
                                .get(vec_val)
                                .copied()
                                .unwrap_or((0, u64::MAX))
                        }
                        SsaOp::BinOp { op, lhs, rhs } => {
                            let (l1, h1) = get_r(*lhs);
                            let (l2, h2) = get_r(*rhs);
                            match op {
                                BinOp::BitAnd => (0, h1.min(h2)),
                                BinOp::BitOr => (l1.max(l2), u64::MAX),
                                BinOp::Shr if l2 == h2 && l2 < 64 => (l1 >> l2, h1 >> l2),
                                BinOp::Shl
                                    if l2 == h2
                                        && l2 < 64
                                        && ((h1 as u128) << l2) <= u64::MAX as u128 =>
                                {
                                    (l1 << l2, h1 << l2)
                                }
                                BinOp::Add | BinOp::WrapAdd => {
                                    if (h1 as u128) + (h2 as u128) <= u64::MAX as u128 {
                                        (l1 + l2, h1 + h2)
                                    } else {
                                        (0, u64::MAX)
                                    }
                                }
                                BinOp::Sub | BinOp::WrapSub => {
                                    if l1 >= h2 {
                                        (l1 - h2, h1 - l2)
                                    } else {
                                        (0, u64::MAX)
                                    }
                                }
                                BinOp::Mul | BinOp::WrapMul => {
                                    if (h1 as u128) * (h2 as u128) <= u64::MAX as u128 {
                                        (l1 * l2, h1 * h2)
                                    } else {
                                        (0, u64::MAX)
                                    }
                                }
                                BinOp::Div if l2 >= 1 => (l1 / h2.max(1), h1 / l2),
                                BinOp::Mod if h2 >= 1 => (0, h1.min(h2.saturating_sub(1))),
                                _ => (0, u64::MAX),
                            }
                        }
                        _ => (0, u64::MAX),
                    };
                    if ranges.get(&inst.id) != Some(&next) {
                        ranges.insert(inst.id, next);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // Phase 4: Mark all statically proven overflow/underflow/div0-free `U64` ops in `proven_ops`,
        // using dominating-branch narrowed intervals at each instruction's block!
        let mut newly_proven = Vec::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if inst.ty != SsaType::U64 || self.proven_ops.contains(&inst.id) {
                    continue;
                }
                if let SsaOp::BinOp { op, lhs, rhs } = inst.op {
                    let (l1, h1) = effective_range(lhs, bb.id, &ranges, &branch_facts);
                    let (l2, h2) = effective_range(rhs, bb.id, &ranges, &branch_facts);
                    let safe = match op {
                        BinOp::Add => (h1 as u128) + (h2 as u128) <= u64::MAX as u128,
                        BinOp::Sub => l1 >= h2,
                        BinOp::Mul => (h1 as u128) * (h2 as u128) <= u64::MAX as u128,
                        BinOp::Div | BinOp::Mod => l2 >= 1,
                        _ => false,
                    };
                    if safe {
                        newly_proven.push(inst.id);
                    }
                }
            }
        }
        self.proven_ops.extend(newly_proven);
    }

    // ========================================================================
    // PASS 3: NATURAL LOOP DETECTION & LOOP-INVARIANT CODE MOTION (LICM)
    // ========================================================================

    pub fn detect_natural_loops(&self) -> Vec<(BlockId, BlockId, BTreeSet<BlockId>)> {
        let mut loops = Vec::new();
        for bb in &self.blocks {
            for &succ in &bb.succs {
                if self.dominates(succ, bb.id) {
                    // Back-edge: bb.id -> succ (header = succ)
                    let mut body = BTreeSet::new();
                    body.insert(succ);
                    let mut stack = Vec::new();
                    if body.insert(bb.id) {
                        stack.push(bb.id);
                    }
                    while let Some(cur) = stack.pop() {
                        for &p in &self.blocks[cur].preds {
                            if body.insert(p) {
                                stack.push(p);
                            }
                        }
                    }
                    // Find unique preheader outside the loop
                    let outside_preds: Vec<BlockId> = self.blocks[succ]
                        .preds
                        .iter()
                        .copied()
                        .filter(|p| !body.contains(p))
                        .collect();
                    if outside_preds.len() == 1 {
                        loops.push((outside_preds[0], succ, body));
                    }
                }
            }
        }
        loops
    }

    /// The values that can have the register of a loop variable, each with the phi of that
    /// variable: they are what the variable becomes in the next round. A comparison in `fused` is
    /// a part of the branch of its block.
    pub(crate) fn in_place_updates(
        &self,
        loops: &[(BlockId, BlockId, BTreeSet<BlockId>)],
        fused: &BTreeSet<ValueId>,
    ) -> HashMap<ValueId, ValueId> {
        let mut updates = HashMap::new();
        for (_, header, body) in loops {
            // The new values of two latches would share the register with each other as well.
            let latches = self.blocks[*header]
                .preds
                .iter()
                .filter(|p| body.contains(p));
            if latches.count() != 1 {
                continue;
            }
            for phi in &self.blocks[*header].phis {
                let next = phi.incoming.iter().find(|(pred, _)| body.contains(pred));
                if let Some(&(_, next)) = next {
                    if self.can_replace(phi.id, next, (*header, body), fused) {
                        updates.insert(next, phi.id);
                    }
                }
            }
        }
        // The variable of an inner loop can itself be the next value of one of an outer loop.
        let owner = |mut phi: ValueId| {
            while let Some(&outer) = updates.get(&phi) {
                phi = outer;
            }
            phi
        };
        updates.iter().map(|(&v, &phi)| (v, owner(phi))).collect()
    }

    /// Whether nothing reads `phi` on a way from the definition of `next` to the next `header`, or
    /// out of the loop.
    fn can_replace(
        &self,
        phi: ValueId,
        next: ValueId,
        (header, body): (BlockId, &BTreeSet<BlockId>),
        fused: &BTreeSet<ValueId>,
    ) -> bool {
        let defined = body.iter().find_map(|&b| {
            let bb = &self.blocks[b];
            // The phis of the header all get their values at the same time.
            if b != header && bb.phis.iter().any(|p| p.id == next) {
                return Some((b, 0));
            }
            let at = bb.insts.iter().position(|i| i.id == next)?;
            Some((b, at + 1))
        });
        let mut todo = Vec::from_iter(defined);
        let mut seen = BTreeSet::new();
        while let Some((b, first)) = todo.pop() {
            let bb = &self.blocks[b];
            let reads = |i: &SsaInst| i.op.operands().contains(&phi);
            let read_at_end = match bb.term {
                Terminator::Branch { cond, .. } => {
                    let by_cond = |i: &SsaInst| i.id == cond && fused.contains(&cond) && reads(i);
                    cond == phi || bb.insts.iter().any(by_cond)
                }
                Terminator::Return(value) => value == Some(phi),
                Terminator::Jump(_) | Terminator::Unreachable => false,
            };
            if read_at_end || bb.insts[first..].iter().any(reads) {
                return false;
            }
            for &succ in &bb.succs {
                let mut incoming = self.blocks[succ].phis.iter().flat_map(|p| &p.incoming);
                if incoming.any(|&(pred, value)| pred == b && value == phi) {
                    return false;
                }
                if succ != header && seen.insert(succ) {
                    todo.push((succ, 0));
                }
            }
        }
        defined.is_some()
    }

    fn run_licm(&mut self) {
        let loops = self.detect_natural_loops();
        for (preheader, header, loop_blocks) in loops {
            if matches!(self.blocks[preheader].term, Terminator::Unreachable)
                || self.blocks[preheader]
                    .insts
                    .last()
                    .is_some_and(|i| matches!(i.op, SsaOp::Trap))
            {
                continue;
            }
            // Collect resized vecs inside loop so VecLen is only hoisted when safe
            let mut resized_vecs: BTreeSet<String> = BTreeSet::new();
            let mut resized_vec_vals: BTreeSet<ValueId> = BTreeSet::new();
            for &lb in &loop_blocks {
                for inst in &self.blocks[lb].insts {
                    if let SsaOp::MethodCall {
                        receiver_name,
                        receiver_val,
                        method,
                        ..
                    } = &inst.op
                    {
                        if matches!(
                            method.as_str(),
                            "push" | "push_unchecked" | "pop" | "__set_len"
                        ) {
                            if !receiver_name.is_empty() {
                                resized_vecs.insert(receiver_name.clone());
                            }
                            if let Some(rv) = receiver_val {
                                resized_vec_vals.insert(*rv);
                            }
                        }
                    }
                }
            }

            loop {
                let mut loop_defs: BTreeSet<ValueId> = BTreeSet::new();
                for &lb in &loop_blocks {
                    for phi in &self.blocks[lb].phis {
                        loop_defs.insert(phi.id);
                    }
                    for inst in &self.blocks[lb].insts {
                        loop_defs.insert(inst.id);
                    }
                }

                let mut hoisted_any = false;
                let lb_vec: Vec<BlockId> = loop_blocks.iter().copied().collect();
                for lb in lb_vec {
                    if lb == header {
                        continue; // Keep header compare/cond in header!
                    }
                    let mut keep = Vec::with_capacity(self.blocks[lb].insts.len());
                    let old = std::mem::take(&mut self.blocks[lb].insts);
                    for inst in old {
                        let safe_op = match &inst.op {
                            SsaOp::VecLen { vec_name, vec_val } => {
                                !self.is_full_ssa
                                    && !resized_vecs.contains(vec_name)
                                    && !resized_vec_vals.contains(vec_val)
                            }
                            SsaOp::ConstStr(_) if self.is_full_ssa => false,
                            other => {
                                other.is_hoistable_pure() && !inst.may_overflow(&self.proven_ops)
                            }
                        };
                        let nontrivial = !matches!(
                            inst.op,
                            SsaOp::ConstInt(_)
                                | SsaOp::ConstFloat(_)
                                | SsaOp::ConstBool(_)
                                | SsaOp::ConstStr(_)
                                | SsaOp::Copy(_)
                        );
                        let all_ops_outside =
                            inst.op.operands().iter().all(|op| !loop_defs.contains(op));
                        let is_const = matches!(
                            inst.op,
                            SsaOp::ConstInt(_)
                                | SsaOp::ConstFloat(_)
                                | SsaOp::ConstBool(_)
                                | SsaOp::ConstStr(_)
                        );
                        if safe_op && (nontrivial || is_const) && all_ops_outside {
                            self.blocks[preheader].insts.push(inst);
                            if nontrivial {
                                self.stats.licm_hoisted += 1;
                            }
                            hoisted_any = true;
                        } else {
                            keep.push(inst);
                        }
                    }
                    self.blocks[lb].insts = keep;
                }
                if !hoisted_any {
                    break;
                }
            }
        }
    }

    // ========================================================================
    // PASS 4: SSA INDUCTION-VARIABLE BOUNDS-CHECK ELIMINATION
    // ========================================================================

    fn run_ssa_bounds_elision(&mut self) {
        let loops = self.detect_natural_loops();
        if loops.is_empty() {
            return;
        }
        // Map ValueId -> SsaOp for quick lookup
        let mut def_ops: HashMap<ValueId, SsaOp> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if matches!(
                    inst.op,
                    SsaOp::BinOp { .. } | SsaOp::ConstInt(_) | SsaOp::VecLen { .. }
                ) {
                    def_ops.insert(inst.id, inst.op.clone());
                }
            }
        }

        for (_preheader, header, loop_blocks) in loops {
            // Check header terminator: `br cond` where `cond = Lt(iv_phi, VecLen(v))`
            let bound_vec: Option<(ValueId, String, ValueId)> = if let Terminator::Branch {
                cond,
                ..
            } = self.blocks[header].term
            {
                if let Some(SsaOp::BinOp {
                    op: BinOp::Lt,
                    lhs,
                    rhs,
                }) = def_ops.get(&cond)
                {
                    if let Some(SsaOp::VecLen {
                        vec_name, vec_val, ..
                    }) = def_ops.get(rhs)
                    {
                        // Verify `lhs` is a header phi initialized to 0 and incremented by 1
                        let is_zero_to_len_iv = self.blocks[header].phis.iter().any(|phi| {
                            if phi.id != *lhs {
                                return false;
                            }
                            let mut has_zero = false;
                            let mut has_step1 = false;
                            for &(pred, v) in &phi.incoming {
                                if !loop_blocks.contains(&pred) {
                                    if matches!(def_ops.get(&v), Some(SsaOp::ConstInt(0))) {
                                        has_zero = true;
                                    }
                                } else if let Some(SsaOp::BinOp {
                                    op: BinOp::Add | BinOp::WrapAdd,
                                    lhs: a,
                                    rhs: b,
                                }) = def_ops.get(&v)
                                {
                                    if (*a == phi.id
                                        && matches!(def_ops.get(b), Some(SsaOp::ConstInt(1))))
                                        || (*b == phi.id
                                            && matches!(def_ops.get(a), Some(SsaOp::ConstInt(1))))
                                    {
                                        has_step1 = true;
                                    }
                                }
                            }
                            has_zero && has_step1
                        });
                        if is_zero_to_len_iv {
                            Some((*lhs, vec_name.clone(), *vec_val))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let Some((iv_id, vname, len_vec_val)) = bound_vec else {
                continue;
            };

            // Ensure the vector is NOT resized or aliased via mut/call inside the loop.
            let resized = loop_blocks.iter().any(|&lb| {
                self.blocks[lb].insts.iter().any(|i| match &i.op {
                    SsaOp::MethodCall {
                        receiver_name,
                        receiver_val,
                        method,
                        ..
                    } if matches!(
                        method.as_str(),
                        "push" | "push_unchecked" | "pop" | "reserve" | "__set_len"
                    ) && (receiver_name == &vname || *receiver_val == Some(len_vec_val)) =>
                    {
                        true
                    }
                    SsaOp::RuntimeCall { callee, args }
                        if matches!(
                            callee.as_str(),
                            "axiom_vec_push"
                                | "axiom_vec_pop"
                                | "axiom_vec_clear"
                                | "axiom_vec_reserve"
                                | "axiom_vec_drop"
                        ) && (self.is_full_ssa
                            || args.iter().any(|(_, v)| *v == len_vec_val)) =>
                    {
                        true
                    }
                    SsaOp::Call { .. } | SsaOp::ExternCall { .. } if self.is_full_ssa => true,
                    SsaOp::Store { .. } if self.is_full_ssa => true,
                    _ => false,
                })
            });
            if resized {
                continue;
            }

            // Mark all VecGet / VecSet on `(vname, iv_id)` inside the loop as unchecked!
            for &lb in &loop_blocks {
                for inst in &mut self.blocks[lb].insts {
                    match &mut inst.op {
                        SsaOp::VecGet {
                            vec_name,
                            vec_val,
                            idx,
                            unchecked,
                        } if (vec_name == &vname || *vec_val == len_vec_val)
                            && *idx == iv_id
                            && !*unchecked =>
                        {
                            *unchecked = true;
                            self.stats.bounds_elided += 1;
                        }
                        SsaOp::VecSet {
                            vec_name,
                            vec_val,
                            idx,
                            unchecked,
                            ..
                        } if (vec_name == &vname || *vec_val == len_vec_val)
                            && *idx == iv_id
                            && !*unchecked =>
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

    // ========================================================================
    // PASS 4b: PROVEN-CAPACITY `Vec.push` ELISION (`with_capacity(n)` + `0..n`)
    // ========================================================================

    /// Prove at compile time that `v.push(x)` inside a `0..limit` counting loop cannot exceed
    /// `v`'s pre-allocated capacity (`Vec.with_capacity(limit)`), rewriting `push` -> `push_unchecked`.
    /// This eliminates the per-push grow branch & C runtime call so LLVM hoists `data`/`len`
    /// out of the loop and auto-vectorizes initialization loops identically to raw C `v[i] = ...`.
    pub fn run_proven_capacity_push_elision(&mut self) {
        if self.blocks.len() <= 1 {
            return;
        }
        if self.idom.len() != self.blocks.len() {
            self.rebuild_cfg_edges();
            self.compute_dominators();
        }
        let loops = self.detect_natural_loops();
        if loops.is_empty() {
            return;
        }
        let all_loop_headers: BTreeSet<BlockId> = loops.iter().map(|&(_, h, _)| h).collect();

        let mut def_ops: HashMap<ValueId, SsaOp> = HashMap::new();
        let mut vec_cap_defs: HashMap<ValueId, (BlockId, usize, ValueId)> = HashMap::new();
        for bb in &self.blocks {
            for (idx, inst) in bb.insts.iter().enumerate() {
                if matches!(
                    inst.op,
                    SsaOp::Copy(_)
                        | SsaOp::Coerce { .. }
                        | SsaOp::BinOp { .. }
                        | SsaOp::ConstInt(_)
                ) {
                    def_ops.insert(inst.id, inst.op.clone());
                }
                match &inst.op {
                    SsaOp::MethodCall {
                        receiver_val: None,
                        receiver_name,
                        method,
                        args,
                        ..
                    } if receiver_name == "Vec"
                        && matches!(method.as_str(), "with_capacity" | "with_capacity_f64")
                        && args.len() == 1 =>
                    {
                        vec_cap_defs.insert(inst.id, (bb.id, idx, args[0].1));
                    }
                    SsaOp::RuntimeCall { callee, args }
                        if callee == "axiom_vec_with_capacity" && args.len() == 1 =>
                    {
                        vec_cap_defs.insert(inst.id, (bb.id, idx, args[0].1));
                    }
                    _ => {}
                }
            }
        }
        if vec_cap_defs.is_empty() {
            return;
        }

        let peel = |mut v: ValueId| -> ValueId {
            for _ in 0..8 {
                match def_ops.get(&v) {
                    Some(SsaOp::Copy(inner)) | Some(SsaOp::Coerce { val: inner, .. }) => {
                        v = *inner;
                    }
                    _ => break,
                }
            }
            v
        };
        let const_int = |v: ValueId| -> Option<i128> {
            match def_ops.get(&peel(v)) {
                Some(SsaOp::ConstInt(c)) => Some(*c),
                _ => None,
            }
        };
        let same_bound = |a: ValueId, b: ValueId| -> bool {
            peel(a) == peel(b)
                || matches!((const_int(a), const_int(b)), (Some(ca), Some(cb)) if ca == cb)
        };

        let is_mutating_or_escaping_use = |op: &SsaOp, v: ValueId| -> bool {
            match op {
                SsaOp::VecLen { .. } | SsaOp::VecGet { .. } | SsaOp::VecSet { .. } => false,
                SsaOp::MethodCall {
                    receiver_val: Some(rv),
                    method,
                    args,
                    ..
                } if *rv == v && !args.iter().any(|(_, a)| *a == v) => !matches!(
                    method.as_str(),
                    "len" | "get" | "get_unchecked" | "set" | "set_unchecked" | "sum" | "__drop"
                ),
                SsaOp::RuntimeCall { callee, args } if args.len() == 1 && args[0].1 == v => {
                    !matches!(
                        callee.as_str(),
                        "axiom_vec_len"
                            | "axiom_vec_sum"
                            | "axiom_vec_sum_f64"
                            | "axiom_vec_bytes"
                            | "axiom_vec_drop"
                    )
                }
                _ => op.operands().contains(&v),
            }
        };

        let mut to_rewrite: Vec<(BlockId, usize)> = Vec::new();
        // (push_bb, push_idx, vec_v, iv_val, else_bb, limit_val)
        let mut to_scalarize: Vec<(BlockId, usize, ValueId, ValueId, BlockId, ValueId)> =
            Vec::new();

        for (li, &(_preheader, header, ref loop_blocks)) in loops.iter().enumerate() {
            // Require single backedge and no nested inner loops inside `loop_blocks`.
            let backedge_count = self.blocks[header]
                .preds
                .iter()
                .filter(|p| loop_blocks.contains(p))
                .count();
            if backedge_count != 1 {
                continue;
            }
            if loop_blocks
                .iter()
                .any(|&b| b != header && all_loop_headers.contains(&b))
            {
                continue;
            }

            // Header must branch on `iv < limit` with `then_bb` inside loop and `else_bb` outside.
            let Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } = self.blocks[header].term
            else {
                continue;
            };
            if !loop_blocks.contains(&then_bb) || loop_blocks.contains(&else_bb) {
                continue;
            }
            let Some(SsaOp::BinOp {
                op: BinOp::Lt,
                lhs,
                rhs,
            }) = def_ops.get(&cond)
            else {
                continue;
            };
            let limit = *rhs;

            // Verify `lhs` is a header phi starting at 0 and incrementing by +1 on the backedge.
            let is_zero_to_limit_iv = self.blocks[header].phis.iter().any(|phi| {
                if phi.id != *lhs {
                    return false;
                }
                let mut has_zero = false;
                let mut has_step1 = false;
                for &(pred, v) in &phi.incoming {
                    if !loop_blocks.contains(&pred) {
                        if const_int(v) == Some(0) {
                            has_zero = true;
                        }
                    } else if let Some(SsaOp::BinOp {
                        op: BinOp::Add | BinOp::WrapAdd,
                        lhs: a,
                        rhs: b,
                    }) = def_ops.get(&peel(v))
                    {
                        if (peel(*a) == phi.id && const_int(*b) == Some(1))
                            || (peel(*b) == phi.id && const_int(*a) == Some(1))
                        {
                            has_step1 = true;
                        }
                    }
                }
                has_zero && has_step1
            });
            if !is_zero_to_limit_iv {
                continue;
            }

            // Collect all `push` instructions inside `loop_blocks` grouped by receiver Vec ValueId.
            let mut loop_pushes: HashMap<ValueId, Vec<(BlockId, usize)>> = HashMap::new();
            for &lb in loop_blocks {
                for (idx, inst) in self.blocks[lb].insts.iter().enumerate() {
                    if let SsaOp::MethodCall {
                        receiver_val: Some(rv),
                        method,
                        args,
                        ..
                    } = &inst.op
                    {
                        if method == "push" && args.len() == 1 {
                            loop_pushes.entry(*rv).or_default().push((lb, idx));
                        }
                    }
                }
            }

            for (vec_v, sites) in loop_pushes {
                // Exactly one push to `vec_v` per loop iteration.
                if sites.len() != 1 {
                    continue;
                }
                let Some(&(def_bb, def_idx, cap_val)) = vec_cap_defs.get(&vec_v) else {
                    continue;
                };
                if !same_bound(cap_val, limit) {
                    continue;
                }
                if loop_blocks.contains(&def_bb) || !self.dominates(def_bb, header) {
                    continue;
                }
                // Every enclosing outer loop containing `header` must also contain `def_bb`
                // so `with_capacity(limit)` runs fresh before every execution of this loop!
                let same_outer_loops = loops.iter().enumerate().all(|(oi, (_, _, ob))| {
                    oi == li || !ob.contains(&header) || ob.contains(&def_bb)
                });
                if !same_outer_loops {
                    continue;
                }

                // Inside `loop_blocks`: no other mutating or escaping uses of `vec_v`.
                let (push_bb, push_idx) = sites[0];
                let bad_in_loop = loop_blocks.iter().any(|&lb| {
                    self.blocks[lb].insts.iter().enumerate().any(|(ii, inst)| {
                        !(lb == push_bb && ii == push_idx)
                            && is_mutating_or_escaping_use(&inst.op, vec_v)
                    })
                });
                if bad_in_loop {
                    continue;
                }

                // Check all blocks on paths from `def_bb` to `header` (excluding `loop_blocks`):
                // `vec_v` must remain empty & unescaped before entering `header`.
                let mut pre_blocks: BTreeSet<BlockId> = BTreeSet::new();
                let mut work: Vec<BlockId> = self.blocks[header]
                    .preds
                    .iter()
                    .copied()
                    .filter(|p| !loop_blocks.contains(p))
                    .collect();
                while let Some(cur) = work.pop() {
                    if !pre_blocks.insert(cur) || cur == def_bb {
                        continue;
                    }
                    for &p in &self.blocks[cur].preds {
                        if !loop_blocks.contains(&p) {
                            work.push(p);
                        }
                    }
                }
                let bad_before_loop = pre_blocks.iter().any(|&pb| {
                    let start = if pb == def_bb { def_idx + 1 } else { 0 };
                    self.blocks[pb].insts[start..]
                        .iter()
                        .any(|inst| is_mutating_or_escaping_use(&inst.op, vec_v))
                });
                if bad_before_loop {
                    continue;
                }

                // Wave 11 Fill-Loop Scalarization: when `v.push(val)` runs unconditionally on
                // every iteration `0..limit` with zero other uses of `v` in the loop and a single
                // normal loop exit `else_bb`, replace `v.push(val)` with direct unchecked store
                // `v[i] = val` (`VecSet`) and hoist a single `v.__set_len(limit)` to `else_bb`!
                // This removes per-iteration `v->len` load/add/store so LLVM auto-vectorizes!
                let single_exit_loop = self.blocks[else_bb].preds == [header]
                    && loop_blocks.iter().all(|&lb| {
                        let term_ok = !matches!(
                            self.blocks[lb].term,
                            Terminator::Return(_) | Terminator::Unreachable
                        );
                        let succs_ok = self.blocks[lb]
                            .succs
                            .iter()
                            .all(|&s| loop_blocks.contains(&s) || (lb == header && s == else_bb));
                        term_ok && succs_ok
                    });
                let zero_other_uses_in_loop = loop_blocks.iter().all(|&lb| {
                    self.blocks[lb].insts.iter().enumerate().all(|(ii, inst)| {
                        (lb == push_bb && ii == push_idx) || !inst.op.operands().contains(&vec_v)
                    })
                });
                let zero_uses_before_loop = pre_blocks.iter().all(|&pb| {
                    let start = if pb == def_bb { def_idx + 1 } else { 0 };
                    self.blocks[pb].insts[start..]
                        .iter()
                        .all(|inst| !inst.op.operands().contains(&vec_v))
                });
                if push_bb == then_bb
                    && single_exit_loop
                    && zero_other_uses_in_loop
                    && zero_uses_before_loop
                {
                    to_scalarize.push((push_bb, push_idx, vec_v, *lhs, else_bb, limit));
                } else {
                    to_rewrite.push((push_bb, push_idx));
                }
            }
        }

        for (bb_id, idx) in to_rewrite {
            if let SsaOp::MethodCall { method, .. } = &mut self.blocks[bb_id].insts[idx].op {
                if method == "push" {
                    *method = "push_unchecked".into();
                    self.stats.bounds_elided += 1;
                }
            }
        }

        let mut set_len_inserts: Vec<(BlockId, ValueId, ValueId, Span)> = Vec::new();
        for (bb_id, idx, vec_v, iv_val, else_bb, limit_val) in to_scalarize {
            let (push_val, sp) = match &self.blocks[bb_id].insts[idx].op {
                SsaOp::MethodCall { method, args, .. } if method == "push" && args.len() == 1 => {
                    (args[0].1, self.blocks[bb_id].insts[idx].span)
                }
                _ => continue,
            };
            self.blocks[bb_id].insts[idx].op = SsaOp::VecSet {
                vec_name: String::new(),
                vec_val: vec_v,
                idx: iv_val,
                val: push_val,
                unchecked: true,
            };
            set_len_inserts.push((else_bb, vec_v, limit_val, sp));
            self.stats.bounds_elided += 1;
        }
        for (else_bb, vec_v, limit_val, sp) in set_len_inserts {
            let id = self.next_val;
            self.next_val += 1;
            self.blocks[else_bb].insts.insert(
                0,
                SsaInst {
                    id,
                    ty: SsaType::Unit,
                    op: SsaOp::MethodCall {
                        receiver_name: String::new(),
                        receiver_val: Some(vec_v),
                        method: "__set_len".into(),
                        args: vec![(ParamMode::Read, limit_val)],
                        pure: false,
                    },
                    span: sp,
                },
            );
        }
    }

    // ========================================================================
    // PASS 5: COPY PROPAGATION & REVERSE MARK-SWEEP SSA DCE
    // ========================================================================

    fn run_copy_prop_and_dce(&mut self) {
        // 1. Copy propagation + StructInit/FieldGet scalar forwarding
        let i64_vals = self.i64_values();
        let val_tys = self.value_types_map();
        let mut struct_inits: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::StructInit { fields, .. } = &inst.op {
                    struct_inits.insert(inst.id, fields.clone());
                }
            }
        }
        let mut copies: HashMap<ValueId, ValueId> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::Copy(src) => {
                        let ok = if self.is_full_ssa {
                            val_tys.get(&inst.id) == val_tys.get(src)
                        } else {
                            i64_vals.contains(&inst.id) == i64_vals.contains(src)
                        };
                        if ok {
                            copies.insert(inst.id, *src);
                        }
                    }
                    SsaOp::FieldGet {
                        base, field_idx, ..
                    } if self.is_full_ssa => {
                        if let Some(fields) = struct_inits.get(base) {
                            if let Some(&fv) = fields.get(*field_idx) {
                                if val_tys.get(&inst.id) == val_tys.get(&fv) {
                                    copies.insert(inst.id, fv);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if !copies.is_empty() {
            for bb in &mut self.blocks {
                for phi in &mut bb.phis {
                    for (_, v) in &mut phi.incoming {
                        *v = resolve_remap(*v, &copies);
                    }
                }
                for inst in &mut bb.insts {
                    inst.op.remap_operands(&copies);
                }
                match &mut bb.term {
                    Terminator::Branch { cond, .. } => *cond = resolve_remap(*cond, &copies),
                    Terminator::Return(Some(v)) => *v = resolve_remap(*v, &copies),
                    _ => {}
                }
            }
            remap_region_vals(&mut self.region, &copies);
        }

        // 2. Mark-sweep DCE starting from side-effecting roots & terminators!
        let mut def_operands: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        let mut live: BTreeSet<ValueId> = BTreeSet::new();
        let mut worklist: VecDeque<ValueId> = VecDeque::new();

        // Keep ForRange start/end/iv roots live
        collect_region_roots(&self.region, &mut live, &mut worklist);

        for bb in &self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            for phi in &bb.phis {
                def_operands.insert(phi.id, phi.incoming.iter().map(|(_, v)| *v).collect());
            }
            for inst in &bb.insts {
                def_operands.insert(inst.id, inst.op.operands());
                let keep_root = !inst.op.is_pure()
                    || inst.may_overflow(&self.proven_ops)
                    || matches!(inst.op, SsaOp::Param(_, _) | SsaOp::ParamPtr(_, _))
                    || (self.is_full_ssa
                        && matches!(
                            inst.op,
                            SsaOp::Call { .. }
                                | SsaOp::MethodCall { .. }
                                | SsaOp::VecGet {
                                    unchecked: false,
                                    ..
                                }
                        ));
                if keep_root && live.insert(inst.id) {
                    worklist.push_back(inst.id);
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } => {
                    if live.insert(cond) {
                        worklist.push_back(cond);
                    }
                }
                Terminator::Return(Some(v)) => {
                    if live.insert(v) {
                        worklist.push_back(v);
                    }
                }
                _ => {}
            }
        }

        while let Some(v) = worklist.pop_front() {
            if let Some(ops) = def_operands.get(&v) {
                for &op in ops {
                    if live.insert(op) {
                        worklist.push_back(op);
                    }
                }
            }
        }

        for bb in &mut self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            let p_before = bb.phis.len();
            bb.phis.retain(|p| live.contains(&p.id));
            let i_before = bb.insts.len();
            let mut removed_nontrivial = 0usize;
            bb.insts.retain(|inst| {
                let keep = live.contains(&inst.id);
                if !keep
                    && !matches!(
                        inst.op,
                        SsaOp::ConstInt(_)
                            | SsaOp::ConstFloat(_)
                            | SsaOp::ConstBool(_)
                            | SsaOp::ConstStr(_)
                            | SsaOp::Copy(_)
                    )
                {
                    removed_nontrivial += 1;
                }
                keep
            });
            let _ = (p_before, i_before);
            self.stats.dce_removed += removed_nontrivial;
        }
    }

    // ========================================================================
    // PASS 5b: BRANCHLESS IF-CONVERSION (`Select` -> ARM64 CSEL / x86_64 CMOV)
    // ========================================================================

    /// Compatibility entry point. All backends now require trap-free speculation.
    pub fn if_convert_diamonds_strict(&mut self) {
        self.if_convert_diamonds();
    }

    /// Keep a checked update in a converted branch safe on the inactive
    /// path. For any integer x, x + 0, x - 0 and x * 0 cannot overflow.
    /// Mask the operand *before* the arithmetic, and retain the normal
    /// check for the selected path. This also works for signed MIN.
    fn take_predicated_arm(
        &mut self,
        block: BlockId,
        cond: ValueId,
        on_true: bool,
    ) -> Vec<SsaInst> {
        let mut arm = std::mem::take(&mut self.blocks[block].insts);
        if !arm.last().is_some_and(|i| i.may_overflow(&self.proven_ops)) {
            return arm;
        }
        let mut update = arm.pop().unwrap();
        let SsaOp::BinOp { rhs, .. } = &mut update.op else {
            unreachable!()
        };
        let zero = self.next_val;
        let masked = zero + 1;
        self.next_val += 2;
        arm.push(SsaInst {
            id: zero,
            ty: update.ty.clone(),
            op: SsaOp::ConstInt(0),
            span: update.span,
        });
        let (then_val, else_val) = if on_true { (*rhs, zero) } else { (zero, *rhs) };
        arm.push(SsaInst {
            id: masked,
            ty: update.ty.clone(),
            op: SsaOp::Select {
                cond,
                then_val,
                else_val,
            },
            span: update.span,
        });
        *rhs = masked;
        arm.push(update);
        arm
    }

    /// Flatten short, pure diamonds and triangles into branchless selects.
    pub fn if_convert_diamonds(&mut self) {
        fn can_predicate(arm: &BasicBlock, proven: &BTreeSet<ValueId>) -> bool {
            // Only the final update can need a mask. A divisor must never
            // be speculated, even with a branch-local proof of nonzero.
            arm.insts
                .iter()
                .enumerate()
                .all(|(idx, inst)| match &inst.op {
                    SsaOp::ConstInt(_)
                    | SsaOp::ConstFloat(_)
                    | SsaOp::ConstBool(_)
                    | SsaOp::Copy(_)
                    | SsaOp::UnaryOp { .. }
                    | SsaOp::Select { .. }
                    | SsaOp::Crc32Byte { .. } => true,
                    SsaOp::BinOp { op, .. } => {
                        !matches!(op, BinOp::Div | BinOp::Mod)
                            && (idx + 1 == arm.insts.len() || !inst.may_overflow(proven))
                    }
                    _ => false,
                })
        }

        for _iter in 0..32 {
            let mut changed = false;
            let rpo = self.compute_rpo();
            for &cond_bb in &rpo {
                let Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } = self.blocks[cond_bb].term
                else {
                    continue;
                };
                if then_bb == else_bb || then_bb == cond_bb || else_bb == cond_bb {
                    continue;
                }

                // Case 1: Full diamond `cond_bb -> (then_bb, else_bb) -> merge_bb`
                let full_diamond = match (self.blocks[then_bb].term, self.blocks[else_bb].term) {
                    (Terminator::Jump(m1), Terminator::Jump(m2))
                        if m1 == m2
                            && m1 != cond_bb
                            && m1 != then_bb
                            && m1 != else_bb
                            && self.blocks[then_bb].preds == [cond_bb]
                            && self.blocks[else_bb].preds == [cond_bb]
                            && self.blocks[then_bb].phis.is_empty()
                            && self.blocks[else_bb].phis.is_empty()
                            && self.blocks[m1].preds.len() == 2
                            && self.blocks[m1].preds.contains(&then_bb)
                            && self.blocks[m1].preds.contains(&else_bb)
                            && self.blocks[then_bb].insts.len() <= 8
                            && self.blocks[else_bb].insts.len() <= 8
                            && can_predicate(&self.blocks[then_bb], &self.proven_ops)
                            && can_predicate(&self.blocks[else_bb], &self.proven_ops) =>
                    {
                        Some(m1)
                    }
                    _ => None,
                };

                if let Some(merge_bb) = full_diamond {
                    let then_insts = self.take_predicated_arm(then_bb, cond, true);
                    let else_insts = self.take_predicated_arm(else_bb, cond, false);
                    let merge_phis = std::mem::take(&mut self.blocks[merge_bb].phis);
                    let merge_insts = std::mem::take(&mut self.blocks[merge_bb].insts);
                    let merge_term = self.blocks[merge_bb].term;

                    let sp = self.blocks[cond_bb]
                        .insts
                        .last()
                        .map(|i| i.span)
                        .unwrap_or_default();
                    self.blocks[cond_bb].insts.extend(then_insts);
                    self.blocks[cond_bb].insts.extend(else_insts);
                    for phi in merge_phis {
                        let tv = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == then_bb)
                            .map(|(_, v)| *v);
                        let ev = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == else_bb)
                            .map(|(_, v)| *v);
                        if let (Some(then_val), Some(else_val)) = (tv, ev) {
                            let op = if then_val == else_val {
                                SsaOp::Copy(then_val)
                            } else {
                                // Break loop-carried reduction dependency:
                                // `select(cond, acc +% delta, acc)` -> `acc +% select(cond, delta, 0)`
                                // so ARM64/x86_64 CSEL/CMOV and LLVM vectorizers keep the accumulator
                                // update single-cycle independent of the predicate!
                                let split = self.blocks[cond_bb].insts.iter().rev().find_map(|i| {
                                    if i.id == then_val
                                        && matches!(phi.ty, SsaType::U64 | SsaType::I64)
                                    {
                                        if let SsaOp::BinOp {
                                            op: BinOp::WrapAdd,
                                            lhs,
                                            rhs,
                                        } = i.op
                                        {
                                            if lhs == else_val {
                                                return Some(rhs);
                                            }
                                            if rhs == else_val {
                                                return Some(lhs);
                                            }
                                        }
                                    }
                                    None
                                });
                                if let Some(delta) = split {
                                    let zero_id = self.next_val;
                                    self.next_val += 1;
                                    self.blocks[cond_bb].insts.push(SsaInst {
                                        id: zero_id,
                                        ty: phi.ty.clone(),
                                        op: SsaOp::ConstInt(0),
                                        span: sp,
                                    });
                                    let sel_id = self.next_val;
                                    self.next_val += 1;
                                    self.blocks[cond_bb].insts.push(SsaInst {
                                        id: sel_id,
                                        ty: phi.ty.clone(),
                                        op: SsaOp::Select {
                                            cond,
                                            then_val: delta,
                                            else_val: zero_id,
                                        },
                                        span: sp,
                                    });
                                    SsaOp::BinOp {
                                        op: BinOp::WrapAdd,
                                        lhs: else_val,
                                        rhs: sel_id,
                                    }
                                } else {
                                    SsaOp::Select {
                                        cond,
                                        then_val,
                                        else_val,
                                    }
                                }
                            };
                            self.blocks[cond_bb].insts.push(SsaInst {
                                id: phi.id,
                                ty: phi.ty,
                                op,
                                span: sp,
                            });
                        }
                    }
                    self.blocks[cond_bb].insts.extend(merge_insts);
                    self.blocks[cond_bb].term = merge_term;

                    // Redirect any successor Phi incoming edge referencing `merge_bb` -> `cond_bb`
                    for bb in &mut self.blocks {
                        for phi in &mut bb.phis {
                            for (p, _) in &mut phi.incoming {
                                if *p == merge_bb {
                                    *p = cond_bb;
                                }
                            }
                        }
                    }
                    self.blocks[then_bb].term = Terminator::Unreachable;
                    self.blocks[else_bb].term = Terminator::Unreachable;
                    self.blocks[merge_bb].term = Terminator::Unreachable;
                    self.rebuild_cfg_edges();
                    self.compute_dominators();
                    self.stats.branches_pruned += 1;
                    changed = true;
                    break;
                }

                // Case 2a: Triangle `cond_bb -> then_bb -> else_bb` (and `cond_bb -> else_bb`)
                let tri_then = matches!(self.blocks[then_bb].term, Terminator::Jump(m) if m == else_bb)
                    && self.blocks[then_bb].preds == [cond_bb]
                    && self.blocks[then_bb].phis.is_empty()
                    && self.blocks[else_bb].preds.len() == 2
                    && self.blocks[else_bb].preds.contains(&cond_bb)
                    && self.blocks[else_bb].preds.contains(&then_bb)
                    && self.blocks[then_bb].insts.len() <= 8
                    && can_predicate(&self.blocks[then_bb], &self.proven_ops);

                if tri_then {
                    let merge_bb = else_bb;
                    let then_insts = self.take_predicated_arm(then_bb, cond, true);
                    let merge_phis = std::mem::take(&mut self.blocks[merge_bb].phis);
                    let merge_insts = std::mem::take(&mut self.blocks[merge_bb].insts);
                    let merge_term = self.blocks[merge_bb].term;

                    let sp = self.blocks[cond_bb]
                        .insts
                        .last()
                        .map(|i| i.span)
                        .unwrap_or_default();
                    self.blocks[cond_bb].insts.extend(then_insts);
                    for phi in merge_phis {
                        let tv = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == then_bb)
                            .map(|(_, v)| *v);
                        let ev = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == cond_bb)
                            .map(|(_, v)| *v);
                        if let (Some(then_val), Some(else_val)) = (tv, ev) {
                            let op = if then_val == else_val {
                                SsaOp::Copy(then_val)
                            } else {
                                // Break loop-carried reduction dependency:
                                // `select(cond, acc +% delta, acc)` -> `acc +% select(cond, delta, 0)`
                                // so ARM64/x86_64 CSEL/CMOV and LLVM vectorizers keep the accumulator
                                // update single-cycle independent of the predicate!
                                let split = self.blocks[cond_bb].insts.iter().rev().find_map(|i| {
                                    if i.id == then_val
                                        && matches!(phi.ty, SsaType::U64 | SsaType::I64)
                                    {
                                        if let SsaOp::BinOp {
                                            op: BinOp::WrapAdd,
                                            lhs,
                                            rhs,
                                        } = i.op
                                        {
                                            if lhs == else_val {
                                                return Some(rhs);
                                            }
                                            if rhs == else_val {
                                                return Some(lhs);
                                            }
                                        }
                                    }
                                    None
                                });
                                if let Some(delta) = split {
                                    let zero_id = self.next_val;
                                    self.next_val += 1;
                                    self.blocks[cond_bb].insts.push(SsaInst {
                                        id: zero_id,
                                        ty: phi.ty.clone(),
                                        op: SsaOp::ConstInt(0),
                                        span: sp,
                                    });
                                    let sel_id = self.next_val;
                                    self.next_val += 1;
                                    self.blocks[cond_bb].insts.push(SsaInst {
                                        id: sel_id,
                                        ty: phi.ty.clone(),
                                        op: SsaOp::Select {
                                            cond,
                                            then_val: delta,
                                            else_val: zero_id,
                                        },
                                        span: sp,
                                    });
                                    SsaOp::BinOp {
                                        op: BinOp::WrapAdd,
                                        lhs: else_val,
                                        rhs: sel_id,
                                    }
                                } else {
                                    SsaOp::Select {
                                        cond,
                                        then_val,
                                        else_val,
                                    }
                                }
                            };
                            self.blocks[cond_bb].insts.push(SsaInst {
                                id: phi.id,
                                ty: phi.ty,
                                op,
                                span: sp,
                            });
                        }
                    }
                    self.blocks[cond_bb].insts.extend(merge_insts);
                    self.blocks[cond_bb].term = merge_term;

                    for bb in &mut self.blocks {
                        for phi in &mut bb.phis {
                            for (p, _) in &mut phi.incoming {
                                if *p == merge_bb {
                                    *p = cond_bb;
                                }
                            }
                        }
                    }
                    self.blocks[then_bb].term = Terminator::Unreachable;
                    self.blocks[merge_bb].term = Terminator::Unreachable;
                    self.rebuild_cfg_edges();
                    self.compute_dominators();
                    self.stats.branches_pruned += 1;
                    changed = true;
                    break;
                }
            }
            if !changed {
                break;
            }
        }
    }

    // ========================================================================
    // PASS 5c: HARDWARE IEEE 802.3 CRC32 LOOP-IDIOM RECOGNITION (`CRC32B`)
    // ========================================================================

    /// Recognize canonical 8-iteration IEEE 802.3 (`0xEDB88320`) bitwise CRC32 loops
    /// on provably 32-bit values and replace them with a single `SsaOp::Crc32Byte`!
    pub fn recognize_crc32_idioms(&mut self) {
        const IEEE_POLY: i128 = 0xEDB8_8320;
        // Avoid constructing an instruction index for unrelated functions.
        if !self
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .any(|i| matches!(i.op, SsaOp::ConstInt(IEEE_POLY)))
        {
            return;
        }
        let rpo = self.compute_rpo();

        let mut inst_map: HashMap<ValueId, SsaOp> = HashMap::new();
        let mut phi_map: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        for &bid in &rpo {
            for p in &self.blocks[bid].phis {
                phi_map.insert(p.id, p.incoming.iter().map(|(_, v)| *v).collect());
            }
            for inst in &self.blocks[bid].insts {
                inst_map.insert(inst.id, inst.op.clone());
                if let SsaOp::ConstInt(c) = inst.op {
                    const_ints.insert(inst.id, c);
                }
            }
        }

        // Greatest-fixpoint proof that a value is strictly <= 0xFFFF_FFFF (upper 32 bits == 0)
        fn is_u32_bounded(
            v: ValueId,
            inst_map: &HashMap<ValueId, SsaOp>,
            phi_map: &HashMap<ValueId, Vec<ValueId>>,
            const_ints: &HashMap<ValueId, i128>,
            crc_loop_phi: ValueId,
            visiting: &mut BTreeSet<ValueId>,
        ) -> bool {
            if v == crc_loop_phi {
                return true;
            }
            if !visiting.insert(v) {
                return true; // cycle fixed-point assumption
            }
            let res = if let Some(&c) = const_ints.get(&v) {
                (0..=0xFFFF_FFFFi128).contains(&c)
            } else if let Some(incomings) = phi_map.get(&v) {
                !incomings.is_empty()
                    && incomings.iter().all(|&iv| {
                        is_u32_bounded(iv, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                    })
            } else if let Some(op) = inst_map.get(&v) {
                match op {
                    SsaOp::Copy(s) => {
                        is_u32_bounded(*s, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                    }
                    SsaOp::Crc32Byte { .. } => true,
                    SsaOp::BinOp {
                        op: BinOp::BitAnd,
                        lhs,
                        rhs,
                    } => {
                        is_u32_bounded(*lhs, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                            || is_u32_bounded(
                                *rhs,
                                inst_map,
                                phi_map,
                                const_ints,
                                crc_loop_phi,
                                visiting,
                            )
                    }
                    SsaOp::BinOp {
                        op: BinOp::BitXor | BinOp::BitOr,
                        lhs,
                        rhs,
                    } => {
                        is_u32_bounded(*lhs, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                            && is_u32_bounded(
                                *rhs,
                                inst_map,
                                phi_map,
                                const_ints,
                                crc_loop_phi,
                                visiting,
                            )
                    }
                    SsaOp::BinOp {
                        op: BinOp::Shr,
                        lhs,
                        rhs,
                    } => {
                        const_ints.get(rhs).is_some_and(|&k| k >= 32)
                            || is_u32_bounded(
                                *lhs,
                                inst_map,
                                phi_map,
                                const_ints,
                                crc_loop_phi,
                                visiting,
                            )
                    }
                    SsaOp::Select {
                        then_val, else_val, ..
                    } => {
                        is_u32_bounded(
                            *then_val,
                            inst_map,
                            phi_map,
                            const_ints,
                            crc_loop_phi,
                            visiting,
                        ) && is_u32_bounded(
                            *else_val,
                            inst_map,
                            phi_map,
                            const_ints,
                            crc_loop_phi,
                            visiting,
                        )
                    }
                    _ => false,
                }
            } else {
                false
            };
            visiting.remove(&v);
            res
        }

        let mut rewrites: Vec<(BlockId, BlockId, BlockId, ValueId, ValueId)> = Vec::new();
        for &hdr in &rpo {
            if self.blocks[hdr].preds.len() != 2 || self.blocks[hdr].phis.len() != 2 {
                continue;
            }
            let Terminator::Branch {
                cond,
                then_bb: body,
                else_bb: exit,
            } = self.blocks[hdr].term
            else {
                continue;
            };
            if body == hdr || exit == hdr || body == exit {
                continue;
            }
            if self.blocks[body].preds != [hdr]
                || !self.blocks[body].phis.is_empty()
                || self.blocks[body].term != Terminator::Jump(hdr)
            {
                continue;
            }
            if !self.blocks[hdr].preds.contains(&body) {
                continue;
            }
            let Some(&pre) = self.blocks[hdr].preds.iter().find(|&&p| p != body) else {
                continue;
            };
            let Some(SsaOp::BinOp {
                op: BinOp::Lt,
                lhs: iv_id,
                rhs: lim_id,
            }) = inst_map.get(&cond)
            else {
                continue;
            };
            if const_ints.get(lim_id) != Some(&8) {
                continue;
            }
            let Some(bit_phi) = self.blocks[hdr].phis.iter().find(|p| p.id == *iv_id) else {
                continue;
            };
            let Some(crc_phi) = self.blocks[hdr].phis.iter().find(|p| p.id != *iv_id) else {
                continue;
            };
            let bit_init = bit_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == pre)
                .map(|(_, v)| *v);
            let bit_next = bit_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == body)
                .map(|(_, v)| *v);
            let Some(crc_init) = crc_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == pre)
                .map(|(_, v)| *v)
            else {
                continue;
            };
            let Some(crc_next) = crc_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == body)
                .map(|(_, v)| *v)
            else {
                continue;
            };
            if bit_init.and_then(|v| const_ints.get(&v)) != Some(&0) {
                continue;
            }
            // Verify `bit_next == bit_phi + 1`
            let bit_step_ok = bit_next.is_some_and(|bn| {
                matches!(
                    inst_map.get(&bn),
                    Some(SsaOp::BinOp {
                        op: BinOp::Add | BinOp::WrapAdd,
                        lhs,
                        rhs
                    }) if (*lhs == bit_phi.id && const_ints.get(rhs) == Some(&1))
                        || (*rhs == bit_phi.id && const_ints.get(lhs) == Some(&1))
                )
            });
            if !bit_step_ok {
                continue;
            }
            // Verify no side effects in body and no external uses of body insts or bit_phi
            // The matched bit counter runs from 0 to 8. Other checked
            // operations (including unused results) must keep their traps.
            if self.blocks[body].insts.iter().any(|i| {
                !i.op.is_pure() || (Some(i.id) != bit_next && i.may_overflow(&self.proven_ops))
            }) {
                continue;
            }
            let mut internal_defs: BTreeSet<ValueId> =
                self.blocks[body].insts.iter().map(|i| i.id).collect();
            internal_defs.insert(bit_phi.id);
            let mut leaked = false;
            for &b in &rpo {
                if b == hdr || b == body {
                    continue;
                }
                for p in &self.blocks[b].phis {
                    if p.incoming.iter().any(|(_, v)| internal_defs.contains(v)) {
                        leaked = true;
                    }
                }
                for i in &self.blocks[b].insts {
                    if i.op.operands().iter().any(|v| internal_defs.contains(v)) {
                        leaked = true;
                    }
                }
                match self.blocks[b].term {
                    Terminator::Branch { cond: c, .. } if internal_defs.contains(&c) => {
                        leaked = true
                    }
                    Terminator::Return(Some(v)) if internal_defs.contains(&v) => leaked = true,
                    _ => {}
                }
            }
            if leaked {
                continue;
            }

            // Match `crc_next == select(cond, (crc >> 1) ^ 0xEDB88320, crc >> 1)`
            let Some(SsaOp::Select {
                cond: sc,
                then_val,
                else_val,
            }) = inst_map.get(&crc_next)
            else {
                continue;
            };
            let is_shr1 = |v: ValueId| -> bool {
                matches!(
                    inst_map.get(&v),
                    Some(SsaOp::BinOp {
                        op: BinOp::Shr,
                        lhs,
                        rhs
                    }) if *lhs == crc_phi.id && const_ints.get(rhs) == Some(&1)
                )
            };
            let is_shr1_xor_poly = |v: ValueId| -> bool {
                matches!(
                    inst_map.get(&v),
                    Some(SsaOp::BinOp {
                        op: BinOp::BitXor,
                        lhs,
                        rhs
                    }) if (is_shr1(*lhs) && const_ints.get(rhs) == Some(&IEEE_POLY))
                        || (is_shr1(*rhs) && const_ints.get(lhs) == Some(&IEEE_POLY))
                )
            };
            let is_lsb = |v: ValueId| -> bool {
                matches!(
                    inst_map.get(&v),
                    Some(SsaOp::BinOp {
                        op: BinOp::BitAnd,
                        lhs,
                        rhs
                    }) if (*lhs == crc_phi.id && const_ints.get(rhs) == Some(&1))
                        || (*rhs == crc_phi.id && const_ints.get(lhs) == Some(&1))
                )
            };
            let crc_step_ok = match inst_map.get(sc) {
                Some(SsaOp::BinOp {
                    op: BinOp::Ne,
                    lhs,
                    rhs,
                }) if (is_lsb(*lhs) && const_ints.get(rhs) == Some(&0))
                    || (is_lsb(*rhs) && const_ints.get(lhs) == Some(&0)) =>
                {
                    is_shr1_xor_poly(*then_val) && is_shr1(*else_val)
                }
                Some(SsaOp::BinOp {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                }) if (is_lsb(*lhs) && const_ints.get(rhs) == Some(&1))
                    || (is_lsb(*rhs) && const_ints.get(lhs) == Some(&1)) =>
                {
                    is_shr1_xor_poly(*then_val) && is_shr1(*else_val)
                }
                Some(SsaOp::BinOp {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                }) if (is_lsb(*lhs) && const_ints.get(rhs) == Some(&0))
                    || (is_lsb(*rhs) && const_ints.get(lhs) == Some(&0)) =>
                {
                    is_shr1(*then_val) && is_shr1_xor_poly(*else_val)
                }
                _ => false,
            };
            if !crc_step_ok {
                continue;
            }
            // Soundness: `crc_init` must fit in 32 bits so hardware `CRC32B` is bit-identical!
            let mut visiting = BTreeSet::new();
            if !is_u32_bounded(
                crc_init,
                &inst_map,
                &phi_map,
                &const_ints,
                crc_phi.id,
                &mut visiting,
            ) {
                continue;
            }
            rewrites.push((hdr, body, exit, crc_phi.id, crc_init));
        }

        if !rewrites.is_empty() {
            for (hdr, body, exit, out_id, crc_init) in rewrites {
                let sp = self.blocks[hdr]
                    .insts
                    .first()
                    .map(|i| i.span)
                    .unwrap_or_default();
                self.blocks[hdr].phis.clear();
                self.blocks[hdr].insts = vec![SsaInst {
                    id: out_id,
                    ty: SsaType::U64,
                    op: SsaOp::Crc32Byte { val: crc_init },
                    span: sp,
                }];
                self.blocks[hdr].term = Terminator::Jump(exit);
                self.blocks[body].phis.clear();
                self.blocks[body].insts.clear();
                self.blocks[body].term = Terminator::Unreachable;
            }
            self.rebuild_cfg_edges();
            self.compute_dominators();
        }
    }

    /// Eliminate direct self-recursive tail calls in Full-SSA by splitting the entry block
    /// in place (keeping `self.entry == 0` for backend fallthrough & LLVM entry-alloca rules)
    /// into a preheader (`Param`/`Alloca`) jumping to a loop header with parameter `PhiNode`s.
    /// Converts arbitrary tail recursion into O(1)-stack SSA loops across LLVM, ARM64, x86_64,
    /// and WebAssembly 1.0!
    pub fn eliminate_self_tail_calls(&mut self) -> bool {
        if self.worker_kind.is_some()
            || self.params.is_empty()
            || self.param_modes.contains(&ParamMode::Mut)
            || self.blocks.is_empty()
            || !self.blocks[self.entry].phis.is_empty()
            || !self.blocks[self.entry].preds.is_empty()
        {
            return false;
        }
        let val_tys = self.value_types_map();
        let mut alloca_ids: BTreeSet<ValueId> = BTreeSet::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if matches!(inst.op, SsaOp::Alloca(_)) {
                    alloca_ids.insert(inst.id);
                }
            }
        }

        // Collect all blocks ending in a direct self tail call with matching parameter types.
        let mut tco_sites: Vec<(BlockId, Vec<ValueId>)> = Vec::new();
        for bb in &self.blocks {
            let Some(last) = bb.insts.last() else {
                continue;
            };
            let SsaOp::Call { callee, args, .. } = &last.op else {
                continue;
            };
            if callee != &self.name || args.len() != self.params.len() {
                continue;
            }
            if args
                .iter()
                .any(|(m, v)| *m == ParamMode::Mut || alloca_ids.contains(v))
            {
                continue;
            }
            let ret_matches = match bb.term {
                Terminator::Return(Some(rv)) => rv == last.id,
                Terminator::Return(None) => self.ret_ty == SsaType::Unit,
                _ => false,
            };
            if !ret_matches {
                continue;
            }
            let tys_match = args
                .iter()
                .zip(self.params.iter())
                .all(|((_, av), (_, pty, _))| val_tys.get(av) == Some(pty));
            if !tys_match {
                continue;
            }
            tco_sites.push((bb.id, args.iter().map(|(_, v)| *v).collect()));
        }
        if tco_sites.is_empty() {
            return false;
        }

        // Split `self.entry` (index 0) in place:
        //   - `entry` keeps ONLY `Param`/`Alloca` insts and jumps to `loop_hdr`.
        //   - `loop_hdr` (appended at `self.blocks.len()`) receives the remaining entry insts,
        //     original entry terminator, and one `PhiNode` per parameter.
        let entry_id = self.entry;
        let loop_hdr_id = self.blocks.len();

        let old_entry_insts = std::mem::take(&mut self.blocks[entry_id].insts);
        let old_entry_term = self.blocks[entry_id].term;
        let mut preheader_insts = Vec::new();
        let mut hdr_insts = Vec::new();
        for inst in old_entry_insts {
            if matches!(
                inst.op,
                SsaOp::Param(..) | SsaOp::ParamPtr(..) | SsaOp::Alloca(_)
            ) {
                preheader_insts.push(inst);
            } else {
                hdr_insts.push(inst);
            }
        }
        self.blocks[entry_id].insts = preheader_insts;
        self.blocks[entry_id].term = Terminator::Jump(loop_hdr_id);

        // Allocate parameter Phis and remap table (`param_vid -> phi_id`).
        let mut param_remap: HashMap<ValueId, ValueId> = HashMap::new();
        let mut hdr_phis = Vec::with_capacity(self.params.len());
        for (pname, pty, pvid) in &self.params {
            let pid = self.next_val;
            self.next_val += 1;
            param_remap.insert(*pvid, pid);
            hdr_phis.push(PhiNode {
                id: pid,
                var_name: pname.clone(),
                ty: pty.clone(),
                incoming: vec![(entry_id, *pvid)],
            });
        }

        // Remap any existing Phi predecessors pointing to `entry_id` -> `loop_hdr_id`,
        // and rewrite uses of original `param_vid` -> `phi_id` across all body blocks.
        let mut loop_hdr = BasicBlock {
            id: loop_hdr_id,
            label: format!("{}_tco_hdr", self.name),
            phis: hdr_phis,
            insts: hdr_insts,
            term: old_entry_term,
            preds: Vec::new(),
            succs: Vec::new(),
        };
        for inst in &mut loop_hdr.insts {
            inst.op.remap_operands(&param_remap);
        }
        match &mut loop_hdr.term {
            Terminator::Branch { cond, .. } => {
                if let Some(&mapped) = param_remap.get(cond) {
                    *cond = mapped;
                }
            }
            Terminator::Return(Some(v)) => {
                if let Some(&mapped) = param_remap.get(v) {
                    *v = mapped;
                }
            }
            _ => {}
        }
        self.blocks.push(loop_hdr);

        for bb in &mut self.blocks {
            if bb.id == entry_id || bb.id == loop_hdr_id {
                continue;
            }
            for phi in &mut bb.phis {
                for (p, v) in &mut phi.incoming {
                    if *p == entry_id {
                        *p = loop_hdr_id;
                    }
                    if let Some(&mapped) = param_remap.get(v) {
                        *v = mapped;
                    }
                }
            }
            for inst in &mut bb.insts {
                inst.op.remap_operands(&param_remap);
            }
            match &mut bb.term {
                Terminator::Branch { cond, .. } => {
                    if let Some(&mapped) = param_remap.get(cond) {
                        *cond = mapped;
                    }
                }
                Terminator::Return(Some(v)) => {
                    if let Some(&mapped) = param_remap.get(v) {
                        *v = mapped;
                    }
                }
                _ => {}
            }
        }

        // Wire each tail-call block to jump to `loop_hdr_id` and supply Phi incoming edges.
        for (orig_bb, args) in tco_sites {
            let site_bb = if orig_bb == entry_id {
                loop_hdr_id
            } else {
                orig_bb
            };
            self.blocks[site_bb].insts.pop();
            self.blocks[site_bb].term = Terminator::Jump(loop_hdr_id);
            for (i, av) in args.into_iter().enumerate() {
                let mapped = param_remap.get(&av).copied().unwrap_or(av);
                self.blocks[loop_hdr_id].phis[i]
                    .incoming
                    .push((site_bb, mapped));
            }
        }

        self.rebuild_cfg_edges();
        self.compute_dominators();
        self.compute_dominance_frontiers();
        self.modified = true;
        true
    }

    /// Merge trivial linear jump chains `A -> B` (`B.preds == [A]` and `B.phis.is_empty()`)
    /// so single-block loops become tighter and unlock 4× loop unrolling!
    pub fn merge_linear_blocks(&mut self) {
        loop {
            let mut merged = false;
            let rpo = self.compute_rpo();
            for &a in &rpo {
                let Terminator::Jump(b) = self.blocks[a].term else {
                    continue;
                };
                if a == b || b == self.entry {
                    continue;
                }
                if self.blocks[b].preds == [a] && self.blocks[b].phis.is_empty() {
                    let b_insts = std::mem::take(&mut self.blocks[b].insts);
                    let b_term = self.blocks[b].term;
                    self.blocks[a].insts.extend(b_insts);
                    self.blocks[a].term = b_term;
                    self.blocks[b].term = Terminator::Unreachable;
                    for bb in &mut self.blocks {
                        for phi in &mut bb.phis {
                            for (p, _) in &mut phi.incoming {
                                if *p == b {
                                    *p = a;
                                }
                            }
                        }
                    }
                    self.rebuild_cfg_edges();
                    self.compute_dominators();
                    merged = true;
                    break;
                }
            }
            if !merged {
                break;
            }
        }
    }
}
