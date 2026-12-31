//! Four independent scalar accumulators for wrapping u64 products. NEON
//! lacks a two-lane u64 multiply. The original loop handles the remainder.
use super::*;

struct Dot {
    iv: ValueId,
    end: ValueId,
    sum: ValueId,
    bases: [u32; 2],
}

fn plan(ssa: &SsaFn, head: &BasicBlock, layout: &FullSsaLayout) -> Option<Dot> {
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
    if cond != test.id
        || then_bb == else_bb
        || head.preds.len() != 2
        || head.phis.len() != 2
        || body.preds != [head.id]
        || !body.phis.is_empty()
        || !matches!(body.term,Terminator::Jump(t) if t==head.id)
    {
        return None;
    }
    let [a, b, mul, add, step] = body.insts.as_slice() else {
        return None;
    };
    let base = |read: &SsaInst| match read.op {
        SsaOp::VecGet {
            idx,
            unchecked: true,
            ..
        } if idx == iv => layout.cached_vec_data(read.id),
        _ => None,
    };
    let SsaOp::BinOp {
        op: BinOp::WrapMul,
        lhs,
        rhs,
    } = mul.op
    else {
        return None;
    };
    let SsaOp::BinOp {
        op: BinOp::WrapAdd,
        lhs: sum,
        rhs: product,
    } = add.op
    else {
        return None;
    };
    let SsaOp::BinOp {
        op: BinOp::WrapAdd,
        lhs: index,
        rhs: one,
    } = step.op
    else {
        return None;
    };
    let carried = |id, next| {
        head.phis
            .iter()
            .any(|p| p.id == id && p.ty == SsaType::U64 && p.incoming.contains(&(then_bb, next)))
    };
    if (lhs, rhs) != (a.id, b.id)
        || product != mul.id
        || index != iv
        || sum == iv
        || end == sum
        || end == iv
        || layout.const_ints.get(&one) != Some(&1)
        || !carried(iv, step.id)
        || !carried(sum, add.id)
        || [a.id, b.id, mul.id, end]
            .iter()
            .any(|v| layout.val_types.get(v) != Some(&SsaType::U64))
    {
        return None;
    }
    Some(Dot {
        iv,
        end,
        sum,
        bases: [base(a)?, base(b)?],
    })
}

impl Arm64Emitter {
    pub(super) fn emit_dot_groups(
        &mut self,
        ssa: &SsaFn,
        head: &BasicBlock,
        layout: &FullSsaLayout,
    ) -> Result<(), String> {
        let Some(p) = plan(ssa, head, layout) else {
            return Ok(());
        };
        self.emit_load_val_word(layout, p.iv, 0, 10);
        self.emit_load_val_word(layout, p.end, 0, 11);
        self.emit_load_val_word(layout, p.sum, 0, 9);
        self.emit(enc_cmp_reg(10, 11));
        let empty = self.emit(0);
        self.emit(0xcb0a_016e); // x14 = end - iv
        self.emit(enc_lsr_imm_x(14, 14, 2));
        let short = self.emit(0);
        for (base, ptr) in p.bases.into_iter().zip([12, 13]) {
            self.emit(0x8b0a_0c00 | (base << 5) | ptr); // data + (iv << 3)
        }
        for r in 0..3 {
            self.emit(0xaa1f_03e0 | r);
        }
        let top = self.words.len();
        for (off, accs) in [(0u32, [9u32, 0]), (2, [1, 2])] {
            for (ptr, lo) in [(12u32, 3u32), (13, 5)] {
                self.emit(0xa940_0000 | (off << 15) | ((lo + 1) << 10) | (ptr << 5) | lo);
                // LDP
            }
            for (acc, x, y) in [(accs[0], 3u32, 5u32), (accs[1], 4, 6)] {
                self.emit(0x9b00_0000 | (y << 16) | (acc << 10) | (x << 5) | acc);
                // MADD
            }
        }
        self.emit(0x9100_818c); // advance both pointers by 32 bytes
        self.emit(0x9100_81ad);
        self.emit(0x9100_114a); // iv += 4
        self.emit(0xf100_05ce); // subs x14, x14, #1
        self.emit(checked_enc_b_cond(
            self.words.len(),
            top,
            cmp_cond_true(BinOp::Ne, false),
        )?);
        for r in 0..3 {
            self.emit(0x8b00_0129 | (r << 16));
        } // sum += xr
        let done = self.words.len();
        self.words[empty] = checked_enc_b_cond(empty, done, cmp_cond_true(BinOp::Lt, false) ^ 1)?;
        self.words[short] = checked_enc_cbz(14, short, done)?;
        self.emit_store_val_word(layout, p.sum, 0, 9);
        self.emit_store_val_word(layout, p.iv, 0, 10);
        self.reg_cache.clear();
        Ok(())
    }
}
