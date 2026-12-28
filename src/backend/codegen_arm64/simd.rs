use super::*;

impl Arm64Emitter {
    fn emit_neon_combine_x0_into_slot(&mut self, acc_slot: usize, rop: u8) {
        // rop: 0=Add, 1=Sub, 2=Xor, 3=FAdd, 4=FSub. X0 holds the delta; preserves X9/X11!
        if acc_slot < 8 {
            let rd = 19 + acc_slot as u32;
            match rop {
                0 => {
                    self.emit(enc_add_reg(rd, rd, 0));
                }
                1 => {
                    self.emit(enc_sub_reg(rd, rd, 0));
                }
                2 => {
                    self.emit(enc_eor_reg(rd, rd, 0));
                }
                3 => {
                    self.emit(enc_fmov_d_from_x(1, rd));
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(0x1e60_2820); // FADD D0, D1, D0
                    self.emit(enc_fmov_x_from_d(rd, 0));
                }
                _ => {
                    self.emit(enc_fmov_d_from_x(1, rd));
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(0x1e60_3820); // FSUB D0, D1, D0
                    self.emit(enc_fmov_x_from_d(rd, 0));
                }
            }
        } else {
            self.emit(enc_mov_reg(1, 0)); // X1 = delta
            self.emit_load_slot(acc_slot); // X0 = old acc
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
            self.emit_store_slot(acc_slot, 0);
        }
    }

