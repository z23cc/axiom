//! Loops that add an affine map of the elements that they keep, for all backends.
//!
//! `sum(a * x + b)` over the kept `x` is `a * sum(x) + b * count`, so the map can move out of the
//! loop. The equation is exact modulo 2^64: it holds for each map that wraps or cannot overflow.

use super::passes::wrap_int;
use super::*;

/// `a * x + b` modulo 2^64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Affine {
    pub(crate) a: u64,
    pub(crate) b: u64,
}

/// The condition that keeps an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guard {
    pub(crate) cond: ValueId,
    /// The value of `cond` for the elements to keep.
    pub(crate) keeps: bool,
}

/// A comparison without a sign that gives all ones or all zeros in each lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneTest {
    /// `x & c != 0`
    Bits,
    Eq,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaneFilter {
    /// The bits of the element to compare, if not all of them.
    pub(crate) bits: Option<u64>,
    pub(crate) test: LaneTest,
    pub(crate) with: u64,
    /// Whether the filter keeps the elements that pass the test, or the others.
    pub(crate) keeps_passing: bool,
}

/// What a kernel needs to replace any number of whole rounds of the loop: with the sum `s` and the
/// number `n` of the elements that `filter` keeps, they add `map.a * s + map.b * n` to `acc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AffineKernel {
    pub(crate) filter: Option<LaneFilter>,
    pub(crate) map: Affine,
}

/// `for iv in start..limit { if guard(x) { acc += map(x) } }`, where `x` is `vec[iv]`.
///
/// The map and the sum either wrap or cannot overflow for an element that the guard keeps.
#[derive(Debug, Clone)]
pub(crate) struct AffineReduction {
    pub(crate) preheader: BlockId,
    pub(crate) header: BlockId,
    /// The only other block of the loop.
    pub(crate) body: BlockId,
    pub(crate) exit: BlockId,
    /// The index advances by one while `iv < limit`.
    pub(crate) iv: ValueId,
    pub(crate) limit: ValueId,
    /// The phi of the sum. Nothing in the loop but the sum uses it.
    pub(crate) acc: ValueId,
    pub(crate) elem: ValueId,
    pub(crate) guard: Option<Guard>,
    pub(crate) map: Affine,
    /// Set if the load needs no check, `iv` and its limit are `u64`, lanes can compute the guard, and
    /// the body does nothing else.
    pub(crate) kernel: Option<AffineKernel>,
}

/// The facts about the whole function that the matcher needs.
struct Facts<'a> {
    ssa: &'a SsaFn,
    values: Values<'a>,
}

enum Values<'a> {
    Collected {
        constants: HashMap<ValueId, u64>,
        types: Vec<Option<&'a SsaType>>,
    },
    Allocated {
        constants: &'a HashMap<ValueId, i128>,
        types: &'a HashMap<ValueId, SsaType>,
    },
}

impl<'a> Facts<'a> {
    fn new(ssa: &'a SsaFn) -> Self {
        let constants = ssa
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .filter_map(|i| match i.op {
                SsaOp::ConstInt(c) => Some((i.id, c as u64)),
                _ => None,
            })
            .collect();
        Self {
            ssa,
            values: Values::Collected {
                constants,
                types: ssa.value_types_map(),
            },
        }
    }

    fn constant(&self, v: ValueId) -> Option<u64> {
        match &self.values {
            Values::Collected { constants, .. } => constants.get(&v).copied(),
            Values::Allocated { constants, .. } => constants.get(&v).map(|&c| c as u64),
        }
    }

    fn is_u64(&self, v: ValueId) -> bool {
        let ty = match &self.values {
            Values::Collected { types, .. } => types[v],
            Values::Allocated { types, .. } => types.get(&v),
        };
        ty == Some(&SsaType::U64)
    }
}

struct Matcher<'a> {
    facts: &'a Facts<'a>,
    body: HashMap<ValueId, &'a SsaInst>,
    elem: ValueId,
    maps: HashMap<ValueId, Affine>,
    used: BTreeSet<ValueId>,
}

