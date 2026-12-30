//! NEON kernel for fused `filter().map().fold(+%)` loops in SSA-Direct ARM64 codegen.
//!
//! Masking the mapped lanes costs as many operations per element as the scalar loop. This kernel
//! instead moves an affine map out of the loop:
//!   `sum(a * x + b)` over the kept `x` is `a * sum(x) + b * count`.
//! The equation is exact modulo 2^64, so it holds for each map that wraps or cannot overflow.
//!
//! Loops without a filter can also shift and combine the bits of the element first, and use values
//! from before the loop. See [`LaneSum`].

use super::*;

/// Elements in one round of the loop: two `LDP`s of two registers with two lanes.
const ROUND: u32 = 8;
/// With fewer elements than this, the setup and the final sums cost more than the lanes save.
pub(super) const MIN_ELEMS: u32 = 2 * ROUND;

/// `a * x + b` modulo 2^64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Affine {
    a: u64,
    b: u64,
}

/// A comparison that gives all ones or all zeros in each lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneTest {
    /// `x & c != 0`
    Bits,
    Eq,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Filter {
    /// The bits of the element to compare, if not all of them.
    bits: Option<u64>,
    test: LaneTest,
    with: u64,
    /// Whether the filter keeps the elements that pass the test, or the others.
    keeps_passing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AffineReduction {
    filter: Option<Filter>,
    map: Affine,
}

/// The values of a loop with one `VecGet` and one accumulator.
pub(super) struct ReductionValues {
    pub(super) elem: ValueId,
    pub(super) delta: ValueId,
    pub(super) acc_next: ValueId,
    pub(super) iv_next: ValueId,
}

/// The registers of such a loop.
pub(super) struct ReductionRegs {
    pub(super) vec: u32,
    pub(super) iv: u32,
    pub(super) acc: u32,
}

pub(super) enum Kernel {
    Affine(AffineReduction),
    LaneSum(LaneSum),
}

/// A kernel to emit after the function, so that short vectors do not jump over it.
pub(super) struct ColdKernel<'a> {
    pub(super) kernel: Kernel,
    pub(super) body: &'a [SsaInst],
    pub(super) vals: ReductionValues,
    pub(super) regs: ReductionRegs,
    /// The branch that enters the kernel.
    pub(super) entry: usize,
    /// The scalar loop for four elements, which needs `iv <= X17`.
    pub(super) scalar_rounds: usize,
    /// The scalar loop for one element.
    pub(super) scalar_hdr: usize,
}

pub(super) fn match_kernel(
    ssa: &SsaFn,
    body: &[SsaInst],
    vals: &ReductionValues,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
) -> Option<Kernel> {
    match_affine_reduction(ssa, body, vals, const_ints, val_types)
        .map(Kernel::Affine)
        .or_else(|| match_lane_sum(ssa, body, vals, const_ints, val_types).map(Kernel::LaneSum))
}

struct Matcher<'a> {
    body: HashMap<ValueId, &'a SsaInst>,
    const_ints: &'a HashMap<ValueId, i128>,
    val_types: &'a HashMap<ValueId, SsaType>,
    proven: &'a BTreeSet<ValueId>,
    elem: ValueId,
    maps: HashMap<ValueId, Affine>,
    used: BTreeSet<ValueId>,
}

