use super::alias::{VecAliases, VecUse, vec_use};
use super::*;

pub(super) type NaturalLoop = (BlockId, BlockId, BTreeSet<BlockId>);

/// The value `n` has once it is held in a register of type `ty`.
pub(super) fn wrap_int(ty: &SsaType, n: i128) -> i128 {
    match ty {
        SsaType::U64 => n as u64 as i128,
        SsaType::I64 => n as i64 as i128,
        _ => n,
    }
}

impl SsaInst {
    /// An integer exception is observable even when the result is unused.
    pub fn may_overflow(&self) -> bool {
        matches!(self.ty, SsaType::U64 | SsaType::I64)
            && matches!(
                self.op,
                SsaOp::BinOp {
                    op: BinOp::Add | BinOp::Sub | BinOp::Mul,
                    ..
                }
            )
    }
}

impl SsaOp {
    /// The `str` whose length this reads.
    pub(super) fn text_len(&self) -> Option<ValueId> {
        match self {
            SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_len" => Some(args[0].1),
            _ => None,
        }
    }
}

impl SsaFn {
    /// No part of the language changes a `str`, but C code could.
    pub(super) fn texts_are_fixed(&self) -> bool {
        let mut insts = self.blocks.iter().flat_map(|bb| &bb.insts);
        !insts.any(|inst| matches!(inst.op, SsaOp::ExternCall { .. }))
    }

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

    // ========================================================================
    // UNIFIED SSA OPTIMIZATION PIPELINE
    // ========================================================================

    pub(crate) fn run_pipeline(&mut self) {
        self.optimize_ssa(false);
    }

    /// Safe middle-end SSA optimization pipeline for `Full-SSA` functions (structs, Vec, Map,
    /// strings, extern calls, concurrency). Preserves all side-effecting ops, traps, and
    /// signed/unsigned/aggregate types while running SCCP, GVN, LICM, and CopyProp+DCE.
    pub(crate) fn run_full_ssa_pipeline(&mut self) {
        if self.dom_frontiers.len() != self.blocks.len() {
            self.rebuild_cfg_edges();
            self.compute_dominators();
            self.compute_dominance_frontiers();
        }
        self.optimize_ssa(true);
    }

    pub(super) fn verify_after(&self, stage: &str) {
        if cfg!(any(debug_assertions, test))
            && self.is_full_ssa
            && let Err(err) = self.verify_ssa()
        {
            panic!("invalid SSA in `{}` after {stage}: {err}", self.name);
        }
    }

    fn optimize_ssa(&mut self, convert_diamonds: bool) {
        let progress = |s: &SsaOptStats| {
            (
                s.constants_folded,
                s.branches_pruned,
                s.gvn_eliminated,
                s.licm_hoisted,
                s.bounds_elided,
                s.dce_removed,
            )
        };
        self.reuse_map_lookups();
        for _round in 0..2 {
            let before = progress(&self.stats);
            self.run_sccp();
            self.verify_after("run_sccp");
            self.run_gvn();
            self.verify_after("run_gvn");
            self.run_value_range_propagation();
            self.verify_after("run_value_range_propagation");
            if self.blocks.len() > 1 {
                // These three passes only rewrite instructions. The CFG and its
                // loops are identical until diamond conversion or the next SCCP.
                let loops = self.detect_natural_loops();
                if !loops.is_empty() {
                    self.run_licm(&loops);
                    self.verify_after("run_licm");
                    self.elide_vector_checks(&loops, true);
                    self.verify_after("elide_vector_checks");
                    self.hoist_checks(&loops);
                    self.verify_after("hoist_checks");
                }
                if convert_diamonds {
                    self.if_convert_diamonds();
                    self.verify_after("if_convert_diamonds");
                }
            }
            self.run_copy_prop_and_dce();
            self.verify_after("run_copy_prop_and_dce");
            if progress(&self.stats) == before {
                break;
            }
            self.modified = true;
        }
    }