impl Matcher<'_> {
    /// The operation of `v` in the loop. A kernel drops it, so it must not be able to fault.
    fn take(&mut self, v: ValueId) -> Option<&SsaOp> {
        let inst = *self.body.get(&v)?;
        if inst.may_overflow(&self.facts.ssa.proven_ops) {
            return None;
        }
        self.used.insert(v);
        Some(&inst.op)
    }

    fn affine(&mut self, v: ValueId) -> Option<Affine> {
        if v == self.elem {
            return Some(Affine { a: 1, b: 0 });
        }
        if let Some(b) = self.facts.constant(v) {
            return Some(Affine { a: 0, b });
        }
        // A value can have many uses, so visit it once.
        if let Some(&known) = self.maps.get(&v) {
            return Some(known);
        }
        let map = self.affine_op(v)?;
        self.maps.insert(v, map);
        Some(map)
    }

    fn affine_op(&mut self, v: ValueId) -> Option<Affine> {
        let (op, lhs, rhs) = match *self.take(v)? {
            SsaOp::Copy(src) => return self.affine(src),
            SsaOp::BinOp { op, lhs, rhs } => (op, lhs, rhs),
            _ => return None,
        };
        let (l, r) = (self.affine(lhs)?, self.affine(rhs)?);
        let scaled = |v: Affine, by: u64| Affine {
            a: v.a.wrapping_mul(by),
            b: v.b.wrapping_mul(by),
        };
        match op {
            BinOp::Add | BinOp::WrapAdd => Some(Affine {
                a: l.a.wrapping_add(r.a),
                b: l.b.wrapping_add(r.b),
            }),
            BinOp::Sub | BinOp::WrapSub => Some(Affine {
                a: l.a.wrapping_sub(r.a),
                b: l.b.wrapping_sub(r.b),
            }),
            BinOp::Mul | BinOp::WrapMul if r.a == 0 => Some(scaled(l, r.b)),
            BinOp::Mul | BinOp::WrapMul if l.a == 0 => Some(scaled(r, l.b)),
            BinOp::Shl if r.a == 0 && r.b < 64 => Some(scaled(l, 1 << r.b)),
            _ => None,
        }
    }

    fn lane_filter(&mut self, guard: Guard) -> Option<LaneFilter> {
        let SsaOp::BinOp { op, lhs, rhs } = *self.take(guard.cond)? else {
            return None;
        };
        // The lanes compare without a sign.
        if !self.facts.is_u64(lhs) || !self.facts.is_u64(rhs) {
            return None;
        }
        let (op, tested, with) = if let Some(c) = self.facts.constant(rhs) {
            (op, lhs, c)
        } else {
            let mirrored = match op {
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                other => other,
            };
            (mirrored, rhs, self.facts.constant(lhs)?)
        };
        let bits = if tested == self.elem {
            None
        } else {
            let SsaOp::BinOp {
                op: BinOp::BitAnd,
                lhs,
                rhs,
            } = *self.take(tested)?
            else {
                return None;
            };
            match (self.facts.constant(lhs), self.facts.constant(rhs)) {
                (None, Some(c)) if lhs == self.elem => Some(c),
                (Some(c), None) if rhs == self.elem => Some(c),
                _ => return None,
            }
        };
        let (test, passing) = match op {
            BinOp::Eq => (LaneTest::Eq, true),
            BinOp::Ne => (LaneTest::Eq, false),
            BinOp::Gt => (LaneTest::Gt, true),
            BinOp::Le => (LaneTest::Gt, false),
            BinOp::Ge => (LaneTest::Ge, true),
            BinOp::Lt => (LaneTest::Ge, false),
            _ => return None,
        };
        let keeps_passing = passing == guard.keeps;
        Some(match bits {
            Some(c) if test == LaneTest::Eq && with == 0 => LaneFilter {
                bits: None,
                test: LaneTest::Bits,
                with: c,
                keeps_passing: !keeps_passing,
            },
            _ => LaneFilter {
                bits,
                test,
                with,
                keeps_passing,
            },
        })
    }
}

