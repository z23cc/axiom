//! AAPCS64 C-ABI runtime calls and NEON 128-bit SIMD loops for ARM64 Full-SSA.

use super::*;
use crate::backend::codegen_ssa_arm64::{map_hit, map_probe};

impl Arm64Emitter {
    pub(super) fn emit_arm64_c_runtime_call(
        &mut self,
        callee: &str,
        args: &[ValueId],
        layout: &FullSsaLayout,
        i8_bool_ret: bool,
        expected_ret_f64: Option<bool>,
    ) -> Result<(), String> {
        if !self.jit_mode && !self.obj_mode {
            return Err(format!(
                "`--fast` standalone ARM64 cannot call runtime `{callee}` — use `--jit` or `axiom build`"
            ));
        }
        let ret_f64 = if let Some((_, rf)) =
            crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)
        {
            if let Some(exp) = expected_ret_f64
                && exp != rf
            {
                return Err(format!(
                    "`--jit` ARM64 extern fn `{callee}` return ABI mismatch with built-in runtime symbol"
                ));
            }
            rf
        } else if self.obj_mode {
            expected_ret_f64.unwrap_or(false)
        } else {
            return Err(format!(
                "`--jit` ARM64 does not support runtime symbol `{callee}` — use `axiom build`"
            ));
        };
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
        let hit = (callee == "axiom_map_at").then(|| map_probe(&mut self.words));
        self.emit_ext_rt_call(callee)?;
        if let Some(hit) = hit {
            map_hit(&mut self.words, hit);
        }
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