    fn emit_neon_vec_accum_v4_v5(&mut self, rop: u8) {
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

    fn emit_neon_hreduce_v4_v5_to_x0(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(0x4ee5_8484); // ADD V4.2D, V4.2D, V5.2D
                self.emit(0x5ef1_b884); // ADDP D4, V4.2D
                self.emit(enc_fmov_x_from_d(0, 4)); // FMOV X0, D4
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
                self.emit(enc_fmov_x_from_d(0, 4)); // FMOV X0, D4
            }
        }
    }

    fn emit_inc_slot_by_1(&mut self, slot: usize) {
        if slot < 8 {
            let rd = 19 + slot as u32;
            self.emit(enc_add_imm(rd, rd, 1));
        } else {
            self.emit_load_slot(slot);
            self.emit(enc_add_imm(0, 0, 1));
            self.emit_store_slot(slot, 0);
        }
    }

    /// Zero-LLVM ARM64 NEON 128-bit (`V4.2D`/`V5.2D`) Auto-Vectorization + 4x Loop Unrolling:
    ///   - Case B (`--jit`): Direct 32-byte/iter `LDP Q2, Q3, [X9], #32` streaming over `Vec`/`Vec<f64>`
    ///     when bounds check was elided (`v.get_unchecked(i)`), eliminating 100% of per-element FFI calls!
    ///   - Case A (`--fast` & `--jit`): 4x unrolled parallel NEON lane accumulation for pure scalar
    ///     reductions (`acc += expr(i)`, `acc -= expr(i)`, `acc = acc ^ expr(i)`).
    pub(super) fn try_emit_simd_for_range(
        &mut self,
        var: &str,
        start: &Expr,
        end: &Expr,
        body: &Block,
    ) -> Result<bool, String> {
        if body.tail.is_some() || body.stmts.len() != 1 {
            return Ok(false);
        }
        let Stmt::Assign {
            target: LValue::Var(acc_name, _),
            op,
            value,
            ..
        } = &body.stmts[0]
        else {
            return Ok(false);
        };
        if acc_name == var
            || self.lookup_struct_var(acc_name).is_some()
            || self.lookup_enum_var(acc_name).is_some()
        {
            return Ok(false);
        }
        let Some((acc_slot, acc_kind)) = self.lookup_var(acc_name) else {
            return Ok(false);
        };
        if acc_kind == ValKind::Bool {
            return Ok(false);
        }

        // rop: 0=Add, 1=Sub, 2=Xor, 3=FAdd, 4=FSub
        let (rop, rhs): (u8, &Expr) = match op {
            AssignOp::AddAssign => (if acc_kind.is_float() { 3 } else { 0 }, value),
            AssignOp::SubAssign => (if acc_kind.is_float() { 4 } else { 1 }, value),
            AssignOp::Assign => match value {
                Expr::Binary {
                    op: BinOp::Add | BinOp::WrapAdd,
                    lhs,
                    rhs,
                    ..
                } => {
                    let r = if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        rhs.as_ref()
                    } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        lhs.as_ref()
                    } else {
                        return Ok(false);
                    };
                    (if acc_kind.is_float() { 3 } else { 0 }, r)
                }
                Expr::Binary {
                    op: BinOp::BitXor,
                    lhs,
                    rhs,
                    ..
                } if !acc_kind.is_float() => {
                    let r = if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        rhs.as_ref()
                    } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        lhs.as_ref()
                    } else {
                        return Ok(false);
                    };
                    (2, r)
                }
                _ => return Ok(false),
            },
        };

        let signed = self.expr_kind(start).is_signed() || self.expr_kind(end).is_signed();
        let idx_kind = if signed {
            ValKind::Signed
        } else {
            ValKind::Unsigned
        };
        let false_cond = if signed { COND_GE } else { COND_HS };

        // Case B: Direct contiguous `Vec` / `Vec<f64>` NEON memory streaming (`LDP Q2, Q3, [X9], #32`)!
        if self.jit_mode {
            if let Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } = rhs
            {
                let vec_ok = if acc_kind.is_float() {
                    self.vec_f64_vars.contains(receiver)
                } else {
                    self.vec_vars.contains(receiver)
                };
                if vec_ok
                    && matches!(method.as_str(), "get" | "get_unchecked")
                    && receiver != acc_name
                    && args.len() == 1
                    && matches!(&args[0].expr, Expr::Var(iv, _) if iv == var)
                {
                    if let Some((v_slot, _)) = self.lookup_var(receiver) {
                        self.push_scope();
                        let var_slot = self.alloc_slot(Some(var), idx_kind);
                        let end_slot = self.alloc_slot(None, idx_kind);
                        self.emit_expr(start)?;
                        self.emit_store_slot(var_slot, 0);
                        self.emit_expr(end)?;
                        self.emit_store_slot(end_slot, 0);

                        // X10 = start, X11 = end
                        self.emit_load_slot(var_slot);
                        self.emit(enc_mov_reg(10, 0));
                        self.emit_load_slot(end_slot);
                        self.emit(enc_mov_reg(11, 0));
                        self.emit(enc_cmp_reg(10, 11));
                        let j_done = self.emit(0);

                        // X12 = AxVec* handle
                        self.emit_load_slot(v_slot);
                        self.emit(enc_mov_reg(12, 0));
                        // If checked `v.get(i)`, emit a SINGLE pre-loop bounds check (`end <= v->len`)
                        // instead of N per-element checks — 100% bounds-safe + full 32-byte/iter NEON!
                        if method == "get" {
                            if let Some((oob_addr, _)) =
                                crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
                            {
                                self.emit(0xf940_058d); // LDR X13, [X12, #8] (AxVec.len)
                                self.emit(enc_cmp_reg(11, 13)); // CMP end, len
                                let j_inb = self.emit(0); // B.LS .in_bounds
                                self.emit(enc_mov_reg(0, 12));
                                self.emit(enc_sub_imm(1, 11, 1));
                                self.emit_imm64_reg(16, oob_addr);
                                self.emit(0xd63f_0200); // BLR X16 (prints OOB panic & exits 102)
                                let inb = self.words.len();
                                self.words[j_inb] = enc_b_cond(j_inb, inb, COND_LS);
                            }
                        }
                        self.emit(0xf940_018c); // LDR X12, [X12]  (AxVec.data)
                        self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3

                        // X11 = count = end - start; X10 = count >> 2; X11 = count & 3
                        self.emit(enc_sub_reg(11, 11, 10));
                        self.emit(0xd342_fd6a); // LSR X10, X11, #2
                        self.emit(0x9240_056b); // AND X11, X11, #3

                        self.emit(0x6f00_e404); // MOVI V4.2D, #0
                        self.emit(0x6f00_e405); // MOVI V5.2D, #0
                        let j_skip_vec = self.emit(0); // CBZ X10, skip_vec

                        let vec_top = self.words.len();
                        self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32 (4 x 64-bit!)
                        self.emit_neon_vec_accum_v4_v5(rop);
                        self.emit(0xf100_054a); // SUBS X10, X10, #1
                        let back = self.words.len();
                        self.emit(enc_b_cond(back, vec_top, COND_NE));

                        let skip_vec = self.words.len();
                        self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);

                        self.emit_neon_hreduce_v4_v5_to_x0(rop);
                        self.emit_neon_combine_x0_into_slot(acc_slot, rop);

                        // Scalar remainder tail (0..3 elements, direct LDR X0, [X12], #8!)
                        let j_skip_rem = self.emit(0); // CBZ X11, done
                        let rem_top = self.words.len();
                        self.emit(0xf840_8580); // LDR X0, [X12], #8
                        self.emit_neon_combine_x0_into_slot(acc_slot, rop);
                        self.emit(0xf100_056b); // SUBS X11, X11, #1
                        let rback = self.words.len();
                        self.emit(enc_b_cond(rback, rem_top, COND_NE));

                        let done = self.words.len();
                        self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                        self.words[j_skip_rem] = enc_cbz(11, j_skip_rem, done);
                        self.pop_scope();
                        self.simd_loops_vectorized += 1;
                        return Ok(true);
                    }
                }
            }
        }

        // Case A: Pure 4x-unrolled NEON compute reduction loop!
        if !expr_is_pure_simd_lane(rhs, acc_name)
            || !expr_has_non_trivial_op(rhs)
            || self.expr_kind(rhs).is_float() != acc_kind.is_float()
        {
            return Ok(false);
        }

        self.push_scope();
        let var_slot = self.alloc_slot(Some(var), idx_kind);
        let end_slot = self.alloc_slot(None, idx_kind);
        let vec_end_slot = self.alloc_slot(None, idx_kind);
        self.emit_expr(start)?;
        self.emit_store_slot(var_slot, 0);
        self.emit_expr(end)?;
        self.emit_store_slot(end_slot, 0);

        // Guard: if start >= end -> done
        self.emit_load_slot(var_slot);
        self.emit(enc_mov_reg(10, 0));
        self.emit_load_slot(end_slot);
        self.emit(enc_mov_reg(11, 0));
        self.emit(enc_cmp_reg(10, 11));
        let j_done = self.emit(0);

        // vec_end = end - ((end - start) & 3)
        self.emit(enc_sub_reg(12, 11, 10));
        self.emit(0x9240_058c); // AND X12, X12, #3
        self.emit(enc_sub_reg(0, 11, 12));
        self.emit_store_slot(vec_end_slot, 0);

        self.emit(0x6f00_e404); // MOVI V4.2D, #0
        self.emit(0x6f00_e405); // MOVI V5.2D, #0

        let vec_top = self.words.len();
        if var_slot < 8 && vec_end_slot < 8 {
            self.emit(enc_cmp_reg(19 + var_slot as u32, 19 + vec_end_slot as u32));
        } else {
            self.emit_load_slot(var_slot);
            self.emit(enc_mov_reg(1, 0));
            self.emit_load_slot(vec_end_slot);
            self.emit(enc_cmp_reg(1, 0));
        }
        let j_vec_exit = self.emit(0);

        // 4x unrolled lanes -> V2.2D & V3.2D
        self.emit_expr(rhs)?;
        self.emit(0x4e08_1c02); // INS V2.D[0], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_expr(rhs)?;
        self.emit(0x4e18_1c02); // INS V2.D[1], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_expr(rhs)?;
        self.emit(0x4e08_1c03); // INS V3.D[0], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_expr(rhs)?;
        self.emit(0x4e18_1c03); // INS V3.D[1], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_neon_vec_accum_v4_v5(rop);
        let vback = self.words.len();
        self.emit(enc_b(vback, vec_top));

        let vec_done = self.words.len();
        self.words[j_vec_exit] = enc_b_cond(j_vec_exit, vec_done, false_cond);

        self.emit_neon_hreduce_v4_v5_to_x0(rop);
        self.emit_neon_combine_x0_into_slot(acc_slot, rop);

        // Scalar remainder loop (0..3 iterations)
        let rem_top = self.words.len();
        if var_slot < 8 && end_slot < 8 {
            self.emit(enc_cmp_reg(19 + var_slot as u32, 19 + end_slot as u32));
        } else {
            self.emit_load_slot(var_slot);
            self.emit(enc_mov_reg(1, 0));
            self.emit_load_slot(end_slot);
            self.emit(enc_cmp_reg(1, 0));
        }
        let j_rem_exit = self.emit(0);
        self.emit_expr(rhs)?;
        self.emit_neon_combine_x0_into_slot(acc_slot, rop);
        self.emit_inc_slot_by_1(var_slot);
        let rback = self.words.len();
        self.emit(enc_b(rback, rem_top));

        let done = self.words.len();
        self.words[j_done] = enc_b_cond(j_done, done, false_cond);
        self.words[j_rem_exit] = enc_b_cond(j_rem_exit, done, false_cond);
        self.pop_scope();
        self.simd_loops_vectorized += 1;
        Ok(true)
    }
}
