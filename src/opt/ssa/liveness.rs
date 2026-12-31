//! Where each value is live, for the register allocators of both direct backends.

use super::*;
use std::{fmt::Debug, hash::Hash};

type Set = Vec<u64>;

fn insert(set: &mut Set, v: ValueId) {
    set[v / 64] |= 1 << (v % 64);
}

fn remove(set: &mut Set, v: ValueId) {
    set[v / 64] &= !(1 << (v % 64));
}

fn members(set: &Set) -> impl Iterator<Item = ValueId> + '_ {
    set.iter().enumerate().flat_map(|(i, &word)| {
        let first = Some(word).filter(|&w| w != 0);
        std::iter::successors(first, |w| Some(w & (w - 1)).filter(|&w| w != 0))
            .map(move |w| i * 64 + w.trailing_zeros() as usize)
    })
}

pub(crate) struct LiveRanges<'a> {
    ssa: &'a SsaFn,
    rpo: &'a [BlockId],
    /// Comparisons that the emitter computes where they are used.
    fused: &'a BTreeSet<ValueId>,
    insts: HashMap<ValueId, &'a SsaInst>,
    /// The values that need a location. An unused parameter needs none.
    located: Set,
    live_out: Vec<Set>,
}

impl<'a> LiveRanges<'a> {
    pub(crate) fn new(
        ssa: &'a SsaFn,
        rpo: &'a [BlockId],
        fused: &'a BTreeSet<ValueId>,
        is_const: impl Fn(ValueId) -> bool,
    ) -> Self {
        let none = vec![0; ssa.next_val.div_ceil(64)];
        let blocks = || rpo.iter().map(|&b| &ssa.blocks[b]);
        let mut ranges = Self {
            ssa,
            rpo,
            fused,
            insts: blocks()
                .flat_map(|bb| &bb.insts)
                .map(|i| (i.id, i))
                .collect(),
            located: none.clone(),
            live_out: vec![none.clone(); ssa.blocks.len()],
        };
        let mut used = none.clone();
        for bb in blocks() {
            for phi in &bb.phis {
                // PHI operands are uses on a single edge, independent of the fixed point.
                for &(pred, v) in &phi.incoming {
                    insert(&mut used, v);
                    if ssa.blocks[pred].succs.contains(&bb.id) {
                        insert(&mut ranges.live_out[pred], v);
                    }
                }
            }
            for inst in &bb.insts {
                ranges.reads(inst, |v| insert(&mut used, v));
            }
            ranges.reads_at_end(bb, |v| insert(&mut used, v));
        }
        for bb in blocks() {
            bb.phis
                .iter()
                .for_each(|phi| insert(&mut ranges.located, phi.id));
            for inst in &bb.insts {
                let is_param = matches!(inst.op, SsaOp::Param(..));
                let unused = used[inst.id / 64] >> (inst.id % 64) & 1 == 0;
                if inst.ty != SsaType::Unit
                    && !is_const(inst.id)
                    && !fused.contains(&inst.id)
                    && !(is_param && unused)
                {
                    insert(&mut ranges.located, inst.id);
                }
            }
        }

        // Every block contributes local reads once. Thereafter only a growing
        // live-out set can change what a block passes to its predecessors.
        let mut live = none;
        let mut dirty = vec![true; ssa.blocks.len()];
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for &b in rpo.iter().rev() {
                if !std::mem::take(&mut dirty[b]) {
                    continue;
                }
                let bb = &ssa.blocks[b];
                live.clone_from(&ranges.live_out[b]);
                ranges.reads_at_end(bb, |v| insert(&mut live, v));
                for inst in bb.insts.iter().rev() {
                    remove(&mut live, inst.id);
                    ranges.reads(inst, |v| insert(&mut live, v));
                }
                bb.phis.iter().for_each(|phi| remove(&mut live, phi.id));
                for &pred in &bb.preds {
                    let mut grew = false;
                    for (out, &incoming) in ranges.live_out[pred].iter_mut().zip(&live) {
                        grew |= incoming & !*out != 0;
                        *out |= incoming;
                    }
                    if grew && !dirty[pred] {
                        dirty[pred] = true;
                        changed = true;
                    }
                }
            }
        }
        for out in &mut ranges.live_out {
            for (out, located) in out.iter_mut().zip(&ranges.located) {
                *out &= located;
            }
        }
        ranges
    }

    fn reads(&self, inst: &SsaInst, mut read: impl FnMut(ValueId)) {
        let mut todo = inst.op.operands();
        while let Some(v) = todo.pop() {
            match self.insts.get(&v) {
                Some(cmp) if self.fused.contains(&v) => todo.extend(cmp.op.operands()),
                _ => read(v),
            }
        }
    }

    fn reads_at_end(&self, bb: &BasicBlock, mut read: impl FnMut(ValueId)) {
        let value = match bb.term {
            Terminator::Branch { cond, .. } => cond,
            Terminator::Return(Some(v)) => v,
            _ => return,
        };
        match self.insts.get(&value) {
            Some(cmp) if self.fused.contains(&value) => self.reads(cmp, read),
            _ => read(value),
        }
    }

    fn is_located(&self, v: ValueId) -> bool {
        self.located[v / 64] >> (v % 64) & 1 != 0
    }

    /// The first and the last position of each value that needs a location, with the blocks one after
    /// the other in `rpo`. A definition comes before all its uses in this order. The phis of a block
    /// are defined at its start, and all parameters at 0.
    pub(crate) fn intervals(&self) -> BTreeMap<ValueId, (usize, usize)> {
        self.intervals_with_positions(|_, _| {})
    }

    /// Report instruction positions in the same coordinate system as the intervals.
    pub(crate) fn intervals_with_positions(
        &self,
        mut visit: impl FnMut(&SsaInst, usize),
    ) -> BTreeMap<ValueId, (usize, usize)> {
        let mut intervals = BTreeMap::new();
        let mut pos = 0;
        let lives_to = |intervals: &mut BTreeMap<ValueId, (usize, usize)>, v, pos: usize| {
            if let Some((_, end)) = intervals.get_mut(&v) {
                *end = pos.max(*end);
            }
        };
        for &b in self.rpo {
            let bb = &self.ssa.blocks[b];
            for phi in &bb.phis {
                intervals.insert(phi.id, (pos, pos));
            }
            for inst in &bb.insts {
                pos += 1;
                visit(inst, pos);
                self.reads(inst, |v| lives_to(&mut intervals, v, pos));
                if self.is_located(inst.id) {
                    let is_param = matches!(inst.op, SsaOp::Param(..));
                    intervals.insert(inst.id, (if is_param { 0 } else { pos }, pos));
                }
            }
            pos += 1;
            self.reads_at_end(bb, |v| lives_to(&mut intervals, v, pos));
            for v in members(&self.live_out[b]) {
                lives_to(&mut intervals, v, pos);
            }
            pos += 1;
        }
        intervals
    }

    /// The values that can have the location of a loop variable, each with the phi of that
    /// variable: they are what the variable becomes in the next round.
    pub(crate) fn in_place_updates(
        &self,
        loops: &[(BlockId, BlockId, BTreeSet<BlockId>)],
    ) -> BTreeMap<ValueId, ValueId> {
        let mut updates = BTreeMap::new();
        for (_, header, body) in loops {
            let bb = &self.ssa.blocks[*header];
            // The new values of two latches would share the location with each other as well.
            if bb.preds.iter().filter(|p| body.contains(p)).count() != 1 {
                continue;
            }
            for phi in &bb.phis {
                let next = phi.incoming.iter().find(|(pred, _)| body.contains(pred));
                if let Some(&(_, next)) = next {
                    let defined = body.iter().find_map(|&b| {
                        let bb = &self.ssa.blocks[b];
                        // The phis of the header all get their values at the same time.
                        if b != *header && bb.phis.iter().any(|p| p.id == next) {
                            return Some((b, 0));
                        }
                        let at = bb.insts.iter().position(|i| i.id == next)?;
                        Some((b, at + 1))
                    });
                    if defined.is_some_and(|(b, first)| !self.is_live(phi.id, b, first)) {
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

    /// Whether `v`, which is defined earlier, is live before instruction `first` of block `b`.
    fn is_live(&self, v: ValueId, b: BlockId, first: usize) -> bool {
        let bb = &self.ssa.blocks[b];
        let mut live = self.live_out[b][v / 64] >> (v % 64) & 1 != 0;
        for inst in &bb.insts[first..] {
            self.reads(inst, |read| live |= read == v);
        }
        self.reads_at_end(bb, |read| live |= read == v);
        live
    }

    /// Panics if two values that are live at the same time have the same location.
    pub(crate) fn check<L: Copy + Debug + Eq + Hash>(&self, location: impl Fn(ValueId) -> L) {
        for &b in self.rpo {
            let bb = &self.ssa.blocks[b];
            let mut live = self.live_out[b].clone();
            self.reads_at_end(bb, |v| insert(&mut live, v));
            for inst in bb.insts.iter().rev() {
                remove(&mut live, inst.id);
                if self.is_located(inst.id) {
                    let at = location(inst.id);
                    for v in members(&live).filter(|&v| self.is_located(v)) {
                        let name = &self.ssa.name;
                        assert_ne!(at, location(v), "`{name}`: %v{} and %v{v}", inst.id);
                    }
                }
                self.reads(inst, |v| insert(&mut live, v));
            }
            bb.phis.iter().for_each(|phi| insert(&mut live, phi.id));
            let mut owners = HashMap::new();
            for v in members(&live).filter(|&v| self.is_located(v)) {
                if let Some(other) = owners.insert(location(v), v) {
                    panic!(
                        "`{}`: %v{other} and %v{v} share {:?}",
                        self.ssa.name,
                        location(v)
                    );
                }
            }
        }
    }
}
