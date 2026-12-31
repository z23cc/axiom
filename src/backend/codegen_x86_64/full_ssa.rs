//! General Full-SSA x86_64 (AMD64) Code Generator (`src/backend/codegen_x86_64/full_ssa.rs`).
//!
//! Mirrors `codegen_arm64/full_ssa.rs`, lowering unified Middle-End `SsaFn` into System V
//! AMD64 machine bytes with colored stack frames, 2-tier callee-saved register pinning/cache,
//! parallel Phi copies, JIT C-ABI calls, inline AxVec, and SSE2 128-bit SIMD loops.

use super::*;
use std::collections::BTreeSet;

mod inst;
mod layout;
mod pairs;
mod simd;

use layout::*;

impl X86Emitter {
    pub(super) fn emit_full_ssa_fn(
        &mut self,
        ssa: &SsaFn,
        memo_ptr: Option<u64>,
    ) -> Result<(), String> {
        let simd_loops = detect_ssa_simd_loops(ssa, self.jit_mode);
        self.emit_full_ssa_with_simd(ssa, memo_ptr, &simd_loops)
    }

    pub(super) fn emit_full_ssa_with_simd(
        &mut self,
        ssa: &SsaFn,
        memo_ptr: Option<u64>,
        simd_loops: &BTreeMap<BlockId, SsaSimdLoop>,
    ) -> Result<(), String> {
        let skip_blocks: BTreeSet<BlockId> = simd_loops.values().map(|s| s.body_bb).collect();
        let layout = self.build_full_ssa_layout(ssa, memo_ptr.is_some(), !simd_loops.is_empty());

        // Prologue: PUSH RBP; MOV RBP, RSP; SUB RSP, frame_bytes (16-byte aligned); save RBX, R12..R15
        self.emit(&[0x55, 0x48, 0x89, 0xe5]);
        if layout.frame_bytes > 0 {
            self.emit(&[0x48, 0x81, 0xec]);
            self.emit_u32(layout.frame_bytes as u32);
        }
        self.emit_save_x86_callee_regs();
        // SSE2 SIMD emitters only use caller-saved scratch registers (RAX..R11, XMM0..XMM6), so
        // callee-saved global interference-graph pinning (RBX, R12..R14) stays active everywhere!
        self.reg_cache
            .configure_function_pins(ssa, &layout.val_words, 4);
        let hits_before = self.reg_cache.hits;

        // Save hidden `sret` pointer (R10) BEFORE `param_store_start` so TCO preserves it.
        if let Some(sret_off) = layout.sret_ptr_off {
            self.emit_store_rbp_neg_r10(sret_off);
        }

        // Store flattened parameter registers (RDI..R9) + caller stack overflow words `[RBP + 16 + j*8]`
        let param_store_start = self.code.len();
        self.reg_cache.clear();
        let mut arg_idx = 0usize;
        for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
            let is_mut = ssa.param_modes.get(idx) == Some(&ParamMode::Mut);
            let w = if is_mut {
                1
            } else {
                self.ssa_type_word_width(pty)
            };
            if w > 0 {
                let base = layout.val_offs[pid];
                for k in 0..w {
                    if arg_idx < 6 {
                        if w == 1 && k == 0 {
                            if let Some(preg) = self.reg_cache.pin_on_def(*pid) {
                                self.emit_mov_rr(preg, X86_ARG_REGS[arg_idx]);
                                arg_idx += 1;
                                continue;
                            }
                        }
                        self.emit_store_rbp_neg_argreg(base - k * 8, arg_idx);
                    } else {
                        let stack_word = arg_idx - 6;
                        self.emit_load_rbp_pos_rax(16 + stack_word * 8);
                        self.emit_store_val_word_rax(&layout, *pid, k);
                    }
                    arg_idx += 1;
                }
            }
        }
        let total_param_words = arg_idx;

