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
        if !self.jit_mode && !self.obj_mode {
            return Err(format!(
                "`x86_64-fast` standalone cannot call runtime `{callee}` — use `--jit` or `axiom build`"
            ));
        }
        let ret_f64 = if let Some((_, rf)) =
            crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)
        {
            if let Some(exp) = expected_ret_f64
                && exp != rf
            {
                return Err(format!(
                    "`x86_64` JIT extern fn `{callee}` return ABI mismatch with built-in runtime symbol"
                ));
            }
            rf
        } else if self.obj_mode {
            expected_ret_f64.unwrap_or(false)
        } else {
            return Err(format!(
                "`x86_64` JIT does not support runtime symbol `{callee}` — use `axiom build`"
            ));
        };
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
        if expected_ret_f64.is_none() && fi == 0 {
            let (symbol, tail) = intrinsics::begin(&mut self.code, callee, gi);
            if let Some(symbol) = symbol {
                self.emit_x86_ext_rt_call(symbol)?;
            }
            tail.finish(&mut self.code);
        } else {
            self.emit_x86_ext_rt_call(callee)?;
        }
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
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);
                self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX
                self.emit_store_rbp_neg_rax(iv_off);
                self.emit_x86_load_vec_handle_rax(layout, *a_vec, *a_slot);
                self.emit_mov_rr(7, 0);
                self.emit_x86_load_vec_handle_rax(layout, *b_vec, *b_slot);
                self.emit_mov_rr(6, 0);
                self.emit_load_rbp_neg_argreg(acc, 2);
                self.emit(&[0x41, 0xb9, flags, 0, 0, 0]); // MOV R9D, flags
                self.emit_x86_ext_rt_call("axiom_vec_map_reduce")?;
                self.emit_store_rbp_neg_rax(acc);
                let done = self.bind_label();
                self.patch_rel32(j_done, done);
            }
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

                self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                if sl.checked_arithmetic {
                    // Reduce the valid prefix first. An overflow in it comes before the first index
                    // that is out of bounds.
                    self.emit_x86_load_vec_handle_rax(layout, *vec_val, *vec_slot);
                    self.emit(&[0x4c, 0x89, 0xc6]); // MOV RSI, R8
                    if *checked {
                        self.emit(&[0x48, 0x3b, 0x70, 0x08]); // CMP RSI, [RAX + 8] (AxVec.len)
                        self.emit(&[0x48, 0x0f, 0x47, 0x70, 0x08]); // CMOVA RSI, [RAX + 8]
                    }
                    self.emit(&[0x31, 0xff]); // XOR EDI, EDI
                    self.emit(&[0x48, 0x29, 0xce]); // SUB RSI, RCX
                    self.emit(&[0x48, 0x0f, 0x42, 0xf7]); // CMOVB RSI, RDI
                    self.emit(&[0x48, 0x8b, 0x38]); // MOV RDI, [RAX]
                    self.emit(&[0x48, 0x8d, 0x3c, 0xcf]); // LEA RDI, [RDI + RCX*8]
                    self.emit_load_rbp_neg_argreg(layout.alloca_offs[&sl.acc_slot], 2);
                    self.emit(&[0xb9, u8::from(sl.rop == 1), 0, 0, 0]);
                    self.emit_x86_ext_rt_call("axiom_checked_reduce")?;
                    self.emit_store_rbp_neg_rax(layout.alloca_offs[&sl.acc_slot]);
                    self.emit_load_val_word_rax(layout, sl.end_val, 0);
                    if *checked {
                        self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX
                        self.emit_load_rbp_neg_rcx(iv_off);
                        self.emit_x86_vec_range_check(layout, *vec_val, *vec_slot);
                        self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8
                    }
                    self.emit_store_rbp_neg_rax(iv_off);
                    let done = self.bind_label();
                    self.patch_rel32(j_done, done);
                    return Ok(());
                }

                // Pre-loop bounds check: BOTH `start < len` (unsigned — catches negative signed
                // start!) AND `end <= len` (unsigned) before computing `data + start*8`!
                if *checked {
                    self.emit_x86_vec_range_check(layout, *vec_val, *vec_slot);
                    self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8 (restore end)
                }

                // On the nonempty path the source loop exits with i == end.
                self.emit_store_rbp_neg_rax(iv_off);
                // R10 = (end - start) >> 2, R9 = (end - start) & 3
                self.emit(&[0x48, 0x29, 0xc8]); // SUB RAX, RCX
                self.emit(&[0x49, 0x89, 0xc2]); // MOV R10, RAX
                self.emit(&[0x49, 0xc1, 0xea, 0x02]); // SHR R10, 2
                self.emit(&[0x49, 0x89, 0xc1]); // MOV R9, RAX
                self.emit(&[0x49, 0x83, 0xe1, 0x03]); // AND R9, 3

                // R11 = ((AxVec*)v)->data + start * 8
                self.emit_x86_load_vec_handle_rax(layout, *vec_val, *vec_slot);
                self.emit(&[0x4c, 0x8b, 0x18]); // MOV R11, [RAX]
                self.emit(&[0x4d, 0x8d, 0x1c, 0xcb]); // LEA R11, [R11 + RCX*8]

                self.emit(&[0x66, 0x0f, 0xef, 0xe4]); // PXOR XMM4, XMM4
                self.emit(&[0x66, 0x0f, 0xef, 0xed]); // PXOR XMM5, XMM5
                self.emit(&[0x4d, 0x85, 0xd2]); // TEST R10, R10
                self.emit(&[0x0f, 0x84]); // JZ skip_vec
                let j_skip_vec = self.code.len();
                self.emit_i32(0);

                let vec_top = self.bind_label();
                self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x13]); // MOVDQU XMM2, [R11]
                self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x5b, 0x10]); // MOVDQU XMM3, [R11+16]
                self.emit(&[0x49, 0x83, 0xc3, 0x20]); // ADD R11, 32
                self.emit_sse2_vec_accum_xmm4_xmm5(sl.rop);
                self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                self.emit(&[0x0f, 0x85]); // JNZ vec_top
                let j_back = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_back, vec_top);

                let skip_vec = self.bind_label();
                self.patch_rel32(j_skip_vec, skip_vec);

                self.emit_sse2_hreduce_xmm4_xmm5_to_rax(sl.rop);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder (0..3 elements)
                self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                self.emit(&[0x0f, 0x84]); // JZ done
                let j_skip_rem = self.code.len();
                self.emit_i32(0);

                let rem_top = self.bind_label();
                self.emit(&[0x49, 0x8b, 0x03]); // MOV RAX, [R11]
                self.emit(&[0x49, 0x83, 0xc3, 0x08]); // ADD R11, 8
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                self.emit(&[0x0f, 0x85]); // JNZ rem_top
                let j_rback = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_rback, rem_top);

                let done = self.bind_label();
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

                let vec_top = self.bind_label();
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

                let vec_done = self.bind_label();
                self.patch_rel32(j_vec_exit, vec_done);

                self.emit_sse2_hreduce_xmm4_xmm5_to_rax(sl.rop);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder loop (0..3 iterations)
                let rem_top = self.bind_label();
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

                let done = self.bind_label();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_rem_exit, done);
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
                // RCX = start, RAX = end
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                // Pre-loop hoisted bounds checks (preserves RCX = start, R8 = end)
                self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                if sl.checked_arithmetic {
                    // RCX and R8 already carry start and end for the SysV call.
                    self.emit_store_rbp_neg_rax(iv_off);
                    for (reg, vec, slot) in [
                        (7, *a_vec, *a_slot),
                        (6, *b_vec, *b_slot),
                        (2, *dst_vec, *dst_slot),
                    ] {
                        self.emit_x86_load_vec_handle_rax(layout, vec, slot);
                        self.emit_mov_rr(reg, 0);
                    }
                    let flags =
                        op.checked_map_flags(*checked_a, *checked_b, *checked_dst, *b_first);
                    self.emit(&[0x41, 0xb9, flags, 0, 0, 0]); // MOV R9D, flags
                    self.emit_x86_ext_rt_call("axiom_checked_map_range")?;
                    let done = self.bind_label();
                    self.patch_rel32(j_done, done);
                    return Ok(());
                }

                let mut reads = [(checked_a, a_vec, a_slot), (checked_b, b_vec, b_slot)];
                if *b_first {
                    reads.reverse();
                }
                for (checked, vec, slot) in reads {
                    if *checked {
                        self.emit_x86_vec_range_check(layout, *vec, *slot);
                    }
                }
                if *checked_dst {
                    self.emit_x86_vec_range_check(layout, *dst_vec, *dst_slot);
                }
                // Store final IV (`end`) once bounds checks pass
                self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8
                self.emit_store_rbp_neg_rax(iv_off);

                // R10 = (end - start) >> 2, R9 = (end - start) & 3
                self.emit(&[0x48, 0x29, 0xc8]); // SUB RAX, RCX
                self.emit(&[0x49, 0x89, 0xc2]); // MOV R10, RAX
                self.emit(&[0x49, 0xc1, 0xea, 0x02]); // SHR R10, 2
                self.emit(&[0x49, 0x89, 0xc1]); // MOV R9, RAX
                self.emit(&[0x49, 0x83, 0xe1, 0x03]); // AND R9, 3

                // RDI = a.data + start*8, RSI = b.data + start*8, R8 = dst.data + start*8
                self.emit_x86_load_vec_handle_rax(layout, *a_vec, *a_slot);
                self.emit(&[0x48, 0x8b, 0x38]); // MOV RDI, [RAX]
                self.emit(&[0x48, 0x8d, 0x3c, 0xcf]); // LEA RDI, [RDI + RCX*8]
                self.emit_x86_load_vec_handle_rax(layout, *b_vec, *b_slot);
                self.emit(&[0x48, 0x8b, 0x30]); // MOV RSI, [RAX]
                self.emit(&[0x48, 0x8d, 0x34, 0xce]); // LEA RSI, [RSI + RCX*8]
                self.emit_x86_load_vec_handle_rax(layout, *dst_vec, *dst_slot);
                self.emit(&[0x4c, 0x8b, 0x00]); // MOV R8, [RAX]
                self.emit(&[0x4d, 0x8d, 0x04, 0xc8]); // LEA R8, [R8 + RCX*8]

                self.emit(&[0x4d, 0x85, 0xd2]); // TEST R10, R10
                self.emit(&[0x0f, 0x84]); // JZ skip_vec
                let j_skip_vec = self.code.len();
                self.emit_i32(0);

                let vec_top = self.bind_label();
                self.emit(&[0xf3, 0x0f, 0x6f, 0x17]); // MOVDQU XMM2, [RDI]
                self.emit(&[0xf3, 0x0f, 0x6f, 0x5f, 0x10]); // MOVDQU XMM3, [RDI+16]
                self.emit(&[0xf3, 0x0f, 0x6f, 0x26]); // MOVDQU XMM4, [RSI]
                self.emit(&[0xf3, 0x0f, 0x6f, 0x6e, 0x10]); // MOVDQU XMM5, [RSI+16]
                match (*is_f64, *op) {
                    (true, VecSimdOp::Add) => {
                        self.emit(&[0x66, 0x0f, 0x58, 0xd4, 0x66, 0x0f, 0x58, 0xdd]);
                    }
                    (true, VecSimdOp::Sub) => {
                        self.emit(&[0x66, 0x0f, 0x5c, 0xd4, 0x66, 0x0f, 0x5c, 0xdd]);
                    }
                    (true, VecSimdOp::Mul) => {
                        self.emit(&[0x66, 0x0f, 0x59, 0xd4, 0x66, 0x0f, 0x59, 0xdd]);
                    }
                    (false, VecSimdOp::Add) => {
                        self.emit(&[0x66, 0x0f, 0xd4, 0xd4, 0x66, 0x0f, 0xd4, 0xdd]);
                    }
                    (false, VecSimdOp::Sub) => {
                        self.emit(&[0x66, 0x0f, 0xfb, 0xd4, 0x66, 0x0f, 0xfb, 0xdd]);
                    }
                    (false, VecSimdOp::BitXor) => {
                        self.emit(&[0x66, 0x0f, 0xef, 0xd4, 0x66, 0x0f, 0xef, 0xdd]);
                    }
                    (false, VecSimdOp::BitAnd) => {
                        self.emit(&[0x66, 0x0f, 0xdb, 0xd4, 0x66, 0x0f, 0xdb, 0xdd]);
                    }
                    (false, VecSimdOp::BitOr) => {
                        self.emit(&[0x66, 0x0f, 0xeb, 0xd4, 0x66, 0x0f, 0xeb, 0xdd]);
                    }
                    _ => unreachable!(),
                }
                self.emit(&[0xf3, 0x41, 0x0f, 0x7f, 0x10]); // MOVDQU [R8], XMM2
                self.emit(&[0xf3, 0x41, 0x0f, 0x7f, 0x58, 0x10]); // MOVDQU [R8+16], XMM3
                self.emit(&[0x48, 0x83, 0xc7, 0x20]); // ADD RDI, 32
                self.emit(&[0x48, 0x83, 0xc6, 0x20]); // ADD RSI, 32
                self.emit(&[0x49, 0x83, 0xc0, 0x20]); // ADD R8, 32
                self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                self.emit(&[0x0f, 0x85]); // JNZ vec_top
                let j_back = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_back, vec_top);

                let skip_vec = self.bind_label();
                self.patch_rel32(j_skip_vec, skip_vec);

                // Scalar remainder tail (0..3 elements)
                self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                self.emit(&[0x0f, 0x84]); // JZ done
                let j_skip_rem = self.code.len();
                self.emit_i32(0);

                let rem_top = self.bind_label();
                if *is_f64 {
                    self.emit(&[0xf2, 0x0f, 0x10, 0x17]); // MOVSD XMM2, [RDI]
                    self.emit(&[0xf2, 0x0f, 0x10, 0x1e]); // MOVSD XMM3, [RSI]
                    match *op {
                        VecSimdOp::Add => self.emit(&[0xf2, 0x0f, 0x58, 0xd3]),
                        VecSimdOp::Sub => self.emit(&[0xf2, 0x0f, 0x5c, 0xd3]),
                        VecSimdOp::Mul => self.emit(&[0xf2, 0x0f, 0x59, 0xd3]),
                        _ => unreachable!(),
                    }
                    self.emit(&[0xf2, 0x41, 0x0f, 0x11, 0x10]); // MOVSD [R8], XMM2
                } else {
                    self.emit(&[0x48, 0x8b, 0x07]); // MOV RAX, [RDI]
                    self.emit(&[0x48, 0x8b, 0x16]); // MOV RDX, [RSI]
                    match *op {
                        VecSimdOp::Add => self.emit(&[0x48, 0x01, 0xd0]),
                        VecSimdOp::Sub => self.emit(&[0x48, 0x29, 0xd0]),
                        VecSimdOp::BitXor => self.emit(&[0x48, 0x31, 0xd0]),
                        VecSimdOp::BitAnd => self.emit(&[0x48, 0x21, 0xd0]),
                        VecSimdOp::BitOr => self.emit(&[0x48, 0x09, 0xd0]),
                        _ => unreachable!(),
                    }
                    self.emit(&[0x49, 0x89, 0x00]); // MOV [R8], RAX
                }
                self.emit(&[0x48, 0x83, 0xc7, 0x08]); // ADD RDI, 8
                self.emit(&[0x48, 0x83, 0xc6, 0x08]); // ADD RSI, 8
                self.emit(&[0x49, 0x83, 0xc0, 0x08]); // ADD R8, 8
                self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                self.emit(&[0x0f, 0x85]); // JNZ rem_top
                let j_rback = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_rback, rem_top);

                let done = self.bind_label();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_skip_rem, done);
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
                // RCX = start, RAX = end
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                // Pre-loop hoisted bounds checks
                self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                if *checked_y {
                    self.emit_x86_vec_range_check(layout, *y_vec, *y_slot);
                }
                if *checked_x {
                    self.emit_x86_vec_range_check(layout, *x_vec, *x_slot);
                }
                if *checked_dst {
                    self.emit_x86_vec_range_check(layout, *dst_vec, *dst_slot);
                }
                self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8
                self.emit_store_rbp_neg_rax(iv_off);

                // R10 = (end - start) >> 2, R9 = (end - start) & 3
                self.emit(&[0x48, 0x29, 0xc8]); // SUB RAX, RCX
                self.emit(&[0x49, 0x89, 0xc2]); // MOV R10, RAX
                self.emit(&[0x49, 0xc1, 0xea, 0x02]); // SHR R10, 2
                self.emit(&[0x49, 0x89, 0xc1]); // MOV R9, RAX
                self.emit(&[0x49, 0x83, 0xe1, 0x03]); // AND R9, 3

                // Broadcast `scalar` into XMM0 = [s, s] (pure baseline SSE2)
                if let Some(bits) = scalar_const {
                    self.emit_imm64_rax(*bits);
                } else if let Some(ss) = scalar_slot {
                    self.emit_load_rbp_neg_rax(layout.alloca_offs[ss]);
                } else {
                    self.emit_load_val_word_rax(layout, *scalar_val, 0);
                }
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                self.emit(&[0x66, 0x0f, 0x6c, 0xc0]); // PUNPCKLQDQ XMM0, XMM0

                // RDI = y.data + start*8, RSI = x.data + start*8, R8 = dst.data + start*8
                self.emit_x86_load_vec_handle_rax(layout, *y_vec, *y_slot);
                self.emit(&[0x48, 0x8b, 0x38]); // MOV RDI, [RAX]
                self.emit(&[0x48, 0x8d, 0x3c, 0xcf]); // LEA RDI, [RDI + RCX*8]
                self.emit_x86_load_vec_handle_rax(layout, *x_vec, *x_slot);
                self.emit(&[0x48, 0x8b, 0x30]); // MOV RSI, [RAX]
                self.emit(&[0x48, 0x8d, 0x34, 0xce]); // LEA RSI, [RSI + RCX*8]
                self.emit_x86_load_vec_handle_rax(layout, *dst_vec, *dst_slot);
                self.emit(&[0x4c, 0x8b, 0x00]); // MOV R8, [RAX]
                self.emit(&[0x4d, 0x8d, 0x04, 0xc8]); // LEA R8, [R8 + RCX*8]

                self.emit(&[0x4d, 0x85, 0xd2]); // TEST R10, R10
                self.emit(&[0x0f, 0x84]); // JZ skip_vec
                let j_skip_vec = self.code.len();
                self.emit_i32(0);

                let vec_top = self.bind_label();
                self.emit(&[0xf3, 0x0f, 0x6f, 0x17]); // MOVDQU XMM2, [RDI] (y)
                self.emit(&[0xf3, 0x0f, 0x6f, 0x5f, 0x10]); // MOVDQU XMM3, [RDI+16]
                self.emit(&[0xf3, 0x0f, 0x6f, 0x26]); // MOVDQU XMM4, [RSI] (x)
                self.emit(&[0xf3, 0x0f, 0x6f, 0x6e, 0x10]); // MOVDQU XMM5, [RSI+16]
                self.emit(&[0x66, 0x0f, 0x59, 0xe0]); // MULPD XMM4, XMM0
                self.emit(&[0x66, 0x0f, 0x59, 0xe8]); // MULPD XMM5, XMM0
                if *is_sub {
                    self.emit(&[0x66, 0x0f, 0x5c, 0xd4, 0x66, 0x0f, 0x5c, 0xdd]);
                } else {
                    self.emit(&[0x66, 0x0f, 0x58, 0xd4, 0x66, 0x0f, 0x58, 0xdd]);
                }
                self.emit(&[0xf3, 0x41, 0x0f, 0x7f, 0x10]); // MOVDQU [R8], XMM2
                self.emit(&[0xf3, 0x41, 0x0f, 0x7f, 0x58, 0x10]); // MOVDQU [R8+16], XMM3
                self.emit(&[0x48, 0x83, 0xc7, 0x20]); // ADD RDI, 32
                self.emit(&[0x48, 0x83, 0xc6, 0x20]); // ADD RSI, 32
                self.emit(&[0x49, 0x83, 0xc0, 0x20]); // ADD R8, 32
                self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                self.emit(&[0x0f, 0x85]); // JNZ vec_top
                let j_back = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_back, vec_top);

                let skip_vec = self.bind_label();
                self.patch_rel32(j_skip_vec, skip_vec);

                // Scalar remainder tail (0..3 elements; XMM0 low lane still holds `scalar`!)
                self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                self.emit(&[0x0f, 0x84]); // JZ done
                let j_skip_rem = self.code.len();
                self.emit_i32(0);

                let rem_top = self.bind_label();
                self.emit(&[0xf2, 0x0f, 0x10, 0x17]); // MOVSD XMM2, [RDI] (y)
                self.emit(&[0xf2, 0x0f, 0x10, 0x1e]); // MOVSD XMM3, [RSI] (x)
                self.emit(&[0xf2, 0x0f, 0x59, 0xd8]); // MULSD XMM3, XMM0
                if *is_sub {
                    self.emit(&[0xf2, 0x0f, 0x5c, 0xd3]); // SUBSD XMM2, XMM3
                } else {
                    self.emit(&[0xf2, 0x0f, 0x58, 0xd3]); // ADDSD XMM2, XMM3
                }
                self.emit(&[0xf2, 0x41, 0x0f, 0x11, 0x10]); // MOVSD [R8], XMM2
                self.emit(&[0x48, 0x83, 0xc7, 0x08]); // ADD RDI, 8
                self.emit(&[0x48, 0x83, 0xc6, 0x08]); // ADD RSI, 8
                self.emit(&[0x49, 0x83, 0xc0, 0x08]); // ADD R8, 8
                self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                self.emit(&[0x0f, 0x85]); // JNZ rem_top
                let j_rback = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_rback, rem_top);

                let done = self.bind_label();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_skip_rem, done);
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
                // Strict IEEE-754 bit-exact SoA AXPY reduction using SSE2 4-wide lane ops
                // + strict left-to-right ADDSD/SUBSD accumulation into XMM4.
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                if *checked_y {
                    self.emit_x86_vec_range_check(layout, *y_vec, *y_slot);
                }
                if *checked_x {
                    self.emit_x86_vec_range_check(layout, *x_vec, *x_slot);
                }
                self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8
                self.emit_store_rbp_neg_rax(iv_off);

                // R10 = (end - start) >> 2, R9 = (end - start) & 3
                self.emit(&[0x48, 0x29, 0xc8]); // SUB RAX, RCX
                self.emit(&[0x49, 0x89, 0xc2]); // MOV R10, RAX
                self.emit(&[0x49, 0xc1, 0xea, 0x02]); // SHR R10, 2
                self.emit(&[0x49, 0x89, 0xc1]); // MOV R9, RAX
                self.emit(&[0x49, 0x83, 0xe1, 0x03]); // AND R9, 3

                // Broadcast `scalar` into XMM0 = [s, s]
                if let Some(bits) = scalar_const {
                    self.emit_imm64_rax(*bits);
                } else if let Some(ss) = scalar_slot {
                    self.emit_load_rbp_neg_rax(layout.alloca_offs[ss]);
                } else {
                    self.emit_load_val_word_rax(layout, *scalar_val, 0);
                }
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                self.emit(&[0x66, 0x0f, 0x6c, 0xc0]); // PUNPCKLQDQ XMM0, XMM0

                // Load initial `acc` into XMM4
                let acc_off = layout.alloca_offs[&sl.acc_slot];
                self.emit_load_rbp_neg_rax(acc_off);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xe0]); // MOVQ XMM4, RAX

                // RDI = y.data + start*8, RSI = x.data + start*8
                self.emit_x86_load_vec_handle_rax(layout, *y_vec, *y_slot);
                self.emit(&[0x48, 0x8b, 0x38]); // MOV RDI, [RAX]
                self.emit(&[0x48, 0x8d, 0x3c, 0xcf]); // LEA RDI, [RDI + RCX*8]
                self.emit_x86_load_vec_handle_rax(layout, *x_vec, *x_slot);
                self.emit(&[0x48, 0x8b, 0x30]); // MOV RSI, [RAX]
                self.emit(&[0x48, 0x8d, 0x34, 0xce]); // LEA RSI, [RSI + RCX*8]

                let acc_op: u8 = if sl.rop == 4 { 0x5c } else { 0x58 }; // SUBSD / ADDSD

                self.emit(&[0x4d, 0x85, 0xd2]); // TEST R10, R10
                self.emit(&[0x0f, 0x84]); // JZ skip_vec
                let j_skip_vec = self.code.len();
                self.emit_i32(0);

                let vec_top = self.bind_label();
                self.emit(&[0xf3, 0x0f, 0x6f, 0x17]); // MOVDQU XMM2, [RDI] (y)
                self.emit(&[0xf3, 0x0f, 0x6f, 0x5f, 0x10]); // MOVDQU XMM3, [RDI+16]
                self.emit(&[0xf3, 0x0f, 0x6f, 0x36]); // MOVDQU XMM6, [RSI] (x)
                self.emit(&[0xf3, 0x0f, 0x6f, 0x7e, 0x10]); // MOVDQU XMM7, [RSI+16]
                self.emit(&[0x66, 0x0f, 0x59, 0xf0]); // MULPD XMM6, XMM0
                self.emit(&[0x66, 0x0f, 0x59, 0xf8]); // MULPD XMM7, XMM0
                if *is_sub {
                    self.emit(&[0x66, 0x0f, 0x5c, 0xd6, 0x66, 0x0f, 0x5c, 0xdf]);
                } else {
                    self.emit(&[0x66, 0x0f, 0x58, 0xd6, 0x66, 0x0f, 0x58, 0xdf]);
                }
                self.emit(&[0xf2, 0x0f, acc_op, 0xe2]); // ADDSD/SUBSD XMM4, XMM2 (lane 0)
                self.emit(&[0x66, 0x0f, 0x15, 0xd2]); // UNPCKHPD XMM2, XMM2
                self.emit(&[0xf2, 0x0f, acc_op, 0xe2]); // ADDSD/SUBSD XMM4, XMM2 (lane 1)
                self.emit(&[0xf2, 0x0f, acc_op, 0xe3]); // ADDSD/SUBSD XMM4, XMM3 (lane 2)
                self.emit(&[0x66, 0x0f, 0x15, 0xdb]); // UNPCKHPD XMM3, XMM3
                self.emit(&[0xf2, 0x0f, acc_op, 0xe3]); // ADDSD/SUBSD XMM4, XMM3 (lane 3)
                self.emit(&[0x48, 0x83, 0xc7, 0x20]); // ADD RDI, 32
                self.emit(&[0x48, 0x83, 0xc6, 0x20]); // ADD RSI, 32
                self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                self.emit(&[0x0f, 0x85]); // JNZ vec_top
                let j_back = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_back, vec_top);

                let skip_vec = self.bind_label();
                self.patch_rel32(j_skip_vec, skip_vec);

                // Scalar remainder tail (0..3 elements; XMM0 = scalar, XMM4 = acc)
                self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                self.emit(&[0x0f, 0x84]); // JZ store_acc
                let j_skip_rem = self.code.len();
                self.emit_i32(0);

                let rem_top = self.bind_label();
                self.emit(&[0xf2, 0x0f, 0x10, 0x17]); // MOVSD XMM2, [RDI] (y)
                self.emit(&[0xf2, 0x0f, 0x10, 0x1e]); // MOVSD XMM3, [RSI] (x)
                self.emit(&[0xf2, 0x0f, 0x59, 0xd8]); // MULSD XMM3, XMM0
                if *is_sub {
                    self.emit(&[0xf2, 0x0f, 0x5c, 0xd3]); // SUBSD XMM2, XMM3
                } else {
                    self.emit(&[0xf2, 0x0f, 0x58, 0xd3]); // ADDSD XMM2, XMM3
                }
                self.emit(&[0xf2, 0x0f, acc_op, 0xe2]); // ADDSD/SUBSD XMM4, XMM2
                self.emit(&[0x48, 0x83, 0xc7, 0x08]); // ADD RDI, 8
                self.emit(&[0x48, 0x83, 0xc6, 0x08]); // ADD RSI, 8
                self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                self.emit(&[0x0f, 0x85]); // JNZ rem_top
                let j_rback = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_rback, rem_top);

                let store_acc = self.bind_label();
                self.patch_rel32(j_skip_rem, store_acc);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]); // MOVQ RAX, XMM4
                self.emit_store_rbp_neg_rax(acc_off);

                let done = self.bind_label();
                self.patch_rel32(j_done, done);
            }
        }
        Ok(())
    }

    /// The position of the next instruction as a jump target. A jump can arrive with other values in
    /// the cached registers.
    fn bind_label(&mut self) -> usize {
        self.reg_cache.clear();
        self.code.len()
    }

    fn emit_x86_load_vec_handle_rax(
        &mut self,
        layout: &X86FullSsaLayout,
        vec_val: ValueId,
        vec_slot: Option<ValueId>,
    ) {
        if let Some(vs) = vec_slot {
            if let Some(&off) = layout.alloca_offs.get(&vs) {
                self.emit_load_rbp_neg_rax(off);
            } else {
                // Indirect `mut` parameter pointer: load ptr into RAX then dereference!
                self.emit_load_val_word_rax(layout, vs, 0);
                self.emit(&[0x48, 0x8b, 0x00]); // MOV RAX, [RAX]
            }
        } else {
            self.emit_load_val_word_rax(layout, vec_val, 0);
        }
    }

    /// Pre-loop hoisted bounds check for `AxVec*` against `start` (RCX) and `end` (R8).
    /// Preserves RCX and R8 on the in-bounds path.
    fn emit_x86_vec_range_check(
        &mut self,
        layout: &X86FullSsaLayout,
        vec_val: ValueId,
        vec_slot: Option<ValueId>,
    ) {
        let Some((oob_addr, _)) =
            crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
        else {
            return;
        };
        self.cur_fn_used_abs_addr = true;
        self.emit_x86_load_vec_handle_rax(layout, vec_val, vec_slot);
        self.emit(&[0x48, 0x3b, 0x48, 0x08]); // CMP RCX, [RAX + 8] (unsigned start < len)
        self.emit(&[0x0f, 0x82]); // JB check_end
        let j_start_ok = self.code.len();
        self.emit_i32(0);
        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
        self.emit(&[0x48, 0x89, 0xce]); // MOV RSI, RCX
        self.emit(&[0x48, 0xb8]);
        self.emit_u64(oob_addr);
        self.emit(&[0xff, 0xd0]); // CALL RAX
        let check_end = self.code.len();
        self.patch_rel32(j_start_ok, check_end);

        self.emit(&[0x4c, 0x3b, 0x40, 0x08]); // CMP R8, [RAX + 8] (unsigned end <= len)
        self.emit(&[0x0f, 0x86]); // JBE in_bounds
        let j_inb = self.code.len();
        self.emit_i32(0);
        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
        self.emit(&[0x48, 0x8b, 0x70, 0x08]); // MOV RSI, [RAX + 8] (first index out of bounds)
        self.emit(&[0x48, 0xb8]);
        self.emit_u64(oob_addr);
        self.emit(&[0xff, 0xd0]); // CALL RAX
        let inb = self.code.len();
        self.patch_rel32(j_inb, inb);
    }
}
