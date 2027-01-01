//! Vectorize the complete groups of a conditional wrapping sum. The original
//! header still checks the final index and executes the scalar remainder.
use super::*;
use crate::opt::ssa::BasicBlock;

pub(crate) struct Plan {
    pub(crate) vec_val: ValueId,
    count: bool,
    pub(crate) iv: ValueId,
    pub(crate) end: ValueId,
    pub(crate) sum: ValueId,
    pivot: ValueId,
    compare: u32,
    reverse: bool,
    pub(crate) element: ValueId,
    arms: [ValueId; 2],
}

pub(crate) fn plan(
    ssa: &SsaFn,
    head: &BasicBlock,
    val_types: &HashMap<ValueId, SsaType>,
    const_ints: &HashMap<ValueId, i128>,
) -> Option<Plan> {
    let [test] = head.insts.as_slice() else {
        return None;
    };
    let Terminator::Branch {
        cond,
        then_bb,
        else_bb,
    } = head.term
    else {
        return None;
    };
    let SsaOp::BinOp {
        op: BinOp::Lt,
        lhs: iv,
        rhs: end,
    } = test.op
    else {
        return None;
    };
    let body = &ssa.blocks[then_bb];
    if test.id != cond
        || then_bb == else_bb
        || head.phis.len() != 2
        || head.preds.len() != 2
        || body.preds.as_slice() != [head.id]
        || !body.phis.is_empty()
        || !matches!(body.term, Terminator::Jump(t) if t==head.id)
    {
        return None;
    }
    let [read, cmp, select, add, step] = body.insts.as_slice() else {
        return None;
    };
    let SsaOp::VecGet {
        vec_val,
        idx,
        unchecked: true,
        ..
    } = read.op
    else {
        return None;
    };
    let pre = *head.preds.iter().find(|&&p| p != then_bb)?;
    if idx != iv
        || !ssa.blocks[pre]
            .insts
            .iter()
            .any(|i| i.id == end && matches!(i.op,SsaOp::VecLen{vec_val:v,..} if v==vec_val))
    {
        return None;
    }
    let SsaOp::BinOp {
        op: BinOp::WrapAdd,
        lhs: base,
        rhs: one,
    } = step.op
    else {
        return None;
    };
    let SsaOp::BinOp {
        op: BinOp::WrapAdd,
        lhs: sum,
        rhs: term,
    } = add.op
    else {
        return None;
    };
    let carried = |id, next| {
        head.phis
            .iter()
            .any(|p| p.id == id && p.ty == SsaType::U64 && p.incoming.contains(&(then_bb, next)))
    };
    if iv != base
        || const_ints.get(&one) != Some(&1)
        || term != select.id
        || !carried(iv, step.id)
        || !carried(sum, add.id)
    {
        return None;
    }
    let SsaOp::Select {
        cond,
        then_val,
        else_val,
    } = select.op
    else {
        return None;
    };
    let SsaOp::BinOp { op, lhs, rhs } = cmp.op else {
        return None;
    };
    let x = read.id;
    let pivot = if lhs == x {
        rhs
    } else if rhs == x {
        lhs
    } else {
        return None;
    };
    // In particular, reject a comparison with the running sum or index.
    if [x, iv, sum].contains(&pivot)
        || cond != cmp.id
        || ![x, pivot, end, select.id]
            .iter()
            .all(|v| val_types.get(v) == Some(&SsaType::U64))
    {
        return None;
    }
    // This body defines only the element, predicate, selected value and
    // two updates. The only other changing inputs are the header phis.
    let mut arms = [then_val, else_val];
    if arms
        .iter()
        .any(|v| *v == iv || *v == sum || val_types.get(v) != Some(&SsaType::U64))
    {
        return None;
    }
    let compare = match op {
        BinOp::Lt | BinOp::Gt => 0x6ee0_3400, // CMHI
        BinOp::Le | BinOp::Ge => 0x6ee0_3c00, // CMHS
        BinOp::Eq | BinOp::Ne => 0x6ee0_8c00, // CMEQ
        _ => return None,
    };
    if op == BinOp::Ne {
        arms.swap(0, 1);
    }
    let reverse = (rhs == x) ^ matches!(op, BinOp::Lt | BinOp::Le);
    Some(Plan {
        vec_val,
        count: const_ints.get(&arms[0]) == Some(&1) && const_ints.get(&arms[1]) == Some(&0),
        iv,
        end,
        sum,
        pivot,
        compare,
        reverse,
        element: x,
        arms,
    })
}

pub(crate) enum Base {
    Handle(u32),
    Data(u32),
}

impl Plan {
    // D8..D23 may hold live SSA values in the direct allocator.
    pub(crate) fn broadcasts(&self) -> impl Iterator<Item = (ValueId, u32)> + '_ {
        std::iter::once((self.pivot, 28)).chain(self.arms.into_iter().enumerate().filter_map(
            |(slot, v)| {
                (!self.count && v != self.element && v != self.pivot)
                    .then_some((v, 29 + slot as u32))
            },
        ))
    }
    pub(crate) fn emit(&self, words: &mut Vec<u32>, iv: u32, acc: u32, limit: u32, base: Base) {
        words.push(enc_cmp_reg(iv, limit));
        let empty = words.len();
        words.push(0);
        words.push(enc_sub_reg(1, limit, iv));
        words.push(enc_lsr_imm(1, 1, 3));
        let short = words.len();
        words.push(0);
        let data = match base {
            Base::Handle(r) => {
                words.push(enc_ldr_x_uoff(0, r, 0));
                0
            }
            Base::Data(r) => r,
        };
        words.push(enc_add_reg_lsl(0, data, iv, 3));
        let inputs = [0, 1].map(|slot| match self.arms[slot] {
            v if v == self.element => None,
            v if v == self.pivot => Some(28),
            _ => Some(29 + slot as u32),
        });
        for r in 4..8 {
            words.push(0x6f00_e400 | r);
        }
        let top = words.len();
        words.push(0xad40_0400); // LDP Q0,Q1,[X0]
        words.push(0xad41_0c02); // LDP Q2,Q3,[X0,#32]
        for i in 0..4 {
            let (a, b) = if self.reverse { (28, i) } else { (i, 28) };
            words.push(self.compare | (b << 16) | (a << 5) | (24 + i));
        }
        for i in 0..4 {
            let op = if self.count {
                0x6ee0_8400 // SUB counts all-ones lanes
            } else {
                let [yes, no] = inputs.map(|reg| reg.unwrap_or(i));
                words.push(0x6e60_1c00 | (no << 16) | (yes << 5) | (24 + i)); // BSL
                0x4ee0_8400 // ADD
            };
            words.push(op | ((24 + i) << 16) | ((4 + i) << 5) | (4 + i));
        }

        words.push(0x9101_0000); // ADD X0, X0, #64
        words.push(0x9100_2000 | (iv << 5) | iv);
        words.push(0xf100_0421); // SUBS X1, X1, #1
        words.push(enc_b_cond(words.len(), top, COND_NE));
        words.push(0x4ee6_8484);
        words.push(0x4ee7_84a5);
        words.push(0x4ee5_8484);
        words.push(0x5ef1_b884); // ADDP D4, V4.2D
        words.push(enc_fmov_x_from_d(0, 4));
        words.push(enc_add_reg(acc, acc, 0));
        words[empty] = enc_b_cond(empty, words.len(), COND_CS);
        words[short] = enc_cbz(1, short, words.len());
    }
}

pub(crate) fn dup(from: u32, to: u32) -> u32 {
    0x4e08_0c00 | (from << 5) | to
}