    /// Register-resident 4-way split-accumulator fast path for integer `PureCompute` loops
    /// (zero stack loads/stores inside the loop; keeps `iv` in `X10`, `vec_end` in `X13`,
    /// 4 independent accumulators in `X2..X5`, hoisted constants in `X6..X9`, temps in `X0,X1,X11,X12,X14..X17`).
    #[allow(clippy::too_many_arguments)]
    fn try_emit_reg_pure_compute(
        &mut self,
        body_insts: &[SsaInst],
        lane_insts: &[usize],
        rhs_val: ValueId,
        sl: &SsaSimdLoop,
        layout: &FullSsaLayout,
        iv_off: usize,
        false_cond: u32,
    ) -> bool {
        if sl.rop > 2 {
            return false;
        }
        let mut consts: HashMap<ValueId, i128> = HashMap::new();
        let mut val_map: HashMap<ValueId, u32> = HashMap::new();
        let mut const_regs: Vec<(ValueId, u64, u32)> = Vec::new();
        let mut const_pool: &[u32] = &[6, 7, 8, 9];
        let temp_pool: &[u32] = &[0, 1, 11, 12, 14, 15, 16, 17];
        let mut next_temp = 0usize;

        // Pass 1: validate every instruction fits in pure register integer ops and allocate regs.
        for &ii in lane_insts {
            let inst = &body_insts[ii];
            if !matches!(inst.ty, SsaType::U64 | SsaType::I64) {
                return false;
            }
            match &inst.op {
                SsaOp::Load { ptr, .. } if *ptr == sl.iv_slot => {
                    val_map.insert(inst.id, 10); // X10 = live iv
                }
                SsaOp::ConstInt(c) => {
                    consts.insert(inst.id, *c);
                }
                SsaOp::Copy(src) | SsaOp::Coerce { val: src, .. } => {
                    if let Some(&r) = val_map.get(src) {
                        val_map.insert(inst.id, r);
                    } else if let Some(&c) = consts.get(src) {
                        consts.insert(inst.id, c);
                    } else {
                        return false;
                    }
                }
                SsaOp::BinOp { op, lhs, rhs } => {
                    let supported = matches!(
                        op,
                        BinOp::Add
                            | BinOp::WrapAdd
                            | BinOp::Sub
                            | BinOp::WrapSub
                            | BinOp::Mul
                            | BinOp::WrapMul
                            | BinOp::BitAnd
                            | BinOp::BitOr
                            | BinOp::BitXor
                            | BinOp::Shl
                            | BinOp::Shr
                    );
                    if !supported {
                        return false;
                    }
                    // Ensure lhs is available (register or hoistable constant)
                    if !val_map.contains_key(lhs) {
                        let Some(&c) = consts.get(lhs) else {
                            return false;
                        };
                        if const_pool.is_empty() {
                            return false;
                        }
                        let r = const_pool[0];
                        const_pool = &const_pool[1..];
                        const_regs.push((*lhs, c as u64, r));
                        val_map.insert(*lhs, r);
                    }
                    // Check if rhs can be an immediate, else hoist into const_pool
                    let rhs_is_imm = if let Some(&c) = consts.get(rhs) {
                        match op {
                            BinOp::Add | BinOp::WrapAdd | BinOp::Sub | BinOp::WrapSub => {
                                (0..4096).contains(&c)
                            }
                            BinOp::Shl | BinOp::Shr => (1..64).contains(&c),
                            _ => false,
                        }
                    } else {
                        false
                    };
                    if !rhs_is_imm && !val_map.contains_key(rhs) {
                        let Some(&c) = consts.get(rhs) else {
                            return false;
                        };
                        if const_pool.is_empty() {
                            return false;
                        }
                        let r = const_pool[0];
                        const_pool = &const_pool[1..];
                        const_regs.push((*rhs, c as u64, r));
                        val_map.insert(*rhs, r);
                    }
                    if next_temp >= temp_pool.len() {
                        return false;
                    }
                    val_map.insert(inst.id, temp_pool[next_temp]);
                    next_temp += 1;
                }
                _ => return false,
            }
        }
        let Some(&res_reg) = val_map.get(&rhs_val) else {
            return false;
        };

        // Pass 2: emit hoisted constants + 4-way split-accumulator loop (ZERO stack traffic!)
        for &(_, bits, r) in &const_regs {
            self.emit_imm64_reg(r, bits);
        }
        // X2 = X3 = X4 = X5 = 0
        self.emit(0xd280_0002); // MOVZ X2, #0
        self.emit(0xd280_0003); // MOVZ X3, #0
        self.emit(0xd280_0004); // MOVZ X4, #0
        self.emit(0xd280_0005); // MOVZ X5, #0

        let vec_top = self.bind_label();
        self.emit(enc_cmp_reg(10, 13));
        let j_vec_exit = self.emit(0);

        for lane in 0..4u32 {
            for &ii in lane_insts {
                let inst = &body_insts[ii];
                if let SsaOp::BinOp { op, lhs, rhs } = &inst.op {
                    let rd = val_map[&inst.id];
                    let rn = val_map[lhs];
                    let rc = consts.get(rhs).copied();
                    match (op, rc) {
                        (BinOp::Add | BinOp::WrapAdd, Some(c)) if (0..4096).contains(&c) => {
                            self.emit(0x9100_0000 | ((c as u32) << 10) | (rn << 5) | rd);
                        }
                        (BinOp::Sub | BinOp::WrapSub, Some(c)) if (0..4096).contains(&c) => {
                            self.emit(0xd100_0000 | ((c as u32) << 10) | (rn << 5) | rd);
                        }
                        (BinOp::Shl, Some(c)) if (1..64).contains(&c) => {
                            let sh = c as u32;
                            let immr = (64 - sh) & 63;
                            let imms = 63 - sh;
                            self.emit(0xd340_0000 | (immr << 16) | (imms << 10) | (rn << 5) | rd);
                        }
                        (BinOp::Shr, Some(c)) if (1..64).contains(&c) => {
                            let sh = c as u32;
                            if inst.ty == SsaType::I64 {
                                // ASR Xd, Xn, #sh
                                self.emit(0x9340_fc00 | (sh << 16) | (rn << 5) | rd);
                            } else {
                                // LSR Xd, Xn, #sh
                                self.emit(0xd340_fc00 | (sh << 16) | (rn << 5) | rd);
                            }
                        }
                        _ => {
                            let rm = val_map[rhs];
                            let w = match op {
                                BinOp::Add | BinOp::WrapAdd => enc_add_reg(rd, rn, rm),
                                BinOp::Sub | BinOp::WrapSub => enc_sub_reg(rd, rn, rm),
                                BinOp::Mul | BinOp::WrapMul => enc_mul(rd, rn, rm),
                                BinOp::BitAnd => 0x8a00_0000 | (rm << 16) | (rn << 5) | rd,
                                BinOp::BitOr => 0xaa00_0000 | (rm << 16) | (rn << 5) | rd,
                                BinOp::BitXor => enc_eor_reg(rd, rn, rm),
                                BinOp::Shl => 0x9ac0_2000 | (rm << 16) | (rn << 5) | rd,
                                BinOp::Shr => {
                                    if inst.ty == SsaType::I64 {
                                        0x9ac0_2800 | (rm << 16) | (rn << 5) | rd
                                    } else {
                                        0x9ac0_2400 | (rm << 16) | (rn << 5) | rd
                                    }
                                }
                                _ => unreachable!(),
                            };
                            self.emit(w);
                        }
                    }
                }
            }
            let acc_r = 2 + lane;
            if sl.rop == 2 {
                self.emit(enc_eor_reg(acc_r, acc_r, res_reg));
            } else {
                self.emit(enc_add_reg(acc_r, acc_r, res_reg));
            }
            self.emit(0x9100_054a); // ADD X10, X10, #1
        }

        let vback = self.words.len();
        self.emit(enc_b(vback, vec_top));

        let vec_done = self.bind_label();
        self.words[j_vec_exit] = enc_b_cond(j_vec_exit, vec_done, false_cond);

        // Merge X2..X5 -> X0, combine into *acc_slot, and store updated X10 back to *iv_slot
        if sl.rop == 2 {
            self.emit(enc_eor_reg(2, 2, 3));
            self.emit(enc_eor_reg(4, 4, 5));
            self.emit(enc_eor_reg(0, 2, 4));
        } else {
            self.emit(enc_add_reg(2, 2, 3));
            self.emit(enc_add_reg(4, 4, 5));
            self.emit(enc_add_reg(0, 2, 4));
        }
        self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);
        self.emit_store_fp_neg(10, iv_off);
        true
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
            SsaSimdKind::VecMapReduce {
                a_vec,
                a_slot,
                b_vec,
                b_slot,
                checked_a,
                checked_b,
                op,
            } => {
                let flags = op.map_reduce_flags(*checked_a, *checked_b, sl);
                let acc = layout.alloca_offs[&sl.acc_slot];
                self.emit_load_fp_neg(3, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 4);
                self.emit(enc_cmp_reg(3, 4));
                let j_done = self.emit(0);
                self.emit_store_fp_neg(4, iv_off);
                self.emit_load_vec_handle(layout, *a_vec, *a_slot, 0);
                self.emit_load_vec_handle(layout, *b_vec, *b_slot, 1);
                self.emit_load_fp_neg(2, acc);
                self.emit_imm64_reg(5, u64::from(flags));
                self.emit_ext_rt_call("axiom_vec_map_reduce")?;
                self.emit_store_fp_neg(0, acc);
                let done = self.bind_label();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
            }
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
                self.emit_load_vec_handle(layout, *vec_val, *vec_slot, 12);