impl Matcher<'_> {
    fn constant(&self, v: ValueId) -> Option<u64> {
        self.const_ints.get(&v).map(|&c| c as u64)
    }

    /// The operation of `v` in the loop. The kernel drops it, so it must not be able to fault.
    fn take(&mut self, v: ValueId) -> Option<&SsaOp> {
        let inst = *self.body.get(&v)?;
        if inst.may_overflow(self.proven) {
            return None;
        }
        self.used.insert(v);
        Some(&inst.op)
    }

    fn affine(&mut self, v: ValueId) -> Option<Affine> {
        if v == self.elem {
            return Some(Affine { a: 1, b: 0 });
        }
        if let Some(b) = self.constant(v) {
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

    fn filter(&mut self, cond: ValueId) -> Option<Filter> {
        let SsaOp::BinOp { op, lhs, rhs } = *self.take(cond)? else {
            return None;
        };
        // The lanes compare without a sign.
        let is_u64 = |v| self.val_types.get(v) == Some(&SsaType::U64);
        if ![lhs, rhs].iter().all(is_u64) {
            return None;
        }
        let (op, tested, with) = if let Some(c) = self.constant(rhs) {
            (op, lhs, c)
        } else {
            let mirrored = match op {
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                other => other,
            };
            (mirrored, rhs, self.constant(lhs)?)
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
            match (self.constant(lhs), self.constant(rhs)) {
                (None, Some(c)) if lhs == self.elem => Some(c),
                (Some(c), None) if rhs == self.elem => Some(c),
                _ => return None,
            }
        };
        let (test, keeps_passing) = match op {
            BinOp::Eq => (LaneTest::Eq, true),
            BinOp::Ne => (LaneTest::Eq, false),
            BinOp::Gt => (LaneTest::Gt, true),
            BinOp::Le => (LaneTest::Gt, false),
            BinOp::Ge => (LaneTest::Ge, true),
            BinOp::Lt => (LaneTest::Ge, false),
            _ => return None,
        };
        Some(match bits {
            Some(c) if test == LaneTest::Eq && with == 0 => Filter {
                bits: None,
                test: LaneTest::Bits,
                with: c,
                keeps_passing: !keeps_passing,
            },
            _ => Filter {
                bits,
                test,
                with,
                keeps_passing,
            },
        })
    }
}

/// Matches a loop body that adds an affine map of each kept element, and does nothing else.
fn match_affine_reduction(
    ssa: &SsaFn,
    body: &[SsaInst],
    vals: &ReductionValues,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
) -> Option<AffineReduction> {
    let mut m = Matcher {
        body: body.iter().map(|i| (i.id, i)).collect(),
        const_ints,
        val_types,
        proven: &ssa.proven_ops,
        elem: vals.elem,
        maps: HashMap::new(),
        used: BTreeSet::from([vals.elem, vals.acc_next, vals.iv_next]),
    };
    let select = match m.body.get(&vals.delta).map(|i| &i.op) {
        Some(&SsaOp::Select {
            cond,
            then_val,
            else_val,
        }) => Some((cond, then_val, else_val)),
        _ => None,
    };
    let (filter, map) = if let Some((cond, then_val, else_val)) = select {
        m.used.insert(vals.delta);
        let mut filter = m.filter(cond)?;
        let mapped = if m.constant(else_val) == Some(0) {
            then_val
        } else if m.constant(then_val) == Some(0) {
            filter.keeps_passing = !filter.keeps_passing;
            else_val
        } else {
            return None;
        };
        (Some(filter), m.affine(mapped)?)
    } else {
        (None, m.affine(vals.delta)?)
    };
    // Whatever the kernel would leave out must have no effect.
    let covered = |i: &SsaInst| m.used.contains(&i.id) || matches!(i.op, SsaOp::ConstInt(_));
    if (map.a == 0 && (filter.is_none() || map.b == 0)) || !body.iter().all(covered) {
        return None;
    }
    Some(AffineReduction { filter, map })
}

/// A loop that adds `f(t)` for each element, where `t` is the element after some [`LaneOp`]s and `f`
/// is affine, with coefficients that can be values from before the loop.
///
/// The lanes only sum `t`. The scalar instructions of `f` then give the total, because modulo 2^64
///   `f(t1) + ... + f(tn)` is `f(t1 + ... + tn) + (n - 1) * f(0)`.
pub(super) struct LaneSum {
    /// The value `t`, which the body computes.
    pub(super) lane: ValueId,
    /// The steps from the element to `t`.
    pub(super) ops: Vec<LaneOp>,
    /// The values between the element and `t`. `f` does not use them.
    pub(super) inner: Vec<ValueId>,
    /// Whether `f(0)` can be other than zero.
    pub(super) offset: bool,
}

/// An operation on each element. An operand is a constant or a value from before the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaneOp {
    And(ValueId),
    Or(ValueId),
    Xor(ValueId),
    /// A shift right by 1 to 63.
    Shr {
        count: u32,
        signed: bool,
    },
}

/// How a value of the body depends on the lane value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Invariant,
    Affine { offset: bool },
}