impl AffineReduction {
    /// Whether the loop is cheaper without the map. With a guard it can have to count the elements,
    /// which costs as much as to negate one or to add a constant to it.
    pub(crate) fn hoist_pays(&self) -> bool {
        match self.guard {
            Some(_) => !matches!(self.map.a, 0 | 1 | u64::MAX),
            None => self.map != Affine { a: 1, b: 0 },
        }
    }
}

impl SsaFn {
    /// The affine reductions, by header. Run the optimization pipeline first: the matcher needs its
    /// overflow proofs, the selects from if-conversion, and a loop body without dead values.
    pub(crate) fn affine_reductions(&self) -> BTreeMap<BlockId, AffineReduction> {
        let mut facts = None;
        let mut out = BTreeMap::new();
        for bb in &self.blocks {
            if let Some(body) = self.affine_body(bb) {
                let facts = facts.get_or_insert_with(|| Facts::new(self));
                out.extend(match_reduction(facts, bb, body).map(|r| (bb.id, r)));
            }
        }
        out
    }

    /// SSA-Direct already indexed these values during register allocation.
    pub(crate) fn affine_reduction_at(
        &self,
        header: BlockId,
        constants: &HashMap<ValueId, i128>,
        types: &HashMap<ValueId, SsaType>,
    ) -> Option<AffineReduction> {
        let bb = &self.blocks[header];
        let body = self.affine_body(bb)?;
        let facts = Facts {
            ssa: self,
            values: Values::Allocated { constants, types },
        };
        match_reduction(&facts, bb, body)
    }

    fn affine_body(&self, header: &BasicBlock) -> Option<&BasicBlock> {
        let Terminator::Branch { then_bb, .. } = header.term else {
            return None;
        };
        let body = &self.blocks[then_bb];
        (header.phis.len() == 2
            && header.preds.len() == 2
            && body.term == Terminator::Jump(header.id)
            && body.preds == [header.id]
            && body.phis.is_empty()
            && body.insts.iter().any(is_load))
        .then_some(body)
    }

    /// Moves the maps of affine reductions out of their loops, for a backend that has no kernel for
    /// them: the loop only adds, and counts, the elements that it keeps.
    pub(crate) fn hoist_affine_maps(&mut self) {
        let mut hoisted = false;
        for (_, r) in self.affine_reductions() {
            let exit = &self.blocks[r.exit];
            if r.hoist_pays() && exit.preds == [r.header] && exit.phis.is_empty() {
                self.hoist_affine_map(&r);
                hoisted = true;
            }
        }
        if hoisted {
            self.run_copy_prop_and_dce();
            debug_assert_eq!(self.verify_ssa(), Ok(()));
        }
    }

