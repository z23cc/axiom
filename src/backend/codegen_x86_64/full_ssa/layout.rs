//! Stack frame layout, callee-saved register pinning, and memory access helpers for x86_64 Full-SSA.

use super::*;

pub(super) struct X86FullSsaLayout {
    pub(super) proven_ops: std::collections::BTreeSet<ValueId>,
    pub(super) val_types: HashMap<ValueId, SsaType>,
    pub(super) val_words: HashMap<ValueId, usize>,
    /// Byte distance BELOW RBP where word 0 of `ValueId` lives: `[RBP - off + k*8]`.
    pub(super) val_offs: HashMap<ValueId, usize>,
    /// Byte distance BELOW RBP where word 0 of `Alloca` storage lives.
    pub(super) alloca_offs: HashMap<ValueId, usize>,
    pub(super) const_strs: HashMap<ValueId, String>,
    pub(super) const_ints: HashMap<ValueId, i128>,
    pub(super) memo_key_off: Option<usize>,
    pub(super) sret_ptr_off: Option<usize>,
    pub(super) simd_scratch_off: Option<usize>,
    pub(super) frame_bytes: usize,
}

pub(super) const X86_ARG_REGS: [u32; 6] = [7, 6, 2, 1, 8, 9]; // RDI, RSI, RDX, RCX, R8, R9
const X86_RET_REGS: [u32; 4] = [0, 2, 1, 8]; // RAX, RDX, RCX, R8

#[inline]
pub(super) fn x86_jcc_true(op: BinOp, signed: bool) -> u8 {
    match (op, signed) {
        (BinOp::Eq, _) => 0x84,     // JE
        (BinOp::Ne, _) => 0x85,     // JNE
        (BinOp::Lt, true) => 0x8c,  // JL
        (BinOp::Le, true) => 0x8e,  // JLE
        (BinOp::Gt, true) => 0x8f,  // JG
        (BinOp::Ge, true) => 0x8d,  // JGE
        (BinOp::Lt, false) => 0x82, // JB
        (BinOp::Le, false) => 0x86, // JBE
        (BinOp::Gt, false) => 0x87, // JA
        (BinOp::Ge, false) => 0x83, // JAE
        _ => unreachable!(),
    }
}

impl X86Emitter {
    pub(super) fn build_full_ssa_layout(
        &mut self,
        ssa: &SsaFn,
        has_memo: bool,
        has_simd: bool,
    ) -> X86FullSsaLayout {
        let mut val_types: HashMap<ValueId, SsaType> = HashMap::new();
        let mut val_words: HashMap<ValueId, usize> = HashMap::new();
        let mut val_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut alloca_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut const_strs: HashMap<ValueId, String> = HashMap::new();
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        let mut frame_bytes = 40usize; // RBX, R12..R15 saved at [RBP - 8..-40]

        let memo_key_off = if has_memo {
            frame_bytes += 8;
            Some(frame_bytes)
        } else {
            None
        };
        let sret_ptr_off = if ssa.name != "main" && self.ssa_type_word_width(&ssa.ret_ty) > 4 {
            frame_bytes += 8;
            Some(frame_bytes)
        } else {
            None
        };
        let simd_scratch_off = if has_simd {
            frame_bytes += 8;
            Some(frame_bytes)
        } else {
            None
        };

        for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
            let is_mut = ssa.param_modes.get(idx) == Some(&ParamMode::Mut);
            let w = if is_mut {
                1
            } else {
                self.ssa_type_word_width(pty)
            };
            val_types.insert(*pid, pty.clone());
            val_words.insert(*pid, w);
            if w > 0 {
                frame_bytes += w * 8;
                val_offs.insert(*pid, frame_bytes);
            }
        }

        for bb in &ssa.blocks {
            for phi in &bb.phis {
                if let std::collections::hash_map::Entry::Vacant(e) = val_types.entry(phi.id) {
                    let w = self.ssa_type_word_width(&phi.ty).max(1);
                    e.insert(phi.ty.clone());
                    val_words.insert(phi.id, w);
                    frame_bytes += w * 8;
                    val_offs.insert(phi.id, frame_bytes);
                }
            }
            for inst in &bb.insts {
                if let SsaOp::ConstStr(ref s) = inst.op {
                    const_strs.insert(inst.id, s.clone());
                }
                if let SsaOp::ConstInt(v) = inst.op {
                    const_ints.insert(inst.id, v);
                }
                if let SsaOp::Alloca(ref aty) = inst.op {
                    let aw = self.type_expr_word_width(aty).max(1);
                    frame_bytes += aw * 8;
                    alloca_offs.insert(inst.id, frame_bytes);
                }
                if let std::collections::hash_map::Entry::Vacant(e) = val_types.entry(inst.id) {
                    let w = self.ssa_type_word_width(&inst.ty);
                    e.insert(inst.ty.clone());
                    val_words.insert(inst.id, w);
                    if w > 1 {
                        frame_bytes += w * 8;
                        val_offs.insert(inst.id, frame_bytes);
                    }
                }
            }
        }