struct LaneMatcher<'a> {
    body: &'a [SsaInst],
    const_ints: &'a HashMap<ValueId, i128>,
    val_types: &'a HashMap<ValueId, SsaType>,
    proven: &'a BTreeSet<ValueId>,
    elem: ValueId,
    lane: Option<ValueId>,
    shapes: HashMap<ValueId, Shape>,
}

impl LaneMatcher<'_> {
    /// The caller has already refused each body that uses the index or the accumulator in a map.
    fn is_invariant(&self, v: ValueId) -> bool {
        let is_int = matches!(self.val_types.get(&v), Some(SsaType::U64 | SsaType::I64));
        let is_const = |i: &SsaInst| matches!(i.op, SsaOp::ConstInt(_));
        is_int && self.body.iter().all(|i| i.id != v || is_const(i))
    }

    /// Only one value can be the lane value: `f` has one variable.
    fn as_lane(&mut self, v: ValueId) -> Option<Shape> {
        let lane = *self.lane.get_or_insert(v);
        (lane == v).then_some(Shape::Affine { offset: false })
    }

    /// The steps from the element to `lane`, and the values between them.
    fn steps(&self, lane: ValueId) -> Option<(Vec<LaneOp>, Vec<ValueId>)> {
        let (mut ops, mut inner) = (Vec::new(), Vec::new());
        let mut v = lane;
        while v != self.elem {
            if v != lane {
                inner.push(v);
            }
            let inst = self.body.iter().find(|i| i.id == v)?;
            if !matches!(inst.ty, SsaType::U64 | SsaType::I64) {
                return None;
            }
            let (op, lhs, rhs) = match inst.op {
                SsaOp::Copy(src) => {
                    v = src;
                    continue;
                }
                SsaOp::BinOp { op, lhs, rhs } => (op, lhs, rhs),
                _ => return None,
            };
            if op == BinOp::Shr {
                let count = *self.const_ints.get(&rhs)?;
                if !(1..64).contains(&count) {
                    return None;
                }
                let is_i64 = |v| self.val_types.get(v) == Some(&SsaType::I64);
                ops.push(LaneOp::Shr {
                    count: count as u32,
                    signed: [lhs, rhs].iter().any(is_i64),
                });
                v = lhs;
                continue;
            }
            let (next, operand) = if self.is_invariant(rhs) {
                (lhs, rhs)
            } else {
                (rhs, lhs)
            };
            if !self.is_invariant(operand) {
                return None;
            }
            ops.push(match op {
                BinOp::BitAnd => LaneOp::And(operand),
                BinOp::BitOr => LaneOp::Or(operand),
                BinOp::BitXor => LaneOp::Xor(operand),
                _ => return None,
            });
            v = next;
        }
        ops.reverse();
        let operands = ops.iter().filter(|op| !matches!(op, LaneOp::Shr { .. }));
        (operands.count() <= LANE_OPERANDS.len()).then_some((ops, inner))
    }

    fn shape(&mut self, v: ValueId) -> Option<Shape> {
        if v == self.elem {
            return self.as_lane(v);
        }
        if self.is_invariant(v) {
            return Some(Shape::Invariant);
        }
        // A value can have many uses, so visit it once.
        if let Some(&known) = self.shapes.get(&v) {
            return Some(known);
        }
        let shape = self.shape_of_inst(v)?;
        self.shapes.insert(v, shape);
        Some(shape)
    }

    fn shape_of_inst(&mut self, v: ValueId) -> Option<Shape> {
        use Shape::{Affine, Invariant};
        let body = self.body;
        let inst = body.iter().find(|i| i.id == v)?;
        // A checked operation would see the sum of the lanes, which no element has to equal.
        if !matches!(inst.ty, SsaType::U64 | SsaType::I64) || inst.may_overflow(self.proven) {
            return None;
        }
        let (op, lhs, rhs) = match inst.op {
            SsaOp::Copy(src) => return self.shape(src),
            SsaOp::BinOp { op, lhs, rhs } => (op, lhs, rhs),
            _ => return None,
        };
        if matches!(
            op,
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shr
        ) {
            return self.as_lane(v);
        }
        let (l, r) = (self.shape(lhs)?, self.shape(rhs)?);
        match op {
            BinOp::Add | BinOp::WrapAdd | BinOp::Sub | BinOp::WrapSub => Some(match (l, r) {
                (Invariant, Invariant) => Invariant,
                (Affine { offset: l }, Affine { offset: r }) => Affine { offset: l || r },
                _ => Affine { offset: true },
            }),
            BinOp::Mul | BinOp::WrapMul if l == Invariant => Some(r),
            // A shift by any count is a product with a power of two.
            BinOp::Mul | BinOp::WrapMul | BinOp::Shl if r == Invariant => Some(l),
            _ => None,
        }
    }
}