    /// `if m.has(k) { m[k] }` and `m[k] += 1` look `k` up once. An entry keeps its place until
    /// something can change a map, and a write to an entry that is there moves nothing.
    fn reuse_map_lookups(&mut self) {
        #[derive(Clone, Copy, PartialEq)]
        struct Place {
            at: ValueId,
            /// An `assert` or a branch has shown that the entry is there.
            present: bool,
        }
        type Places = BTreeMap<(ValueId, ValueId), Place>;
        let is_lookup = |callee: &str| matches!(callee, "axiom_map_at" | "axiom_smap_at");
        let is_set = |callee: &str| matches!(callee, "axiom_map_set" | "axiom_smap_set");
        let (mut lookups, mut sets) = (0, 0);
        for inst in self.blocks.iter().flat_map(|bb| &bb.insts) {
            if let SsaOp::RuntimeCall { callee, .. } = &inst.op {
                lookups += usize::from(is_lookup(callee));
                sets += usize::from(is_set(callee));
            }
        }
        if lookups == 0 || lookups + sets < 2 {
            return;
        }
        let mut ends: Vec<Option<Places>> = vec![None; self.blocks.len()];
        // The place that a later lookup of the same key found again, or that a condition tests.
        let mut same: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for id in self.compute_rpo() {
            let found = match *self.blocks[id].preds {
                [pred] => match self.blocks[pred].term {
                    Terminator::Branch {
                        cond,
                        then_bb,
                        else_bb,
                    } if then_bb == id && else_bb != id => same.get(&cond).copied(),
                    _ => None,
                },
                _ => None,
            };
            let bb = &mut self.blocks[id];
            // What all ways into the block have found. The end of a loop is not known yet.
            let mut ways = bb.preds.iter().map(|&pred| ends[pred].as_ref());
            let mut places = ways.next().flatten().cloned().unwrap_or_default();
            for way in ways {
                places.retain(|key, place| {
                    let other = way.and_then(|way| way.get(key));
                    place.present &= other.is_some_and(|other| other.present);
                    other.is_some_and(|other| other.at == place.at)
                });
            }
            for place in places.values_mut() {
                place.present |= Some(place.at) == found;
            }
            for inst in &mut bb.insts {
                match &inst.op {
                    SsaOp::RuntimeCall { callee, args } if is_lookup(callee) => {
                        let key = (args[0].1, args[1].1);
                        if let Some(place) = places.get(&key) {
                            same.insert(inst.id, place.at);
                            inst.op = SsaOp::Copy(place.at);
                        } else {
                            let (at, present) = (inst.id, false);
                            places.insert(key, Place { at, present });
                        }
                    }
                    SsaOp::RuntimeCall { callee, args }
                        if is_set(callee)
                            && places
                                .get(&(args[0].1, args[1].1))
                                .is_some_and(|place| place.present) =>
                    {
                        inst.op = SsaOp::Store {
                            ptr: places[&(args[0].1, args[1].1)].at,
                            val: args[2].1,
                        };
                    }
                    SsaOp::IntToBool(at) => {
                        same.insert(inst.id, same.get(at).copied().unwrap_or(*at));
                    }
                    SsaOp::Assert { cond, .. } => {
                        let at = same.get(cond);
                        if let Some(place) = places.values_mut().find(|p| Some(&p.at) == at)
                            && std::mem::replace(&mut place.present, true)
                        {
                            inst.op = SsaOp::ConstUnit;
                        }
                    }
                    // A store writes to a slot or to a value, and moves no entry. A division
                    // changes nothing either; its fault stays where it is.
                    SsaOp::Load { .. }
                    | SsaOp::Store { .. }
                    | SsaOp::Alloca(_)
                    | SsaOp::FieldAddr { .. }
                    | SsaOp::BinOp { .. } => {}
                    op if op.is_pure() => {}
                    _ => places.clear(),
                }
            }
            ends[id] = Some(places);
        }
    }

    pub(super) fn value_types(&self) -> impl Iterator<Item = (ValueId, &SsaType)> {
        let params = self.params.iter().map(|(_, ty, id)| (*id, ty));
        params.chain(self.blocks.iter().flat_map(|bb| {
            bb.phis
                .iter()
                .map(|p| (p.id, &p.ty))
                .chain(bb.insts.iter().map(|i| (i.id, &i.ty)))
        }))
    }