        let slot_stats = crate::backend::layout::assign_full_ssa_1word_slots(
            ssa,
            &val_words,
            &mut val_offs,
            &mut frame_bytes,
        );
        self.stack_spills_avoided += slot_stats.slots_reused + slot_stats.dead_slots_elided;

        frame_bytes = frame_bytes.div_ceil(16) * 16;
        X86FullSsaLayout {
            proven_ops: ssa.proven_ops.clone(),
            val_types,
            val_words,
            val_offs,
            alloca_offs,
            const_strs,
            const_ints,
            memo_key_off,
            sret_ptr_off,
            simd_scratch_off,
            frame_bytes,
        }
    }

    /// Save/load/LEA `R10` (internal hidden `sret` pointer) and stack-overflow arg helpers.
    pub(super) fn emit_store_rbp_neg_r10(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x4c, 0x89, 0x95, neg_off); // MOV [RBP - off], R10
    }

    pub(super) fn emit_load_rbp_neg_r10(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x4c, 0x8b, 0x95, neg_off); // MOV R10, [RBP - off]
    }

    pub(super) fn emit_lea_rbp_neg_r10(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x4c, 0x8d, 0x95, neg_off); // LEA R10, [RBP - off]
    }

    pub(super) fn emit_store_r10_word_rax(&mut self, word_idx: usize) {
        // MOV [R10 + disp32], RAX (REX.W|B=0x49, op=0x89, ModRM=0x82)
        self.emit(&[0x49, 0x89, 0x82]);
        self.emit_i32((word_idx * 8) as i32);
    }

    pub(super) fn emit_store_rsp_word_rax(&mut self, word_idx: usize) {
        // MOV [RSP + disp32], RAX (REX.W=0x48, op=0x89, ModRM=0x84, SIB=0x24)
        self.emit(&[0x48, 0x89, 0x84, 0x24]);
        self.emit_i32((word_idx * 8) as i32);
    }

    pub(super) fn emit_load_rbp_pos_rax(&mut self, pos_off: usize) {
        // MOV RAX, [RBP + disp32] (caller stack-passed overflow arg)
        self.emit(&[0x48, 0x8b, 0x85]);
        self.emit_i32(pos_off as i32);
    }

    // Compact `[RBP - neg_off]` encoding: 4-byte disp8 when `neg_off <= 128`, else 7-byte disp32.
    #[inline]
    pub(super) fn emit_rbp_disp(&mut self, rex: u8, opcode: u8, modrm_disp32: u8, neg_off: usize) {
        if neg_off <= 128 {
            self.emit(&[
                rex,
                opcode,
                modrm_disp32 - 0x40,
                (-(neg_off as i32)) as i8 as u8,
            ]);
        } else {
            self.emit(&[rex, opcode, modrm_disp32]);
            self.emit_i32(-(neg_off as i32));
        }
    }

    // Frame load/store helpers: `[RBP - neg_off]`
    pub(super) fn emit_load_rbp_neg_rax(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x48, 0x8b, 0x85, neg_off);
    }

    pub(super) fn emit_load_rbp_neg_rcx(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x48, 0x8b, 0x8d, neg_off);
    }

    pub(super) fn emit_load_rbp_neg_r11(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x4c, 0x8b, 0x9d, neg_off);
    }

    pub(super) fn emit_store_rbp_neg_rax(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x48, 0x89, 0x85, neg_off);
    }

    pub(super) fn emit_load_rbp_neg_argreg(&mut self, neg_off: usize, idx: usize) {
        // SysV AMD64 arg regs: 0=RDI, 1=RSI, 2=RDX, 3=RCX, 4=R8, 5=R9
        let (rex, modrm) = match idx {
            0 => (0x48, 0xbd),
            1 => (0x48, 0xb5),
            2 => (0x48, 0x95),
            3 => (0x48, 0x8d),
            4 => (0x4c, 0x85),
            5 => (0x4c, 0x8d),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x8b, modrm, neg_off);
    }

    /// Emit 64-bit register-to-register `MOV dst, src` (`reg_id` in `0..16`).
    #[inline]
    pub(super) fn emit_mov_rr(&mut self, dst: u32, src: u32) {
        if dst == src {
            return;
        }
        let rex = 0x48 | (((dst >= 8) as u8) << 2) | ((src >= 8) as u8);
        let modrm = 0xc0 | (((dst & 7) as u8) << 3) | ((src & 7) as u8);
        self.emit(&[rex, 0x8b, modrm]);
    }

    pub(super) fn emit_save_x86_callee_regs(&mut self) {
        self.emit(&[0x48, 0x89, 0x5d, 0xf8]); // MOV [RBP - 8], RBX
        self.emit(&[0x4c, 0x89, 0x65, 0xf0]); // MOV [RBP - 16], R12
        self.emit(&[0x4c, 0x89, 0x6d, 0xe8]); // MOV [RBP - 24], R13
        self.emit(&[0x4c, 0x89, 0x75, 0xe0]); // MOV [RBP - 32], R14
        self.emit(&[0x4c, 0x89, 0x7d, 0xd8]); // MOV [RBP - 40], R15
    }

    pub(super) fn emit_restore_x86_callee_regs(&mut self) {
        self.emit(&[0x48, 0x8b, 0x5d, 0xf8]); // MOV RBX, [RBP - 8]
        self.emit(&[0x4c, 0x8b, 0x65, 0xf0]); // MOV R12, [RBP - 16]
        self.emit(&[0x4c, 0x8b, 0x6d, 0xe8]); // MOV R13, [RBP - 24]
        self.emit(&[0x4c, 0x8b, 0x75, 0xe0]); // MOV R14, [RBP - 32]
        self.emit(&[0x4c, 0x8b, 0x7d, 0xd8]); // MOV R15, [RBP - 40]
    }

    pub(super) fn emit_store_rbp_neg_argreg(&mut self, neg_off: usize, idx: usize) {
        self.reg_cache.invalidate_off(neg_off);
        let (rex, modrm) = match idx {
            0 => (0x48, 0xbd),
            1 => (0x48, 0xb5),
            2 => (0x48, 0x95),
            3 => (0x48, 0x8d),
            4 => (0x4c, 0x85),
            5 => (0x4c, 0x8d),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x89, modrm, neg_off);
    }

    pub(super) fn emit_load_rbp_neg_retreg(&mut self, neg_off: usize, idx: usize) {
        // Axiom x86_64 multi-word return regs: 0=RAX, 1=RDX, 2=RCX, 3=R8
        let (rex, modrm) = match idx {
            0 => (0x48, 0x85),
            1 => (0x48, 0x95),
            2 => (0x48, 0x8d),
            3 => (0x4c, 0x85),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x8b, modrm, neg_off);
    }

    pub(super) fn emit_store_rbp_neg_retreg(&mut self, neg_off: usize, idx: usize) {
        self.reg_cache.invalidate_off(neg_off);
        let (rex, modrm) = match idx {
            0 => (0x48, 0x85),
            1 => (0x48, 0x95),
            2 => (0x48, 0x8d),
            3 => (0x4c, 0x85),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x89, modrm, neg_off);
    }

    pub(super) fn emit_load_val_word_rax(
        &mut self,
        layout: &X86FullSsaLayout,
        vid: ValueId,
        word: usize,
    ) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                self.emit_mov_rr(0, cached);
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_rbp_neg_rax(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 0);
            }
        } else {
            self.emit_imm64_rax(0);
        }
    }

    pub(super) fn emit_load_val_word_rcx(
        &mut self,
        layout: &X86FullSsaLayout,
        vid: ValueId,
        word: usize,
    ) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                self.emit_mov_rr(1, cached);
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_rbp_neg_rcx(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 1);
            }
        } else {
            self.emit(&[0x31, 0xc9]); // XOR ECX, ECX
        }
    }

    pub(super) fn emit_load_val_word_r11(
        &mut self,
        layout: &X86FullSsaLayout,
        vid: ValueId,
        word: usize,
    ) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                self.emit_mov_rr(11, cached);
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_rbp_neg_r11(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 11);
            }
        } else {
            self.emit(&[0x45, 0x31, 0xdb]); // XOR R11D, R11D
        }
    }

    pub(super) fn emit_load_val_word_argreg(
        &mut self,
        layout: &X86FullSsaLayout,
        vid: ValueId,
        word: usize,
        arg_idx: usize,
    ) {
        if let Some(cached) = self.reg_cache.lookup(vid, word) {
            self.emit_mov_rr(X86_ARG_REGS[arg_idx], cached);
            return;
        }
        if let Some(&base) = layout.val_offs.get(&vid) {
            self.emit_load_rbp_neg_argreg(base - word * 8, arg_idx);
        } else {
            match arg_idx {
                0 => self.emit(&[0x31, 0xff]),
                1 => self.emit(&[0x31, 0xf6]),
                2 => self.emit(&[0x31, 0xd2]),
                3 => self.emit(&[0x31, 0xc9]),
                4 => self.emit(&[0x45, 0x31, 0xc0]),
                5 => self.emit(&[0x45, 0x31, 0xc9]),
                _ => unreachable!(),
            }
        }
    }

    pub(super) fn emit_load_val_word_retreg(
        &mut self,
        layout: &X86FullSsaLayout,
        vid: ValueId,
        word: usize,
        ret_idx: usize,
    ) {
        if let Some(cached) = self.reg_cache.lookup(vid, word) {
            self.emit_mov_rr(X86_RET_REGS[ret_idx], cached);
            return;
        }
        if let Some(&base) = layout.val_offs.get(&vid) {
            self.emit_load_rbp_neg_retreg(base - word * 8, ret_idx);
        } else {
            self.emit_imm64_rax(0);
        }
    }

    pub(super) fn emit_store_val_word_rax(
        &mut self,
        layout: &X86FullSsaLayout,
        vid: ValueId,
        word: usize,
    ) {
        // Pinned callee-saved values live exclusively in their dedicated register (zero stack writes!).
        if word == 0 {
            if let Some(preg) = self.reg_cache.pin_on_def(vid) {
                self.emit_mov_rr(preg, 0);
                return;
            }
        }
        if let Some(&base) = layout.val_offs.get(&vid) {
            let neg_off = base - word * 8;
            self.emit_store_rbp_neg_rax(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 0);
            }
        }
    }

    pub(super) fn emit_add_rax_imm32(&mut self, imm: i32) {
        if let Ok(i8v) = i8::try_from(imm) {
            self.emit(&[0x48, 0x83, 0xc0, i8v as u8]); // ADD RAX, imm8
        } else {
            self.emit(&[0x48, 0x05]); // ADD RAX, imm32
            self.emit_i32(imm);
        }
    }

    pub(super) fn emit_sub_rax_imm32(&mut self, imm: i32) {
        if let Ok(i8v) = i8::try_from(imm) {
            self.emit(&[0x48, 0x83, 0xe8, i8v as u8]); // SUB RAX, imm8
        } else {
            self.emit(&[0x48, 0x2d]); // SUB RAX, imm32
            self.emit_i32(imm);
        }
    }

    pub(super) fn emit_cmp_rax_imm32(&mut self, imm: i32) {
        if let Ok(i8v) = i8::try_from(imm) {
            self.emit(&[0x48, 0x83, 0xf8, i8v as u8]); // CMP RAX, imm8
        } else {
            self.emit(&[0x48, 0x3d]); // CMP RAX, imm32
            self.emit_i32(imm);
        }
    }

    pub(super) fn emit_epilogue(&mut self) {
        self.emit_restore_x86_callee_regs();
        self.emit(&[0x48, 0x89, 0xec, 0x5d, 0xc3]); // MOV RSP, RBP; POP RBP; RET
    }

    pub(super) fn emit_full_ssa_return_epilogue(
        &mut self,
        layout: &X86FullSsaLayout,
        memo_ptr: Option<u64>,
    ) {
        if let (Some(table_ptr), Some(key_off)) = (memo_ptr, layout.memo_key_off) {
            self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX (save ret)
            self.emit_load_rbp_neg_rax(key_off); // RAX = key
            self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX (save key)
            self.emit(&[0x48, 0x25, 0xff, 0x07, 0x00, 0x00]); // AND RAX, 0x7ff
            self.emit(&[0x48, 0x8d, 0x04, 0x40]); // LEA RAX, [RAX + RAX*2]
            self.emit(&[0x48, 0xc1, 0xe0, 0x03]); // SHL RAX, 3
            self.emit(&[0x49, 0xba]); // MOV R10, imm64
            self.emit_u64(table_ptr);
            self.emit(&[0x49, 0x01, 0xc2]); // ADD R10, RAX
            self.emit(&[0x49, 0xc7, 0x02, 0x01, 0x00, 0x00, 0x00]); // MOV QWORD [R10], 1
            self.emit(&[0x49, 0x89, 0x52, 0x08]); // MOV [R10 + 8], RDX
            self.emit(&[0x49, 0x89, 0x4a, 0x10]); // MOV [R10 + 16], RCX
            self.emit(&[0x48, 0x89, 0xc8]); // MOV RAX, RCX
        }
        self.emit_epilogue();
    }
}
