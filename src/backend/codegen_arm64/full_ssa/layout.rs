//! Stack frame layout, AArch64 encoding helpers, and register/slot accessors for ARM64 Full-SSA.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum BranchPatchKind {
    Uncond,
    Cbz(u32),
    BCond(u32),
}

const ARM64_CALLEE_SAVE_BYTES: usize = 80; // X19..X28 saved at [X29 - 16/-32/-48/-64/-80]

#[inline]
pub(super) fn enc_stp_fp_neg(rt1: u32, rt2: u32, neg_off: usize) -> u32 {
    let imm7 = (-(neg_off as i32 / 8) as u32) & 0x7f;
    0xa900_0000 | (imm7 << 15) | ((rt2 & 31) << 10) | (29 << 5) | (rt1 & 31)
}

#[inline]
pub(super) fn enc_ldp_fp_neg(rt1: u32, rt2: u32, neg_off: usize) -> u32 {
    let imm7 = (-(neg_off as i32 / 8) as u32) & 0x7f;
    0xa940_0000 | (imm7 << 15) | ((rt2 & 31) << 10) | (29 << 5) | (rt1 & 31)
}

#[inline]
pub(super) fn enc_lsl_imm_x(rd: u32, rn: u32, shift: u32) -> u32 {
    let immr = (64 - shift) & 63;
    let imms = 63 - shift;
    0xd340_0000 | (immr << 16) | (imms << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
pub(super) fn enc_lsr_imm_x(rd: u32, rn: u32, shift: u32) -> u32 {
    0xd340_fc00 | ((shift & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
pub(super) fn enc_asr_imm_x(rd: u32, rn: u32, shift: u32) -> u32 {
    0x9340_fc00 | ((shift & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
pub(super) fn enc_and_lowmask_x(rd: u32, rn: u32, bits: u32) -> u32 {
    // 64-bit contiguous low bitmask (1..=63 ones): N=1, immr=0, imms=bits-1
    0x9240_0000 | (((bits - 1) & 63) << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
pub(in super::super) fn encode_imm64_fixed4(rd: u32, val: u64) -> [u32; 4] {
    let r = rd & 31;
    [
        0xd280_0000 | (((val & 0xffff) as u32) << 5) | r,
        0xf2a0_0000 | ((((val >> 16) & 0xffff) as u32) << 5) | r,
        0xf2c0_0000 | ((((val >> 32) & 0xffff) as u32) << 5) | r,
        0xf2e0_0000 | ((((val >> 48) & 0xffff) as u32) << 5) | r,
    ]
}

#[inline]
pub(super) fn enc_fmov_d_reg(rd: u32, rn: u32) -> u32 {
    0x1e60_4000 | ((rn & 31) << 5) | (rd & 31)
}

pub(super) struct FullSsaLayout {
    pub(super) vec_data: data::VecData,
    pub(super) val_types: HashMap<ValueId, SsaType>,
    pub(super) val_words: HashMap<ValueId, usize>,
    /// Byte distance BELOW X29 where word 0 of `ValueId` lives: `[X29 - off + k*8]`.
    pub(super) val_offs: HashMap<ValueId, usize>,
    /// Byte distance BELOW X29 where word 0 of `Alloca` storage lives.
    pub(super) alloca_offs: HashMap<ValueId, usize>,
    pub(super) inline_strbuf_pushes: bool,
    pub(super) const_strs: HashMap<ValueId, String>,
    pub(super) const_ints: HashMap<ValueId, i128>,
    pub(super) memo_key_off: Option<usize>,
    pub(super) sret_ptr_off: Option<usize>,
    pub(super) frame_bytes: usize,
}

impl Arm64Emitter {
    pub(super) fn ssa_type_word_width(&self, ty: &SsaType) -> usize {
        self.layout.ssa_type_word_width(ty)
    }

    pub(super) fn type_expr_word_width(&self, ty: &TypeExpr) -> usize {
        self.layout.type_expr_word_width(ty)
    }

    /// Extended-register `SUB SP, SP, X16, UXTX` (register 31 is SP, NOT XZR!).
    pub(super) fn emit_sub_sp_imm(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        if bytes < 4096 {
            self.emit(enc_sub_imm(31, 31, bytes as u32));
        } else {
            self.emit_imm64_reg(16, bytes as u64);
            self.emit(0xcb30_63ff); // SUB SP, SP, X16, UXTX
        }
    }

    /// Extended-register `ADD SP, SP, X16, UXTX` (register 31 is SP, NOT XZR!).
    pub(super) fn emit_add_sp_imm(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        if bytes < 4096 {
            self.emit(enc_add_imm(31, 31, bytes as u32));
        } else {
            self.emit_imm64_reg(16, bytes as u64);
            self.emit(0x8b30_63ff); // ADD SP, SP, X16, UXTX
        }
    }

    /// Load `[X{base} + word_idx*8]` into `X{rd}`, safe for arbitrary `word_idx`.
    pub(super) fn emit_ldr_base_word(&mut self, rd: u32, base: u32, word_idx: usize) {
        if word_idx < 4096 {
            self.emit(0xf940_0000 | ((word_idx as u32) << 10) | ((base & 31) << 5) | (rd & 31));
        } else {
            self.emit_imm64_reg(16, (word_idx * 8) as u64);
            self.emit(enc_add_reg(16, base, 16));
            self.emit(0xf940_0000 | (16 << 5) | (rd & 31));
        }
    }

    /// Store `X{rs}` into `[X{base} + word_idx*8]`, safe for arbitrary `word_idx`.
    pub(super) fn emit_str_base_word(&mut self, rs: u32, base: u32, word_idx: usize) {
        if word_idx < 4096 {
            self.emit(0xf900_0000 | ((word_idx as u32) << 10) | ((base & 31) << 5) | (rs & 31));
        } else {
            self.emit_imm64_reg(16, (word_idx * 8) as u64);
            self.emit(enc_add_reg(16, base, 16));
            self.emit(0xf900_0000 | (16 << 5) | (rs & 31));
        }
    }

    pub(super) fn build_full_ssa_layout(&mut self, ssa: &SsaFn, has_memo: bool) -> FullSsaLayout {
        let mut val_types: HashMap<ValueId, SsaType> = HashMap::new();
        let mut val_words: HashMap<ValueId, usize> = HashMap::new();
        let mut val_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut alloca_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut pushes = 0;
        let mut const_strs: HashMap<ValueId, String> = HashMap::new();
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        let mut frame_bytes = ARM64_CALLEE_SAVE_BYTES;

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
                if matches!(&inst.op, SsaOp::RuntimeCall { callee, .. }
                    if matches!(callee.as_str(), "axiom_strbuf_push_str" | "axiom_strbuf_push_u64" | "axiom_strbuf_push_byte"))
                {
                    pushes += 1;
                }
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
        FullSsaLayout {
            vec_data: Default::default(),
            val_types,
            val_words,
            val_offs,
            alloca_offs,
            // Each inline append duplicates up to ~40 instructions plus its slow call.
            // Keep long interpolations on shared runtime helpers.
            inline_strbuf_pushes: pushes <= 16,
            const_strs,
            const_ints,
            memo_key_off,
            sret_ptr_off,
            frame_bytes,
        }
    }

    /// Store `X{rs}` into `[SP + word_idx*8]`. Safe for arbitrary `word_idx` (uses `X16` if `>= 4096`).
    pub(super) fn emit_str_sp_word(&mut self, rs: u32, word_idx: usize) {
        if word_idx < 4096 {
            self.emit(0xf900_0000 | ((word_idx as u32) << 10) | (31 << 5) | (rs & 31));
        } else {
            self.emit_imm64_reg(16, (word_idx * 8) as u64);
            self.emit(0x8b30_63f0); // ADD X16, SP, X16, UXTX
            self.emit(0xf900_0000 | (16 << 5) | (rs & 31));
        }
    }

    /// Load `[X29 - neg_off]` into `X{rd}`. Clobbers only `X16` if `neg_off > 255`.
    pub(super) fn emit_load_fp_neg(&mut self, rd: u32, neg_off: usize) {
        if neg_off <= 255 {
            let simm9 = (-(neg_off as i32) as u32) & 0x1ff;
            self.emit(0xf840_0000 | (simm9 << 12) | (29 << 5) | (rd & 31)); // LDUR Xd, [X29, #-off]
        } else {
            self.emit_imm64_reg(16, neg_off as u64);
            self.emit(enc_sub_reg(16, 29, 16));
            self.emit(0xf940_0000 | (16 << 5) | (rd & 31)); // LDR Xd, [X16]
        }
    }

    /// Store `X{rs}` into `[X29 - neg_off]`. Clobbers only `X16` if `neg_off > 255`.
    pub(super) fn emit_store_fp_neg(&mut self, rs: u32, neg_off: usize) {
        if neg_off <= 255 {
            let simm9 = (-(neg_off as i32) as u32) & 0x1ff;
            self.emit(0xf800_0000 | (simm9 << 12) | (29 << 5) | (rs & 31)); // STUR Xs, [X29, #-off]
        } else {
            self.emit_imm64_reg(16, neg_off as u64);
            self.emit(enc_sub_reg(16, 29, 16));
            self.emit(0xf900_0000 | (16 << 5) | (rs & 31)); // STR Xs, [X16]
        }
    }

    /// Compute address `X29 - neg_off` into `X{rd}`. Clobbers only `X16` if `neg_off >= 4096`.
    pub(super) fn emit_addr_fp_neg(&mut self, rd: u32, neg_off: usize) {
        if neg_off < 4096 {
            self.emit(enc_sub_imm(rd, 29, neg_off as u32));
        } else {
            self.emit_imm64_reg(16, neg_off as u64);
            self.emit(enc_sub_reg(rd, 29, 16));
        }
    }

    pub(super) fn emit_load_val_word(
        &mut self,
        layout: &FullSsaLayout,
        vid: ValueId,
        word: usize,
        rd: u32,
    ) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                if cached != rd {
                    self.emit(enc_mov_reg(rd, cached));
                }
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_fp_neg(rd, neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit(enc_mov_reg(cache_reg, rd));
            }
        } else {
            self.emit_imm64_reg(rd, 0);
        }
    }

    pub(super) fn emit_store_val_word(
        &mut self,
        layout: &FullSsaLayout,
        vid: ValueId,
        word: usize,
        rs: u32,
    ) {
        // Pinned callee-saved values stay exclusively in their dedicated register (zero stack writes!).
        if word == 0 {
            if let Some(preg) = self.reg_cache.pin_on_def(vid) {
                if preg != rs {
                    self.emit(enc_mov_reg(preg, rs));
                }
                return;
            }
        }
        if let Some(&base) = layout.val_offs.get(&vid) {
            let neg_off = base - word * 8;
            self.emit_store_fp_neg(rs, neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit(enc_mov_reg(cache_reg, rs));
            }
        }
    }

    pub(super) fn emit_full_ssa_raw_epilogue(&mut self) {
        self.emit(enc_ldp_fp_neg(27, 28, 80));
        self.emit(enc_ldp_fp_neg(25, 26, 64));
        self.emit(enc_ldp_fp_neg(23, 24, 48));
        self.emit(enc_ldp_fp_neg(21, 22, 32));
        self.emit(enc_ldp_fp_neg(19, 20, 16));
        self.emit(0x9100_03bf); // MOV SP, X29
        self.emit(0xa8c1_7bfd); // LDP X29, X30, [SP], #16
        self.emit(0xd65f_03c0); // RET
    }

    pub(super) fn emit_full_ssa_return_epilogue(
        &mut self,
        layout: &FullSsaLayout,
        memo_idx: Option<usize>,
    ) {
        if let (Some(midx), Some(key_off)) = (memo_idx, layout.memo_key_off) {
            // Load key -> X11, store [1, X0] into its memo slot
            self.emit_load_fp_neg(11, key_off);
            self.emit(0xd34c_fd6a); // LSR X10, X11, #12
            let j_skip = self.emit(0);
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, midx));
            self.emit(0x8b0b_1129); // ADD X9, X9, X11, LSL #4
            self.emit(0xf900_0520); // STR X0, [X9, #8]
            self.emit(0xd280_002d); // MOVZ X13, #1
            self.emit(0xc89f_fd2d); // STLR X13, [X9]
            self.words[j_skip] = enc_cbnz(10, j_skip, self.words.len());
        }
        self.emit_full_ssa_raw_epilogue();
    }
}