    pub(super) fn value_types_map(&self) -> Vec<Option<&SsaType>> {
        let mut types = vec![None; self.next_val];
        for (id, ty) in self.value_types() {
            types[id] = Some(ty);
        }
        types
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
        let mut lat = vec![Lat::Top; self.next_val];
        let types = self.value_types_map();
        let eval_inst = |inst: &SsaInst, lat: &[Lat]| -> Lat {
            let get = |v: ValueId| lat[v].clone();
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
                            // A `u64` that meets an `i64` is an `i64`.
                            let signed = [*lhs, *rhs]
                                .iter()
                                .any(|&v| types[v] == Some(&SsaType::I64));
                            let ty = if signed { SsaType::I64 } else { SsaType::U64 };
                            let wrap = |n: i128| wrap_int(&ty, n);
                            let (x, y) = (wrap(x), wrap(y));
                            let exact = |r: Option<i128>| match r {
                                Some(r) if wrap(r) == r => Lat::Int(r),
                                _ => Lat::Overdefined,
                            };
                            let folded = match op {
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
                            };
                            match folded {
                                Lat::Int(n) => Lat::Int(wrap_int(&inst.ty, n)),
                                other => other,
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

        let mut exec_edges: BTreeSet<(BlockId, BlockId)> = BTreeSet::new();
        let mut exec_blocks = Vec::new();
        let mut cfg_wl: VecDeque<BlockId> = VecDeque::new();
        let mut in_cfg_wl: Vec<bool> = Vec::new();
        let mut ssa_wl = Vec::new();

        // A flat chain per definition avoids one allocation per used value.
        // Prepend blocks in reverse so worklist order stays deterministic.
        let mut first_use = Vec::new();
        let mut uses: Vec<(BlockId, usize)> = Vec::new();
        if !linear {
            first_use.resize(self.next_val, usize::MAX);
            uses.reserve(self.next_val);
            for bb in self.blocks.iter().rev() {
                let mut add_use = |v: ValueId, bid: BlockId| {
                    let head = first_use[v];
                    if head == usize::MAX || uses[head].0 != bid {
                        first_use[v] = uses.len();
                        uses.push((bid, head));
                    }
                };
                for phi in &bb.phis {
                    for &(_, v) in &phi.incoming {
                        add_use(v, bb.id);
                    }
                }
                for inst in &bb.insts {
                    inst.op.visit_operands(|v| add_use(v, bb.id));
                }
                if let Terminator::Branch { cond, .. } = bb.term {
                    add_use(cond, bb.id);
                }
            }
            exec_blocks.resize(self.blocks.len(), false);
            in_cfg_wl.resize(self.blocks.len(), false);
            exec_blocks[self.entry] = true;
            cfg_wl.push_back(self.entry);
            in_cfg_wl[self.entry] = true;
        } else {
            // Straight-line SSA is already in definition order.
            for inst in &self.blocks[self.entry].insts {
                lat[inst.id] = eval_inst(inst, &lat);
            }
        }

        let mut iter_guard = 0usize;
        loop {
            // Batch changed values so a long block is not rescanned once per
            // instruction. Each live user block enters the next batch once.
            if cfg_wl.is_empty() {
                for v in ssa_wl.drain(..) {
                    let mut next = first_use[v];
                    while let Some(&(ub, tail)) = uses.get(next) {
                        if exec_blocks[ub] && !in_cfg_wl[ub] {
                            in_cfg_wl[ub] = true;
                            cfg_wl.push_back(ub);
                        }
                        next = tail;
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
                        let vl = lat[v].clone();
                        acc = meet(&acc, &vl);
                    }
                }
                if acc != lat[phi.id] {
                    lat[phi.id] = acc;
                    ssa_wl.push(phi.id);
                }
            }

            // Evaluate instructions
            for inst in &self.blocks[b_id].insts {
                let nv = eval_inst(inst, &lat);
                if nv != lat[inst.id] {
                    lat[inst.id] = nv;
                    ssa_wl.push(inst.id);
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
                } => match lat.get(cond) {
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
            if !linear && !exec_blocks[bb.id] {
                continue;
            }
            for inst in &mut bb.insts {
                if matches!(inst.op, SsaOp::Assert { cond, .. } if lat[cond] == Lat::Bool(true)) {
                    inst.op = SsaOp::ConstUnit;
                    self.stats.constants_folded += 1;
                }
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
                    match lat.get(inst.id) {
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
                && let Some(Lat::Bool(b)) = lat.get(cond)
            {
                bb.term = Terminator::Jump(if *b { then_bb } else { else_bb });
                self.stats.branches_pruned += 1;
                cfg_changed = true;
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
    // PASS 2b: UNSIGNED VALUE-RANGE PROPAGATION (VRP) & POW2 STRENGTH REDUCTION
    // ========================================================================

    pub(super) fn reduce_pow2_divisions(&mut self) {
        let mut constants = vec![None; self.next_val];
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::ConstInt(n) = inst.op
                    && inst.ty == SsaType::U64
                {
                    constants[inst.id] = u64::try_from(n).ok().filter(|c| c.is_power_of_two());
                }
            }
        }

        let reduce = |inst: &SsaInst| {
            if inst.ty != SsaType::U64 {
                return None;
            }
            match inst.op {
                SsaOp::BinOp {
                    op: BinOp::Mod,
                    lhs,
                    rhs,
                } => Some((BinOp::BitAnd, lhs, constants[rhs]? - 1)),
                SsaOp::BinOp {
                    op: BinOp::Div,
                    lhs,
                    rhs,
                } => Some((BinOp::Shr, lhs, u64::from(constants[rhs]?.trailing_zeros()))),
                _ => None,
            }
        };
        for bb in &mut self.blocks {
            let extra = bb.insts.iter().filter_map(reduce).count();
            if extra == 0 {
                continue;
            }
            let mut new = Vec::with_capacity(bb.insts.len() + extra);
            for mut inst in std::mem::take(&mut bb.insts) {
                if let Some((op, lhs, n)) = reduce(&inst) {
                    let rhs = self.next_val;
                    self.next_val += 1;
                    new.push(SsaInst {
                        id: rhs,
                        ty: SsaType::U64,
                        op: SsaOp::ConstInt(n as i128),
                        span: inst.span,
                    });
                    inst.op = SsaOp::BinOp { op, lhs, rhs };
                }
                new.push(inst);
            }
            bb.insts = new;
            self.stats.constants_folded += extra;
        }
    }

    // ========================================================================
    // PASS 3: NATURAL LOOP DETECTION & LOOP-INVARIANT CODE MOTION (LICM)
    // ========================================================================

    /// Every loop with one entry edge, as `(preheader, header, body)`. All the back edges of a
    /// header belong to one loop.
    pub fn detect_natural_loops(&self) -> Vec<(BlockId, BlockId, BTreeSet<BlockId>)> {
        let mut latches: BTreeMap<BlockId, Vec<BlockId>> = BTreeMap::new();
        for bb in &self.blocks {
            for &succ in &bb.succs {
                if self.dominates(succ, bb.id) {
                    latches.entry(succ).or_default().push(bb.id);
                }
            }
        }
        let mut loops = Vec::new();
        for (header, latches) in latches {
            let last_latch = latches.iter().copied().max();
            let mut body = BTreeSet::from([header]);
            let mut stack = latches;
            while let Some(cur) = stack.pop() {
                if body.insert(cur) {
                    stack.extend(&self.blocks[cur].preds);
                }
            }
            let mut outside = self.blocks[header]
                .preds
                .iter()
                .copied()
                .filter(|p| !body.contains(p));
            if let (Some(preheader), None) = (outside.next(), outside.next()) {
                loops.push((last_latch, (preheader, header, body)));
            }
        }
        loops.sort_by_key(|(last_latch, _)| *last_latch);
        loops.into_iter().map(|(_, found)| found).collect()
    }

    fn run_licm(&mut self, loops: &[NaturalLoop]) {
        for &(preheader, header, ref loop_blocks) in loops {
            if matches!(self.blocks[preheader].term, Terminator::Unreachable)
                || self.blocks[preheader]
                    .insts
                    .last()
                    .is_some_and(|i| matches!(i.op, SsaOp::Trap))
            {
                continue;
            }
            // A length can only leave the loop if nothing in the loop changes it.
            let mut fixed_vecs: HashSet<ValueId> = HashSet::new();
            let direct_entry = self.blocks[preheader].succs == [header];
            if !self.is_full_ssa || direct_entry {
                let insts = || loop_blocks.iter().flat_map(|&lb| &self.blocks[lb].insts);
                fixed_vecs.extend(insts().filter_map(|i| match i.op {
                    SsaOp::VecLen { vec_val, .. } => Some(vec_val),
                    _ => None,
                }));
                if !fixed_vecs.is_empty() {
                    let aliases = VecAliases::new(self);
                    fixed_vecs.retain(|&vec| !insts().any(|i| aliases.may_resize(&i.op, vec)));
                }
            }

            // The blocks that every turn runs before it can end or leave the loop.
            let mut every_turn: BTreeSet<BlockId> = BTreeSet::new();
            let reads_text = |&lb: &BlockId| {
                (self.blocks[lb].insts.iter()).any(|inst| inst.op.text_len().is_some())
            };
            if direct_entry && loop_blocks.iter().any(reads_text) && self.texts_are_fixed() {
                let ends: Vec<BlockId> = (loop_blocks.iter().copied())
                    .filter(|&lb| {
                        let bb = &self.blocks[lb];
                        bb.succs.is_empty()
                            || (bb.succs.iter())
                                .any(|succ| *succ == header || !loop_blocks.contains(succ))
                    })
                    .collect();
                every_turn.extend(
                    (loop_blocks.iter().copied())
                        .filter(|&lb| ends.iter().all(|&end| self.dominates(lb, end))),
                );
            }

            loop {
                let mut loop_defs: BTreeSet<ValueId> = BTreeSet::new();
                for &lb in loop_blocks {
                    for phi in &self.blocks[lb].phis {
                        loop_defs.insert(phi.id);
                    }
                    for inst in &self.blocks[lb].insts {
                        loop_defs.insert(inst.id);
                    }
                }

                let mut hoisted_any = false;
                for &lb in loop_blocks {
                    if lb == header && !direct_entry {
                        continue;
                    }
                    let mut keep = Vec::with_capacity(self.blocks[lb].insts.len());
                    let old = std::mem::take(&mut self.blocks[lb].insts);
                    for inst in old {
                        let safe_op = match &inst.op {
                            // A full-SSA handle may only be valid on the path that uses it.
                            SsaOp::VecLen { vec_val, .. } => {
                                (!self.is_full_ssa || lb == header) && fixed_vecs.contains(vec_val)
                            }
                            op if op.text_len().is_some() => every_turn.contains(&lb),
                            _ if lb == header => false,
                            SsaOp::ConstStr(_) if self.is_full_ssa => false,
                            other => other.is_hoistable_pure() && !inst.may_overflow(),
                        };
                        let nontrivial = !matches!(
                            inst.op,
                            SsaOp::ConstInt(_)
                                | SsaOp::ConstFloat(_)
                                | SsaOp::ConstBool(_)
                                | SsaOp::ConstStr(_)
                                | SsaOp::Copy(_)
                        );
                        let mut all_ops_outside = true;
                        inst.op
                            .visit_operands(|op| all_ops_outside &= !loop_defs.contains(&op));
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

    fn elide_vector_checks(&mut self, loops: &[NaturalLoop], check_bounds: bool) {
        if loops.is_empty() {
            return;
        }
        let mut bounds = false;
        let mut pushes = false;
        for inst in self.blocks.iter().flat_map(|bb| &bb.insts) {
            match &inst.op {
                SsaOp::VecGet {
                    unchecked: false, ..
                }
                | SsaOp::VecSet {
                    unchecked: false, ..
                } if check_bounds => bounds = true,
                SsaOp::MethodCall { method, .. } if method == "push" => pushes = true,
                _ => continue,
            }
            if pushes && (bounds || !check_bounds) {
                break;
            }
        }
        if !bounds && !pushes {
            return;
        }

        // SSA ids are dense. Bounds elision only changes unchecked flags,
        // so positions survive until capacity elision inserts length stores.
        let mut defs = vec![None; self.next_val];
        for bb in &self.blocks {
            for (idx, inst) in bb.insts.iter().enumerate() {
                defs[inst.id] = Some((bb.id, idx));
            }
        }
        if bounds {
            self.run_ssa_bounds_elision(loops, &defs);
        }
        if pushes {
            self.elide_capacity_checks(loops, &defs);
        }
    }

    fn run_ssa_bounds_elision(&mut self, loops: &[NaturalLoop], defs: &[Option<(BlockId, usize)>]) {
        let mut aliases = None;
        for natural_loop @ &(_, header, ref loop_blocks) in loops {
            let definition = |v: &ValueId| {
                let (bb, idx) = defs[*v]?;
                Some(&self.blocks[bb].insts[idx].op)
            };
            // Check header terminator: `br cond` where `cond = Lt(iv_phi, VecLen(v))`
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
                lhs: iv_id,
                rhs: len,
            }) = definition(&cond)
            else {
                continue;
            };
            let Some(&SsaOp::VecLen {
                vec_val: len_vec_val,
                ..
            }) = definition(len)
            else {
                if self.is_full_ssa {
                    self.elide_relational_checks(natural_loop, defs);
                }
                continue;
            };
            // The true edge proves the unsigned index in range on each
            // iteration, regardless of the initial value, stride or wrap.
            let iv_id = *iv_id;
            if !self.blocks[header]
                .phis
                .iter()
                .any(|phi| phi.id == iv_id && phi.ty == SsaType::U64)
                || then_bb == header
            {
                continue;
            }

            // The length must still be right when the loop uses it: nothing after `v.len()` and
            // nothing in the loop may resize `v`.
            let aliases = aliases.get_or_insert_with(|| VecAliases::new(self));
            let resizes = |i: &SsaInst| aliases.may_resize(&i.op, len_vec_val);
            let (len_bb, len_idx) = defs[*len].expect("`len` has a definition");
            let mut resized = self.blocks[len_bb].insts[len_idx..].iter().any(resizes);
            let mut seen = BTreeSet::from([len_bb]);
            let mut work = vec![header];
            work.extend(loop_blocks);
            while let Some(bb) = work.pop().filter(|_| !resized) {
                if seen.insert(bb) {
                    resized = self.blocks[bb].insts.iter().any(resizes);
                    work.extend(&self.blocks[bb].preds);
                }
            }
            if loop_blocks.contains(&len_bb) {
                resized |= self.blocks[len_bb].insts.iter().any(resizes);
            }
            if resized {
                continue;
            }

            for &lb in loop_blocks.iter().filter(|&&lb| lb != header) {
                if !self.dominates(then_bb, lb) {
                    continue;
                }
                for inst in &mut self.blocks[lb].insts {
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
                        } if *vec_val == len_vec_val && *idx == iv_id && !*unchecked => {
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
    pub(crate) fn run_proven_capacity_push_elision(&mut self) {
        if self.blocks.len() <= 1 {
            return;
        }
        if self.idom.len() != self.blocks.len() {
            self.rebuild_cfg_edges();
            self.compute_dominators();
        }
        self.elide_vector_checks(&self.detect_natural_loops(), false);
    }

    fn elide_capacity_checks(&mut self, loops: &[NaturalLoop], defs: &[Option<(BlockId, usize)>]) {
        let definition = |v: &ValueId| {
            let (bb, idx) = defs[*v]?;
            Some(&self.blocks[bb].insts[idx].op)
        };
        let peel = |mut v: ValueId| -> ValueId {
            for _ in 0..8 {
                match definition(&v) {
                    Some(SsaOp::Copy(inner)) => {
                        v = *inner;
                    }
                    _ => break,
                }
            }
            v
        };
        let const_int = |v: ValueId| -> Option<i128> {
            match definition(&peel(v)) {
                Some(SsaOp::ConstInt(c)) => Some(*c),
                _ => None,
            }
        };
        let same_bound = |a: ValueId, b: ValueId| -> bool {
            peel(a) == peel(b)
                || matches!((const_int(a), const_int(b)), (Some(ca), Some(cb)) if ca == cb)
        };

        let is_mutating_or_escaping_use = |op: &SsaOp, v: ValueId| -> bool {
            let uses = op.operands().into_iter().filter(|&used| used == v).count();
            let harmless =
                matches!(vec_use(op), Some((vec, VecUse::Read | VecUse::Write(_))) if vec == v);
            uses > usize::from(harmless)
        };

        let types = self.value_types_map();
        let mut to_rewrite: Vec<(BlockId, usize)> = Vec::new();
        // (push_bb, push_idx, vec_v, iv_val, else_bb, limit_val)
        let mut to_scalarize: Vec<(BlockId, usize, ValueId, ValueId, BlockId, ValueId)> =
            Vec::new();

        for &(_, header, ref loop_blocks) in loops {
            // Require single backedge and no nested inner loops inside `loop_blocks`.
            let backedge_count = self.blocks[header]
                .preds
                .iter()
                .filter(|p| loop_blocks.contains(p))
                .count();
            if backedge_count != 1 {
                continue;
            }
            // The list of natural loops has no loop with more than one entry edge. Check the CFG for
            // nested backedges directly.
            if loop_blocks.iter().any(|&b| {
                self.blocks[b].succs.iter().any(|&target| {
                    target != header && loop_blocks.contains(&target) && self.dominates(target, b)
                })
            }) {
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
            }) = definition(&cond)
            else {
                continue;
            };
            let limit = *rhs;

            let Some(iv) = self.blocks[header].phis.iter().find(|p| p.id == *lhs) else {
                continue;
            };
            if iv.ty != SsaType::U64
                || types[limit] != Some(&SsaType::U64)
                || iv.incoming.len() != 2
            {
                continue;
            }
            let Some(&(_, start)) = iv.incoming.iter().find(|(p, _)| !loop_blocks.contains(p))
            else {
                continue;
            };
            let Some(&(_, next)) = iv.incoming.iter().find(|(p, _)| loop_blocks.contains(p)) else {
                continue;
            };
            let Some(SsaOp::BinOp {
                op: op @ (BinOp::Add | BinOp::WrapAdd),
                lhs: a,
                rhs: b,
            }) = definition(&peel(next))
            else {
                continue;
            };
            let Some(step) = (if peel(*a) == iv.id {
                const_int(*b)
            } else if peel(*b) == iv.id {
                const_int(*a)
            } else {
                None
            }) else {
                continue;
            };
            if !(1..=u64::MAX as i128).contains(&step) {
                continue;
            }
            let trips = match (const_int(start), const_int(limit)) {
                (Some(first), Some(end)) => crate::opt::fill_trips(first, end, step),
                _ => None,
            };
            // A checked increment traps before another iteration. A wrapping
            // stride needs a proof that the last increment also fits.
            if *op == BinOp::WrapAdd && step != 1 && trips.is_none() {
                continue;
            }

            // Collect all `push` instructions inside `loop_blocks` grouped by receiver Vec ValueId.
            let mut loop_pushes: BTreeMap<ValueId, Vec<(BlockId, usize)>> = BTreeMap::new();
            for &lb in loop_blocks {
                for (idx, inst) in self.blocks[lb].insts.iter().enumerate() {
                    if let SsaOp::MethodCall {
                        receiver_val: Some(rv),
                        method,
                        args,
                        ..
                    } = &inst.op
                        && method == "push"
                        && args.len() == 1
                    {
                        loop_pushes.entry(*rv).or_default().push((lb, idx));
                    }
                }
            }

            'vector: for (vec_v, sites) in loop_pushes {
                // The header also executes on the final failed comparison.
                if sites.iter().any(|&(bb, _)| bb == header) {
                    continue;
                }
                let Some((def_bb, def_idx)) = defs[vec_v] else {
                    continue;
                };
                let cap_val = match &self.blocks[def_bb].insts[def_idx].op {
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
                        args[0].1
                    }
                    SsaOp::RuntimeCall { callee, args }
                        if callee == "axiom_vec_with_capacity" && args.len() == 1 =>
                    {
                        args[0].1
                    }
                    _ => continue,
                };
                // Each site runs at most once per trip. For dynamic bounds
                // a positive stride takes at most end - start iterations when
                // end > start, and zero otherwise.
                let covers_constant = trips.zip(const_int(cap_val)).is_some_and(|(n, cap)| {
                    u64::try_from(cap).is_ok() && n * sites.len() as i128 <= cap
                });
                let covers_single = sites.len() == 1
                    && (same_bound(cap_val, limit)
                        || matches!(definition(&peel(cap_val)), Some(SsaOp::BinOp {
                        op: BinOp::Sub | BinOp::WrapSub, lhs: end, rhs: first
                    }) if same_bound(*end, limit) && same_bound(*first, start)));
                if !covers_constant && !covers_single {
                    continue;
                }
                if loop_blocks.contains(&def_bb) || !self.dominates(def_bb, header) {
                    continue;
                }
                // Inside `loop_blocks`: no other mutating or escaping uses of `vec_v`.
                let (push_bb, push_idx) = sites[0];
                let aliases_phi = |bb: BlockId| {
                    self.blocks[bb]
                        .phis
                        .iter()
                        .any(|phi| phi.incoming.iter().any(|&(_, v)| v == vec_v))
                };
                let bad_in_loop = loop_blocks.iter().any(|&lb| {
                    aliases_phi(lb)
                        || self.blocks[lb].insts.iter().enumerate().any(|(ii, inst)| {
                            sites.binary_search(&(lb, ii)).is_err()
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
                // A direct clear in the sole entry block resets length on
                // every fill. Still walk back to the allocation for aliases,
                // other mutations and capacity changes across outer iterations.
                let clears = |op: &SsaOp| {
                    matches!(op,
                    SsaOp::RuntimeCall { callee, args }
                        if callee == "axiom_vec_clear" && matches!(args.as_slice(), [(_, v)] if *v == vec_v))
                };
                let reset = match work.as_slice() {
                    [entry]
                        if self.blocks[*entry]
                            .insts
                            .iter()
                            .any(|inst| clears(&inst.op)) =>
                    {
                        Some(*entry)
                    }
                    _ => None,
                };
                while let Some(cur) = work.pop() {
                    if !pre_blocks.insert(cur) || cur == def_bb {
                        continue;
                    }
                    for &p in &self.blocks[cur].preds {
                        if loop_blocks.contains(&p) {
                            if reset.is_none() {
                                continue 'vector;
                            }
                            continue;
                        }
                        work.push(p);
                    }
                }
                let bad_before_loop = pre_blocks.iter().any(|&pb| {
                    let start = if pb == def_bb { def_idx + 1 } else { 0 };
                    aliases_phi(pb)
                        || self.blocks[pb].insts[start..].iter().any(|inst| {
                            !(reset == Some(pb) && clears(&inst.op))
                                && is_mutating_or_escaping_use(&inst.op, vec_v)
                        })
                });
                if bad_before_loop {
                    continue;
                }

                if sites.len() != 1 || const_int(start) != Some(0) || step != 1 {
                    to_rewrite.extend(sites);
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
                let safe_before_loop = pre_blocks.iter().all(|&pb| {
                    let start = if pb == def_bb { def_idx + 1 } else { 0 };
                    self.blocks[pb].insts[start..]
                        .iter()
                        .all(|inst| !inst.op.operands().contains(&vec_v)
                            || (reset == Some(pb) && clears(&inst.op))
                            || (reset.is_some() && matches!(vec_use(&inst.op), Some((v, VecUse::Read)) if v == vec_v)))
                });
                if push_bb == then_bb
                    && single_exit_loop
                    && zero_other_uses_in_loop
                    && safe_before_loop
                {
                    to_scalarize.push((push_bb, push_idx, vec_v, *lhs, else_bb, limit));
                } else {
                    to_rewrite.extend(sites);
                }
            }
        }

        for (bb_id, idx) in to_rewrite {
            if let SsaOp::MethodCall { method, .. } = &mut self.blocks[bb_id].insts[idx].op
                && method == "push"
            {
                *method = "push_unchecked".into();
                self.stats.bounds_elided += 1;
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

    pub fn run_copy_prop_and_dce(&mut self) {
        // 1. Copy propagation + StructInit/FieldGet scalar forwarding
        let val_tys = self.value_types_map();
        let mut struct_inits = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::StructInit { fields, .. } = &inst.op {
                    struct_inits.insert(inst.id, fields);
                }
            }
        }
        let mut copies: HashMap<ValueId, ValueId> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::Copy(src) => {
                        if val_tys[inst.id] == val_tys[*src] {
                            copies.insert(inst.id, *src);
                        }
                    }
                    SsaOp::FieldGet {
                        base, field_idx, ..
                    } if self.is_full_ssa => {
                        if let Some(fields) = struct_inits.get(base)
                            && let Some(&fv) = fields.get(*field_idx)
                            && val_tys[inst.id] == val_tys[fv]
                        {
                            copies.insert(inst.id, fv);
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

        // Visit only the operands of live definitions. Borrowing each definition
        // avoids cloning a Vec of operands per instruction, including dead ones.
        #[derive(Clone, Copy)]
        enum Def<'a> {
            Phi(&'a PhiNode),
            Op(&'a SsaOp),
        }
        let mut defs = vec![None; self.next_val];
        let mut live = vec![false; self.next_val];
        let mut worklist = Vec::new();
        let mut mark = |v: ValueId, wl: &mut Vec<ValueId>| {
            if !live[v] {
                live[v] = true;
                wl.push(v);
            }
        };
        collect_region_roots(&self.region, &mut |v| mark(v, &mut worklist));

        for bb in &self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            for phi in &bb.phis {
                defs[phi.id] = Some(Def::Phi(phi));
            }
            for inst in &bb.insts {
                defs[inst.id] = Some(Def::Op(&inst.op));
                // Promoted calls are removable only if the whole chain is
                // trap-free. Full-SSA has additional ABI and ownership effects.
                let keep_root = !inst.op.is_pure()
                    || inst.may_overflow()
                    || (self.is_full_ssa
                        && matches!(inst.op, SsaOp::Call { .. } | SsaOp::MethodCall { .. }))
                    || matches!(
                        inst.op,
                        SsaOp::Param(_, _)
                            | SsaOp::ParamPtr(_, _)
                            | SsaOp::VecGet {
                                unchecked: false,
                                ..
                            }
                    );
                if keep_root {
                    mark(inst.id, &mut worklist);
                }
            }
            match bb.term {
                Terminator::Branch { cond: v, .. } | Terminator::Return(Some(v)) => {
                    mark(v, &mut worklist)
                }
                _ => {}
            }
        }
        while let Some(v) = worklist.pop() {
            match defs[v] {
                Some(Def::Phi(phi)) => {
                    for &(_, v) in &phi.incoming {
                        mark(v, &mut worklist);
                    }
                }
                Some(Def::Op(op)) => op.visit_operands(|v| mark(v, &mut worklist)),
                None => {}
            }
        }

        for bb in &mut self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            bb.phis.retain(|p| live[p.id]);
            let mut removed_nontrivial = 0usize;
            bb.insts.retain(|inst| {
                let keep = live[inst.id];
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
        if !arm.last().is_some_and(|i| i.may_overflow()) {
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
        fn can_predicate(arm: &BasicBlock) -> bool {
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
                            && (idx + 1 == arm.insts.len() || !inst.may_overflow())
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
                            && can_predicate(&self.blocks[then_bb])
                            && can_predicate(&self.blocks[else_bb]) =>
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
                                        && let SsaOp::BinOp {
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
                    && can_predicate(&self.blocks[then_bb]);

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
                                        && let SsaOp::BinOp {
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
    pub(crate) fn recognize_crc32_idioms(&mut self) {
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

        let mut inst_map: BTreeMap<ValueId, SsaOp> = BTreeMap::new();
        let mut phi_map: BTreeMap<ValueId, Vec<ValueId>> = BTreeMap::new();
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

        // The `u64` values that are at most 0xFFFF_FFFF: all those that no definition rules out.
        let mut fits_u32 = vec![false; self.next_val];
        for &bid in &rpo {
            let bb = &self.blocks[bid];
            let phis = bb.phis.iter().map(|p| (p.id, &p.ty));
            for (id, ty) in phis.chain(bb.insts.iter().map(|i| (i.id, &i.ty))) {
                fits_u32[id] = *ty == SsaType::U64;
            }
        }
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for (&id, incoming) in &phi_map {
                if fits_u32[id] && !incoming.iter().all(|&v| fits_u32[v]) {
                    fits_u32[id] = false;
                    changed = true;
                }
            }
            for (&id, op) in inst_map
                .iter()
                .filter(|&(&id, _)| fits_u32[id])
                .collect::<Vec<_>>()
            {
                let fits = |v: &ValueId| fits_u32[*v];
                let ok = match op {
                    SsaOp::ConstInt(c) => u32::try_from(*c).is_ok(),
                    SsaOp::Copy(v) => fits(v),
                    SsaOp::Crc32Byte { .. } => true,
                    SsaOp::BinOp { op, lhs, rhs } => match op {
                        BinOp::BitAnd => fits(lhs) || fits(rhs),
                        BinOp::BitXor | BinOp::BitOr => fits(lhs) && fits(rhs),
                        // The operands of a `u64` result are `u64`, so the shift brings in zeros.
                        BinOp::Shr => {
                            fits(lhs) || const_ints.get(rhs).is_some_and(|&k| k & 63 >= 32)
                        }
                        _ => false,
                    },
                    SsaOp::Select {
                        then_val, else_val, ..
                    } => fits(then_val) && fits(else_val),
                    _ => false,
                };
                if !ok {
                    fits_u32[id] = false;
                    changed = true;
                }
            }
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
            // The header and the body go away. Only the matched bit counter, which runs from 0 to 8,
            // may be an operation that can fault, and nothing outside may use their values.
            let replaced = || [hdr, body].into_iter().flat_map(|b| &self.blocks[b].insts);
            if replaced()
                .any(|i| !i.op.is_hoistable_pure() || (Some(i.id) != bit_next && i.may_overflow()))
            {
                continue;
            }
            let mut internal_defs: BTreeSet<ValueId> = replaced().map(|i| i.id).collect();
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
            // Soundness: the value must fit in 32 bits so hardware `CRC32B` is bit-identical!
            if !fits_u32[crc_phi.id] {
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
    pub(crate) fn eliminate_self_tail_calls(&mut self) -> bool {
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
                .all(|((_, av), (_, pty, _))| val_tys[*av] == Some(pty));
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