    fn hoist_affine_map(&mut self, r: &AffineReduction) {
        let phis = &self.blocks[r.header].phis;
        let ty = phis.iter().find(|p| p.id == r.acc).unwrap().ty.clone();
        let int = |n| SsaOp::ConstInt(wrap_int(&ty, i128::from(n)));
        // These sums wrap, so they are not in `proven_ops` like the ones that they replace.
        let bin = |op, lhs, rhs| SsaOp::BinOp { op, lhs, rhs };

        let zero = self.append(r.preheader, &ty, int(0));
        let sum_kept = |ssa: &mut Self, sum, each| {
            let kept = match r.guard {
                Some(Guard { cond, keeps }) => {
                    let (then_val, else_val) = if keeps { (each, zero) } else { (zero, each) };
                    let op = SsaOp::Select {
                        cond,
                        then_val,
                        else_val,
                    };
                    ssa.append(r.body, &ty, op)
                }
                None => each,
            };
            ssa.append(r.body, &ty, bin(BinOp::WrapAdd, sum, kept))
        };

        // The old phi becomes the sum of the kept elements.
        let sum_next = sum_kept(self, r.acc, r.elem);
        let mut count = None;
        if r.map.b != 0 && r.guard.is_some() {
            let one = self.append(r.preheader, &ty, int(1));
            let id = self.next_val;
            self.next_val += 1;
            let next = sum_kept(self, id, one);
            self.blocks[r.header].phis.push(PhiNode {
                id,
                var_name: "__kept".into(),
                ty: ty.clone(),
                incoming: vec![(r.preheader, zero), (r.body, next)],
            });
            count = Some(id);
        }
        let mut start = zero;
        let mut seed = zero;
        for phi in &mut self.blocks[r.header].phis {
            for (from, v) in &mut phi.incoming {
                if phi.id == r.iv && *from == r.preheader {
                    start = *v;
                } else if phi.id == r.acc {
                    if *from == r.preheader {
                        seed = std::mem::replace(v, zero);
                    } else {
                        *v = sum_next;
                    }
                }
            }
        }

        let after = std::mem::take(&mut self.blocks[r.exit].insts);
        let a = self.append(r.exit, &ty, int(r.map.a));
        let scaled = self.append(r.exit, &ty, bin(BinOp::WrapMul, r.acc, a));
        let mut total = self.append(r.exit, &ty, bin(BinOp::WrapAdd, seed, scaled));
        if r.map.b != 0 {
            // Without a guard, each round keeps its element.
            let count =
                count.unwrap_or_else(|| self.append(r.exit, &ty, bin(BinOp::WrapSub, r.iv, start)));
            let b = self.append(r.exit, &ty, int(r.map.b));
            let added = self.append(r.exit, &ty, bin(BinOp::WrapMul, count, b));
            total = self.append(r.exit, &ty, bin(BinOp::WrapAdd, total, added));
        }

        let first = self.blocks[r.exit].insts.len();
        self.blocks[r.exit].insts.extend(after);
        let map = HashMap::from([(r.acc, total)]);
        for bb in &mut self.blocks {
            if bb.id == r.header || bb.id == r.body {
                continue;
            }
            for (_, v) in bb.phis.iter_mut().flat_map(|p| &mut p.incoming) {
                *v = resolve_remap(*v, &map);
            }
            let skip = if bb.id == r.exit { first } else { 0 };
            for inst in &mut bb.insts[skip..] {
                inst.op.remap_operands(&map);
            }
            if let Terminator::Branch { cond: v, .. } | Terminator::Return(Some(v)) = &mut bb.term {
                *v = resolve_remap(*v, &map);
            }
        }
        remap_region_vals(&mut self.region, &map);
    }

    fn append(&mut self, to: BlockId, ty: &SsaType, op: SsaOp) -> ValueId {
        let id = self.next_val;
        self.next_val += 1;
        self.blocks[to].insts.push(SsaInst {
            id,
            ty: ty.clone(),
            op,
            span: Span::default(),
        });
        id
    }
}

fn is_load(inst: &SsaInst) -> bool {
    matches!(inst.op, SsaOp::VecGet { .. })
}

