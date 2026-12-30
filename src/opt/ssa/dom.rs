use super::*;

// ============================================================================

/// For each block, when a walk over the dominator tree enters it and when it enters the last block
/// below it. Answers many questions about one CFG faster than `SsaFn::dominates`.
pub(super) struct DominanceOrder(Vec<(usize, usize)>);

impl DominanceOrder {
    pub(super) fn dominates(&self, a: BlockId, b: BlockId) -> bool {
        let ((first, last), (entered, _)) = (self.0[a], self.0[b]);
        a == b || (first <= entered && entered <= last)
    }
}

impl SsaFn {
    pub(super) fn rebuild_cfg_edges(&mut self) {
        for bb in &mut self.blocks {
            bb.preds.clear();
            bb.succs.clear();
        }
        let n = self.blocks.len();
        for bb in &mut self.blocks {
            let succs: Vec<BlockId> = match bb.term {
                Terminator::Jump(t) => vec![t],
                Terminator::Branch {
                    then_bb, else_bb, ..
                } => {
                    if then_bb == else_bb {
                        vec![then_bb]
                    } else {
                        vec![then_bb, else_bb]
                    }
                }
                Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
            };
            bb.succs = succs;
        }
        // Only link predecessors from blocks reachable from `entry` (prunes dead branches cleanly!)
        let reachable: BTreeSet<BlockId> = self.compute_rpo().into_iter().collect();
        for id in 0..n {
            if !reachable.contains(&id) {
                self.blocks[id].succs.clear();
                continue;
            }
            let succs = self.blocks[id].succs.clone();
            for s in succs {
                if !self.blocks[s].preds.contains(&id) {
                    self.blocks[s].preds.push(id);
                }
            }
        }
    }

    pub fn compute_rpo(&self) -> Vec<BlockId> {
        let mut visited = vec![false; self.blocks.len()];
        let mut post = Vec::with_capacity(self.blocks.len());
        fn dfs(bb: BlockId, blocks: &[BasicBlock], visited: &mut [bool], post: &mut Vec<BlockId>) {
            if visited[bb] {
                return;
            }
            visited[bb] = true;
            for &s in &blocks[bb].succs {
                dfs(s, blocks, visited, post);
            }
            post.push(bb);
        }
        dfs(self.entry, &self.blocks, &mut visited, &mut post);
        post.reverse();
        post
    }

    /// Cooper–Harvey–Kennedy iterative dominator tree algorithm.
    pub(super) fn compute_dominators(&mut self) {
        let n = self.blocks.len();
        let rpo = self.compute_rpo();
        let mut rpo_num = vec![usize::MAX; n];
        for (pos, &bb) in rpo.iter().enumerate() {
            rpo_num[bb] = pos;
        }
        let mut idom: Vec<Option<BlockId>> = vec![None; n];
        idom[self.entry] = Some(self.entry);

        let intersect = |mut b1: BlockId, mut b2: BlockId, idom: &[Option<BlockId>]| -> BlockId {
            while b1 != b2 {
                while rpo_num[b1] > rpo_num[b2] {
                    b1 = idom[b1].unwrap_or(self.entry);
                }
                while rpo_num[b2] > rpo_num[b1] {
                    b2 = idom[b2].unwrap_or(self.entry);
                }
            }
            b1
        };

        let mut changed = true;
        while changed {
            changed = false;
            for &b in &rpo {
                if b == self.entry {
                    continue;
                }
                let mut new_idom: Option<BlockId> = None;
                for &p in &self.blocks[b].preds {
                    if idom[p].is_some() {
                        new_idom = Some(match new_idom {
                            None => p,
                            Some(cur) => intersect(p, cur, &idom),
                        });
                    }
                }
                if new_idom != idom[b] {
                    idom[b] = new_idom;
                    changed = true;
                }
            }
        }

        let mut dom_children = vec![Vec::new(); n];
        for (b, d) in idom.iter().enumerate() {
            if b != self.entry {
                if let Some(p) = *d {
                    dom_children[p].push(b);
                }
            }
        }
        self.idom = idom;
        self.dom_children = dom_children;
    }

    pub fn dominates(&self, a: BlockId, mut b: BlockId) -> bool {
        if a == b {
            return true;
        }
        let mut guard = 0;
        while let Some(parent) = self.idom.get(b).copied().flatten() {
            if parent == a {
                return true;
            }
            if parent == b || guard > self.blocks.len() {
                break;
            }
            b = parent;
            guard += 1;
        }
        false
    }