/// Matches a loop body that adds `f(t)` of each element, and does nothing else.
fn match_lane_sum(
    ssa: &SsaFn,
    body: &[SsaInst],
    vals: &ReductionValues,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
) -> Option<LaneSum> {
    let mut m = LaneMatcher {
        body,
        const_ints,
        val_types,
        proven: &ssa.proven_ops,
        elem: vals.elem,
        lane: None,
        shapes: HashMap::new(),
    };
    let Shape::Affine { offset } = m.shape(vals.delta)? else {
        return None;
    };
    let lane = m.lane?;
    let (ops, inner) = m.steps(lane)?;
    // The scalar instructions run again after the lanes, so each one must be a part of `f` or `t`.
    let covered = |i: &SsaInst| {
        [vals.elem, vals.acc_next, vals.iv_next].contains(&i.id)
            || m.shapes.contains_key(&i.id)
            || inner.contains(&i.id)
            || matches!(i.op, SsaOp::ConstInt(_))
    };
    body.iter().all(covered).then_some(LaneSum {
        lane,
        ops,
        inner,
        offset,
    })
}

/// Starts a kernel, which needs `X17 = limit - 4`, and `X16 = X17 - iv` for [`MIN_ELEMS`] or more
/// elements. Sets `X1` and `X16` to the number of rounds and `X3` to the first element.
pub(super) fn begin_rounds(words: &mut Vec<u32>, regs: &ReductionRegs) {
    words.push(enc_add_imm(16, 16, 4));
    words.push(enc_lsr_imm(16, 16, ROUND.trailing_zeros())); // X16 = rounds
    words.push(enc_mov_reg(1, 16));
    words.push(enc_ldr_x_uoff(3, regs.vec, 0));
    words.push(enc_add_reg_lsl(3, 3, regs.iv, 3)); // X3 = &data[iv]
}

/// Moves `iv` to the first element after the whole rounds, which the register `rounds` counts, and
/// returns to the scalar loop for four elements or for one.
pub(super) fn end_rounds(words: &mut Vec<u32>, cold: &ColdKernel, rounds: u32) -> Option<()> {
    let iv = cold.regs.iv;
    words.push(enc_add_reg_lsl(iv, iv, rounds, ROUND.trailing_zeros()));
    words.push(enc_cmp_reg(iv, 17));
    words.push(try_enc_b_cond(words.len(), cold.scalar_rounds, COND_LS)?);
    words.push(enc_b(words.len(), cold.scalar_hdr));
    Some(())
}

/// Sets `rd` to the sum of the lanes in the four registers from `first`.
fn emit_total(words: &mut Vec<u32>, first: u32, rd: u32) {
    words.push(enc_add_2d(first, first, first + 1));
    words.push(enc_add_2d(first + 2, first + 2, first + 3));
    words.push(enc_add_2d(first, first, first + 2));
    words.push(enc_addp_d(first, first));
    words.push(enc_fmov_x_from_d(rd, first));
}

/// The registers for the operands of the [`LaneOp`]s.
const LANE_OPERANDS: [u32; 4] = [5, 4, 6, 7];

