//! NEON kernel for fused `filter().map().fold(+%)` loops in SSA-Direct ARM64 codegen.
//!
//! Masking the mapped lanes costs as many operations per element as the scalar loop. This kernel
//! instead moves an affine map out of the loop:
//!   `sum(a * x + b)` over the kept `x` is `a * sum(x) + b * count`.
//! The equation is exact modulo 2^64, so it holds for each map that wraps or cannot overflow.

use super::*;

/// Elements in one round of the loop: two `LDP`s of two registers with two lanes.
const ROUND: u32 = 8;
/// With fewer rounds than this, the setup and the final sums cost more than the lanes save.
const MIN_ROUNDS: u32 = 2;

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
pub(super) fn match_affine_reduction(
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

/// Emits the kernel in front of the scalar loop for four elements, which needs `X17 = limit - 4`
/// and `iv <= X17`. The kernel leaves `iv` at the first element after its whole rounds and falls
/// through to that loop. Returns the branch to patch for when fewer than four elements remain.
///
/// Uses `X0..X3`, `X16`, `V0..V5` and `V24..V31`: the register allocator gives them to no value.
pub(super) fn emit_affine_reduction(
    words: &mut Vec<u32>,
    plan: &AffineReduction,
    regs: &ReductionRegs,
) -> usize {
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

    words.push(enc_sub_reg(16, 17, regs.iv));
    words.push(enc_add_imm(16, 16, 4));
    words.push(enc_lsr_imm(16, 16, ROUND.trailing_zeros())); // X16 = rounds
    words.push(enc_cmp_imm(16, MIN_ROUNDS));
    let skip_short = words.len();
    words.push(0); // B.LO .short
    words.push(enc_mov_reg(1, 16));
    words.push(enc_ldr_x_uoff(3, regs.vec, 0));
    words.push(enc_add_reg_lsl(3, 3, regs.iv, 3)); // X3 = &data[iv]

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

    let total = |words: &mut Vec<u32>, first: u32, rd: u32| {
        words.push(enc_add_2d(first, first, first + 1));
        words.push(enc_add_2d(first + 2, first + 2, first + 3));
        words.push(enc_add_2d(first, first, first + 2));
        words.push(enc_addp_d(first, first));
        words.push(enc_fmov_x_from_d(rd, first));
    };
    let add_times = |words: &mut Vec<u32>, val: u32, by: u64| {
        if by != 1 {
            emit_imm64_reg(words, 2, by);
            words.push(enc_mul(val, val, 2));
        }
        words.push(enc_add_reg(regs.acc, regs.acc, val));
    };
    if sums {
        total(words, SUMS, 0);
        add_times(words, 0, a);
    }
    if b != 0 {
        match plan.filter {
            Some(f) => {
                total(words, COUNTS, 1); // X1 = -passed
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
    words.push(enc_add_reg_lsl(
        regs.iv,
        regs.iv,
        16,
        ROUND.trailing_zeros(),
    ));

    words.push(enc_cmp_reg(regs.iv, 17));
    let few_remain = words.len();
    words.push(0); // B.HI

    let short = words.len();
    words[skip_short] = enc_b_cond(skip_short, short, COND_CC);
    few_remain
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
}