        // @memo lookup. Threads share the table without a lock: each key below 4096 has its own slot
        // [ready, value], every thread writes the same value into it, and `ready` is stored after the
        // value. x86 keeps the order of stores and the order of loads.
        if let (Some(table_ptr), Some(key_off)) = (memo_ptr, layout.memo_key_off) {
            self.emit_store_rbp_neg_argreg(key_off, 0); // save RDI (param 0)
            self.emit(&[0x48, 0x81, 0xff, 0x00, 0x10, 0x00, 0x00]); // CMP RDI, 4096
            self.emit(&[0x0f, 0x83]); // JAE miss
            let j_miss1 = self.code.len();
            self.emit_i32(0);
            self.emit(&[0x48, 0x89, 0xf8]); // MOV RAX, RDI
            self.emit(&[0x48, 0xc1, 0xe0, 0x04]); // SHL RAX, 4
            self.emit(&[0x49, 0xba]); // MOV R10, imm64
            self.emit_u64(table_ptr);
            self.emit(&[0x49, 0x01, 0xc2]); // ADD R10, RAX
            self.emit(&[0x49, 0x83, 0x3a, 0x00]); // CMP QWORD [R10], 0
            self.emit(&[0x0f, 0x84]); // JE miss
            let j_miss2 = self.code.len();
            self.emit_i32(0);
            self.emit(&[0x49, 0x8b, 0x42, 0x08]); // MOV RAX, [R10 + 8]
            self.emit_epilogue();
            let miss_pos = self.code.len();
            self.patch_rel32(j_miss1, miss_pos);
            self.patch_rel32(j_miss2, miss_pos);
        }

        let mut use_counts: HashMap<ValueId, usize> = HashMap::new();
        for bb in &ssa.blocks {
            for phi in &bb.phis {
                for &(_, v) in &phi.incoming {
                    *use_counts.entry(v).or_insert(0) += 1;
                }
            }
            for inst in &bb.insts {
                for v in inst.op.operands() {
                    *use_counts.entry(v).or_insert(0) += 1;
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } => *use_counts.entry(cond).or_insert(0) += 1,
                Terminator::Return(Some(v)) => *use_counts.entry(v).or_insert(0) += 1,
                _ => {}
            }
        }

        let mut block_starts: Vec<usize> = vec![0; ssa.blocks.len()];
        let mut branch_patches: Vec<(usize, BlockId)> = Vec::new();

        let mut fp_cache: Vec<(ValueId, u8)> = Vec::with_capacity(6);

