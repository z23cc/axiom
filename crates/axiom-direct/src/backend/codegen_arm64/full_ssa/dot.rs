//! Four-way associative reductions over pairs of u64 elements. NEON
//! lacks a two-lane u64 multiply. The original loop handles the remainder.
use super::*;

enum Base {
    Cached(u32),
    Guard(ValueId),
}

impl Arm64Emitter {
    pub(super) fn emit_dot_groups(
        &mut self,
        ssa: &SsaFn,
        head: &BasicBlock,
        layout: &FullSsaLayout,
    ) -> Result<(), String> {
        let Some(p) = crate::backend::vec_stream::pair_reduction(
            ssa,
            head,
            &layout.const_ints,
            &layout.val_types,
            |vec, id, unchecked| match (unchecked, layout.cached_vec_data(id)) {
                (true, Some(reg)) => Base::Cached(reg),
                _ => Base::Guard(vec),
            },
        ) else {
            return Ok(());
        };
        let lane_op = match p.op {
            BinOp::WrapMul => None,
            BinOp::WrapAdd => Some(0x4ee2_8400u32),
            BinOp::WrapSub => Some(0x6ee2_8400),
            BinOp::BitAnd => Some(0x4e22_1c00),
            BinOp::BitOr => Some(0x4ea2_1c00),
            BinOp::BitXor => Some(0x6e22_1c00),
            _ => return Ok(()),
        };
        self.emit_load_val_word(layout, p.iv, 0, 10);
        self.emit_load_val_word(layout, p.end, 0, 11);
        self.emit_load_val_word(layout, p.sum, 0, 9);
        self.emit(enc_cmp_reg(10, 11));
        let empty = self.emit(0);
        self.emit(0xcb0a_016e); // x14 = end - iv
        self.emit(enc_lsr_imm_x(14, 14, 2));
        let short = self.emit(0);
        // The exact loop body cannot mutate either handle. If a whole range
        // is not safe, resume at the original IV to preserve first-fault order.
        let mut guards = [None; 2];
        for ((base, ptr), guard) in p.bases.into_iter().zip([12u32, 13]).zip(&mut guards) {
            let base = match base {
                Base::Cached(reg) => reg,
                Base::Guard(id) => {
                    self.emit_load_val_word(layout, id, 0, ptr);
                    let null = self.emit(0);
                    self.emit(0xf940_0400 | (ptr << 5)); // ldr x0,[ptr,#8]
                    self.emit(enc_cmp_reg(0, 11));
                    *guard = Some((null, self.emit(0), ptr));
                    self.emit(0xf940_0000 | (ptr << 5) | ptr); // data
                    ptr
                }
            };
            self.emit(0x8b0a_0c00 | (base << 5) | ptr); // data + (iv << 3)
        }
        // Vector instruction without register fields, and scalar X9 = X9 op X0.
        let (combine, finish) = match p.fold {
            BinOp::BitAnd => (0x4e20_1c00u32, 0x8a00_0129),
            BinOp::BitOr => (0x4ea0_1c00, 0xaa00_0129),
            BinOp::BitXor => (0x6e20_1c00, 0xca00_0129),
            _ => (0x4ee0_8400, 0x8b00_0129),
        };
        if lane_op.is_some() {
            self.simd_loops_vectorized += 1;
            if p.fold == BinOp::BitAnd {
                self.emit(0x6ee4_8c84); // cmeq with itself gives all ones
                self.emit(0x6ee5_8ca5);
            } else {
                self.emit(0x6f00_e404); // zero V4 and V5
                self.emit(0x6f00_e405);
            }
        } else {
            for r in 0..3 {
                self.emit(0xaa1f_03e0 | r);
            }
        }
        let top = self.words.len();
        if let Some(op) = lane_op {
            self.emit(0xacc1_0580); // ldp q0,q1,[x12],#32
            self.emit(0xacc1_0da2); // ldp q2,q3,[x13],#32
            self.emit(op);
            self.emit(op | (1 << 16) | (1 << 5) | 1); // V1 = V1 op V3
            self.emit(combine | 0x0084); // V4 op V0
            self.emit(combine | 0x0001_00a5); // V5 op V1
        } else {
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
        }
        self.emit(0x9100_114a); // iv += 4
        self.emit(0xf100_05ce); // subs x14, x14, #1
        self.emit(checked_enc_b_cond(
            self.words.len(),
            top,
            cmp_cond_true(BinOp::Ne, false),
        )?);
        if lane_op.is_some() {
            self.emit(combine | 0x0005_0084); // V4 op V5
            if p.fold == BinOp::WrapAdd {
                self.emit(0x5ef1_b884); // addp d4,v4.2d
            } else {
                self.emit(0x6e04_4080); // ext v0.16b,v4.16b,v4.16b,#8 swaps lanes
                self.emit(combine | 0x0084);
            }
            self.emit(0x9e66_0080); // fmov x0,d4
            self.emit(finish);
        } else {
            for r in 0..3 {
                self.emit(0x8b00_0129 | (r << 16));
            } // sum += xr
        }
        let done = self.words.len();
        self.words[empty] = checked_enc_b_cond(empty, done, cmp_cond_true(BinOp::Lt, false) ^ 1)?;
        self.words[short] = checked_enc_cbz(14, short, done)?;
        for (null, bounds, ptr) in guards.into_iter().flatten() {
            self.words[null] = checked_enc_cbz(ptr, null, done)?;
            self.words[bounds] = checked_enc_b_cond(bounds, done, cmp_cond_true(BinOp::Lt, false))?;
        }
        self.emit_store_val_word(layout, p.sum, 0, 9);
        self.emit_store_val_word(layout, p.iv, 0, 10);
        self.reg_cache.clear();
        Ok(())
    }
}