                if sl.checked_arithmetic {
                    // Reduce the valid prefix first. An overflow in it comes before the first index
                    // that is out of bounds.
                    if *checked {
                        self.emit(0xf940_058d); // LDR X13, [X12, #8] (AxVec.len)
                        self.emit(enc_cmp_reg(13, 11));
                        self.emit(enc_csel(13, 13, 11, COND_LO));
                    } else {
                        self.emit(enc_mov_reg(13, 11));
                    }
                    self.emit(0xf940_0180); // LDR X0, [X12]
                    self.emit(0x8b0a_0c00); // ADD X0, X0, X10, LSL #3
                    self.emit(0xeb0a_01a1); // SUBS X1, X13, X10
                    self.emit(enc_csel(1, 1, 31, COND_HI)); // 0 if there is no valid prefix
                    self.emit_load_fp_neg(2, layout.alloca_offs[&sl.acc_slot]);
                    self.emit_imm64_reg(3, u64::from(sl.rop == 1));
                    self.emit_ext_rt_call("axiom_checked_reduce")?;
                    self.emit_store_fp_neg(0, layout.alloca_offs[&sl.acc_slot]);
                    self.emit_load_val_word(layout, sl.end_val, 0, 11);
                    if *checked {
                        self.emit_load_fp_neg(10, iv_off);
                        self.emit_load_vec_handle(layout, *vec_val, *vec_slot, 12);
                        self.emit_arm64_vec_range_check(12);
                    }
                    self.emit_store_fp_neg(11, iv_off);
                    let done = self.bind_label();
                    self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                    return Ok(());
                }

                // Pre-loop bounds check: BOTH `start < len` (unsigned — catches negative signed
                // start!) AND `end <= len` (unsigned) before touching `data + start*8`!
                if *checked {
                    self.emit_arm64_vec_range_check(12);
                }

                // On the nonempty path the source loop exits with i == end.
                self.emit_store_fp_neg(11, iv_off);
                // X12 = AxVec.data + start*8
                self.emit(0xf940_018c); // LDR X12, [X12]
                self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3

                // X11 = count = end - start; 4-way unrolled 8-element NEON (`V4,V5,V6,V7`) saturates Apple Silicon 4-wide pipes!
                self.emit(enc_sub_reg(11, 11, 10));
                self.emit(0xd343_fd6a); // LSR X10, X11, #3 (count / 8)
                self.emit(0x9240_096b); // AND X11, X11, #7 (count % 8)

                self.emit(0x6f00_e404); // MOVI V4.2D, #0
                self.emit(0x6f00_e405); // MOVI V5.2D, #0
                self.emit(0x6f00_e406); // MOVI V6.2D, #0
                self.emit(0x6f00_e407); // MOVI V7.2D, #0
                let j_skip_vec = self.emit(0);

                let vec_top = self.bind_label();
                self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32
                self.emit(0xacc1_4590); // LDP Q16, Q17, [X12], #32
                self.emit_neon_vec_accum_v4_v5(sl.rop);
                match sl.rop {
                    0 | 1 => {
                        self.emit(0x4ef0_84c6); // ADD V6.2D, V6.2D, V16.2D
                        self.emit(0x4ef1_84e7); // ADD V7.2D, V7.2D, V17.2D
                    }
                    2 => {
                        self.emit(0x6e30_1cc6); // EOR V6.16B, V6.16B, V16.16B
                        self.emit(0x6e31_1ce7); // EOR V7.16B, V7.16B, V17.16B
                    }
                    _ => {
                        self.emit(0x4e70_d4c6); // FADD V6.2D, V6.2D, V16.2D
                        self.emit(0x4e71_d4e7); // FADD V7.2D, V7.2D, V17.2D
                    }
                }
                self.emit(0xf100_054a); // SUBS X10, X10, #1
                let back = self.words.len();
                self.emit(enc_b_cond(back, vec_top, COND_NE));