        for bb in &ssa.blocks {
            block_starts[bb.id] = self.code.len();
            self.reg_cache.clear();
            fp_cache.clear();
            let mut fp_rr = 0usize;
            if skip_blocks.contains(&bb.id) {
                continue;
            }

            if let Some(sl) = simd_loops.get(&bb.id) {
                self.emit_ssa_sse2_simd_loop(ssa, sl, &layout)?;
                let j_end = self.emit_jmp_placeholder();
                branch_patches.push((j_end, sl.end_bb));
                self.simd_loops_vectorized += 1;
                continue;
            }

            self.emit_pair_groups(ssa, bb, &layout);
            if let Some((base, iv, limit, fill)) = crate::backend::vec_stream::full_fill(
                ssa,
                bb.id,
                &layout.const_ints,
                &layout.val_types,
            ) {
                self.emit_load_val_word_r11(&layout, base, 0);
                self.emit_load_val_word_rcx(&layout, iv, 0);
                self.emit_load_val_word_rax(&layout, limit, 0);
                crate::backend::codegen_ssa_x86_64::unroll::emit_fill(
                    &mut self.code,
                    fill,
                    11,
                    1,
                    0,
                );
                self.emit_mov_rr(0, 1);
                self.emit_store_val_word_rax(&layout, iv, 0);
                self.simd_loops_vectorized += 1;
            }

            // Detect direct self-recursive tail call (TCO)
            let tco_call_args: Option<Vec<(ParamMode, ValueId)>> =
                if memo_ptr.is_none() && total_param_words <= 6 {
                    if let Terminator::Return(Some(rv)) = bb.term {
                        bb.insts.last().and_then(|last| match &last.op {
                            SsaOp::Call { callee, args, .. }
                                if last.id == rv
                                    && callee == &ssa.name
                                    && args.iter().all(|(m, _)| *m != ParamMode::Mut) =>
                            {
                                Some(args.clone())
                            }
                            _ => None,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };

            // Detect fused integer `Cmp + Branch` (eliminates SETcc + stack store + TEST/JE!)
            let fused_cmp: Option<(BinOp, ValueId, ValueId, bool)> = if tco_call_args.is_none() {
                if let Terminator::Branch { cond, .. } = bb.term {
                    if use_counts.get(&cond).copied() == Some(1) {
                        bb.insts.last().and_then(|last| match last.op {
                            SsaOp::BinOp { op, lhs, rhs }
                                if last.id == cond
                                    && matches!(
                                        op,
                                        BinOp::Eq
                                            | BinOp::Ne
                                            | BinOp::Lt
                                            | BinOp::Le
                                            | BinOp::Gt
                                            | BinOp::Ge
                                    ) =>
                            {
                                let lty =
                                    layout.val_types.get(&lhs).cloned().unwrap_or(SsaType::U64);
                                let rty =
                                    layout.val_types.get(&rhs).cloned().unwrap_or(SsaType::U64);
                                if matches!(lty, SsaType::F64 | SsaType::Str)
                                    || matches!(rty, SsaType::F64 | SsaType::Str)
                                {
                                    None
                                } else {
                                    Some((op, lhs, rhs, lty == SsaType::I64 || rty == SsaType::I64))
                                }
                            }
                            _ => None,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let inst_count = if tco_call_args.is_some() || fused_cmp.is_some() {
                bb.insts.len() - 1
            } else {
                bb.insts.len()
            };
            for inst in &bb.insts[..inst_count] {
                if !matches!(
                    inst.op,
                    SsaOp::ConstFloat(_)
                        | SsaOp::ConstInt(_)
                        | SsaOp::ConstBool(_)
                        | SsaOp::Copy(_)
                        | SsaOp::UnaryOp { .. }
                        | SsaOp::BinOp { .. }
                        | SsaOp::Select { .. }
                        | SsaOp::FieldGet { .. }
                        | SsaOp::Load { .. }
                        | SsaOp::Store { .. }
                ) {
                    fp_cache.clear();
                }
                self.emit_full_ssa_inst_with_fp(inst, &layout, Some((&mut fp_cache, &mut fp_rr)))?;
            }

            if let Some(args) = tco_call_args {
                let mut reg_idx = 0usize;
                for (_, av) in &args {
                    let w = layout.val_words.get(av).copied().unwrap_or(0);
                    for k in 0..w {
                        self.emit_load_val_word_argreg(&layout, *av, k, reg_idx);
                        reg_idx += 1;
                    }
                }
                let j_tco = self.emit_jmp_placeholder();
                self.patch_rel32(j_tco, param_store_start);
            } else {
                self.emit_full_ssa_term(
                    bb,
                    ssa,
                    &layout,
                    memo_ptr,
                    fused_cmp,
                    &mut branch_patches,
                )?;
            }
        }

        for (rel_pos, tgt_bb) in branch_patches {
            let tgt = block_starts[tgt_bb];
            self.patch_rel32(rel_pos, tgt);
        }

        self.regalloc_reused_regs += self.reg_cache.hits.saturating_sub(hits_before);
        self.ssa_direct_fns += 1;
        Ok(())
    }

    fn emit_phi_moves(
        &mut self,
        from_bb: BlockId,
        to_bb: BlockId,
        ssa: &SsaFn,
        layout: &X86FullSsaLayout,
    ) {
        let target = &ssa.blocks[to_bb];
        let mut moves = Vec::new();
        for phi in &target.phis {
            if let Some(&(_, in_val)) = phi.incoming.iter().find(|(b, _)| *b == from_bb) {
                let w = layout.val_words.get(&phi.id).copied().unwrap_or(1);
                for k in 0..w {
                    moves.push((in_val, phi.id, k));
                }
            }
        }
        for step in crate::backend::layout::plan_parallel_phi_moves(moves) {
            match step {
                crate::backend::layout::PhiCopyStep::Move { src, dst, word } => {
                    if word == 0 {
                        if let (Some(rs), Some(rd)) = (
                            self.reg_cache.pinned_reg(src),
                            self.reg_cache.pinned_reg(dst),
                        ) {
                            self.emit_mov_rr(rd, rs);
                            self.reg_cache.hits += 1;
                            continue;
                        }
                    }
                    self.emit_load_val_word_rax(layout, src, word);
                    self.emit_store_val_word_rax(layout, dst, word);
                }
                crate::backend::layout::PhiCopyStep::SaveScratch { src, word } => {
                    self.emit_load_val_word_rax(layout, src, word);
                    self.emit_mov_rr(10, 0); // MOV R10, RAX
                }
                crate::backend::layout::PhiCopyStep::StoreScratch { dst, word } => {
                    self.emit_mov_rr(0, 10); // MOV RAX, R10
                    self.emit_store_val_word_rax(layout, dst, word);
                }
            }
        }
    }

    fn emit_full_ssa_term(
        &mut self,
        bb: &BasicBlock,
        ssa: &SsaFn,
        layout: &X86FullSsaLayout,
        memo_ptr: Option<u64>,
        fused_cmp: Option<(BinOp, ValueId, ValueId, bool)>,
        branch_patches: &mut Vec<(usize, BlockId)>,
    ) -> Result<(), String> {
        match bb.term {
            Terminator::Jump(tgt) => {
                self.emit_phi_moves(bb.id, tgt, ssa, layout);
                let p = self.emit_jmp_placeholder();
                branch_patches.push((p, tgt));
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let has_then_phi = !ssa.blocks[then_bb].phis.is_empty();
                let has_else_phi = !ssa.blocks[else_bb].phis.is_empty();
                let j_else = if let Some((op, lhs, rhs, signed)) = fused_cmp {
                    self.emit_load_val_word_rax(layout, lhs, 0);
                    if let Some(&c) = layout.const_ints.get(&rhs) {
                        if let Ok(imm32) = i32::try_from(c) {
                            self.emit_cmp_rax_imm32(imm32);
                        } else {
                            self.emit_load_val_word_rcx(layout, rhs, 0);
                            self.emit(&[0x48, 0x39, 0xc8]); // CMP RAX, RCX
                        }
                    } else {
                        self.emit_load_val_word_rcx(layout, rhs, 0);
                        self.emit(&[0x48, 0x39, 0xc8]); // CMP RAX, RCX
                    }
                    let inv_jcc = x86_jcc_true(op, signed) ^ 1;
                    self.emit(&[0x0f, inv_jcc]);
                    let p = self.code.len();
                    self.emit_i32(0);
                    p
                } else {
                    self.emit_load_val_word_rax(layout, cond, 0);
                    self.emit_je_zero_placeholder()
                };
                if !has_then_phi && !has_else_phi {
                    branch_patches.push((j_else, else_bb));
                    let j_then = self.emit_jmp_placeholder();
                    branch_patches.push((j_then, then_bb));
                } else {
                    let saved_cache = self.reg_cache.clone();
                    self.emit_phi_moves(bb.id, then_bb, ssa, layout);
                    let j_then = self.emit_jmp_placeholder();
                    branch_patches.push((j_then, then_bb));
                    let else_tramp = self.code.len();
                    self.patch_rel32(j_else, else_tramp);
                    self.reg_cache = saved_cache;
                    self.emit_phi_moves(bb.id, else_bb, ssa, layout);
                    let j_else2 = self.emit_jmp_placeholder();
                    branch_patches.push((j_else2, else_bb));
                }
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let w = self.ssa_type_word_width(&ssa.ret_ty);
                    if w > 4 {
                        let Some(sret_off) = layout.sret_ptr_off else {
                            return Err(format!(
                                "`x86_64-fast` `main` cannot return >4 flattened fields (`{}` needs {})",
                                ssa.name, w
                            ));
                        };
                        self.emit_load_rbp_neg_r10(sret_off);
                        for k in 0..w {
                            self.emit_load_val_word_rax(layout, rv, k);
                            self.emit_store_r10_word_rax(k);
                        }
                        self.emit_mov_rr(0, 10); // MOV RAX, R10
                    } else if w == 0 {
                        self.emit_imm64_rax(0);
                    } else {
                        for k in 0..w {
                            self.emit_load_val_word_retreg(layout, rv, k, k);
                        }
                    }
                } else {
                    self.emit_imm64_rax(0);
                }
                self.emit_full_ssa_return_epilogue(layout, memo_ptr);
            }
            Terminator::Unreachable => {
                self.emit(&[0x0f, 0x0b]); // UD2
            }
        }
        Ok(())
    }
}
