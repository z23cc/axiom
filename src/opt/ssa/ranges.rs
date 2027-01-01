//! The interval that each `u64` value lies in, and the checked arithmetic that cannot fail because
//! of it.
//!
//! The intervals hold together: if all values of a run so far lie in theirs, the next one does too.
//! So they are used only after a round over the function that changes none of them.

use super::alias::{VecAliases, VecUse, vec_use};
use super::dom::DominanceOrder;
use super::*;
use std::cmp::Reverse;

#[cfg(test)]
mod tests;

type Range = (u64, u64);
const ANY: Range = (0, u64::MAX);

/// All memory of a process is smaller than this, so each vector is too.
const MAX_BYTES: u64 = 1 << 56;

/// Where a value is read: before the instruction with this index of the block.
type Place = (BlockId, usize);
const AT_END: usize = usize::MAX;

/// `lhs op rhs` holds from a place to the end of its block, and in the blocks that it dominates.
#[derive(Clone, Copy)]
struct Test {
    from: Place,
    op: BinOp,
    lhs: ValueId,
    rhs: ValueId,
}

/// How much more a value is than the phi that it comes from.
#[derive(Clone, Copy, PartialEq)]
struct Growth {
    least: i128,
    most: i128,
    /// A wrapping addition on the way could wrap.
    wraps: bool,
}

impl Growth {
    const NONE: Self = Self {
        least: 0,
        most: 0,
        wraps: false,
    };

    fn then(self, next: Self) -> Self {
        Self {
            least: self.least.saturating_add(next.least),
            most: self.most.saturating_add(next.most),
            wraps: self.wraps | next.wraps,
        }
    }

    fn or(self, other: Self) -> Self {
        Self {
            least: self.least.min(other.least),
            most: self.most.max(other.most),
            wraps: self.wraps | other.wraps,
        }
    }
}

/// A phi that moves away from its start by at least `step` in each round of its loop.
#[derive(PartialEq)]
struct Counter {
    phi: ValueId,
    up: bool,
    start: u64,
    step: u64,
}

#[derive(PartialEq)]
struct CountedLoop {
    counters: Vec<Counter>,
    /// The loop goes back to its header at most this often each time that it is entered.
    rounds: i128,
}

/// A phi that a counted loop changes by a limited amount in each round.
#[derive(PartialEq)]
struct Sum {
    start: u64,
    growth: Growth,
    in_loop: usize,
}

#[derive(Default, PartialEq)]
struct Sums {
    loops: Vec<CountedLoop>,
    phis: HashMap<ValueId, Sum>,
}

struct Ranges<'a> {
    ssa: &'a SsaFn,
    rpo: Vec<BlockId>,
    dominance: DominanceOrder,
    /// Each test comes after the ones that a run must pass on its way to it.
    tests: Vec<Test>,
    /// Values that passed a check of an index, and so are smaller than the limit.
    indexes: Vec<(Place, ValueId, u64)>,
    aliases: VecAliases,
    /// The values written to each vector that only this function can reach. `None` if some element
    /// is not known.
    vec_writes: BTreeMap<ValueId, Option<Vec<ValueId>>>,

    values: Vec<Option<Range>>,
    vec_elems: HashMap<ValueId, Range>,
    facts: HashMap<ValueId, Vec<(Place, Range)>>,
    /// From the last set of ranges that hold together, so they are true in the next search too.
    sums: Sums,
}

impl SsaFn {
    /// Checked `u64` arithmetic that cannot overflow becomes its wrapping operation, so that later
    /// passes can move it, `if_convert_diamonds` can flatten a filter and LLVM can vectorize a sum.
    pub fn run_value_range_propagation(&mut self) {
        let has_op = |ssa: &Self, ops: &[BinOp]| {
            ssa.blocks.iter().flat_map(|bb| &bb.insts).any(|i| {
                matches!(&i.op, SsaOp::BinOp { op, .. } if ops.contains(op)) && i.ty == SsaType::U64
            })
        };
        if has_op(self, &[BinOp::Div, BinOp::Mod]) {
            self.reduce_pow2_divisions();
        }
        self.drop_division_checks();
        let is_check =
            |i: &SsaInst| matches!(i.op, SsaOp::Assert { fault, .. } if fault == Fault::Overflow);
        if !has_op(self, &[BinOp::Add, BinOp::Sub, BinOp::Mul])
            && !self.blocks.iter().flat_map(|bb| &bb.insts).any(is_check)
        {
            return;
        }
        if self.idom.len() != self.blocks.len() {
            self.rebuild_cfg_edges();
            self.compute_dominators();
        }

        let Some(ranges) = Ranges::of(self) else {
            return;
        };
        let safe = ranges.safe_arithmetic();
        let passed = ranges.passed_checks();
        self.stats.overflow_checks_elided += safe.len();
        for ((bb, at), wrapping) in safe {
            if let SsaOp::BinOp { op, .. } = &mut self.blocks[bb].insts[at].op {
                *op = wrapping;
            }
        }
        self.stats.overflow_checks_elided += passed.len();
        for (bb, at) in passed {
            self.blocks[bb].insts[at].op = SsaOp::ConstUnit;
        }
    }