    pub(super) fn dominance_order(&self) -> DominanceOrder {
        let mut order = DominanceOrder(vec![(usize::MAX, 0); self.blocks.len()]);
        let mut entered = 0;
        let mut stack = vec![(self.entry, false)];
        while let Some((bb, done)) = stack.pop() {
            if done {
                order.0[bb].1 = entered;
                continue;
            }
            entered += 1;
            order.0[bb].0 = entered;
            stack.push((bb, true));
            stack.extend(self.dom_children[bb].iter().map(|&child| (child, false)));
        }
        order
    }

    pub(super) fn compute_dominance_frontiers(&mut self) {
        let n = self.blocks.len();
        let mut df = vec![BTreeSet::new(); n];
        for b in 0..n {
            if self.blocks[b].preds.len() >= 2 {
                let Some(b_idom) = self.idom[b] else {
                    continue;
                };
                for &p in &self.blocks[b].preds {
                    let mut runner = p;
                    let mut guard = 0;
                    while runner != b_idom && guard <= n {
                        df[runner].insert(b);
                        match self.idom[runner] {
                            Some(next) if next != runner => runner = next,
                            _ => break,
                        }
                        guard += 1;
                    }
                }
            }
        }
        self.dom_frontiers = df;
    }

    /// Cytron et al. Minimal SSA construction (`mem2reg` + Phi insertion + Dominator-tree renaming).
    pub(super) fn promote_to_minimal_ssa(&mut self) {
        let mut def_blocks: BTreeMap<String, BTreeSet<BlockId>> = BTreeMap::new();
        let mut read_vars: BTreeSet<String> = BTreeSet::new();
        let param_names: BTreeSet<String> = self.params.iter().map(|(n, _, _)| n.clone()).collect();
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::StoreVar(v, _) => {
                        def_blocks.entry(v.clone()).or_default().insert(bb.id);
                    }
                    SsaOp::LoadVar(v) => {
                        read_vars.insert(v.clone());
                    }
                    _ => {}
                }
            }
        }
        // Any non-parameter local variable written but never read is a dead `let` eliminated by mem2reg!
        for var in def_blocks.keys() {
            if !param_names.contains(var) && !read_vars.contains(var) {
                self.stats.dce_removed += 1;
                self.modified = true;
            }
        }

        // 0. Compute variable liveness (`live_in[b]`) for Pruned SSA construction!
        //    Prevents inserting bogus incomplete Phis at outer merge blocks for block-scoped
        //    `let` variables declared inside `if`/`else`/`while` branches (e.g. HeapSort!).
        let n_blocks = self.blocks.len();
        let mut use_before_def: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        let mut kill_set: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::LoadVar(v) => {
                        if !kill_set[bb.id].contains(v) {
                            use_before_def[bb.id].insert(v.clone());
                        }
                    }
                    SsaOp::StoreVar(v, _) => {
                        kill_set[bb.id].insert(v.clone());
                    }
                    _ => {}
                }
            }
        }
        let mut live_in: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        let mut live_out: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        let mut liveness_changed = true;
        while liveness_changed {
            liveness_changed = false;
            for b in (0..n_blocks).rev() {
                let mut new_out = BTreeSet::new();
                let succs: Vec<BlockId> = match self.blocks[b].term {
                    Terminator::Jump(t) => vec![t],
                    Terminator::Branch {
                        then_bb, else_bb, ..
                    } => vec![then_bb, else_bb],
                    Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
                };
                for s in succs {
                    if s < n_blocks {
                        for v in &live_in[s] {
                            new_out.insert(v.clone());
                        }
                    }
                }
                let mut new_in = use_before_def[b].clone();
                for v in &new_out {
                    if !kill_set[b].contains(v) {
                        new_in.insert(v.clone());
                    }
                }
                if new_out != live_out[b] || new_in != live_in[b] {
                    live_out[b] = new_out;
                    live_in[b] = new_in;
                    liveness_changed = true;
                }
            }
        }

        // 1. Insert Pruned Minimal Phi nodes at iterated dominance frontiers (only where live!)
        let mut phi_for: HashMap<(BlockId, String), ValueId> = HashMap::new();
        for (var, defs) in &def_blocks {
            let mut has_phi = BTreeSet::new();
            let mut worklist: VecDeque<BlockId> = defs.iter().copied().collect();
            let vty = self.var_types.get(var).cloned().unwrap_or(SsaType::U64);
            while let Some(b) = worklist.pop_front() {
                let df_list: Vec<BlockId> = self.dom_frontiers[b].iter().copied().collect();
                for d in df_list {
                    if live_in[d].contains(var) && has_phi.insert(d) {
                        let pid = self.next_val;
                        self.next_val += 1;
                        self.blocks[d].phis.push(PhiNode {
                            id: pid,
                            var_name: var.clone(),
                            ty: vty.clone(),
                            incoming: Vec::new(),
                        });
                        phi_for.insert((d, var.clone()), pid);
                        self.stats.phis_inserted += 1;
                        if !defs.contains(&d) {
                            worklist.push_back(d);
                        }
                    }
                }
            }
        }

        // 2. Rename variables down the dominator tree!
        let mut stacks: HashMap<String, Vec<ValueId>> = HashMap::new();
        let mut val_remap: HashMap<ValueId, ValueId> = HashMap::new();
        self.rename_block(self.entry, &mut stacks, &mut val_remap);

        // Apply remap to region metadata (`ForRange::iv_phi_id`, `start_val`, `end_val`)
        remap_region_vals(&mut self.region, &val_remap);
    }

    fn rename_block(
        &mut self,
        bb: BlockId,
        stacks: &mut HashMap<String, Vec<ValueId>>,
        val_remap: &mut HashMap<ValueId, ValueId>,
    ) {
        let mut pushed: Vec<String> = Vec::new();

        // Push Phi definitions for this block
        for phi in &self.blocks[bb].phis {
            stacks.entry(phi.var_name.clone()).or_default().push(phi.id);
            pushed.push(phi.var_name.clone());
        }

        // Rewrite LoadVar/StoreVar and remap instruction operands
        let mut new_insts = Vec::with_capacity(self.blocks[bb].insts.len());
        let old_insts = std::mem::take(&mut self.blocks[bb].insts);
        for mut inst in old_insts {
            inst.op.remap_operands(val_remap);
            match &inst.op {
                SsaOp::LoadVar(var) => {
                    if let Some(&cur) = stacks.get(var).and_then(|st| st.last()) {
                        val_remap.insert(inst.id, cur);
                        continue; // LoadVar completely eliminated!
                    }
                }
                SsaOp::StoreVar(var, val) => {
                    let v = *val;
                    stacks.entry(var.clone()).or_default().push(v);
                    pushed.push(var.clone());
                    continue; // StoreVar completely eliminated!
                }
                _ => {}
            }
            new_insts.push(inst);
        }
        self.blocks[bb].insts = new_insts;

        // Remap terminator operands
        match &mut self.blocks[bb].term {
            Terminator::Branch { cond, .. } => {
                *cond = resolve_remap(*cond, val_remap);
            }
            Terminator::Return(Some(v)) => {
                *v = resolve_remap(*v, val_remap);
            }
            _ => {}
        }

        // Fill Phi incoming slots in each CFG successor
        let succs = self.blocks[bb].succs.clone();
        for s in succs {
            for phi in &mut self.blocks[s].phis {
                if let Some(&cur) = stacks.get(&phi.var_name).and_then(|st| st.last()) {
                    if !phi.incoming.iter().any(|(pb, _)| *pb == bb) {
                        phi.incoming.push((bb, cur));
                    }
                }
            }
        }

        // Recurse into dominator-tree children
        let children = self.dom_children[bb].clone();
        for c in children {
            self.rename_block(c, stacks, val_remap);
        }

        // Pop definitions made in this block
        for var in pushed {
            if let Some(st) = stacks.get_mut(&var) {
                st.pop();
            }
        }
    }

    // ========================================================================
    // PASS 6: FORMAL SSA INVARIANT VERIFIER
    // ========================================================================

    pub fn verify_ssa(&self) -> Result<(), String> {
        let mut def_loc = vec![None; self.next_val];
        let order = self.compute_rpo();
        let mut reachable = vec![false; self.blocks.len()];
        for &bid in &order {
            reachable[bid] = true;
            let bb = &self.blocks[bid];
            let phis = bb.phis.iter().map(|p| (p.id, 0));
            let insts = bb
                .insts
                .iter()
                .enumerate()
                .map(|(i, inst)| (inst.id, i + 1));
            for (id, pos) in phis.chain(insts) {
                let Some(slot) = def_loc.get_mut(id) else {
                    return Err(format!("SSA violation: invalid def of %v{id}"));
                };
                if slot.replace((bid, pos)).is_some() {
                    return Err(format!("SSA violation: duplicate def of %v{id}"));
                }
            }
        }

        let dominance = self.dominance_order();
        let check_dom = |use_bb: BlockId, use_pos: usize, val: ValueId| -> Result<(), String> {
            let Some(&Some((def_bb, def_pos))) = def_loc.get(val) else {
                return Err(format!(
                    "SSA violation in `{}` bb{}: use of undefined %v{}",
                    self.name, use_bb, val
                ));
            };
            if def_bb == use_bb {
                if def_pos >= use_pos {
                    return Err(format!(
                        "SSA violation in `{}` bb{}: %v{} used before def",
                        self.name, use_bb, val
                    ));
                }
                return Ok(());
            }
            if !dominance.dominates(def_bb, use_bb) {
                return Err(format!(
                    "SSA violation in `{}`: def of %v{} in bb{} does not dominate use in bb{}",
                    self.name, val, def_bb, use_bb
                ));
            }
            Ok(())
        };

        let types = self.value_types_map();
        let kind = |ty: &SsaType| match ty {
            SsaType::I64 => std::mem::discriminant(&SsaType::U64),
            SsaType::Agg(_) => std::mem::discriminant(&SsaType::Ptr(String::new())),
            ty => std::mem::discriminant(ty),
        };
        for &bid in &order {
            let bb = &self.blocks[bid];
            for phi in &bb.phis {
                for &(pred, v) in &phi.incoming {
                    if !reachable.get(pred).copied().unwrap_or(false) {
                        continue;
                    }
                    if !bb.preds.contains(&pred) {
                        return Err(format!(
                            "SSA violation: phi %v{} in bb{} references non-pred bb{}",
                            phi.id, bid, pred
                        ));
                    }
                    // Operand `v` must dominate `pred` (at end of `pred`)
                    check_dom(pred, usize::MAX, v)?;
                    if types[v].map(kind) != Some(kind(&phi.ty)) {
                        return Err(format!(
                            "SSA violation in `{}`: phi %v{} has another type than %v{v}",
                            self.name, phi.id
                        ));
                    }
                }
            }
            for (idx, inst) in bb.insts.iter().enumerate() {
                let mut result = Ok(());
                inst.op.visit_operands(|op| {
                    if result.is_ok() {
                        result = check_dom(bid, idx + 1, op);
                    }
                });
                result?;
            }
            match bb.term {
                Terminator::Branch { cond, .. } => check_dom(bid, usize::MAX, cond)?,
                Terminator::Return(Some(v)) => check_dom(bid, usize::MAX, v)?,
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) fn resolve_remap(mut v: ValueId, map: &HashMap<ValueId, ValueId>) -> ValueId {
    let mut guard = 0;
    while let Some(&next) = map.get(&v) {
        if next == v || guard > 32 {
            break;
        }
        v = next;
        guard += 1;
    }
    v
}

pub(super) fn remap_region_vals(r: &mut Region, map: &HashMap<ValueId, ValueId>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                remap_region_vals(sub, map);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            remap_region_vals(then_region, map);
            remap_region_vals(else_region, map);
        }
        Region::While { body_region, .. } => remap_region_vals(body_region, map),
        Region::ForRange {
            start_val,
            end_val,
            iv_phi_id,
            body_region,
            ..
        } => {
            *start_val = resolve_remap(*start_val, map);
            *end_val = resolve_remap(*end_val, map);
            *iv_phi_id = resolve_remap(*iv_phi_id, map);
            remap_region_vals(body_region, map);
        }
    }
}

pub(super) fn collect_region_roots(r: &Region, mark: &mut impl FnMut(ValueId)) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                collect_region_roots(sub, mark);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            collect_region_roots(then_region, mark);
            collect_region_roots(else_region, mark);
        }
        Region::While { body_region, .. } => collect_region_roots(body_region, mark),
        Region::ForRange {
            start_val,
            end_val,
            iv_phi_id,
            body_region,
            ..
        } => {
            for &v in &[*start_val, *end_val, *iv_phi_id] {
                mark(v);
            }
            collect_region_roots(body_region, mark);
        }
    }
}
