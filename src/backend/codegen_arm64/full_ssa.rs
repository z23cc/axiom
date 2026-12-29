//! General Full-SSA ARM64 (AArch64) Code Generator (`src/backend/codegen_arm64/full_ssa.rs`).
//!
//! Consumes lowered Middle-End `SsaFn` (with ZERO AST traversal), supporting:
//! - Arbitrary structs (including nested structs via flattened frame words & `FieldAddr`)
//! - Payload enums / typestates (`VariantInit`, `VariantTag`, `VariantField`)
//! - `mut` parameters (`ParamPtr` + `Load` / `Store`)
//! - Full 64-bit integer + IEEE-754 `f64` arithmetic, shifts, comparisons, and coercions
//! - In-process JIT C-ABI `RuntimeCall` / `ExternCall` (AAPCS64 `X0..X7` + `D0..D7`)
//! - Inline `AxVec` fast-path (`VecGet`/`VecSet`/`VecLen`) and pure-SSA NEON 128-bit SIMD loops
//! - `FnAddr` (`ADR X0`), `Console.print` (`SVC #0x80`), `@memo` L1 cache, and `ParFor`/`Parallel`/`Spawn`

use super::*;
use crate::opt::ssa::{
    detect_ssa_simd_loops, BasicBlock, BlockId, SsaFn, SsaInst, SsaOp, SsaSimdKind, SsaSimdLoop,
    SsaType, Terminator, ValueId,
};

#[derive(Clone, Copy)]
enum BranchPatchKind {
    Uncond,
    Cbz(u32),
    BCond(u32),
}

const ARM64_CALLEE_SAVE_BYTES: usize = 80; // X19..X28 saved at [X29 - 16/-32/-48/-64/-80]

#[inline]
fn enc_stp_fp_neg(rt1: u32, rt2: u32, neg_off: usize) -> u32 {
    let imm7 = (-(neg_off as i32 / 8) as u32) & 0x7f;
    0xa900_0000 | (imm7 << 15) | ((rt2 & 31) << 10) | (29 << 5) | (rt1 & 31)
}

#[inline]
fn enc_ldp_fp_neg(rt1: u32, rt2: u32, neg_off: usize) -> u32 {
    let imm7 = (-(neg_off as i32 / 8) as u32) & 0x7f;
    0xa940_0000 | (imm7 << 15) | ((rt2 & 31) << 10) | (29 << 5) | (rt1 & 31)
}

