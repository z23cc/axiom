//! AAPCS64 C-ABI runtime calls and NEON 128-bit SIMD loops for ARM64 Full-SSA.

use super::*;

impl Arm64Emitter {
    pub(super) fn emit_arm64_c_runtime_call(
        &mut self,
        callee: &str,
        args: &[ValueId],
        layout: &FullSsaLayout,
        i8_bool_ret: bool,
        expected_ret_f64: Option<bool>,
    ) -> Result<(), String> {
        if !self.jit_mode {
            return Err(format!(
                "`--fast` standalone ARM64 cannot call runtime `{callee}` — use `--jit` or `axiom build`"
            ));
        }
        let (addr, ret_f64) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)
            .ok_or_else(|| {
                format!(
                    "`--jit` ARM64 does not support runtime symbol `{callee}` — use `axiom build`"
                )
            })?;
        if let Some(exp) = expected_ret_f64 {
            if exp != ret_f64 {
                return Err(format!(
                    "`--jit` ARM64 extern fn `{callee}` return ABI mismatch with built-in runtime symbol"
                ));
            }
        }
        let mut xi = 0u32;
        let mut di = 0u32;
        for &av in args {
            let is_fp = layout.val_types.get(&av) == Some(&SsaType::F64);
            if is_fp {
                if di >= 8 {
                    return Err(format!("`--jit` ARM64 call `{callee}` exceeds 8 FP args"));
                }
                self.emit_load_val_word(layout, av, 0, 9);
                self.emit(enc_fmov_d_from_x(di, 9));
                di += 1;
            } else {
                if xi >= 8 {
                    return Err(format!("`--jit` ARM64 call `{callee}` exceeds 8 int args"));
                }
                self.emit_load_val_word(layout, av, 0, xi);
                xi += 1;
            }
        }
        let rt_site = self.words.len();
        for w in encode_imm64_fixed4(16, addr) {
            self.emit(w);
        }
        self.jit_rt_patches.push((rt_site, callee.to_string()));
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        } else if i8_bool_ret {
            self.emit(0x9240_1c00); // AND X0, X0, #0xff
            self.emit(enc_cmp_imm(0, 0));
            self.emit(enc_cset(0, COND_NE));
        }
        Ok(())
    }

    // ========================================================================
    // Pure-SSA ARM64 NEON 128-bit SIMD Reduction Codegen
    // ========================================================================

    pub(super) fn emit_neon_vec_accum_v4_v5(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(0x4ee2_8484); // ADD V4.2D, V4.2D, V2.2D
                self.emit(0x4ee3_84a5); // ADD V5.2D, V5.2D, V3.2D
            }
            2 => {
                self.emit(0x6e22_1c84); // EOR V4.16B, V4.16B, V2.16B
                self.emit(0x6e23_1ca5); // EOR V5.16B, V5.16B, V3.16B
            }
            _ => {
                self.emit(0x4e62_d484); // FADD V4.2D, V4.2D, V2.2D
                self.emit(0x4e63_d4a5); // FADD V5.2D, V5.2D, V3.2D
            }
        }
    }

    pub(super) fn emit_neon_hreduce_v4_v5_to_x0(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(0x4ee5_8484); // ADD V4.2D, V4.2D, V5.2D
                self.emit(0x5ef1_b884); // ADDP D4, V4.2D
                self.emit(enc_fmov_x_from_d(0, 4));
            }
            2 => {
                self.emit(0x6e25_1c84); // EOR V4.16B, V4.16B, V5.16B
                self.emit(0x4e08_3c80); // UMOV X0, V4.D[0]
                self.emit(0x4e18_3c81); // UMOV X1, V4.D[1]
                self.emit(enc_eor_reg(0, 0, 1));
            }
            _ => {
                self.emit(0x4e65_d484); // FADD V4.2D, V4.2D, V5.2D
                self.emit(0x7e70_d884); // FADDP D4, V4.2D
                self.emit(enc_fmov_x_from_d(0, 4));
            }
        }
    }

    pub(super) fn emit_neon_combine_x0_into_alloca(
        &mut self,
        layout: &FullSsaLayout,
        acc_slot: ValueId,
        rop: u8,
    ) {
        // X0 holds delta; preserves X10, X11, X12!
        self.emit(enc_mov_reg(1, 0)); // X1 = delta
        let acc_off = layout.alloca_offs[&acc_slot];
        self.emit_load_fp_neg(0, acc_off); // X0 = old acc
        match rop {
            0 => {
                self.emit(enc_add_reg(0, 0, 1));
            }
            1 => {
                self.emit(enc_sub_reg(0, 0, 1));
            }
            2 => {
                self.emit(enc_eor_reg(0, 0, 1));
            }
            3 => {
                self.emit(enc_fmov_d_from_x(0, 0));
                self.emit(enc_fmov_d_from_x(1, 1));
                self.emit(0x1e61_2800); // FADD D0, D0, D1
                self.emit(enc_fmov_x_from_d(0, 0));
            }
            _ => {
                self.emit(enc_fmov_d_from_x(0, 0));
                self.emit(enc_fmov_d_from_x(1, 1));
                self.emit(0x1e61_3800); // FSUB D0, D0, D1
                self.emit(enc_fmov_x_from_d(0, 0));
            }
        }
        self.emit_store_fp_neg(0, acc_off);
    }

    pub(super) fn emit_inc_alloca_by_1(&mut self, layout: &FullSsaLayout, slot: ValueId) {
        let off = layout.alloca_offs[&slot];
        self.emit_load_fp_neg(0, off);
        self.emit(enc_add_imm(0, 0, 1));
        self.emit_store_fp_neg(0, off);
    }

    pub(super) fn emit_ssa_neon_simd_loop(
        &mut self,
        ssa: &SsaFn,
        sl: &SsaSimdLoop,
        layout: &FullSsaLayout,
    ) -> Result<(), String> {
        let iv_off = layout.alloca_offs[&sl.iv_slot];
        let false_cond = if sl.signed { COND_GE } else { COND_HS };

        match &sl.kind {
            SsaSimdKind::VecStream {
                vec_val,
                vec_slot,
                checked,
            } => {
                // X10 = start (from iv_slot), X11 = end
                self.emit_load_fp_neg(10, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 11);
                self.emit(enc_cmp_reg(10, 11));
                let j_done = self.emit(0);

                // X12 = AxVec* handle
                if let Some(vs) = vec_slot {
                    let voff = layout.alloca_offs[vs];
                    self.emit_load_fp_neg(12, voff);
                } else {
                    self.emit_load_val_word(layout, *vec_val, 0, 12);
                }

                // Pre-loop bounds check: BOTH `start < len` (unsigned — catches negative signed
                // start!) AND `end <= len` (unsigned) before touching `data + start*8`!
                if *checked {
                    if let Some((oob_addr, _)) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
                    {
                        self.cur_fn_used_abs_addr = true;
                        self.emit(0xf940_058d); // LDR X13, [X12, #8] (AxVec.len)
                        self.emit(enc_cmp_reg(10, 13)); // unsigned start < len
                        let j_start_ok = self.emit(0); // B.LO .check_end
                        self.emit(enc_mov_reg(0, 12));
                        self.emit(enc_mov_reg(1, 10));
                        self.emit_imm64_reg(16, oob_addr);
                        self.emit(0xd63f_0200);
                        let check_end = self.words.len();
                        self.words[j_start_ok] = enc_b_cond(j_start_ok, check_end, COND_LO);

                        self.emit(enc_cmp_reg(11, 13)); // unsigned end <= len
                        let j_inb = self.emit(0);
                        self.emit(enc_mov_reg(0, 12));
                        self.emit(enc_sub_imm(1, 11, 1));
                        self.emit_imm64_reg(16, oob_addr);
                        self.emit(0xd63f_0200);
                        let inb = self.words.len();
                        self.words[j_inb] = enc_b_cond(j_inb, inb, COND_LS);
                    }
                }

                // X12 = AxVec.data + start*8
                self.emit(0xf940_018c); // LDR X12, [X12]
                self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3

                // X11 = count = end - start; X10 = count >> 2; X11 = count & 3
                self.emit(enc_sub_reg(11, 11, 10));
                self.emit(0xd342_fd6a); // LSR X10, X11, #2
                self.emit(0x9240_056b); // AND X11, X11, #3

                self.emit(0x6f00_e404); // MOVI V4.2D, #0
                self.emit(0x6f00_e405); // MOVI V5.2D, #0
                let j_skip_vec = self.emit(0);

                let vec_top = self.words.len();
                self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32
                self.emit_neon_vec_accum_v4_v5(sl.rop);
                self.emit(0xf100_054a); // SUBS X10, X10, #1
                let back = self.words.len();
                self.emit(enc_b_cond(back, vec_top, COND_NE));

                let skip_vec = self.words.len();
                self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);

                self.emit_neon_hreduce_v4_v5_to_x0(sl.rop);
                self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder tail (0..3 elements)
                let j_skip_rem = self.emit(0);
                let rem_top = self.words.len();
                self.emit(0xf840_8580); // LDR X0, [X12], #8
                self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit(0xf100_056b); // SUBS X11, X11, #1
                let rback = self.words.len();
                self.emit(enc_b_cond(rback, rem_top, COND_NE));

                let done = self.words.len();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                self.words[j_skip_rem] = enc_cbz(11, j_skip_rem, done);
            }
            SsaSimdKind::PureCompute {
                lane_insts,
                rhs_val,
            } => {
                let body_insts = &ssa.blocks[sl.body_bb].insts;

                // Guard: if start >= end -> done
                self.emit_load_fp_neg(10, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 11);
                self.emit(enc_cmp_reg(10, 11));
                let j_done = self.emit(0);

                // X13 = vec_end = end - ((end - start) & 3)
                self.emit(enc_sub_reg(12, 11, 10));
                self.emit(0x9240_058c); // AND X12, X12, #3
                self.emit(enc_sub_reg(13, 11, 12));

                self.emit(0x6f00_e404); // MOVI V4.2D, #0
                self.emit(0x6f00_e405); // MOVI V5.2D, #0

                let vec_top = self.words.len();
                self.emit_load_fp_neg(0, iv_off);
                self.emit(enc_cmp_reg(0, 13));
                let j_vec_exit = self.emit(0);

                // 4x unrolled SSA lane evaluations -> V2.2D & V3.2D
                let ins_opcodes = [0x4e08_1c02u32, 0x4e18_1c02, 0x4e08_1c03, 0x4e18_1c03];
                for ins_op in ins_opcodes {
                    for &ii in lane_insts {
                        self.emit_full_ssa_inst(&body_insts[ii], layout)?;
                    }
                    self.emit_load_val_word(layout, *rhs_val, 0, 0);
                    self.emit(ins_op);
                    self.emit_inc_alloca_by_1(layout, sl.iv_slot);
                }

                self.emit_neon_vec_accum_v4_v5(sl.rop);
                let vback = self.words.len();
                self.emit(enc_b(vback, vec_top));

                let vec_done = self.words.len();
                self.words[j_vec_exit] = enc_b_cond(j_vec_exit, vec_done, false_cond);

                self.emit_neon_hreduce_v4_v5_to_x0(sl.rop);
                self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder loop (0..3 iterations)
                let rem_top = self.words.len();
                self.emit_load_fp_neg(0, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 1);
                self.emit(enc_cmp_reg(0, 1));
                let j_rem_exit = self.emit(0);
                for &ii in lane_insts {
                    self.emit_full_ssa_inst(&body_insts[ii], layout)?;
                }
                self.emit_load_val_word(layout, *rhs_val, 0, 0);
                self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit_inc_alloca_by_1(layout, sl.iv_slot);
                let rback = self.words.len();
                self.emit(enc_b(rback, rem_top));

                let done = self.words.len();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                self.words[j_rem_exit] = enc_b_cond(j_rem_exit, done, false_cond);
            }
        }
        Ok(())
    }
}