/// After [`begin_rounds`], sets `X0` to the sum of the elements, each after `ops`. `load` gives the
/// register of an operand, which can be `X0`. Returns the register that then has the number of
/// rounds, which is not `X16` because the scalar instructions can use it.
///
/// Uses `X0`, `X1`, `X3`, `X4`, `V0..V7` and `V24..V27`: the register allocator gives them to no
/// value.
pub(super) fn emit_lane_sum(
    words: &mut Vec<u32>,
    ops: &[LaneOp],
    load: impl Fn(&mut Vec<u32>, ValueId) -> Option<u32>,
) -> Option<u32> {
    const SUMS: u32 = 24;
    const ROUNDS: u32 = 4;
    let mut free = LANE_OPERANDS.iter();
    let mut steps = Vec::new();
    for &op in ops {
        let vm = match op {
            LaneOp::And(v) | LaneOp::Or(v) | LaneOp::Xor(v) => {
                let (vm, from) = (*free.next()?, load(words, v)?);
                words.push(enc_dup_2d(vm, from));
                vm
            }
            LaneOp::Shr { .. } => 0,
        };
        steps.push((op, vm));
    }
    for reg in 0..4 {
        words.push(enc_movi_2d_zero(SUMS + reg));
    }

    let top = words.len();
    words.push(enc_ldp_q_post32(0, 1, 3));
    words.push(enc_ldp_q_post32(2, 3, 3));
    for reg in 0..4 {
        for &(op, vm) in &steps {
            words.push(match op {
                LaneOp::And(_) => enc_and_16b(reg, reg, vm),
                LaneOp::Or(_) => enc_orr_16b(reg, reg, vm),
                LaneOp::Xor(_) => enc_eor_16b(reg, reg, vm),
                LaneOp::Shr { count, signed } => enc_shr_2d(reg, reg, count, signed),
            });
        }
        words.push(enc_add_2d(SUMS + reg, SUMS + reg, reg));
    }
    words.push(enc_subs_imm(1, 1, 1));
    let back = words.len();
    words.push(enc_b_cond(back, top, COND_NE));

    emit_total(words, SUMS, 0);
    words.push(enc_mov_reg(ROUNDS, 16));
    Some(ROUNDS)
}

/// After [`emit_lane_sum`], adds `of_zero` to `acc` for each element but one.
pub(super) fn emit_offsets(words: &mut Vec<u32>, acc: u32, of_zero: u32) {
    words.push(enc_lsl_imm(1, 4, ROUND.trailing_zeros()));
    words.push(enc_sub_imm(1, 1, 1));
    words.push(enc_mul(1, 1, of_zero));
    words.push(enc_add_reg(acc, acc, 1));
}

/// After [`begin_rounds`], adds an affine map with constants to `acc` for each element that the filter
/// keeps. Returns the register that has the number of rounds.
///
/// Uses `X0..X3`, `X16`, `V0..V5` and `V24..V31`: the register allocator gives them to no value.
pub(super) fn emit_affine_reduction(
    words: &mut Vec<u32>,
    plan: &AffineReduction,
    regs: &ReductionRegs,
) -> u32 {
    const ELEMS: [u32; 2] = [0, 1];
    const MASKS: [u32; 2] = [2, 3];
    const WITH: u32 = 4;
    const BITS: u32 = 5;
    const SUMS: u32 = 24;
    const COUNTS: u32 = 28;
    let Affine { a, b } = plan.map;
    let sums = a != 0;
    // Without a filter, the count is the number of elements.
    let counts = b != 0 && plan.filter.is_some();

    if let Some(f) = plan.filter {
        emit_imm64_reg(words, 0, f.with);
        words.push(enc_dup_2d(WITH, 0));
        if let Some(bits) = f.bits {
            emit_imm64_reg(words, 0, bits);
            words.push(enc_dup_2d(BITS, 0));
        }
    }
    for reg in 0..4 {
        if sums {
            words.push(enc_movi_2d_zero(SUMS + reg));
        }
        if counts {
            words.push(enc_movi_2d_zero(COUNTS + reg));
        }
    }

    let top = words.len();
    for pair in 0..2 {
        words.push(enc_ldp_q_post32(ELEMS[0], ELEMS[1], 3));
        for half in 0..2 {
            let (x, mask) = (ELEMS[half], MASKS[half]);
            let acc = pair * 2 + half as u32;
            if let Some(f) = plan.filter {
                let tested = if f.bits.is_some() {
                    words.push(enc_and_16b(mask, x, BITS));
                    mask
                } else {
                    x
                };
                words.push(match f.test {
                    LaneTest::Bits => enc_cmtst_2d(mask, tested, WITH),
                    LaneTest::Eq => enc_cmeq_2d(mask, tested, WITH),
                    LaneTest::Gt => enc_cmhi_2d(mask, tested, WITH),
                    LaneTest::Ge => enc_cmhs_2d(mask, tested, WITH),
                });
                if sums {
                    words.push(if f.keeps_passing {
                        enc_and_16b(x, x, mask)
                    } else {
                        enc_bic_16b(x, x, mask)
                    });
                }
            }
            if sums {
                words.push(enc_add_2d(SUMS + acc, SUMS + acc, x));
            }
            if counts {
                // A lane that passed is -1.
                words.push(enc_add_2d(COUNTS + acc, COUNTS + acc, mask));
            }
        }
    }
    words.push(enc_subs_imm(1, 1, 1));
    let back = words.len();
    words.push(enc_b_cond(back, top, COND_NE));

    let add_times = |words: &mut Vec<u32>, val: u32, by: u64| {
        if by != 1 {
            emit_imm64_reg(words, 2, by);
            words.push(enc_mul(val, val, 2));
        }
        words.push(enc_add_reg(regs.acc, regs.acc, val));
    };
    if sums {
        emit_total(words, SUMS, 0);
        add_times(words, 0, a);
    }
    if b != 0 {
        match plan.filter {
            Some(f) => {
                emit_total(words, COUNTS, 1); // X1 = -passed
                if f.keeps_passing {
                    words.push(enc_sub_reg(1, 31, 1));
                } else {
                    words.push(enc_add_reg_lsl(1, 1, 16, ROUND.trailing_zeros()));
                }
            }
            None => words.push(enc_lsl_imm(1, 16, ROUND.trailing_zeros())),
        }
        add_times(words, 1, b);
    }
    16
}