#[inline]
fn enc_lsl_imm_x(rd: u32, rn: u32, shift: u32) -> u32 {
    let immr = (64 - shift) & 63;
    let imms = 63 - shift;
    0xd340_0000 | (immr << 16) | (imms << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_lsr_imm_x(rd: u32, rn: u32, shift: u32) -> u32 {
    0xd340_fc00 | ((shift & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_asr_imm_x(rd: u32, rn: u32, shift: u32) -> u32 {
    0x9340_fc00 | ((shift & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_and_lowmask_x(rd: u32, rn: u32, bits: u32) -> u32 {
    // 64-bit contiguous low bitmask (1..=63 ones): N=1, immr=0, imms=bits-1
    0x9240_0000 | (((bits - 1) & 63) << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
pub(super) fn encode_imm64_fixed4(rd: u32, val: u64) -> [u32; 4] {
    let r = rd & 31;
    [
        0xd280_0000 | (((val & 0xffff) as u32) << 5) | r,
        0xf2a0_0000 | ((((val >> 16) & 0xffff) as u32) << 5) | r,
        0xf2c0_0000 | ((((val >> 32) & 0xffff) as u32) << 5) | r,
        0xf2e0_0000 | ((((val >> 48) & 0xffff) as u32) << 5) | r,
    ]
}

#[inline]
fn enc_fmov_d_reg(rd: u32, rn: u32) -> u32 {
    0x1e60_4000 | ((rn & 31) << 5) | (rd & 31)
}

struct FullSsaLayout {
    val_types: HashMap<ValueId, SsaType>,
    val_words: HashMap<ValueId, usize>,
    /// Byte distance BELOW X29 where word 0 of `ValueId` lives: `[X29 - off + k*8]`.
    val_offs: HashMap<ValueId, usize>,
    /// Byte distance BELOW X29 where word 0 of `Alloca` storage lives.
    alloca_offs: HashMap<ValueId, usize>,
    const_strs: HashMap<ValueId, String>,
    const_ints: HashMap<ValueId, i128>,
    memo_key_off: Option<usize>,
    frame_bytes: usize,
}

impl Arm64Emitter {
    fn ssa_type_word_width(&self, ty: &SsaType) -> usize {
        self.layout.ssa_type_word_width(ty)
    }

    fn type_expr_word_width(&self, ty: &TypeExpr) -> usize {
        self.layout.type_expr_word_width(ty)
    }

    /// Extended-register `SUB SP, SP, X16, UXTX` (register 31 is SP, NOT XZR!).
    fn emit_sub_sp_imm(&mut self, bytes: usize) {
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
    fn emit_add_sp_imm(&mut self, bytes: usize) {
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
    fn emit_ldr_base_word(&mut self, rd: u32, base: u32, word_idx: usize) {
        if word_idx < 4096 {
            self.emit(0xf940_0000 | ((word_idx as u32) << 10) | ((base & 31) << 5) | (rd & 31));
        } else {
            self.emit_imm64_reg(16, (word_idx * 8) as u64);
            self.emit(enc_add_reg(16, base, 16));
            self.emit(0xf940_0000 | (16 << 5) | (rd & 31));
        }
    }

    /// Store `X{rs}` into `[X{base} + word_idx*8]`, safe for arbitrary `word_idx`.
    fn emit_str_base_word(&mut self, rs: u32, base: u32, word_idx: usize) {
        if word_idx < 4096 {
            self.emit(0xf900_0000 | ((word_idx as u32) << 10) | ((base & 31) << 5) | (rs & 31));
        } else {
            self.emit_imm64_reg(16, (word_idx * 8) as u64);
            self.emit(enc_add_reg(16, base, 16));
            self.emit(0xf900_0000 | (16 << 5) | (rs & 31));
        }
    }

    fn build_full_ssa_layout(&mut self, ssa: &SsaFn, has_memo: bool) -> FullSsaLayout {
        let mut val_types: HashMap<ValueId, SsaType> = HashMap::new();
        let mut val_words: HashMap<ValueId, usize> = HashMap::new();
        let mut val_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut alloca_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut const_strs: HashMap<ValueId, String> = HashMap::new();
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        let mut frame_bytes = ARM64_CALLEE_SAVE_BYTES;

        let memo_key_off = if has_memo {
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
        FullSsaLayout {
            val_types,
            val_words,
            val_offs,
            alloca_offs,
            const_strs,
            const_ints,
            memo_key_off,
            frame_bytes,
        }
    }

    /// Load `[X29 - neg_off]` into `X{rd}`. Clobbers only `X16` if `neg_off > 255`.
    fn emit_load_fp_neg(&mut self, rd: u32, neg_off: usize) {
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
    fn emit_store_fp_neg(&mut self, rs: u32, neg_off: usize) {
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
    fn emit_addr_fp_neg(&mut self, rd: u32, neg_off: usize) {
        if neg_off < 4096 {
            self.emit(enc_sub_imm(rd, 29, neg_off as u32));
        } else {
            self.emit_imm64_reg(16, neg_off as u64);
            self.emit(enc_sub_reg(rd, 29, 16));
        }
    }

    fn emit_load_val_word(&mut self, layout: &FullSsaLayout, vid: ValueId, word: usize, rd: u32) {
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

    fn emit_store_val_word(&mut self, layout: &FullSsaLayout, vid: ValueId, word: usize, rs: u32) {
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

    fn emit_full_ssa_raw_epilogue(&mut self) {
        self.emit(enc_ldp_fp_neg(27, 28, 80));
        self.emit(enc_ldp_fp_neg(25, 26, 64));
        self.emit(enc_ldp_fp_neg(23, 24, 48));
        self.emit(enc_ldp_fp_neg(21, 22, 32));
        self.emit(enc_ldp_fp_neg(19, 20, 16));
        self.emit(0x9100_03bf); // MOV SP, X29
        self.emit(0xa8c1_7bfd); // LDP X29, X30, [SP], #16
        self.emit(0xd65f_03c0); // RET
    }

    fn emit_full_ssa_return_epilogue(&mut self, layout: &FullSsaLayout, memo_idx: Option<usize>) {
        if let (Some(midx), Some(key_off)) = (memo_idx, layout.memo_key_off) {
            // Save return X0 -> X12, load key -> X11, store [1, key, X12] into memo slot
            self.emit(enc_mov_reg(12, 0));
            self.emit_load_fp_neg(11, key_off);
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, midx));
            self.emit(0x9240_296a); // AND X10, X11, #0x7ff
            self.emit(0xd37b_e94a); // LSL X10, X10, #5
            self.emit(0x8b0a_0129); // ADD X9, X9, X10
            self.emit(0xd280_002d); // MOVZ X13, #1
            self.emit(0xf900_012d); // STR X13, [X9]
            self.emit(0xf900_052b); // STR X11, [X9, #8]
            self.emit(0xf900_092c); // STR X12, [X9, #16]
            self.emit(enc_mov_reg(0, 12));
        }
        self.emit_full_ssa_raw_epilogue();
    }

    /// Emit any `SsaFn` (regular function or outlined worker) directly to AArch64 machine code.
    pub(super) fn emit_full_ssa_fn(
        &mut self,
        ssa: &SsaFn,
        memo_idx: Option<usize>,
    ) -> Result<(), String> {
        let simd_loops = detect_ssa_simd_loops(ssa, self.jit_mode);
        let skip_blocks: BTreeSet<BlockId> = simd_loops.values().map(|s| s.body_bb).collect();
        let layout = self.build_full_ssa_layout(ssa, memo_idx.is_some());

        // Prologue: STP X29, X30, [SP, #-16]!; MOV X29, SP; SUB SP, SP, #frame_bytes; save X19..X28
        self.emit(0xa9bf_7bfd);
        self.emit(0x9100_03fd);
        self.emit_sub_sp_imm(layout.frame_bytes);
        self.emit(enc_stp_fp_neg(19, 20, 16));
        self.emit(enc_stp_fp_neg(21, 22, 32));
        self.emit(enc_stp_fp_neg(23, 24, 48));
        self.emit(enc_stp_fp_neg(25, 26, 64));
        self.emit(enc_stp_fp_neg(27, 28, 80));
        let max_pins = if simd_loops.is_empty() { 8 } else { 0 };
        self.reg_cache
            .configure_function_pins(ssa, &layout.val_words, max_pins);
        let hits_before = self.reg_cache.hits;

        // Store flattened parameter registers X0..X7 into parameter value slots
        // (TCO tail-recursive jumps branch directly back here with fresh X0..X7!)
        let param_store_start = self.words.len();
        self.reg_cache.clear();
        let mut arg_reg = 0u32;
        for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
            let is_mut = ssa.param_modes.get(idx) == Some(&ParamMode::Mut);
            let w = if is_mut {
                1
            } else {
                self.ssa_type_word_width(pty)
            };
            if arg_reg as usize + w > 8 {
                return Err(format!(
                    "`--fast` ARM64 backend supports up to 8 flattened parameter registers (`{}`)",
                    ssa.name
                ));
            }
            for k in 0..w {
                self.emit_store_val_word(&layout, *pid, k, arg_reg);
                arg_reg += 1;
            }
        }

        // @memo L1 lookup right after saving param 0
        if let (Some(midx), Some(key_off)) = (memo_idx, layout.memo_key_off) {
            self.emit_store_fp_neg(0, key_off); // X0 is still param 0
            self.emit(enc_mov_reg(12, 0)); // X12 = key
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, midx));
            self.emit(0x9240_298a); // AND X10, X12, #0x7ff
            self.emit(0xd37b_e94a); // LSL X10, X10, #5
            self.emit(0x8b0a_0129); // ADD X9, X9, X10
            self.emit(0xf940_012b); // LDR X11, [X9]
            let j_miss1 = self.emit(0);
            self.emit(0xf940_052b); // LDR X11, [X9, #8]
            self.emit(enc_cmp_reg(11, 12));
            let j_miss2 = self.emit(0);
            self.emit(0xf940_0920); // LDR X0, [X9, #16]
            self.emit_full_ssa_raw_epilogue();
            let miss_pos = self.words.len();
            self.words[j_miss1] = enc_cbz(11, j_miss1, miss_pos);
            self.words[j_miss2] = enc_b_cond(j_miss2, miss_pos, COND_NE);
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
        let mut branch_patches: Vec<(usize, BlockId, BranchPatchKind)> = Vec::new();

        let mut fp_cache: Vec<(ValueId, u32)> = Vec::with_capacity(6);

        for bb in &ssa.blocks {
            block_starts[bb.id] = self.words.len();
            self.reg_cache.clear();
            fp_cache.clear();
            let mut fp_rr = 0usize;
            if skip_blocks.contains(&bb.id) {
                continue;
            }

            if let Some(sl) = simd_loops.get(&bb.id) {
                self.emit_ssa_neon_simd_loop(ssa, sl, &layout)?;
                let j_end = self.emit(0);
                branch_patches.push((j_end, sl.end_bb, BranchPatchKind::Uncond));
                self.simd_loops_vectorized += 1;
                continue;
            }

            // Detect direct self-recursive tail call (TCO):
            //   `%rv = Call(self, args)` immediately followed by `Return(Some(%rv))`
            let tco_call_args: Option<Vec<(ParamMode, ValueId)>> = if memo_idx.is_none() {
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

            // Detect fused integer `Cmp + Branch` (eliminates CSET + stack store + CBZ!)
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
                let mut reg_idx = 0u32;
                for (_, av) in &args {
                    let w = layout.val_words.get(av).copied().unwrap_or(0);
                    for k in 0..w {
                        self.emit_load_val_word(&layout, *av, k, reg_idx);
                        reg_idx += 1;
                    }
                }
                let j_tco = self.words.len();
                self.emit(enc_b(j_tco, param_store_start));
            } else {
                self.emit_full_ssa_term(
                    bb,
                    ssa,
                    &layout,
                    memo_idx,
                    fused_cmp,
                    &mut branch_patches,
                )?;
            }
        }

        for (site, tgt_bb, kind) in branch_patches {
            let tgt = block_starts[tgt_bb];
            self.words[site] = match kind {
                BranchPatchKind::Uncond => checked_enc_b(site, tgt)?,
                BranchPatchKind::Cbz(reg) => checked_enc_cbz(reg, site, tgt)?,
                BranchPatchKind::BCond(cond) => checked_enc_b_cond(site, tgt, cond)?,
            };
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
        layout: &FullSsaLayout,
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
                            if rd != rs {
                                self.emit(enc_mov_reg(rd, rs));
                            }
                            self.reg_cache.hits += 1;
                            continue;
                        }
                    }
                    self.emit_load_val_word(layout, src, word, 0);
                    self.emit_store_val_word(layout, dst, word, 0);
                }
                crate::backend::layout::PhiCopyStep::SaveScratch { src, word } => {
                    self.emit_load_val_word(layout, src, word, 14);
                }
                crate::backend::layout::PhiCopyStep::StoreScratch { dst, word } => {
                    self.emit_store_val_word(layout, dst, word, 14);
                }
            }
        }
    }

    fn emit_full_ssa_term(
        &mut self,
        bb: &BasicBlock,
        ssa: &SsaFn,
        layout: &FullSsaLayout,
        memo_idx: Option<usize>,
        fused_cmp: Option<(BinOp, ValueId, ValueId, bool)>,
        branch_patches: &mut Vec<(usize, BlockId, BranchPatchKind)>,
    ) -> Result<(), String> {
        match bb.term {
            Terminator::Jump(tgt) => {
                self.emit_phi_moves(bb.id, tgt, ssa, layout);
                let site = self.emit(0);
                branch_patches.push((site, tgt, BranchPatchKind::Uncond));
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let has_then_phi = !ssa.blocks[then_bb].phis.is_empty();
                let has_else_phi = !ssa.blocks[else_bb].phis.is_empty();
                let inv_cond_opt = if let Some((op, lhs, rhs, signed)) = fused_cmp {
                    self.emit_load_val_word(layout, lhs, 0, 0);
                    if let Some(&c) = layout.const_ints.get(&rhs) {
                        if (0..4096).contains(&c) {
                            self.emit(enc_cmp_imm(0, c as u32));
                        } else {
                            self.emit_load_val_word(layout, rhs, 0, 1);
                            self.emit(enc_cmp_reg(0, 1));
                        }
                    } else {
                        self.emit_load_val_word(layout, rhs, 0, 1);
                        self.emit(enc_cmp_reg(0, 1));
                    }
                    Some(cmp_cond_true(op, signed) ^ 1)
                } else {
                    self.emit_load_val_word(layout, cond, 0, 0);
                    None
                };
                if !has_then_phi && !has_else_phi {
                    let j_else = self.emit(0);
                    let patch_kind = match inv_cond_opt {
                        Some(ic) => BranchPatchKind::BCond(ic),
                        None => BranchPatchKind::Cbz(0),
                    };
                    branch_patches.push((j_else, else_bb, patch_kind));
                    let j_then = self.emit(0);
                    branch_patches.push((j_then, then_bb, BranchPatchKind::Uncond));
                } else {
                    let j_to_else = self.emit(0);
                    let saved_cache = self.reg_cache.clone();
                    self.emit_phi_moves(bb.id, then_bb, ssa, layout);
                    let j_then = self.emit(0);
                    branch_patches.push((j_then, then_bb, BranchPatchKind::Uncond));
                    let else_tramp = self.words.len();
                    self.words[j_to_else] = match inv_cond_opt {
                        Some(ic) => checked_enc_b_cond(j_to_else, else_tramp, ic)?,
                        None => checked_enc_cbz(0, j_to_else, else_tramp)?,
                    };
                    self.reg_cache = saved_cache;
                    self.emit_phi_moves(bb.id, else_bb, ssa, layout);
                    let j_else = self.emit(0);
                    branch_patches.push((j_else, else_bb, BranchPatchKind::Uncond));
                }
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let w = self.ssa_type_word_width(&ssa.ret_ty);
                    if w > 4 {
                        return Err(format!(
                            "`--fast` ARM64 backend supports returning up to 4 flattened fields (`{}` needs {})",
                            ssa.name, w
                        ));
                    }
                    if w == 0 {
                        self.emit_imm64(0);
                    } else {
                        for k in 0..w {
                            self.emit_load_val_word(layout, rv, k, k as u32);
                        }
                    }
                } else {
                    self.emit_imm64(0);
                }
                self.emit_full_ssa_return_epilogue(layout, memo_idx);
            }
            Terminator::Unreachable => {
                self.emit(0xd420_0000); // BRK #0
            }
        }
        Ok(())
    }

    fn emit_full_ssa_inst(&mut self, inst: &SsaInst, layout: &FullSsaLayout) -> Result<(), String> {
        self.emit_full_ssa_inst_with_fp(inst, layout, None)
    }

    fn emit_full_ssa_inst_with_fp(
        &mut self,
        inst: &SsaInst,
        layout: &FullSsaLayout,
        mut fp_state: Option<(&mut Vec<(ValueId, u32)>, &mut usize)>,
    ) -> Result<(), String> {
        match &inst.op {
            SsaOp::Param(_, _) | SsaOp::ParamPtr(_, _) | SsaOp::ConstUnit => {}
            SsaOp::ConstInt(v) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64(*v as u64);
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::ConstFloat(f) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64(f.to_bits());
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::ConstBool(b) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64(u64::from(*b));
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::ConstStr(s) => {
                if self.jit_mode {
                    let cs = std::ffi::CString::new(s.as_str())
                        .map_err(|_| "string literal contains interior NUL byte".to_string())?;
                    let ptr = cs.as_ptr() as usize as u64;
                    self.pinned_strings.push(cs);
                    let site = self.words.len();
                    for w in encode_imm64_fixed4(0, ptr) {
                        self.emit(w);
                    }
                    self.jit_str_patches.push((site, s.as_bytes().to_vec()));
                } else {
                    let mut raw = s.as_bytes().to_vec();
                    raw.push(0);
                    let site = self.emit(0);
                    self.emit(0);
                    self.str_patches.push((site, raw));
                    self.emit(enc_mov_reg(0, 1));
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::FnAddr(name) => {
                self.cur_fn_used_abs_addr = true;
                let site = self.emit(0);
                self.emit(0);
                self.fn_addr_patches.push((site, name.clone()));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Alloca(_) => {
                let aoff = layout.alloca_offs[&inst.id];
                self.emit_addr_fp_neg(0, aoff);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Load { ptr, ty } => {
                let w = self.type_expr_word_width(ty);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_fp_neg(0, aoff - k * 8);
                        self.emit_store_val_word(layout, inst.id, k, 0);
                    }
                } else {
                    self.emit_load_val_word(layout, *ptr, 0, 9);
                    for k in 0..w {
                        self.emit_ldr_base_word(0, 9, k);
                        self.emit_store_val_word(layout, inst.id, k, 0);
                    }
                }
            }
            SsaOp::Store { ptr, val } => {
                let w = layout.val_words.get(val).copied().unwrap_or(0);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_val_word(layout, *val, k, 0);
                        self.emit_store_fp_neg(0, aoff - k * 8);
                    }
                } else {
                    self.emit_load_val_word(layout, *ptr, 0, 9);
                    for k in 0..w {
                        self.emit_load_val_word(layout, *val, k, 0);
                        self.emit_str_base_word(0, 9, k);
                    }
                }
            }
            SsaOp::FieldAddr {
                ptr,
                struct_name,
                field_idx,
                ..
            } => {
                let off_words = self
                    .layout
                    .struct_field_layouts
                    .get(struct_name)
                    .and_then(|l| l.get(*field_idx))
                    .map(|(_, _, off, _)| *off)
                    .ok_or_else(|| {
                        format!("`--fast` ARM64 unknown struct field {struct_name}[{field_idx}]")
                    })?;
                self.emit_load_val_word(layout, *ptr, 0, 0);
                let byte_off = (off_words * 8) as u64;
                if byte_off > 0 {
                    if byte_off < 4096 {
                        self.emit(enc_add_imm(0, 0, byte_off as u32));
                    } else {
                        self.emit_imm64_reg(1, byte_off);
                        self.emit(enc_add_reg(0, 0, 1));
                    }
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::StructInit { name, fields } => {
                let flayout = self
                    .layout
                    .struct_field_layouts
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("`--fast` ARM64 unknown struct `{name}`"))?;
                for (fi, &fv) in fields.iter().enumerate() {
                    let (_, _, foff, fw) = flayout[fi];
                    for k in 0..fw {
                        self.emit_load_val_word(layout, fv, k, 0);
                        self.emit_store_val_word(layout, inst.id, foff + k, 0);
                    }
                }
            }
            SsaOp::FieldGet {
                base,
                struct_name,
                field_idx,
            } => {
                let (_, _, foff, fw) = self
                    .layout
                    .struct_field_layouts
                    .get(struct_name)
                    .and_then(|l| l.get(*field_idx))
                    .cloned()
                    .ok_or_else(|| {
                        format!("`--fast` ARM64 unknown struct field {struct_name}[{field_idx}]")
                    })?;
                for k in 0..fw {
                    self.emit_load_val_word(layout, *base, foff + k, 0);
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::VariantInit {
                typestate,
                variant_idx,
                fields,
            } => {
                let total_w = self.layout.enum_widths.get(typestate).copied().unwrap_or(1);
                self.emit_imm64(*variant_idx as u64);
                self.emit_store_val_word(layout, inst.id, 0, 0);
                let mut written = 1usize;
                if let Some(&pfv) = fields.first() {
                    let pw = self
                        .layout
                        .variant_payload_widths
                        .get(&(typestate.clone(), *variant_idx))
                        .copied()
                        .unwrap_or_else(|| layout.val_words.get(&pfv).copied().unwrap_or(1));
                    for k in 0..pw {
                        self.emit_load_val_word(layout, pfv, k, 0);
                        self.emit_store_val_word(layout, inst.id, 1 + k, 0);
                    }
                    written = 1 + pw;
                }
                if written < total_w {
                    self.emit_imm64(0);
                    for k in written..total_w {
                        self.emit_store_val_word(layout, inst.id, k, 0);
                    }
                }
            }
            SsaOp::VariantTag { base, .. } => {
                self.emit_load_val_word(layout, *base, 0, 0);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::VariantField { base, field_ty, .. } => {
                let fw = self.type_expr_word_width(field_ty);
                for k in 0..fw {
                    self.emit_load_val_word(layout, *base, 1 + k, 0);
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::Copy(v) => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                for k in 0..w {
                    self.emit_load_val_word(layout, *v, k, 0);
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::IntToBool(v) => {
                self.emit_load_val_word(layout, *v, 0, 0);
                self.emit(enc_cmp_imm(0, 0));
                self.emit(enc_cset(0, COND_NE));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::ByteToBool(v) => {
                self.emit_load_val_word(layout, *v, 0, 0);
                self.emit(0x9240_1c00); // AND X0, X0, #0xff
                self.emit(enc_cmp_imm(0, 0));
                self.emit(enc_cset(0, COND_NE));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::BoxI64(v) | SsaOp::UnboxI64 { val: v, .. } => {
                self.emit_load_val_word(layout, *v, 0, 0);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Coerce { val, to_ty } => {
                let src_ty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                let src_w = layout.val_words.get(val).copied().unwrap_or(1);
                let dst_w = layout.val_words.get(&inst.id).copied().unwrap_or(0);
                if dst_w == 0 {
                    return Ok(());
                }
                match (&src_ty, to_ty) {
                    (SsaType::I64, TypeExpr::F64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(0x9e62_0000); // SCVTF D0, X0
                        self.emit(enc_fmov_x_from_d(0, 0));
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (SsaType::U64 | SsaType::Bool, TypeExpr::F64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(0x9e63_0000); // UCVTF D0, X0
                        self.emit(enc_fmov_x_from_d(0, 0));
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (SsaType::F64, TypeExpr::I64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(enc_fmov_d_from_x(0, 0));
                        self.emit(0x9e78_0000); // FCVTZS X0, D0
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (SsaType::F64, TypeExpr::U64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(enc_fmov_d_from_x(0, 0));
                        self.emit(0x9e79_0000); // FCVTZU X0, D0
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (_, TypeExpr::Bool) if src_ty != SsaType::Bool => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_NE));
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    _ => {
                        let copy_w = src_w.min(dst_w);
                        for k in 0..copy_w {
                            self.emit_load_val_word(layout, *val, k, 0);
                            self.emit_store_val_word(layout, inst.id, k, 0);
                        }
                        if dst_w > copy_w {
                            self.emit_imm64(0);
                            for k in copy_w..dst_w {
                                self.emit_store_val_word(layout, inst.id, k, 0);
                            }
                        }
                    }
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let vty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                self.emit_load_val_word(layout, *val, 0, 0);
                match op {
                    UnaryOp::Not => {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_EQ));
                    }
                    UnaryOp::Neg if vty == SsaType::F64 => {
                        self.emit(enc_fmov_d_from_x(0, 0));
                        self.emit(0x1e61_4000); // FNEG D0, D0
                        self.emit(enc_fmov_x_from_d(0, 0));
                        self.ssa_f64_ops += 1;
                    }
                    UnaryOp::Neg => {
                        self.emit(enc_neg_reg(0, 0));
                    }
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let lty = layout.val_types.get(lhs).cloned().unwrap_or(SsaType::U64);
                let rty = layout.val_types.get(rhs).cloned().unwrap_or(SsaType::U64);
                if (lty == SsaType::Str || rty == SsaType::Str)
                    && matches!(op, BinOp::Eq | BinOp::Ne)
                {
                    if let Some((ref mut fc, _)) = fp_state {
                        fc.clear();
                    }
                    self.emit_arm64_c_runtime_call(
                        "axiom_str_eq",
                        &[*lhs, *rhs],
                        layout,
                        false,
                        None,
                    )?;
                    if *op == BinOp::Ne {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_EQ));
                    } else {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_NE));
                    }
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                    return Ok(());
                }

                let is_fp = lty == SsaType::F64 || rty == SsaType::F64 || inst.ty == SsaType::F64;
                let signed = lty == SsaType::I64 || rty == SsaType::I64 || inst.ty == SsaType::I64;

                // Fast immediate & power-of-2 strength-reduction path for integer BinOps
                if !is_fp {
                    let lc = layout.const_ints.get(lhs).copied();
                    let rc = layout.const_ints.get(rhs).copied();
                    match (op, lc, rc) {
                        (BinOp::Add | BinOp::WrapAdd, _, Some(c)) if (0..4096).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if c != 0 {
                                self.emit(enc_add_imm(0, 0, c as u32));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Add | BinOp::WrapAdd, Some(c), _) if (0..4096).contains(&c) => {
                            self.emit_load_val_word(layout, *rhs, 0, 0);
                            if c != 0 {
                                self.emit(enc_add_imm(0, 0, c as u32));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Sub | BinOp::WrapSub, _, Some(c)) if (0..4096).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if c != 0 {
                                self.emit(enc_sub_imm(0, 0, c as u32));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Mul | BinOp::WrapMul, _, Some(c))
                            if c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 62) =>
                        {
                            let k = (c as u64).trailing_zeros();
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if k > 0 {
                                self.emit(enc_lsl_imm_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Mul | BinOp::WrapMul, Some(c), _)
                            if c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 62) =>
                        {
                            let k = (c as u64).trailing_zeros();
                            self.emit_load_val_word(layout, *rhs, 0, 0);
                            if k > 0 {
                                self.emit(enc_lsl_imm_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Div, _, Some(c))
                            if !signed && c > 0 && (c as u64).is_power_of_two() =>
                        {
                            let k = (c as u64).trailing_zeros();
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if k > 0 {
                                self.emit(enc_lsr_imm_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Mod, _, Some(c))
                            if !signed && c > 0 && (c as u64).is_power_of_two() =>
                        {
                            let k = (c as u64).trailing_zeros();
                            if k == 0 {
                                self.emit_imm64(0);
                            } else {
                                self.emit_load_val_word(layout, *lhs, 0, 0);
                                self.emit(enc_and_lowmask_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Shl, _, Some(c)) if (0..64).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if c > 0 {
                                self.emit(enc_lsl_imm_x(0, 0, c as u32));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Shr, _, Some(c)) if (0..64).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if c > 0 {
                                if signed {
                                    self.emit(enc_asr_imm_x(0, 0, c as u32));
                                } else {
                                    self.emit(enc_lsr_imm_x(0, 0, c as u32));
                                }
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::BitAnd, _, Some(c))
                            if c > 0
                                && ((c as u64) & (c as u64).wrapping_add(1)) == 0
                                && (c as u64) < u64::MAX =>
                        {
                            let bits = (c as u64).count_ones();
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            self.emit(enc_and_lowmask_x(0, 0, bits));
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge,
                            _,
                            Some(c),
                        ) if (0..4096).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            self.emit(enc_cmp_imm(0, c as u32));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                if is_fp {
                    if lty == SsaType::F64 {
                        let cached = fp_state
                            .as_ref()
                            .and_then(|(fc, _)| fc.iter().find(|(v, _)| v == lhs).map(|&(_, r)| r));
                        if let Some(dreg) = cached {
                            self.emit(enc_fmov_d_reg(0, dreg));
                            self.reg_cache.hits += 1;
                        } else {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            self.emit(enc_fmov_d_from_x(0, 0));
                        }
                    } else if lty == SsaType::I64 {
                        self.emit_load_val_word(layout, *lhs, 0, 0);
                        self.emit(0x9e62_0000); // SCVTF D0, X0
                    } else {
                        self.emit_load_val_word(layout, *lhs, 0, 0);
                        self.emit(0x9e63_0000); // UCVTF D0, X0
                    }
                    if rty == SsaType::F64 {
                        let cached = fp_state
                            .as_ref()
                            .and_then(|(fc, _)| fc.iter().find(|(v, _)| v == rhs).map(|&(_, r)| r));
                        if let Some(dreg) = cached {
                            self.emit(enc_fmov_d_reg(1, dreg));
                            self.reg_cache.hits += 1;
                        } else {
                            self.emit_load_val_word(layout, *rhs, 0, 1);
                            self.emit(enc_fmov_d_from_x(1, 1));
                        }
                    } else if rty == SsaType::I64 {
                        self.emit_load_val_word(layout, *rhs, 0, 1);
                        self.emit(0x9e62_0021); // SCVTF D1, X1
                    } else {
                        self.emit_load_val_word(layout, *rhs, 0, 1);
                        self.emit(0x9e63_0021); // UCVTF D1, X1
                    }
                    self.ssa_f64_ops += 1;
                    let mut produced_f64 = false;
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(0x1e61_2800); // FADD D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(0x1e61_3800); // FSUB D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Mul | BinOp::WrapMul => {
                            self.emit(0x1e61_0800); // FMUL D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Div => {
                            self.emit(0x1e61_1800); // FDIV D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(0x1e61_2000); // FCMP D0, D1
                            let cond = match op {
                                BinOp::Eq => COND_EQ,
                                BinOp::Ne => COND_NE,
                                BinOp::Lt => 4, // MI
                                BinOp::Le => COND_LS,
                                BinOp::Gt => COND_GT,
                                BinOp::Ge => COND_GE,
                                _ => unreachable!(),
                            };
                            self.emit(enc_cset(0, cond));
                        }
                        _ => {
                            return Err(format!(
                                "`--fast` ARM64 unsupported float binary op `{:?}`",
                                op
                            ));
                        }
                    }
                    if produced_f64 {
                        if let Some((fc, rr)) = fp_state {
                            let dreg = 16u32 + (*rr % 6) as u32;
                            *rr += 1;
                            self.emit(enc_fmov_d_reg(dreg, 0));
                            fc.retain(|&(v, r)| v != inst.id && r != dreg);
                            fc.push((inst.id, dreg));
                        }
                    }
                } else {
                    self.emit_load_val_word(layout, *lhs, 0, 0);
                    self.emit_load_val_word(layout, *rhs, 0, 1);
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(enc_add_reg(0, 0, 1));
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(enc_sub_reg(0, 0, 1));
                        }
                        BinOp::Mul | BinOp::WrapMul => {
                            self.emit(enc_mul(0, 0, 1));
                        }
                        BinOp::Div => {
                            if signed {
                                self.emit(enc_sdiv(0, 0, 1));
                            } else {
                                self.emit(enc_udiv(0, 0, 1));
                            }
                        }
                        BinOp::Mod => {
                            if signed {
                                self.emit(enc_sdiv(2, 0, 1));
                            } else {
                                self.emit(enc_udiv(2, 0, 1));
                            }
                            self.emit(enc_msub(0, 2, 1, 0));
                        }
                        BinOp::BitAnd | BinOp::And => {
                            self.emit(enc_and_reg(0, 0, 1));
                        }
                        BinOp::BitOr | BinOp::Or => {
                            self.emit(enc_orr_reg(0, 0, 1));
                        }
                        BinOp::BitXor => {
                            self.emit(enc_eor_reg(0, 0, 1));
                        }
                        BinOp::Shl => {
                            self.emit(enc_lslv(0, 0, 1));
                        }
                        BinOp::Shr => {
                            if signed {
                                self.emit(enc_asrv(0, 0, 1));
                            } else {
                                self.emit(enc_lsrv(0, 0, 1));
                            }
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(enc_cmp_reg(0, 1));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                        }
                    }
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                self.emit_load_val_word(layout, *cond, 0, 2);
                self.emit(enc_cmp_imm(2, 0));
                for k in 0..w {
                    self.emit_load_val_word(layout, *then_val, k, 0);
                    self.emit_load_val_word(layout, *else_val, k, 1);
                    self.emit(enc_csel(0, 0, 1, COND_NE));
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::Crc32Byte { val } => {
                self.emit_load_val_word(layout, *val, 0, 0);
                self.emit(0x1adf_4000); // CRC32B W0, W0, WZR
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Call { callee, args, .. } => {
                let ret_w = layout.val_words.get(&inst.id).copied().unwrap_or(0);
                if ret_w > 4 {
                    return Err(format!(
                        "`--fast` ARM64 backend supports returning up to 4 flattened fields (`{callee}` returns {ret_w})"
                    ));
                }
                let mut reg_idx = 0u32;
                for (mode, av) in args {
                    let w = if *mode == ParamMode::Mut {
                        1
                    } else {
                        layout.val_words.get(av).copied().unwrap_or(0)
                    };
                    if reg_idx as usize + w > 8 {
                        return Err(format!(
                            "`--fast` ARM64 call `{callee}` exceeds 8 flattened argument registers"
                        ));
                    }
                    for k in 0..w {
                        self.emit_load_val_word(layout, *av, k, reg_idx);
                        reg_idx += 1;
                    }
                }
                let site = self.emit(0);
                self.call_patches.push((site, callee.clone()));
                for k in 0..ret_w {
                    self.emit_store_val_word(layout, inst.id, k, k as u32);
                }
            }
            SsaOp::ExternCall {
                callee,
                args,
                ret_ty,
            } => {
                let expect_f64 = *ret_ty == TypeExpr::F64;
                let is_bool_ret = *ret_ty == TypeExpr::Bool;
                self.emit_arm64_c_runtime_call(
                    callee,
                    args,
                    layout,
                    is_bool_ret,
                    Some(expect_f64),
                )?;
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::RuntimeCall { callee, args } => {
                if !self.jit_mode
                    && matches!(callee.as_str(), "axiom_arena_enter" | "axiom_arena_exit")
                {
                    return Ok(());
                }
                let arg_ids: Vec<ValueId> = args.iter().map(|(_, v)| *v).collect();
                let is_i8_bool = inst.ty == SsaType::Bool;
                self.emit_arm64_c_runtime_call(callee, &arg_ids, layout, is_i8_bool, None)?;
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked,
                ..
            } => {
                if *unchecked {
                    self.emit_load_val_word(layout, *vec_val, 0, 9);
                    self.emit_load_val_word(layout, *idx, 0, 10);
                    self.emit(0xf940_0129); // LDR X9, [X9] (AxVec.data)
                    self.emit(0xf86a_7920); // LDR X0, [X9, X10, LSL #3]
                } else {
                    self.emit_arm64_c_runtime_call(
                        "axiom_vec_get",
                        &[*vec_val, *idx],
                        layout,
                        false,
                        None,
                    )?;
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::VecSet {
                vec_val,
                idx,
                val,
                unchecked,
                ..
            } => {
                if *unchecked {
                    self.emit_load_val_word(layout, *vec_val, 0, 9);
                    self.emit_load_val_word(layout, *idx, 0, 10);
                    self.emit_load_val_word(layout, *val, 0, 0);
                    self.emit(0xf940_0129); // LDR X9, [X9]
                    self.emit(0xf82a_7920); // STR X0, [X9, X10, LSL #3]
                } else {
                    self.emit_arm64_c_runtime_call(
                        "axiom_vec_set",
                        &[*vec_val, *idx, *val],
                        layout,
                        false,
                        None,
                    )?;
                }
            }
            SsaOp::VecLen { vec_val, .. } => {
                self.emit_load_val_word(layout, *vec_val, 0, 9);
                self.emit(0xf940_0520); // LDR X0, [X9, #8] (AxVec.len)
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push" && args.len() == 1 => {
                self.emit_arm64_c_runtime_call(
                    "axiom_vec_push",
                    &[*rv, args[0].1],
                    layout,
                    false,
                    None,
                )?;
            }
            SsaOp::Print { args } => {
                for (idx, a) in args.iter().enumerate() {
                    if idx > 0 {
                        self.emit_write_literal(b" ");
                    }
                    if let Some(lit) = layout.const_strs.get(a) {
                        self.emit_write_literal(lit.as_bytes());
                    } else {
                        let ty = layout.val_types.get(a).cloned().unwrap_or(SsaType::U64);
                        if ty == SsaType::Str {
                            // Inline NUL-terminated strlen + macOS SVC #0x80 write (works in both --fast and --jit!)
                            self.emit_load_val_word(layout, *a, 0, 1); // X1 = ptr
                            self.emit(0xd280_0002); // MOVZ X2, #0 (len)
                            let sl_top = self.words.len();
                            self.emit(0x3862_6823); // LDRB W3, [X1, X2]
                            self.emit(0x3400_0063); // CBZ W3, +12 (skip ADD + B)
                            self.emit(0x9100_0442); // ADD X2, X2, #1
                            let back = self.words.len();
                            self.emit(enc_b(back, sl_top));
                            self.emit(0xd280_0020); // MOVZ X0, #1 (stdout)
                            self.emit(0xd280_0090); // MOVZ X16, #4 (SYS_write)
                            self.emit(0xd400_1001); // SVC #0x80
                        } else {
                            self.emit_load_val_word(layout, *a, 0, 0);
                            let helper = match ty {
                                SsaType::F64 => {
                                    self.needs_print_f64 = true;
                                    "__axiom_print_f64"
                                }
                                SsaType::I64 => {
                                    self.needs_print_i64 = true;
                                    "__axiom_print_i64"
                                }
                                _ => {
                                    self.needs_print_u64 = true;
                                    "__axiom_print_u64"
                                }
                            };
                            let site = self.emit(0);
                            self.call_patches.push((site, helper.to_string()));
                        }
                    }
                }
                self.emit_write_literal(b"\n");
            }
            SsaOp::Assert { cond } => {
                self.emit_load_val_word(layout, *cond, 0, 0);
                let j_ok = self.emit(0);
                self.emit(0xd280_0cc0); // MOVZ X0, #102
                self.emit(0xd280_0030); // MOVZ X16, #1 (SYS_exit)
                self.emit(0xd400_1001); // SVC #0x80
                let ok_pos = self.words.len();
                self.words[j_ok] = enc_cbnz(0, j_ok, ok_pos);
            }
            SsaOp::Trap => {
                self.emit(0xd280_0cc0); // MOVZ X0, #102
                self.emit(0xd280_0030); // MOVZ X16, #1 (SYS_exit)
                self.emit(0xd400_1001); // SVC #0x80
            }
            SsaOp::CtxLoad { ctx_ptr, idx, .. } => {
                self.emit_load_val_word(layout, *ctx_ptr, 0, 9);
                self.emit(0xf940_0000 | (((*idx as u32) & 0xfff) << 10) | (9 << 5));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::ParForCall {
                start,
                end,
                worker,
                captures,
            } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit_sub_sp_imm(cap_bytes);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word(layout, cv, 0, 0);
                        self.emit_str_base_word(0, 31, ci);
                    }
                    self.emit(0x9100_03e2); // MOV X2, SP
                } else {
                    self.emit_imm64_reg(2, 0);
                }
                self.emit_load_val_word(layout, *start, 0, 0);
                self.emit_load_val_word(layout, *end, 0, 1);
                let site = self.emit(0);
                self.call_patches.push((site, worker.clone()));
                if cap_bytes > 0 {
                    self.emit_add_sp_imm(cap_bytes);
                }
            }
            SsaOp::ParallelCall { workers, captures } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit_sub_sp_imm(cap_bytes);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word(layout, cv, 0, 0);
                        self.emit_str_base_word(0, 31, ci);
                    }
                }
                for w in workers {
                    if cap_bytes > 0 {
                        self.emit(0x9100_03e0); // MOV X0, SP
                    } else {
                        self.emit_imm64_reg(0, 0);
                    }
                    let site = self.emit(0);
                    self.call_patches.push((site, w.clone()));
                }
                if cap_bytes > 0 {
                    self.emit_add_sp_imm(cap_bytes);
                }
            }
            SsaOp::SpawnCall { worker, captures } => {
                if !self.jit_mode {
                    return Err(
                        "`--fast` standalone ARM64 does not support `spawn` — use `--jit` or `axiom build`"
                            .into(),
                    );
                }
                self.cur_fn_used_abs_addr = true;
                if captures.is_empty() {
                    let site = self.emit(0);
                    self.emit(0);
                    self.fn_addr_patches.push((site, worker.clone()));
                    self.emit_imm64_reg(1, 0);
                    let (addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_spawn_task")
                            .ok_or_else(|| "missing JIT symbol `axiom_spawn_task`".to_string())?;
                    self.emit_imm64_reg(16, addr);
                    self.emit(0xd63f_0200);
                } else {
                    let (malloc_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("malloc")
                            .ok_or_else(|| "missing JIT symbol `malloc`".to_string())?;
                    let (spawn_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_spawn_task")
                            .ok_or_else(|| "missing JIT symbol `axiom_spawn_task`".to_string())?;
                    self.emit_imm64((captures.len() * 8) as u64);
                    self.emit_imm64_reg(16, malloc_addr);
                    self.emit(0xd63f_0200); // X0 = heap ctx
                    self.emit(enc_mov_reg(9, 0));
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word(layout, cv, 0, 1);
                        self.emit(0xf900_0001 | (((ci as u32) & 0xfff) << 10) | (9 << 5));
                    }
                    self.emit(enc_mov_reg(1, 9));
                    let site = self.emit(0);
                    self.emit(0);
                    self.fn_addr_patches.push((site, worker.clone()));
                    self.emit_imm64_reg(16, spawn_addr);
                    self.emit(0xd63f_0200);
                }
            }
            SsaOp::GlobalClockNow => {
                self.emit_arm64_c_runtime_call("axiom_clock_now", &[], layout, false, Some(false))?;
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::GlobalRandNext => {
                self.emit_arm64_c_runtime_call(
                    "axiom_rand_next_u64",
                    &[],
                    layout,
                    false,
                    Some(false),
                )?;
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::TableOp(_)
            | SsaOp::GlobalAuditRecord
            | SsaOp::MethodCall { .. }
            | SsaOp::LoadVar(_)
            | SsaOp::StoreVar(_, _) => {
                return Err(format!(
                    "`--fast` ARM64 backend does not support SSA op `{:?}` — use `axiom build`",
                    inst.op
                ));
            }
        }
        Ok(())
    }

    fn emit_arm64_c_runtime_call(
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

    fn emit_neon_combine_x0_into_alloca(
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

    fn emit_inc_alloca_by_1(&mut self, layout: &FullSsaLayout, slot: ValueId) {
        let off = layout.alloca_offs[&slot];
        self.emit_load_fp_neg(0, off);
        self.emit(enc_add_imm(0, 0, 1));
        self.emit_store_fp_neg(0, off);
    }

    fn emit_ssa_neon_simd_loop(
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
