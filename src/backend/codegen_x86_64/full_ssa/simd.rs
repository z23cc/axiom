//! System V C-ABI runtime calls and SSE2 128-bit SIMD vector loops for x86_64 Full-SSA.

use super::*;

impl X86Emitter {
    pub(super) fn emit_x86_c_runtime_call(
        &mut self,
        callee: &str,
        args: &[ValueId],
        layout: &X86FullSsaLayout,
        i8_bool_ret: bool,
        expected_ret_f64: Option<bool>,
    ) -> Result<(), String> {
        if !self.jit_mode {
            return Err(format!(
                "`x86_64-fast` standalone cannot call runtime `{callee}` — use `--jit` or `axiom build`"
            ));
        }
        let (addr, ret_f64) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)
            .ok_or_else(|| {
                format!(
                    "`x86_64` JIT does not support runtime symbol `{callee}` — use `axiom build`"
                )
            })?;
        if let Some(exp) = expected_ret_f64 {
            if exp != ret_f64 {
                return Err(format!(
                    "`x86_64` JIT extern fn `{callee}` return ABI mismatch with built-in runtime symbol"
                ));
            }
        }
        let mut gi = 0usize;
        let mut fi = 0u8;
        for &av in args {
            let is_fp = layout.val_types.get(&av) == Some(&SsaType::F64);
            if is_fp {
                if fi >= 8 {
                    return Err(format!("`x86_64` JIT call `{callee}` exceeds 8 XMM args"));
                }
                self.emit_load_val_word_rax(layout, av, 0);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | (fi << 3)]); // MOVQ XMM{fi}, RAX
                fi += 1;
            } else {
                if gi >= 6 {
                    return Err(format!("`x86_64` JIT call `{callee}` exceeds 6 int args"));
                }
                self.emit_load_val_word_argreg(layout, av, 0, gi);
                gi += 1;
            }
        }
        self.emit(&[0x49, 0xbb]); // MOV R11, imm64
        let rt_site = self.code.len();
        self.emit_u64(addr);
        self.jit_rt_patches.push((rt_site, callee.to_string()));
        self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
        if ret_f64 {
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
        } else if i8_bool_ret {
            self.emit(&[0x84, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
        }
        Ok(())
    }

    // ========================================================================
    // Pure-SSA x86_64 Baseline SSE2 128-bit SIMD Reduction Codegen
    // ========================================================================

    pub(super) fn emit_sse2_vec_accum_xmm4_xmm5(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(&[0x66, 0x0f, 0xd4, 0xe2]); // PADDQ XMM4, XMM2
                self.emit(&[0x66, 0x0f, 0xd4, 0xeb]); // PADDQ XMM5, XMM3
            }
            2 => {
                self.emit(&[0x66, 0x0f, 0xef, 0xe2]); // PXOR XMM4, XMM2
                self.emit(&[0x66, 0x0f, 0xef, 0xeb]); // PXOR XMM5, XMM3
            }
            _ => {
                self.emit(&[0x66, 0x0f, 0x58, 0xe2]); // ADDPD XMM4, XMM2
                self.emit(&[0x66, 0x0f, 0x58, 0xeb]); // ADDPD XMM5, XMM3
            }
        }
    }

    pub(super) fn emit_sse2_hreduce_xmm4_xmm5_to_rax(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(&[0x66, 0x0f, 0xd4, 0xe5]);
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]);
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]);
                self.emit(&[0x66, 0x0f, 0xd4, 0xe2]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]);
            }
            2 => {
                self.emit(&[0x66, 0x0f, 0xef, 0xe5]);
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]);
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]);
                self.emit(&[0x66, 0x0f, 0xef, 0xe2]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]);
            }
            _ => {
                self.emit(&[0x66, 0x0f, 0x58, 0xe5]);
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]);
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]);
                self.emit(&[0xf2, 0x0f, 0x58, 0xe2]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]);
            }
        }
    }

    pub(super) fn emit_sse2_combine_rax_into_alloca(
        &mut self,
        layout: &X86FullSsaLayout,
        acc_slot: ValueId,
        rop: u8,
    ) {
        // RAX holds delta; preserves R9, R10, R11!
        self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX
        let acc_off = layout.alloca_offs[&acc_slot];
        self.emit_load_rbp_neg_rax(acc_off);
        match rop {
            0 => self.emit(&[0x48, 0x01, 0xc8]),
            1 => self.emit(&[0x48, 0x29, 0xc8]),
            2 => self.emit(&[0x48, 0x31, 0xc8]),
            3 => {
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]);
                self.emit(&[0xf2, 0x0f, 0x58, 0xc1]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
            _ => {
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]);
                self.emit(&[0xf2, 0x0f, 0x5c, 0xc1]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
        }
        self.emit_store_rbp_neg_rax(acc_off);
    }

    pub(super) fn emit_inc_alloca_by_1(&mut self, layout: &X86FullSsaLayout, slot: ValueId) {
        let off = layout.alloca_offs[&slot];
        self.emit_load_rbp_neg_rax(off);
        self.emit(&[0x48, 0xff, 0xc0]); // INC RAX
        self.emit_store_rbp_neg_rax(off);
    }

    pub(super) fn emit_ssa_sse2_simd_loop(
        &mut self,
        ssa: &SsaFn,
        sl: &SsaSimdLoop,
        layout: &X86FullSsaLayout,
    ) -> Result<(), String> {
        let iv_off = layout.alloca_offs[&sl.iv_slot];
        let jcc_ge: u8 = if sl.signed { 0x8d } else { 0x83 }; // JGE / JAE

        match &sl.kind {
            SsaSimdKind::VecStream {
                vec_val,
                vec_slot,
                checked,
            } => {
                // RCX = start, RAX = end
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                // Pre-loop bounds check: BOTH `start < len` (unsigned — catches negative signed
                // start!) AND `end <= len` (unsigned) before computing `data + start*8`!
                if *checked {
                    if let Some((oob_addr, _)) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
                    {
                        self.cur_fn_used_abs_addr = true;
                        self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                        if let Some(vs) = vec_slot {
                            self.emit_load_rbp_neg_rax(layout.alloca_offs[vs]);
                        } else {
                            self.emit_load_val_word_rax(layout, *vec_val, 0);
                        }
                        self.emit(&[0x48, 0x3b, 0x48, 0x08]); // CMP RCX, [RAX + 8] (unsigned start < len)
                        self.emit(&[0x0f, 0x82]); // JB .check_end
                        let j_start_ok = self.code.len();
                        self.emit_i32(0);
                        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                        self.emit(&[0x48, 0x89, 0xce]); // MOV RSI, RCX (start)
                        self.emit(&[0x48, 0xb8]);
                        self.emit_u64(oob_addr);
                        self.emit(&[0xff, 0xd0]); // CALL RAX
                        let check_end = self.code.len();
                        self.patch_rel32(j_start_ok, check_end);

                        self.emit(&[0x4c, 0x3b, 0x40, 0x08]); // CMP R8, [RAX + 8] (unsigned end <= len)
                        self.emit(&[0x0f, 0x86]); // JBE .in_bounds
                        let j_inb = self.code.len();
                        self.emit_i32(0);
                        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                        self.emit(&[0x4c, 0x89, 0xc6]); // MOV RSI, R8
                        self.emit(&[0x48, 0xff, 0xce]); // DEC RSI
                        self.emit(&[0x48, 0xb8]);
                        self.emit_u64(oob_addr);
                        self.emit(&[0xff, 0xd0]); // CALL RAX
                        let inb = self.code.len();
                        self.patch_rel32(j_inb, inb);
                        self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8 (restore end)
                    }
                }

                // R10 = (end - start) >> 2, R9 = (end - start) & 3
                self.emit(&[0x48, 0x29, 0xc8]); // SUB RAX, RCX
                self.emit(&[0x49, 0x89, 0xc2]); // MOV R10, RAX
                self.emit(&[0x49, 0xc1, 0xea, 0x02]); // SHR R10, 2
                self.emit(&[0x49, 0x89, 0xc1]); // MOV R9, RAX
                self.emit(&[0x49, 0x83, 0xe1, 0x03]); // AND R9, 3

                // R11 = ((AxVec*)v)->data + start * 8
                if let Some(vs) = vec_slot {
                    self.emit_load_rbp_neg_rax(layout.alloca_offs[vs]);
                } else {
                    self.emit_load_val_word_rax(layout, *vec_val, 0);
                }
                self.emit(&[0x4c, 0x8b, 0x18]); // MOV R11, [RAX]
                self.emit(&[0x4d, 0x8d, 0x1c, 0xcb]); // LEA R11, [R11 + RCX*8]

                self.emit(&[0x66, 0x0f, 0xef, 0xe4]); // PXOR XMM4, XMM4
                self.emit(&[0x66, 0x0f, 0xef, 0xed]); // PXOR XMM5, XMM5
                self.emit(&[0x4d, 0x85, 0xd2]); // TEST R10, R10
                self.emit(&[0x0f, 0x84]); // JZ skip_vec
                let j_skip_vec = self.code.len();
                self.emit_i32(0);

                let vec_top = self.code.len();
                self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x13]); // MOVDQU XMM2, [R11]
                self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x5b, 0x10]); // MOVDQU XMM3, [R11+16]
                self.emit(&[0x49, 0x83, 0xc3, 0x20]); // ADD R11, 32
                self.emit_sse2_vec_accum_xmm4_xmm5(sl.rop);
                self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                self.emit(&[0x0f, 0x85]); // JNZ vec_top
                let j_back = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_back, vec_top);

                let skip_vec = self.code.len();
                self.patch_rel32(j_skip_vec, skip_vec);

                self.emit_sse2_hreduce_xmm4_xmm5_to_rax(sl.rop);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder (0..3 elements)
                self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                self.emit(&[0x0f, 0x84]); // JZ done
                let j_skip_rem = self.code.len();
                self.emit_i32(0);

                let rem_top = self.code.len();
                self.emit(&[0x49, 0x8b, 0x03]); // MOV RAX, [R11]
                self.emit(&[0x49, 0x83, 0xc3, 0x08]); // ADD R11, 8
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                self.emit(&[0x0f, 0x85]); // JNZ rem_top
                let j_rback = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_rback, rem_top);

                let done = self.code.len();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_skip_rem, done);
            }
            SsaSimdKind::PureCompute {
                lane_insts,
                rhs_val,
            } => {
                let body_insts = &ssa.blocks[sl.body_bb].insts;
                let vec_end_off = layout.simd_scratch_off.expect("simd scratch slot");

                // Guard: if start >= end -> done
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                // vec_end = end - ((end - start) & 3)
                self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX
                self.emit(&[0x48, 0x29, 0xca]); // SUB RDX, RCX
                self.emit(&[0x48, 0x83, 0xe2, 0x03]); // AND RDX, 3
                self.emit(&[0x48, 0x29, 0xd0]); // SUB RAX, RDX
                self.emit_store_rbp_neg_rax(vec_end_off);

                self.emit(&[0x66, 0x0f, 0xef, 0xe4]); // PXOR XMM4, XMM4
                self.emit(&[0x66, 0x0f, 0xef, 0xed]); // PXOR XMM5, XMM5

                let vec_top = self.code.len();
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_rbp_neg_rax(vec_end_off);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_vec_exit = self.code.len();
                self.emit_i32(0);

                // 4x unrolled SSA lane evaluations packed into XMM2 & XMM3
                for lane in 0..4 {
                    for &ii in lane_insts {
                        self.emit_full_ssa_inst(&body_insts[ii], layout)?;
                    }
                    self.emit_load_val_word_rax(layout, *rhs_val, 0);
                    match lane {
                        0 => self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xd0]), // MOVQ XMM2, RAX
                        1 => {
                            self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xf0]); // MOVQ XMM6, RAX
                            self.emit(&[0x66, 0x0f, 0x6c, 0xd6]); // PUNPCKLQDQ XMM2, XMM6
                        }
                        2 => self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xd8]), // MOVQ XMM3, RAX
                        _ => {
                            self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xf0]); // MOVQ XMM6, RAX
                            self.emit(&[0x66, 0x0f, 0x6c, 0xde]); // PUNPCKLQDQ XMM3, XMM6
                        }
                    }
                    self.emit_inc_alloca_by_1(layout, sl.iv_slot);
                }

                self.emit_sse2_vec_accum_xmm4_xmm5(sl.rop);
                let j_vback = self.emit_jmp_placeholder();
                self.patch_rel32(j_vback, vec_top);

                let vec_done = self.code.len();
                self.patch_rel32(j_vec_exit, vec_done);

                self.emit_sse2_hreduce_xmm4_xmm5_to_rax(sl.rop);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder loop (0..3 iterations)
                let rem_top = self.code.len();
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]);
                self.emit(&[0x0f, jcc_ge]);
                let j_rem_exit = self.code.len();
                self.emit_i32(0);
                for &ii in lane_insts {
                    self.emit_full_ssa_inst(&body_insts[ii], layout)?;
                }
                self.emit_load_val_word_rax(layout, *rhs_val, 0);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit_inc_alloca_by_1(layout, sl.iv_slot);
                let j_rback = self.emit_jmp_placeholder();
                self.patch_rel32(j_rback, rem_top);

                let done = self.code.len();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_rem_exit, done);
            }
        }
        Ok(())
    }
}