    /// The check of `guards` for a division whose divisor is now a constant other than -1.
    fn drop_division_checks(&mut self) {
        let mut defs = vec![None; self.next_val];
        for (bb, block) in self.blocks.iter().enumerate() {
            for (at, inst) in block.insts.iter().enumerate() {
                defs[inst.id] = Some((bb, at));
            }
        }
        let def =
            |v: ValueId| defs[v].map(|(bb, at): (usize, usize)| &self.blocks[bb].insts[at].op);
        let constant = |v: ValueId| match def(v) {
            Some(SsaOp::ConstInt(n)) => Some(*n),
            _ => None,
        };
        let never_zero = |v: ValueId| match def(v) {
            Some(&SsaOp::BinOp { op, lhs, rhs }) => match op {
                BinOp::BitOr => [lhs, rhs].iter().any(|&v| {
                    let calculated = match def(v) {
                        Some(&SsaOp::BinOp {
                            op: BinOp::BitXor,
                            lhs,
                            rhs,
                        }) => constant(lhs)
                            .zip(constant(rhs))
                            .map(|(a, b)| a as u64 ^ b as u64),
                        _ => constant(v).map(|n| n as u64),
                    };
                    calculated.is_some_and(|n| n != 0)
                }),
                _ => false,
            },
            _ => false,
        };
        let mut passed = Vec::new();
        for (bb, block) in self.blocks.iter().enumerate() {
            for (at, inst) in block.insts.iter().enumerate() {
                if let SsaOp::Assert {
                    cond,
                    fault: Fault::Overflow,
                } = inst.op
                    && let Some(&SsaOp::BinOp {
                        op: BinOp::Ne,
                        lhs,
                        rhs,
                    }) = def(cond)
                    && constant(rhs) == Some(0)
                    && never_zero(lhs)
                {
                    passed.push((bb, at));
                }
            }
        }
        self.stats.overflow_checks_elided += passed.len();
        for (bb, at) in passed {
            self.blocks[bb].insts[at].op = SsaOp::ConstUnit;
        }
    }
}

fn join(a: Range, b: Range) -> Range {
    (a.0.min(b.0), a.1.max(b.1))
}

/// The largest length of the vector that `op` gives the length of, or that it reads or writes at a
/// checked index.
fn max_len(op: &SsaOp) -> Option<u64> {
    let bytes_each = match op {
        SsaOp::VecLen { .. }
        | SsaOp::VecGet {
            unchecked: false, ..
        }
        | SsaOp::VecSet {
            unchecked: false, ..
        } => 8,
        SsaOp::RuntimeCall { callee, .. } => match callee.as_str() {
            "axiom_vec_u8_len" | "axiom_vec_u8_get" | "axiom_vec_u8_set" | "axiom_str_len" => 1,
            "axiom_vec_f32_len" | "axiom_vec_f32_get" | "axiom_vec_f32_set" => 4,
            _ => return None,
        },
        _ => return None,
    };
    Some(MAX_BYTES / bytes_each)
}

impl<'a> Ranges<'a> {
    /// `None` if it finds no ranges that hold together.
    fn of(ssa: &'a SsaFn) -> Option<Self> {
        let mut ranges = Self::new(ssa);
        // A sum of sums needs the limits of the inner ones first.
        for _ in 0..4 {
            if !ranges.settle() {
                return None;
            }
            if !ranges.find_sums() {
                break;
            }
        }
        Some(ranges)
    }

