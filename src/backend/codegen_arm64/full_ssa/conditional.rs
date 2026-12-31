//! Vectorize the complete groups of a conditional wrapping sum. The original
//! header still checks the final index and executes the scalar remainder.
use super::*;

pub(super) struct Plan {
    data: u32,
    iv: ValueId,
    end: ValueId,
    sum: ValueId,
    pivot: ValueId,
    compare: u32,
    reverse: bool,
    element: ValueId,
    arms: [ValueId; 2],
}

pub(super) fn plan(ssa: &SsaFn, head: &BasicBlock, layout: &FullSsaLayout) -> Option<Plan> {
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
    let data = layout.cached_vec_data(read.id)?;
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
        || layout.const_ints.get(&one) != Some(&1)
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
            .all(|v| layout.val_types.get(v) == Some(&SsaType::U64))
    {
        return None;
    }
    // This body defines only the element, predicate, selected value and
    // two updates. The only other changing inputs are the header phis.
    let mut arms = [then_val, else_val];
    if arms
        .iter()
        .any(|v| *v == iv || *v == sum || layout.val_types.get(v) != Some(&SsaType::U64))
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
        data,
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

impl Arm64Emitter {
    pub(super) fn emit_conditional_prefix(
        &mut self,
        p: Plan,
        layout: &FullSsaLayout,
    ) -> Result<(), String> {
        self.emit_load_val_word(layout, p.iv, 0, 10);
        self.emit_load_val_word(layout, p.end, 0, 11);
        self.emit(enc_cmp_reg(10, 11));
        let empty = self.emit(0);
        self.emit(0xcb0a_016e); // SUB X14, X11, X10
        self.emit(enc_lsr_imm_x(14, 14, 3));
        let short = self.emit(0);
        self.emit_load_val_word(layout, p.pivot, 0, 13);
        self.emit(0x8b0a_0c0c | (p.data << 5)); // ADD X12, data, X10, LSL #3
        self.emit(0x4e08_0db4); // DUP V20.2D, X13

        // A true NEON lane is all ones, so subtracting the mask counts matches.
        let count = layout.const_ints.get(&p.arms[0]) == Some(&1)
            && layout.const_ints.get(&p.arms[1]) == Some(&0);
        let mut inputs = [None; 2];
        if !count {
            for (slot, value) in p.arms.into_iter().enumerate() {
                if value == p.element {
                    continue;
                }
                inputs[slot] = Some(if value == p.pivot {
                    20
                } else {
                    let reg = 21 + slot as u32;
                    self.emit_load_val_word(layout, value, 0, 13);
                    self.emit(0x4e08_0da0 | reg); // DUP Vd.2D, X13
                    reg
                });
            }
        }
        for r in 4..8 {
            self.emit(0x6f00_e400 | r);
        }
        let top = self.words.len();
        self.emit(0xad40_0580); // LDP Q0,Q1,[X12]
        self.emit(0xad41_0d82); // LDP Q2,Q3,[X12,#32]
        for i in 0..4 {
            let (a, b) = if p.reverse { (20, i) } else { (i, 20) };
            self.emit(p.compare | (b << 16) | (a << 5) | (16 + i));
        }
        for i in 0..4 {
            let op = if count {
                0x6ee0_8400 // SUB
            } else {
                let [yes, no] = inputs.map(|reg| reg.unwrap_or(i));
                self.emit(0x6e60_1c00 | (no << 16) | (yes << 5) | (16 + i)); // BSL
                0x4ee0_8400 // ADD
            };
            self.emit(op | ((16 + i) << 16) | ((4 + i) << 5) | (4 + i));
        }
        self.emit(0x9101_018c); // ADD X12, X12, #64
        self.emit(0x9100_214a); // ADD X10, X10, #8
        self.emit(0xf100_05ce); // SUBS X14, X14, #1
        self.emit(checked_enc_b_cond(self.words.len(), top, COND_NE)?);
        self.emit(0x4ee6_8484); // ADD V4.2D,V4.2D,V6.2D
        self.emit(0x4ee7_84a5); // ADD V5.2D,V5.2D,V7.2D
        self.emit_neon_hreduce_v4_v5_to_x0(0);
        self.emit_load_val_word(layout, p.sum, 0, 1);
        self.emit(enc_add_reg(0, 0, 1));
        self.emit_store_val_word(layout, p.sum, 0, 0);
        self.emit_store_val_word(layout, p.iv, 0, 10);
        let done = self.words.len();
        self.words[empty] = checked_enc_b_cond(empty, done, COND_HS)?;
        self.words[short] = checked_enc_cbz(14, short, done)?;
        self.reg_cache.clear();
        Ok(())
    }
}