#[cfg(test)]
mod tests {
    use crate::ast::Item;
    use crate::codegen_ssa_arm64::emit_ssa_fn_arm64_obj;
    use crate::ssa::SsaLowering;

    fn check_kernel(source: &str, expected: bool) {
        let mut module = crate::parser::parse_module(source).unwrap();
        crate::mono::specialize_module(&mut module);
        let Item::Fn(f) = &module.items[0] else {
            panic!("expected function")
        };
        let lowering = SsaLowering::new(&module);
        for (path, ssa) in [
            ("direct", lowering.for_codegen_with_proof(f, false).unwrap()),
            ("full", lowering.lower_full(f, false, &mut 0).unwrap().0),
        ] {
            let code = emit_ssa_fn_arm64_obj(&ssa).unwrap();
            // CMTST, CMEQ, CMHI or CMHS .2D, ignoring the three register fields.
            let found = code.words.iter().any(|word| {
                matches!(
                    word & 0xffe0_fc00,
                    0x4ee0_8c00 | 0x6ee0_8c00 | 0x6ee0_3400 | 0x6ee0_3c00
                )
            });
            assert_eq!(found, expected, "{path}: {source}");
            assert_eq!(
                code.loops_vectorized,
                usize::from(expected),
                "{path}: {source}"
            );
        }
    }

    #[test]
    fn arena_pipeline_uses_neon() {
        check_kernel(
            "module arena_fused_iter
            fn bench() -> u64 {
                let n = 1024;
                let mut v = Vec.with_capacity(n);
                for i in 0..n { v.push((i * 5 + 1) & 1023); }
                let mut total = 0;
                for p in 0..10 {
                    let s = v.filter(|x| x % 2 == 0).map(|x| x * 3 + 1)
                             .fold(0, |acc, y| acc +% y);
                    total = total +% s;
                }
                total
            }",
            true,
        );
    }