    fn new(ssa: &'a SsaFn) -> Self {
        let mut found = Self {
            ssa,
            rpo: ssa.compute_rpo(),
            dominance: ssa.dominance_order(),
            tests: Vec::new(),
            indexes: Vec::new(),
            aliases: VecAliases::new(ssa),
            vec_writes: BTreeMap::new(),
            values: Vec::new(),
            vec_elems: HashMap::new(),
            facts: HashMap::new(),
            sums: Sums::default(),
        };
        let mut defs = vec![None; ssa.next_val];
        for inst in ssa.blocks.iter().flat_map(|bb| &bb.insts) {
            defs[inst.id] = Some(&inst.op);
        }
        let types = ssa.value_types_map();
        for i in 0..found.rpo.len() {
            let bb = &ssa.blocks[found.rpo[i]];
            for (at, inst) in bb.insts.iter().enumerate() {
                let after = (bb.id, at + 1);
                match &inst.op {
                    SsaOp::Assert { cond, .. } => found.assume(after, *cond, true, &defs, &types),
                    SsaOp::VecGet { idx, .. } | SsaOp::VecSet { idx, .. } => {
                        found
                            .indexes
                            .extend(max_len(&inst.op).map(|n| (after, *idx, n)));
                    }
                    SsaOp::RuntimeCall { args, .. } => {
                        if let (Some(len), Some(&(_, idx))) = (max_len(&inst.op), args.get(1)) {
                            found.indexes.push((after, idx, len));
                        }
                    }
                    _ => {}
                }
                found.note_vec_use(&inst.op);
            }
            if let Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } = bb.term
            {
                for (target, holds) in [(then_bb, true), (else_bb, false)] {
                    if then_bb != else_bb && ssa.blocks[target].preds == [bb.id] {
                        found.assume((target, 0), cond, holds, &defs, &types);
                    }
                }
            }
        }
        found
    }

    /// Adds the comparisons that hold from `from` on because `cond` is `holds` there.
    fn assume(
        &mut self,
        from: Place,
        cond: ValueId,
        holds: bool,
        defs: &[Option<&SsaOp>],
        types: &[Option<&SsaType>],
    ) {
        let is_u64 = |v: &ValueId| types[*v] == Some(&SsaType::U64);
        let mut work = vec![(cond, holds)];
        for _ in 0..64 {
            let Some((cond, holds)) = work.pop() else {
                break;
            };
            match defs[cond] {
                Some(SsaOp::BinOp { op, lhs, rhs }) if is_u64(lhs) && is_u64(rhs) => {
                    let op = match (op, holds) {
                        (BinOp::Lt, true) | (BinOp::Ge, false) => BinOp::Lt,
                        (BinOp::Le, true) | (BinOp::Gt, false) => BinOp::Le,
                        (BinOp::Gt, true) | (BinOp::Le, false) => BinOp::Gt,
                        (BinOp::Ge, true) | (BinOp::Lt, false) => BinOp::Ge,
                        (BinOp::Eq, true) | (BinOp::Ne, false) => BinOp::Eq,
                        (BinOp::Ne, true) | (BinOp::Eq, false) => BinOp::Ne,
                        _ => continue,
                    };
                    let (lhs, rhs) = (*lhs, *rhs);
                    self.tests.push(Test { from, op, lhs, rhs });
                }
                Some(SsaOp::UnaryOp {
                    op: UnaryOp::Not,
                    val,
                }) => work.push((*val, !holds)),
                // `a && b` that is true, or `a || b` that is false. The value for the other
                // answer of `a` is `a` itself or a constant.
                Some(SsaOp::Select {
                    cond: first,
                    then_val,
                    else_val,
                }) => {
                    let (second, short) = if holds {
                        (then_val, else_val)
                    } else {
                        (else_val, then_val)
                    };
                    if short == first
                        || matches!(defs[*short], Some(SsaOp::ConstBool(b)) if *b != holds)
                    {
                        work.extend([(*second, holds), (*first, holds)]);
                    }
                }
                _ => {}
            }
        }
    }

    fn note_vec_use(&mut self, op: &SsaOp) {
        let Some((vec, action)) = vec_use(op) else {
            return;
        };
        let Some(class) = self.aliases.private_class(vec) else {
            return;
        };
        let writes = self
            .vec_writes
            .entry(class)
            .or_insert_with(|| Some(Vec::new()));
        match action {
            VecUse::Read | VecUse::Resize => {}
            VecUse::Write(val) | VecUse::Push(val) => {
                if let Some(writes) = writes {
                    writes.push(val);
                }
            }
            VecUse::Any => *writes = None,
        }
    }

    /// The range of `v` where only the runs count that reach `place`.
    fn at(&self, v: ValueId, place: Place) -> Range {
        let (lo, hi) = self.tested(v, place);
        let Some(sum) = self.sums.phis.get(&v) else {
            return (lo, hi);
        };
        let counted = &self.sums.loops[sum.in_loop];
        let rounds = self.rounds(&counted.counters, place).min(counted.rounds);
        let limit = i128::from(sum.start)
            .saturating_add(sum.growth.most.max(0).saturating_mul(rounds))
            .clamp(i128::from(lo), i128::from(hi));
        (lo, limit as u64)
    }

    /// `at` without the limits of the sums.
    fn tested(&self, v: ValueId, place: Place) -> Range {
        let mut range = self.values[v].unwrap_or(ANY);
        for &(from, fact) in self.facts.get(&v).into_iter().flatten() {
            let holds = if from.0 == place.0 {
                from.1 <= place.1
            } else {
                self.dominance.dominates(from.0, place.0)
            };
            let both = (range.0.max(fact.0), range.1.min(fact.1));
            if holds && both.0 <= both.1 {
                range = both;
            }
        }
        range
    }

    /// How often a loop can have gone back to its header before it reaches `place` in a round.
    fn rounds(&self, counters: &[Counter], place: Place) -> i128 {
        let rounds = counters.iter().map(|counter| {
            let (lo, hi) = self.tested(counter.phi, place);
            let way = if counter.up {
                hi.saturating_sub(counter.start)
            } else {
                counter.start.saturating_sub(lo)
            };
            i128::from(way / counter.step)
        });
        rounds.min().unwrap_or(i128::MAX)
    }

    /// Looks for ranges that hold together, from the smallest ones up. False if it finds none.
    fn settle(&mut self) -> bool {
        const MAX_ROUNDS: usize = 64;
        self.values = vec![None; self.ssa.next_val];
        self.vec_elems.clear();
        (0..MAX_ROUNDS).any(|round| !self.update(round))
    }

    /// One round over the function. True if a range changed.
    fn update(&mut self, round: usize) -> bool {
        // A range can shrink while the rounds are few. After that the phis and the vectors only
        // grow, each at most twice, so that the rounds end.
        const FREE_ROUNDS: usize = 4;
        let grow = |old: Option<Range>, next: Range| {
            let Some(old) = old else {
                return next;
            };
            let (lo, hi) = if round >= FREE_ROUNDS {
                join(old, next)
            } else {
                next
            };
            (
                if lo < old.0 { 0 } else { lo },
                if hi > old.1 { u64::MAX } else { hi },
            )
        };

        self.update_facts();
        let mut changed = false;
        for (&class, writes) in &self.vec_writes {
            let written = writes.as_ref().and_then(|ws| {
                ws.iter()
                    .map(|&w| self.values[w])
                    .collect::<Option<Vec<_>>>()
            });
            let mut next = match written {
                Some(ranges) => ranges.into_iter().reduce(join).unwrap_or((0, 0)),
                None => ANY,
            };
            let old = self.vec_elems.get(&class).copied();
            if round >= FREE_ROUNDS {
                next = grow(old, next);
            }
            if old != Some(next) {
                self.vec_elems.insert(class, next);
                changed = true;
            }
        }

        let ssa = self.ssa;
        for i in 0..self.rpo.len() {
            let block = &ssa.blocks[self.rpo[i]];
            for phi in block.phis.iter().filter(|p| p.ty == SsaType::U64) {
                let mut incoming: Option<Range> = None;
                for &(pred, v) in phi.incoming.iter().filter(|&&(_, v)| v != phi.id) {
                    let range = if self.values[v].is_some() {
                        self.at(v, (pred, AT_END))
                    } else if round >= 1 {
                        ANY
                    } else {
                        continue;
                    };
                    incoming = Some(incoming.map_or(range, |all| join(all, range)));
                }
                let Some(incoming) = incoming else {
                    continue;
                };
                let next = Some(grow(self.values[phi.id], incoming));
                changed |= self.values[phi.id] != next;
                self.values[phi.id] = next;
            }
            for (at, inst) in block.insts.iter().enumerate() {
                if inst.ty == SsaType::U64 {
                    let next = Some(self.result(&inst.op, (block.id, at)));
                    changed |= self.values[inst.id] != next;
                    self.values[inst.id] = next;
                }
            }
        }
        changed
    }

    /// What the tests show about the values that they compare, from the ranges so far.
    fn update_facts(&mut self) {
        self.facts.clear();
        for &(from, index, len) in &self.indexes {
            let facts = self.facts.entry(index).or_default();
            facts.push((from, (0, len - 1)));
        }
        for i in 0..self.tests.len() {
            // This uses the facts of the tests before it too: `n <= 9` limits `i` in `i < n`.
            let Test { from, op, lhs, rhs } = self.tests[i];
            let ((l1, h1), (l2, h2)) = (self.at(lhs, from), self.at(rhs, from));
            let mut fact = |v, lo, hi| {
                let facts = self.facts.entry(v).or_default();
                facts.push((from, (lo, hi)));
            };
            match op {
                BinOp::Lt => {
                    fact(lhs, 0, h2.saturating_sub(1));
                    fact(rhs, l1.saturating_add(1), u64::MAX);
                }
                BinOp::Le => {
                    fact(lhs, 0, h2);
                    fact(rhs, l1, u64::MAX);
                }
                BinOp::Gt => {
                    fact(rhs, 0, h1.saturating_sub(1));
                    fact(lhs, l2.saturating_add(1), u64::MAX);
                }
                BinOp::Ge => {
                    fact(rhs, 0, h1);
                    fact(lhs, l2, u64::MAX);
                }
                BinOp::Eq => {
                    fact(lhs, l2, h2);
                    fact(rhs, l1, h1);
                }
                _ => {
                    if (l2, h2) == (0, 0) {
                        fact(lhs, 1, u64::MAX);
                    }
                    if (l1, h1) == (0, 0) {
                        fact(rhs, 1, u64::MAX);
                    }
                }
            }
        }
    }

    /// The range of what `op` gives when it does not stop the program.
    fn result(&self, op: &SsaOp, place: Place) -> Range {
        let at = |v: &ValueId| self.at(*v, place);
        match op {
            SsaOp::ConstInt(c) => u64::try_from(*c).map_or(ANY, |c| (c, c)),
            SsaOp::Copy(v) | SsaOp::Coerce { val: v, .. } => at(v),
            SsaOp::Select {
                then_val, else_val, ..
            } => join(at(then_val), at(else_val)),
            SsaOp::VecGet { vec_val, .. } => self
                .aliases
                .private_class(*vec_val)
                .and_then(|class| self.vec_elems.get(&class).copied())
                .unwrap_or(ANY),
            SsaOp::VecLen { .. } => (0, max_len(op).unwrap_or(u64::MAX)),
            SsaOp::RuntimeCall { callee, .. } => match callee.as_str() {
                callee if super::guards::gives_byte(callee) => (0, u64::from(u8::MAX)),
                "axiom_vec_u8_len" | "axiom_vec_f32_len" | "axiom_str_len" => {
                    (0, max_len(op).unwrap_or(u64::MAX))
                }
                _ => ANY,
            },
            SsaOp::BinOp { op, lhs, rhs } => {
                let ((l1, h1), (l2, h2)) = (at(lhs), at(rhs));
                match op {
                    // A checked operation that does not give the exact result gives none.
                    BinOp::Add => (l1.saturating_add(l2), h1.saturating_add(h2)),
                    BinOp::Sub => (l1.saturating_sub(h2), h1.saturating_sub(l2)),
                    BinOp::Mul => (l1.saturating_mul(l2), h1.saturating_mul(h2)),
                    BinOp::Div => (l1 / h2.max(1), h1 / l2.max(1)),
                    BinOp::Mod => (0, h1.min(h2.saturating_sub(1))),
                    BinOp::WrapAdd if h1.checked_add(h2).is_some() => (l1 + l2, h1 + h2),
                    BinOp::WrapSub if l1 >= h2 => (l1 - h2, h1 - l2),
                    BinOp::WrapMul if h1.checked_mul(h2).is_some() => (l1 * l2, h1 * h2),
                    BinOp::BitAnd => (0, h1.min(h2)),
                    BinOp::BitOr => (l1.max(l2), u64::MAX),
                    BinOp::Shr if l2 == h2 && l2 < 64 => (l1 >> l2, h1 >> l2),
                    BinOp::Shl if l2 == h2 && l2 < 64 && h1 <= u64::MAX >> l2 => {
                        (l1 << l2, h1 << l2)
                    }
                    _ => ANY,
                }
            }
            _ => ANY,
        }
    }

    /// The checked operations that cannot overflow, with the operation that does not check.
    fn safe_arithmetic(&self) -> Vec<(Place, BinOp)> {
        let mut safe = Vec::new();
        for bb in &self.ssa.blocks {
            for (at, inst) in bb.insts.iter().enumerate() {
                let SsaOp::BinOp { op, lhs, rhs } = inst.op else {
                    continue;
                };
                if !inst.may_overflow() || inst.ty != SsaType::U64 {
                    continue;
                }
                let place = (bb.id, at);
                let ((l1, h1), (_, h2)) = (self.at(lhs, place), self.at(rhs, place));
                match op {
                    BinOp::Add if h1.checked_add(h2).is_some() => {
                        safe.push((place, BinOp::WrapAdd));
                    }
                    BinOp::Sub if l1 >= h2 => safe.push((place, BinOp::WrapSub)),
                    BinOp::Mul if h1.checked_mul(h2).is_some() => {
                        safe.push((place, BinOp::WrapMul));
                    }
                    _ => {}
                }
            }
        }
        safe
    }

    /// The checks of `guards` that the ranges answer.
    fn passed_checks(&self) -> Vec<Place> {
        let mut passed = Vec::new();
        let insts = self.ssa.blocks.iter().flat_map(|bb| &bb.insts);
        let tests: HashMap<ValueId, (ValueId, ValueId)> = insts
            .filter_map(|inst| match inst.op {
                SsaOp::BinOp {
                    op: BinOp::Lt,
                    lhs,
                    rhs,
                } => Some((inst.id, (lhs, rhs))),
                _ => None,
            })
            .collect();
        for bb in &self.ssa.blocks {
            for (at, inst) in bb.insts.iter().enumerate() {
                if let SsaOp::Assert {
                    cond,
                    fault: Fault::Overflow,
                } = inst.op
                    && let Some(&(lhs, rhs)) = tests.get(&cond)
                    && [lhs, rhs].iter().all(|&v| self.values[v].is_some())
                    && self.at(lhs, (bb.id, at)).1 < self.at(rhs, (bb.id, at)).0
                {
                    passed.push((bb.id, at));
                }
            }
        }
        passed
    }

    /// Looks for loops with a counter, and for the phis that change by a limited amount in each
    /// round of them. True if this finds something new.
    fn find_sums(&mut self) -> bool {
        let mut position = vec![0; self.ssa.blocks.len()];
        for (at, &bb) in self.rpo.iter().enumerate() {
            position[bb] = at;
        }
        // The inner loops first: what they add is a part of a round of the outer one.
        let mut loops = self.ssa.detect_natural_loops();
        loops.sort_by_key(|&(_, header, _)| Reverse(position[header]));

        let mut found = Sums::default();
        for (entry, header, body) in loops {
            let mut blocks: Vec<BlockId> = body.iter().copied().collect();
            blocks.sort_by_key(|&bb| position[bb]);
            let mut counters = Vec::new();
            let mut growths = Vec::new();
            for phi in &self.ssa.blocks[header].phis {
                let start = phi.incoming.iter().find(|(pred, _)| *pred == entry);
                let growth = self.growth(phi, &blocks, &body, &found);
                let (Some(&(_, start)), Some(growth)) = (start, growth) else {
                    continue;
                };
                let (lo, hi) = self.at(start, (entry, AT_END));
                growths.push((phi.id, hi, growth));
                let up = growth.least >= 1;
                let step = if up { growth.least } else { -growth.most };
                if let (Ok(step @ 1..), false) = (u64::try_from(step), growth.wraps) {
                    counters.push(Counter {
                        phi: phi.id,
                        up,
                        start: if up { lo } else { hi },
                        step,
                    });
                }
            }
            if counters.is_empty() {
                continue;
            }
            let back = self.ssa.blocks[header].preds.iter();
            let completed = back
                .filter(|pred| body.contains(pred))
                .map(|&pred| self.rounds(&counters, (pred, AT_END)));
            let rounds = completed.max().map_or(0, |most| most + 1);
            for (phi, start, growth) in growths {
                let in_loop = found.loops.len();
                found.phis.insert(
                    phi,
                    Sum {
                        start,
                        growth,
                        in_loop,
                    },
                );
            }
            found.loops.push(CountedLoop { counters, rounds });
        }
        let new = found != self.sums;
        self.sums = found;
        new
    }

    /// How much one round of a loop changes the phi of its header, over all ways back to it.
    /// `None` if the new value does not come from the old one by additions alone.
    fn growth(
        &self,
        phi: &PhiNode,
        blocks: &[BlockId],
        body: &BTreeSet<BlockId>,
        inner: &Sums,
    ) -> Option<Growth> {
        if phi.ty != SsaType::U64 {
            return None;
        }
        let either = |a: Option<Growth>, b: Option<Growth>| Some(a?.or(b?));
        let mut known: HashMap<ValueId, Growth> = HashMap::from([(phi.id, Growth::NONE)]);
        for &bb in blocks {
            for merge in &self.ssa.blocks[bb].phis {
                if merge.id == phi.id {
                    continue;
                }
                let from = merge.incoming.iter().filter(|&&(_, v)| v != merge.id);
                let next = match inner.phis.get(&merge.id) {
                    // The way back into the inner loop is what its sum counts.
                    Some(sum) => {
                        let rounds = inner.loops[sum.in_loop].rounds;
                        let all_rounds = Growth {
                            least: sum.growth.least.min(0).saturating_mul(rounds),
                            most: sum.growth.most.max(0).saturating_mul(rounds),
                            wraps: sum.growth.wraps,
                        };
                        from.filter_map(|(_, v)| known.get(v).copied())
                            .reduce(Growth::or)
                            .map(|start| start.then(all_rounds))
                    }
                    None => from
                        .map(|(_, v)| known.get(v).copied())
                        .reduce(either)
                        .flatten(),
                };
                known.extend(next.map(|next| (merge.id, next)));
            }
            for (at, inst) in self.ssa.blocks[bb].insts.iter().enumerate() {
                if inst.ty != SsaType::U64 {
                    continue;
                }
                let next = match &inst.op {
                    SsaOp::Copy(v) | SsaOp::Coerce { val: v, .. } => known.get(v).copied(),
                    SsaOp::Select {
                        then_val, else_val, ..
                    } => either(known.get(then_val).copied(), known.get(else_val).copied()),
                    SsaOp::BinOp { op, lhs, rhs } => self.moved(*op, *lhs, *rhs, (bb, at), &known),
                    _ => None,
                };
                known.extend(next.map(|next| (inst.id, next)));
            }
        }
        phi.incoming
            .iter()
            .filter(|(pred, _)| body.contains(pred))
            .map(|(_, v)| known.get(v).copied())
            .reduce(either)
            .flatten()
    }

    /// The growth of a sum or a difference with one side that comes from the phi.
    fn moved(
        &self,
        op: BinOp,
        lhs: ValueId,
        rhs: ValueId,
        place: Place,
        known: &HashMap<ValueId, Growth>,
    ) -> Option<Growth> {
        let ((l1, h1), (l2, h2)) = (self.at(lhs, place), self.at(rhs, place));
        let (from, (least, most), wraps) = match op {
            BinOp::Add | BinOp::WrapAdd => {
                let wraps = op == BinOp::WrapAdd && h1.checked_add(h2).is_none();
                match known.get(&lhs) {
                    Some(from) => (from, (l2.into(), h2.into()), wraps),
                    None => (known.get(&rhs)?, (l1.into(), h1.into()), wraps),
                }
            }
            BinOp::Sub => (known.get(&lhs)?, (-i128::from(h2), -i128::from(l2)), false),
            BinOp::WrapSub if l1 >= h2 => {
                (known.get(&lhs)?, (-i128::from(h2), -i128::from(l2)), false)
            }
            _ => return None,
        };
        Some(from.then(Growth { least, most, wraps }))
    }
}

impl SsaFn {
    /// Bounds before executing the block's first instruction, including edge facts.
    pub(crate) fn unsigned_max_at_entry(&self, block: BlockId, value: ValueId) -> Option<u64> {
        if self.idom.len() != self.blocks.len() {
            return None;
        }
        Some(Ranges::of(self)?.at(value, (block, 0)).1)
    }
}