                let skip_vec = self.bind_label();
                self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);

                // Merge V6->V4 and V7->V5 before horizontal reduce
                match sl.rop {
                    0 | 1 => {
                        self.emit(0x4ee6_8484); // ADD V4.2D, V4.2D, V6.2D
                        self.emit(0x4ee7_84a5); // ADD V5.2D, V5.2D, V7.2D
                    }
                    2 => {
                        self.emit(0x6e26_1c84); // EOR V4.16B, V4.16B, V6.16B
                        self.emit(0x6e27_1ca5); // EOR V5.16B, V5.16B, V7.16B
                    }
                    _ => {
                        self.emit(0x4e66_d484); // FADD V4.2D, V4.2D, V6.2D
                        self.emit(0x4e67_d4a5); // FADD V5.2D, V5.2D, V7.2D
                    }
                }
                self.emit_neon_hreduce_v4_v5_to_x0(sl.rop);
                self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder tail (0..7 elements)
                let j_skip_rem = self.emit(0);
                let rem_top = self.bind_label();
                self.emit(0xf840_8580); // LDR X0, [X12], #8
                self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit(0xf100_056b); // SUBS X11, X11, #1
                let rback = self.words.len();
                self.emit(enc_b_cond(rback, rem_top, COND_NE));

                let done = self.bind_label();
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

                if !self.try_emit_reg_pure_compute(
                    body_insts, lane_insts, *rhs_val, sl, layout, iv_off, false_cond,
                ) {
                    self.emit(0x6f00_e404); // MOVI V4.2D, #0
                    self.emit(0x6f00_e405); // MOVI V5.2D, #0

                    let vec_top = self.bind_label();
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

                    let vec_done = self.bind_label();
                    self.words[j_vec_exit] = enc_b_cond(j_vec_exit, vec_done, false_cond);

                    self.emit_neon_hreduce_v4_v5_to_x0(sl.rop);
                    self.emit_neon_combine_x0_into_alloca(layout, sl.acc_slot, sl.rop);
                }

                // Scalar remainder loop (0..3 iterations)
                let rem_top = self.bind_label();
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

                let done = self.bind_label();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                self.words[j_rem_exit] = enc_b_cond(j_rem_exit, done, false_cond);
            }
            SsaSimdKind::VecMap2 {
                dst_vec,
                dst_slot,
                a_vec,
                a_slot,
                b_vec,
                b_slot,
                op,
                is_f64,
                checked_dst,
                checked_a,
                checked_b,
                b_first,
            } => {
                // X10 = start, X11 = end
                self.emit_load_fp_neg(10, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 11);
                self.emit(enc_cmp_reg(10, 11));
                let j_done = self.emit(0);

                // Load AxVec* handles: X12 = a, X13 = b, X14 = dst
                self.emit_load_vec_handle(layout, *a_vec, *a_slot, 12);
                self.emit_load_vec_handle(layout, *b_vec, *b_slot, 13);
                self.emit_load_vec_handle(layout, *dst_vec, *dst_slot, 14);

                if sl.checked_arithmetic {
                    // Keep the range intact. The runtime checks only the valid
                    // prefix before evaluating the first invalid iteration.
                    self.emit_store_fp_neg(11, iv_off);
                    for (dst, src) in [(0, 12), (1, 13), (2, 14), (3, 10), (4, 11)] {
                        self.emit(enc_mov_reg(dst, src));
                    }
                    let flags =
                        op.checked_map_flags(*checked_a, *checked_b, *checked_dst, *b_first);
                    self.emit_imm64_reg(5, u64::from(flags));
                    self.emit_ext_rt_call("axiom_checked_map_range")?;
                    let done = self.bind_label();
                    self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                    return Ok(());
                }

                let mut reads = [(checked_a, 12), (checked_b, 13)];
                if *b_first {
                    reads.reverse();
                }
                for (checked, reg) in reads {
                    if *checked {
                        self.emit_arm64_vec_range_check(reg);
                    }
                }
                if *checked_dst {
                    self.emit_arm64_vec_range_check(14);
                }

                // Store final IV value (`end`) once bounds checks have passed.
                self.emit_store_fp_neg(11, iv_off);

                // Advance data pointers: X12 = a.data + start*8, X13 = b.data + start*8, X14 = dst.data + start*8
                self.emit(0xf940_018c); // LDR X12, [X12]
                self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3
                self.emit(0xf940_01ad); // LDR X13, [X13]
                self.emit(0x8b0a_0dad); // ADD X13, X13, X10, LSL #3
                self.emit(0xf940_01ce); // LDR X14, [X14]
                self.emit(0x8b0a_0dce); // ADD X14, X14, X10, LSL #3

                // X10 = (end - start) >> 2, X11 = (end - start) & 3
                self.emit(enc_sub_reg(11, 11, 10));
                self.emit(0xd342_fd6a); // LSR X10, X11, #2
                self.emit(0x9240_056b); // AND X11, X11, #3

                let j_skip_vec = self.emit(0);
                let vec_top = self.bind_label();
                self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32
                self.emit(0xacc1_15a4); // LDP Q4, Q5, [X13], #32
                match (*is_f64, *op) {
                    (true, VecSimdOp::Add) => {
                        self.emit(0x4e64_d442); // FADD V2.2D, V2.2D, V4.2D
                        self.emit(0x4e65_d463); // FADD V3.2D, V3.2D, V5.2D
                    }
                    (true, VecSimdOp::Sub) => {
                        self.emit(0x4ee4_d442); // FSUB V2.2D, V2.2D, V4.2D
                        self.emit(0x4ee5_d463); // FSUB V3.2D, V3.2D, V5.2D
                    }
                    (true, VecSimdOp::Mul) => {
                        self.emit(0x6e64_dc42); // FMUL V2.2D, V2.2D, V4.2D
                        self.emit(0x6e65_dc63); // FMUL V3.2D, V3.2D, V5.2D
                    }
                    (false, VecSimdOp::Add) => {
                        self.emit(0x4ee4_8442); // ADD V2.2D, V2.2D, V4.2D
                        self.emit(0x4ee5_8463); // ADD V3.2D, V3.2D, V5.2D
                    }
                    (false, VecSimdOp::Sub) => {
                        self.emit(0x6ee4_8442); // SUB V2.2D, V2.2D, V4.2D
                        self.emit(0x6ee5_8463); // SUB V3.2D, V3.2D, V5.2D
                    }
                    (false, VecSimdOp::BitXor) => {
                        self.emit(0x6e24_1c42); // EOR V2.16B, V2.16B, V4.16B
                        self.emit(0x6e25_1c63); // EOR V3.16B, V3.16B, V5.16B
                    }
                    (false, VecSimdOp::BitAnd) => {
                        self.emit(0x4e24_1c42); // AND V2.16B, V2.16B, V4.16B
                        self.emit(0x4e25_1c63); // AND V3.16B, V3.16B, V5.16B
                    }
                    (false, VecSimdOp::BitOr) => {
                        self.emit(0x4ea4_1c42); // ORR V2.16B, V2.16B, V4.16B
                        self.emit(0x4ea5_1c63); // ORR V3.16B, V3.16B, V5.16B
                    }
                    _ => unreachable!(),
                }
                self.emit(0xac81_0dc2); // STP Q2, Q3, [X14], #32
                self.emit(0xf100_054a); // SUBS X10, X10, #1
                let back = self.words.len();
                self.emit(enc_b_cond(back, vec_top, COND_NE));

                let skip_vec = self.bind_label();
                self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);

                // Scalar remainder tail (0..3 elements)
                let j_skip_rem = self.emit(0);
                let rem_top = self.bind_label();
                self.emit(0xf840_8580); // LDR X0, [X12], #8
                self.emit(0xf840_85a1); // LDR X1, [X13], #8
                if *is_f64 {
                    self.emit(enc_fmov_d_from_x(2, 0));
                    self.emit(enc_fmov_d_from_x(3, 1));
                    match *op {
                        VecSimdOp::Add => self.emit(0x1e63_2842), // FADD D2, D2, D3
                        VecSimdOp::Sub => self.emit(0x1e63_3842), // FSUB D2, D2, D3
                        VecSimdOp::Mul => self.emit(0x1e63_0842), // FMUL D2, D2, D3
                        _ => unreachable!(),
                    };
                    self.emit(enc_fmov_x_from_d(0, 2));
                } else {
                    match *op {
                        VecSimdOp::Add => self.emit(enc_add_reg(0, 0, 1)),
                        VecSimdOp::Sub => self.emit(enc_sub_reg(0, 0, 1)),
                        VecSimdOp::BitXor => self.emit(enc_eor_reg(0, 0, 1)),
                        VecSimdOp::BitAnd => self.emit(0x8a01_0000), // AND X0, X0, X1
                        VecSimdOp::BitOr => self.emit(0xaa01_0000),  // ORR X0, X0, X1
                        _ => unreachable!(),
                    };
                }
                self.emit(0xf800_85c0); // STR X0, [X14], #8
                self.emit(0xf100_056b); // SUBS X11, X11, #1
                let rback = self.words.len();
                self.emit(enc_b_cond(rback, rem_top, COND_NE));

                let done = self.bind_label();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                self.words[j_skip_rem] = enc_cbz(11, j_skip_rem, done);
            }
            SsaSimdKind::VecAxpy {
                dst_vec,
                dst_slot,
                y_vec,
                y_slot,
                x_vec,
                x_slot,
                scalar_val,
                scalar_slot,
                scalar_const,
                is_sub,
                checked_dst,
                checked_y,
                checked_x,
            } => {
                // X10 = start, X11 = end
                self.emit_load_fp_neg(10, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 11);
                self.emit(enc_cmp_reg(10, 11));
                let j_done = self.emit(0);

                // Load AxVec* handles: X12 = y, X13 = x, X14 = dst
                self.emit_load_vec_handle(layout, *y_vec, *y_slot, 12);
                self.emit_load_vec_handle(layout, *x_vec, *x_slot, 13);
                self.emit_load_vec_handle(layout, *dst_vec, *dst_slot, 14);

                if *checked_y {
                    self.emit_arm64_vec_range_check(12);
                }
                if *checked_x {
                    self.emit_arm64_vec_range_check(13);
                }
                if *checked_dst {
                    self.emit_arm64_vec_range_check(14);
                }

                // Store final IV value (`end`) and broadcast `scalar` into V0.2D (also sets D0 for tail!).
                self.emit_store_fp_neg(11, iv_off);
                if let Some(bits) = scalar_const {
                    self.emit_imm64(*bits);
                } else if let Some(ss) = scalar_slot {
                    self.emit_load_fp_neg(0, layout.alloca_offs[ss]);
                } else {
                    self.emit_load_val_word(layout, *scalar_val, 0, 0);
                }
                self.emit(0x4e08_0c00); // DUP V0.2D, X0

                // Advance data pointers by start*8
                self.emit(0xf940_018c); // LDR X12, [X12]
                self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3
                self.emit(0xf940_01ad); // LDR X13, [X13]
                self.emit(0x8b0a_0dad); // ADD X13, X13, X10, LSL #3
                self.emit(0xf940_01ce); // LDR X14, [X14]
                self.emit(0x8b0a_0dce); // ADD X14, X14, X10, LSL #3

                // X10 = count >> 2, X11 = count & 3
                self.emit(enc_sub_reg(11, 11, 10));
                self.emit(0xd342_fd6a); // LSR X10, X11, #2
                self.emit(0x9240_056b); // AND X11, X11, #3

                let j_skip_vec = self.emit(0);
                let vec_top = self.bind_label();
                self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32 (y)
                self.emit(0xacc1_15a4); // LDP Q4, Q5, [X13], #32 (x)
                self.emit(0x6e60_dc84); // FMUL V4.2D, V4.2D, V0.2D
                self.emit(0x6e60_dca5); // FMUL V5.2D, V5.2D, V0.2D
                if *is_sub {
                    self.emit(0x4ee4_d442); // FSUB V2.2D, V2.2D, V4.2D
                    self.emit(0x4ee5_d463); // FSUB V3.2D, V3.2D, V5.2D
                } else {
                    self.emit(0x4e64_d442); // FADD V2.2D, V2.2D, V4.2D
                    self.emit(0x4e65_d463); // FADD V3.2D, V3.2D, V5.2D
                }
                self.emit(0xac81_0dc2); // STP Q2, Q3, [X14], #32 (dst)
                self.emit(0xf100_054a); // SUBS X10, X10, #1
                let back = self.words.len();
                self.emit(enc_b_cond(back, vec_top, COND_NE));

                let skip_vec = self.bind_label();
                self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);

                // Scalar remainder tail (0..3 elements; D0 still holds `scalar`!)
                let j_skip_rem = self.emit(0);
                let rem_top = self.bind_label();
                self.emit(0xf840_8580); // LDR X0, [X12], #8 (y)
                self.emit(0xf840_85a1); // LDR X1, [X13], #8 (x)
                self.emit(enc_fmov_d_from_x(2, 0));
                self.emit(enc_fmov_d_from_x(3, 1));
                self.emit(0x1e60_0863); // FMUL D3, D3, D0
                if *is_sub {
                    self.emit(0x1e63_3842); // FSUB D2, D2, D3
                } else {
                    self.emit(0x1e63_2842); // FADD D2, D2, D3
                }
                self.emit(enc_fmov_x_from_d(0, 2));
                self.emit(0xf800_85c0); // STR X0, [X14], #8
                self.emit(0xf100_056b); // SUBS X11, X11, #1
                let rback = self.words.len();
                self.emit(enc_b_cond(rback, rem_top, COND_NE));

                let done = self.bind_label();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                self.words[j_skip_rem] = enc_cbz(11, j_skip_rem, done);
            }
            SsaSimdKind::VecAxpyReduce {
                y_vec,
                y_slot,
                x_vec,
                x_slot,
                scalar_val,
                scalar_slot,
                scalar_const,
                is_sub,
                checked_y,
                checked_x,
            } => {
                // Strict IEEE-754 bit-exact SoA AXPY reduction:
                // Vectorizes `y[i] +/- x[i] * s` in 128-bit NEON (4 f64/iter) and accumulates
                // into `D4` in strict left-to-right element order (zero ULP drift vs scalar!).
                self.emit_load_fp_neg(10, iv_off);
                self.emit_load_val_word(layout, sl.end_val, 0, 11);
                self.emit(enc_cmp_reg(10, 11));
                let j_done = self.emit(0);

                self.emit_load_vec_handle(layout, *y_vec, *y_slot, 12);
                self.emit_load_vec_handle(layout, *x_vec, *x_slot, 13);
                if *checked_y {
                    self.emit_arm64_vec_range_check(12);
                }
                if *checked_x {
                    self.emit_arm64_vec_range_check(13);
                }

                // Store final IV (`end`), broadcast `scalar` -> V0.2D (D0), load initial `acc` -> D4.
                self.emit_store_fp_neg(11, iv_off);
                if let Some(bits) = scalar_const {
                    self.emit_imm64(*bits);
                } else if let Some(ss) = scalar_slot {
                    self.emit_load_fp_neg(0, layout.alloca_offs[ss]);
                } else {
                    self.emit_load_val_word(layout, *scalar_val, 0, 0);
                }
                self.emit(0x4e08_0c00); // DUP V0.2D, X0

                let acc_off = layout.alloca_offs[&sl.acc_slot];
                self.emit_load_fp_neg(0, acc_off);
                self.emit(enc_fmov_d_from_x(4, 0)); // D4 = acc

                // Advance data pointers by start*8
                self.emit(0xf940_018c); // LDR X12, [X12]
                self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3
                self.emit(0xf940_01ad); // LDR X13, [X13]
                self.emit(0x8b0a_0dad); // ADD X13, X13, X10, LSL #3

                // X10 = count >> 2, X11 = count & 3 (or count >> 3, count & 7 under `@fast_math` 4-way FMLA!)
                self.emit(enc_sub_reg(11, 11, 10));
                let acc_d2 = if sl.rop == 4 {
                    0x1e62_3884
                } else {
                    0x1e62_2884
                }; // FSUB/FADD D4, D4, D2
                if self.current_fn_fast_math {
                    // `@fast_math` 4-way unrolled NEON FMLA/FMLS (8 f64/iter, 4 independent pipes!)
                    self.emit(0xd343_fd6a); // LSR X10, X11, #3
                    self.emit(0x9240_096b); // AND X11, X11, #7
                    self.emit(0x6f00_e405); // MOVI V5.2D, #0
                    self.emit(0x6f00_e410); // MOVI V16.2D, #0
                    self.emit(0x6f00_e411); // MOVI V17.2D, #0
                    self.emit(0x6f00_e412); // MOVI V18.2D, #0
                    let j_skip_vec = self.emit(0);
                    let vec_top = self.bind_label();
                    self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32 (y0, y1)
                    self.emit(0xacc1_5193); // LDP Q19, Q20, [X12], #32 (y2, y3)
                    self.emit(0xacc1_1da6); // LDP Q6, Q7, [X13], #32 (x0, x1)
                    self.emit(0xacc1_59b5); // LDP Q21, Q22, [X13], #32 (x2, x3)
                    let fma_op = if *is_sub {
                        0x4ee0_cc00u32
                    } else {
                        0x4e60_cc00u32
                    };
                    // y_k +/-= x_k * s (single-cycle pipelined 4-way FMLA/FMLS)
                    self.emit(fma_op | (6 << 5) | 2); // FMLA/FMLS V2.2D, V6.2D, V0.2D
                    self.emit(fma_op | (7 << 5) | 3); // FMLA/FMLS V3.2D, V7.2D, V0.2D
                    self.emit(fma_op | (21 << 5) | 19); // FMLA/FMLS V19.2D, V21.2D, V0.2D
                    self.emit(fma_op | (22 << 5) | 20); // FMLA/FMLS V20.2D, V22.2D, V0.2D
                    let acc_vop = if sl.rop == 4 {
                        0x4ee0_d400u32
                    } else {
                        0x4e60_d400u32
                    };
                    self.emit(acc_vop | (2 << 16) | (5 << 5) | 5); // V5 +=/-= V2
                    self.emit(acc_vop | (3 << 16) | (16 << 5) | 16); // V16 +=/-= V3
                    self.emit(acc_vop | (19 << 16) | (17 << 5) | 17); // V17 +=/-= V19
                    self.emit(acc_vop | (20 << 16) | (18 << 5) | 18); // V18 +=/-= V20
                    self.emit(0xf100_054a); // SUBS X10, X10, #1
                    let back = self.words.len();
                    self.emit(enc_b_cond(back, vec_top, COND_NE));
                    let skip_vec = self.bind_label();
                    self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);
                    // Tree reduce V5 + V16 + V17 + V18 -> D5, then combine into D4
                    self.emit(0x4e70_d4a5); // FADD V5.2D, V5.2D, V16.2D
                    self.emit(0x4e72_d631); // FADD V17.2D, V17.2D, V18.2D
                    self.emit(0x4e71_d4a5); // FADD V5.2D, V5.2D, V17.2D
                    self.emit(0x7e70_d8a5); // FADDP D5, V5.2D
                    self.emit(0x1e65_2884); // FADD D4, D4, D5
                } else {
                    self.emit(0xd342_fd6a); // LSR X10, X11, #2
                    self.emit(0x9240_056b); // AND X11, X11, #3

                    let acc_d3 = if sl.rop == 4 {
                        0x1e63_3884
                    } else {
                        0x1e63_2884
                    }; // FSUB/FADD D4, D4, D3

                    let j_skip_vec = self.emit(0);
                    let vec_top = self.bind_label();
                    self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32 (y)
                    self.emit(0xacc1_1da6); // LDP Q6, Q7, [X13], #32 (x)
                    self.emit(0x6e60_dcc6); // FMUL V6.2D, V6.2D, V0.2D
                    self.emit(0x6e60_dce7); // FMUL V7.2D, V7.2D, V0.2D
                    if *is_sub {
                        self.emit(0x4ee6_d442); // FSUB V2.2D, V2.2D, V6.2D
                        self.emit(0x4ee7_d463); // FSUB V3.2D, V3.2D, V7.2D
                    } else {
                        self.emit(0x4e66_d442); // FADD V2.2D, V2.2D, V6.2D
                        self.emit(0x4e67_d463); // FADD V3.2D, V3.2D, V7.2D
                    }
                    self.emit(acc_d2); // acc +/-= lane 0
                    self.emit(0x5e18_0442); // DUP D2, V2.D[1]
                    self.emit(acc_d2); // acc +/-= lane 1
                    self.emit(acc_d3); // acc +/-= lane 2
                    self.emit(0x5e18_0463); // DUP D3, V3.D[1]
                    self.emit(acc_d3); // acc +/-= lane 3
                    self.emit(0xf100_054a); // SUBS X10, X10, #1
                    let back = self.words.len();
                    self.emit(enc_b_cond(back, vec_top, COND_NE));

                    let skip_vec = self.bind_label();
                    self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);
                }

                // Scalar remainder tail (0..3 elements; D0 = scalar, D4 = running acc)
                let j_skip_rem = self.emit(0);
                let rem_top = self.bind_label();
                self.emit(0xf840_8580); // LDR X0, [X12], #8 (y)
                self.emit(0xf840_85a1); // LDR X1, [X13], #8 (x)
                self.emit(enc_fmov_d_from_x(2, 0));
                self.emit(enc_fmov_d_from_x(3, 1));
                self.emit(0x1e60_0863); // FMUL D3, D3, D0
                if *is_sub {
                    self.emit(0x1e63_3842); // FSUB D2, D2, D3
                } else {
                    self.emit(0x1e63_2842); // FADD D2, D2, D3
                }
                self.emit(acc_d2);
                self.emit(0xf100_056b); // SUBS X11, X11, #1
                let rback = self.words.len();
                self.emit(enc_b_cond(rback, rem_top, COND_NE));

                let store_acc = self.bind_label();
                self.words[j_skip_rem] = enc_cbz(11, j_skip_rem, store_acc);
                self.emit(enc_fmov_x_from_d(0, 4));
                self.emit_store_fp_neg(0, acc_off);

                let done = self.bind_label();
                self.words[j_done] = enc_b_cond(j_done, done, false_cond);
            }
        }
        Ok(())
    }

    /// The position of the next instruction as a jump target. A jump can arrive with other values in
    /// the cached registers.
    fn bind_label(&mut self) -> usize {
        self.reg_cache.clear();
        self.words.len()
    }

    fn emit_load_vec_handle(
        &mut self,
        layout: &FullSsaLayout,
        vec_val: ValueId,
        vec_slot: Option<ValueId>,
        dst_reg: u32,
    ) {
        if let Some(vs) = vec_slot {
            if let Some(&off) = layout.alloca_offs.get(&vs) {
                self.emit_load_fp_neg(dst_reg, off);
            } else {
                // Indirect `mut` parameter pointer (`SsaOp::Param`): load ptr then dereference!
                self.emit_load_val_word(layout, vs, 0, dst_reg);
                self.emit(0xf940_0000 | (dst_reg << 5) | dst_reg); // LDR X{dst}, [X{dst}]
            }
        } else {
            self.emit_load_val_word(layout, vec_val, 0, dst_reg);
        }
    }

    /// Pre-loop hoisted bounds check for `AxVec*` in `handle_reg` against `start` (X10) and `end` (X11).
    /// Preserves X10..X14 on the in-bounds path.
    fn emit_arm64_vec_range_check(&mut self, handle_reg: u32) {
        self.cur_fn_used_abs_addr = true;
        self.emit(0xf940_0400 | (handle_reg << 5) | 15); // LDR X15, [X{handle_reg}, #8] (AxVec.len)
        self.emit(enc_cmp_reg(10, 15)); // unsigned start < len
        let j_start_ok = self.emit(0);
        self.emit(enc_mov_reg(0, handle_reg));
        self.emit(enc_mov_reg(1, 10));
        let _ = self.emit_ext_rt_call("axiom_vec_get");
        let check_end = self.words.len();
        self.words[j_start_ok] = enc_b_cond(j_start_ok, check_end, COND_LO);

        self.emit(enc_cmp_reg(11, 15)); // unsigned end <= len
        let j_inb = self.emit(0);
        self.emit(enc_mov_reg(0, handle_reg));
        self.emit(enc_mov_reg(1, 15)); // the first index that is out of bounds
        let _ = self.emit_ext_rt_call("axiom_vec_get");
        let inb = self.words.len();
        self.words[j_inb] = enc_b_cond(j_inb, inb, COND_LS);
    }
}