    #[test]
    fn only_safe_affine_sums_use_neon() {
        for (chain, expected) in [
            (
                "filter(|x| x > 8).map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)",
                true,
            ),
            (
                "filter(|x| x > 8).map(|x| x * 3 + 1).fold(7, |a, y| a +% y)",
                false,
            ),
            (
                "map(|x| x +% 1).filter(|x| x > 8).fold(7, |a, y| a +% y)",
                false,
            ),
            ("filter(|x| x % 3 == 0).fold(7, |a, y| a +% y)", false),
            ("filter(|x| x > 8).fold(7, |a, y| a ^ y)", false),
        ] {
            check_kernel(
                &format!(
                    "module m
                    fn sum(n: u64) -> u64 {{
                        let mut v = Vec.with_capacity(n);
                        for i in 0..n {{ v.push(i); }}
                        v.{chain}
                    }}"
                ),
                expected,
            );
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kernel {
        Scalar,
        ConstantAffine,
        Lane(&'static [u32]),
        SignedShift,
        SpilledOperands,
    }

    const ADD: u32 = 0x4ee0_8400;
    const AND: u32 = 0x4e20_1c00;
    const ORR: u32 = 0x4ea0_1c00;
    const EOR: u32 = 0x6e20_1c00;
    const USHR_7: u32 = 0x6f79_0400;
    const SSHR_3: u32 = 0x4f7d_0400;

    fn check_lane_sum(source: &str, expected: Kernel) {
        use Kernel::*;
        let mut module = crate::parser::parse_module(source).unwrap();
        crate::mono::specialize_module(&mut module);
        let Item::Fn(f) = &module.items[0] else {
            panic!("expected function")
        };
        let lowering = SsaLowering::new(&module);
        // Only full SSA lowers the mixed u64 element and i64 operand in the signed shift.
        let mut paths = Vec::new();
        if expected != SignedShift {
            paths.push(("direct", lowering.for_codegen_with_proof(f, false).unwrap()));
        }
        paths.push(("full", lowering.lower_full(f, false, &mut 0).unwrap().0));
        for (path, ssa) in paths {
            let code = emit_ssa_fn_arm64_obj(&ssa).unwrap();
            assert_eq!(
                code.loops_vectorized,
                usize::from(expected != Scalar),
                "{path}: {source}"
            );

            // Only the lane sum loads Q0/Q1 and Q2/Q3 back to back from [X3], #32.
            let top = code
                .words
                .windows(2)
                .position(|w| w == [0xacc1_0460, 0xacc1_0c62]);
            let ops: &[u32] = match expected {
                Scalar | ConstantAffine => {
                    assert!(top.is_none(), "{path}: {source}");
                    continue;
                }
                Lane(ops) => ops,
                SignedShift => &[EOR, SSHR_3],
                SpilledOperands => &[AND, EOR],
            };
            let top = top.unwrap_or_else(|| panic!("{path}: {source}"));
            assert!(
                code.words[..top].contains(&0xd65f_03c0),
                "no RET before kernel: {path}: {source}"
            );

            // Ignore register fields but keep the shift amount. Each vector ends with ADD .2D.
            let round: Vec<_> = code.words[top + 2..]
                .iter()
                .map_while(|word| match word & 0xffe0_fc00 {
                    op @ (ADD | AND | ORR | EOR) => Some(op),
                    _ => match word & 0xffff_fc00 {
                        op @ (USHR_7 | SSHR_3) => Some(op),
                        _ => None,
                    },
                })
                .collect();
            let mut steps = ops.to_vec();
            steps.push(ADD);
            assert_eq!(round, steps.repeat(4), "{path}: {source}");
            if expected == SpilledOperands {
                assert!(code.spills_used >= 2, "{path}: {source}");
                // LDR X0, [X29, #slot*8] followed by DUP V5.2D or V4.2D, X0.
                let reload = |dup| {
                    code.words[..top]
                        .windows(2)
                        .find(|w| w[0] & 0xffc0_03ff == 0xf940_03a0 && w[1] == dup)
                        .unwrap_or_else(|| panic!("missing DUP {dup:x}: {path}: {source}"))[0]
                };
                assert_ne!(reload(0x4e08_0c05), reload(0x4e08_0c04), "{path}: {source}");
            }
        }
    }

    #[test]
    fn lane_sum_requires_one_affine_lane_and_a_wrapping_sum() {
        use Kernel::*;
        let prefix = "module m
            fn sum(len: u64, k: u64, b: u64) -> u64 {
                let mut v = Vec.with_capacity(len);
                for i in 0..len { v.push(i); }";
        for (delta, expected) in [
            ("x +% b", Lane(&[])),
            ("x *% k +% b", Lane(&[])),
            ("x & 255", Lane(&[AND])),
            ("x & k", Lane(&[AND])),
            ("x ^ k", Lane(&[EOR])),
            ("x | k", Lane(&[ORR])),
            ("x >> 7", Lane(&[USHR_7])),
            ("(x >> 7) & 255", Lane(&[USHR_7, AND])),
            ("((x >> 7) & k) *% b +% 1", Lane(&[USHR_7, AND])),
            ("(x & k) ^ b", Lane(&[AND, EOR])),
            ("(((x & k) ^ b) | 5) & 127", Lane(&[AND, EOR, ORR, AND])),
            ("((((x & k) ^ b) | 5) & 127) ^ 17", Scalar),
            ("(x & 1023) *% k +% b", Lane(&[AND])),
            ("x << k", Lane(&[])),
            ("x % 1024", Lane(&[AND])),
            ("(x & 1023) * 3 + 1", Lane(&[AND])),
            ("x *% 3 +% 1", ConstantAffine),
            ("x * k + b", Scalar),
            ("(x & 7) *% k +% x", Scalar),
            ("(x & k) +% (x & b)", Scalar),
            ("x *% x", Scalar),
            ("x +% i", Scalar),
            ("x % 1000", Scalar),
            ("x >> k", Scalar),
            ("(x *% 3) ^ k", Scalar),
            ("(x ^ k) +% x", Scalar),
            ("(x >> 7) +% ((x >> 7) & 255)", Scalar),
        ] {
            check_lane_sum(
                &format!(
                    "{prefix}
                let n = v.len();
                let mut acc = 0;
                for i in 0..n {{
                    let x = v.get(i);
                    acc = acc +% ({delta});
                }}
                acc
            }}"
                ),
                expected,
            );
        }
        for (chain, expected) in [
            ("map(|x| x *% k +% b).fold(0, |a, y| a +% y)", Lane(&[])),
            ("map(|x| x & 255).fold(0, |a, y| a + y)", Scalar),
            ("map(|x| x & 255).fold(0, |a, y| a ^ y)", Scalar),
            ("filter(|x| x > k).fold(0, |a, y| a +% y)", Scalar),
            ("filter(|x| x > 8).fold(0, |a, y| a +% y)", ConstantAffine),
        ] {
            check_lane_sum(&format!("{prefix} v.{chain} }}"), expected);
        }
    }

    #[test]
    fn lane_sum_needs_two_rounds_at_a_constant_limit() {
        for (limit, expected) in [(15, Kernel::Scalar), (16, Kernel::Lane(&[EOR]))] {
            check_lane_sum(
                &format!(
                    "module m
                    fn sum(k: u64) -> u64 {{
                        let mut v = Vec.with_capacity({limit});
                        for i in 0..{limit} {{ v.push(i); }}
                        let mut acc = 0;
                        for i in 0..{limit} {{ acc = acc +% (v.get_unchecked(i) ^ k); }}
                        acc
                    }}"
                ),
                expected,
            );
        }
    }

    #[test]
    fn lane_sum_shifts_a_signed_lane() {
        check_lane_sum(
            "module m
             fn sum(k: i64, b: i64) -> i64 {
                 let mut v = Vec.with_capacity(19);
                 for i in 0..19 { v.push(i -% 7); }
                 let n = v.len();
                 let mut acc = -3;
                 for i in 0..n {
                     let x = v.get(i);
                     acc = acc +% (((x ^ k) >> 3) *% b);
                 }
                 acc
             }",
            Kernel::SignedShift,
        );
    }

    #[test]
    fn lane_sum_reloads_spilled_operands() {
        check_lane_sum(
            "module m
             fn sum(len: u64, k: u64, b: u64, mask: u64, p: u64, q: u64, r: u64, s: u64) -> u64 {
                 let a = p ^ q;
                 let c = q ^ r;
                 let d = r ^ s;
                 let mut acc = a +% c +% d +% p +% q +% r +% s;
                 let mut v = Vec.with_capacity(len);
                 for i in 0..len { v.push(i *% 9223372036854775809); }
                 let n = v.len();
                 for i in 0..n {
                     let x = v.get(i);
                     acc = acc +% (((x & mask) ^ b) *% k +% 11);
                 }
                 acc +% n +% k +% b +% mask
             }",
            Kernel::SpilledOperands,
        );
    }
}