fn match_reduction(
    facts: &Facts,
    header: &BasicBlock,
    body: &BasicBlock,
) -> Option<AffineReduction> {
    let Terminator::Branch {
        cond,
        else_bb: exit,
        ..
    } = header.term
    else {
        return None;
    };
    let preheader = *header.preds.iter().find(|&&p| p != body.id)?;
    let is_const = |i: &SsaInst| matches!(i.op, SsaOp::ConstInt(_));
    if exit == body.id || !header.insts.iter().all(|i| i.id == cond || is_const(i)) {
        return None;
    }
    let SsaOp::BinOp {
        op: BinOp::Lt,
        lhs: iv,
        rhs: limit,
    } = header.insts.iter().find(|i| i.id == cond)?.op
    else {
        return None;
    };
    let is_int = |ty: &SsaType| matches!(ty, SsaType::U64 | SsaType::I64);
    let [p, q] = header.phis.as_slice() else {
        return None;
    };
    let (iv_phi, acc_phi) = if p.id == iv { (p, q) } else { (q, p) };
    let acc = acc_phi.id;
    if iv_phi.id != iv || limit == iv || limit == acc || !is_int(&iv_phi.ty) || !is_int(&acc_phi.ty)
    {
        return None;
    }
    let next = |phi: &PhiNode| phi.incoming.iter().find(|i| i.0 == body.id).map(|i| i.1);
    let (iv_next, acc_next) = (next(iv_phi)?, next(acc_phi)?);

    let insts: HashMap<_, _> = body.insts.iter().map(|i| (i.id, i)).collect();
    let is_step = |a, b| a == iv && facts.constant(b) == Some(1);
    match insts.get(&iv_next)?.op {
        SsaOp::BinOp {
            op: BinOp::Add | BinOp::WrapAdd,
            lhs,
            rhs,
        } if is_step(lhs, rhs) || is_step(rhs, lhs) => {}
        _ => return None,
    }

    let mut loads = body.insts.iter().filter(|i| is_load(i));
    let load = loads.next().filter(|_| loads.next().is_none())?;
    let SsaOp::VecGet {
        vec_val: vec,
        idx,
        unchecked,
        ..
    } = load.op
    else {
        return None;
    };
    if idx != iv || !is_int(&load.ty) || insts.contains_key(&vec) {
        return None;
    }

    // The value that the sum `v` adds to `acc`.
    let added = |v: ValueId| {
        let sum = *insts.get(&v)?;
        match sum.op {
            SsaOp::BinOp {
                op: BinOp::Add | BinOp::WrapAdd,
                lhs,
                rhs,
            } if !sum.may_overflow(&facts.ssa.proven_ops) => match (lhs == acc, rhs == acc) {
                (true, false) => Some(rhs),
                (false, true) => Some(lhs),
                _ => None,
            },
            _ => None,
        }
    };
    let select = |v: ValueId| match insts.get(&v)?.op {
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => Some((cond, then_val, else_val)),
        _ => None,
    };
    let mut used = BTreeSet::from([load.id, acc_next, iv_next]);
    // `acc + (cond ? mapped : 0)`, or `cond ? acc + mapped : acc`.
    let (guard, sum, mapped) = if let Some(delta) = added(acc_next) {
        match select(delta) {
            Some((cond, then_val, else_val)) => {
                used.insert(delta);
                let zero = |v| facts.constant(v) == Some(0);
                let (keeps, mapped) = match (zero(then_val), zero(else_val)) {
                    (_, true) => (true, then_val),
                    (true, _) => (false, else_val),
                    _ => return None,
                };
                (Some(Guard { cond, keeps }), acc_next, mapped)
            }
            None => (None, acc_next, delta),
        }
    } else {
        let (cond, then_val, else_val) = select(acc_next)?;
        let (keeps, sum) = match (then_val == acc, else_val == acc) {
            (false, true) => (true, then_val),
            (true, false) => (false, else_val),
            _ => return None,
        };
        used.insert(sum);
        (Some(Guard { cond, keeps }), sum, added(sum)?)
    };
    // The sum is known only after the loop, so nothing in the loop can use it.
    let mut leaks = false;
    for inst in header.insts.iter().chain(&body.insts) {
        inst.op.visit_operands(|v| {
            leaks |= (v == acc && inst.id != sum && inst.id != acc_next)
                || (v == sum && inst.id != acc_next)
                || v == acc_next;
        });
    }
    if leaks {
        return None;
    }

    let mut m = Matcher {
        facts,
        body: insts,
        elem: load.id,
        maps: HashMap::new(),
        used,
    };
    let map = m.affine(mapped)?;
    if map.a == 0 && (guard.is_none() || map.b == 0) {
        return None;
    }
    let lanes = match guard {
        Some(guard) => m.lane_filter(guard).map(Some),
        None => Some(None),
    };
    let kernel = lanes
        .filter(|_| unchecked && facts.is_u64(iv) && facts.is_u64(limit))
        // Whatever the kernel would leave out must have no effect.
        .filter(|_| {
            body.insts
                .iter()
                .all(|i| m.used.contains(&i.id) || is_const(i))
        })
        .map(|filter| AffineKernel { filter, map });
    Some(AffineReduction {
        preheader,
        header: header.id,
        body: body.id,
        exit,
        iv,
        limit,
        acc,
        elem: load.id,
        guard,
        map,
        kernel,
    })
}
