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
    SsaType, Terminator, ValueId, VecSimdOp,
};
use std::collections::BTreeSet;

use crate::backend::codegen_ssa_arm64::conditional;
mod data;
mod dot;
mod inst;
mod layout;
mod simd;

pub(super) use layout::encode_imm64_fixed4;
use layout::*;

// Follow the true edge (normally the loop body) before emitting pending
// exits. Block IDs remain unchanged for branch patching and parallel copies.
fn emission_order(ssa: &SsaFn) -> Vec<BlockId> {
    let mut order = Vec::with_capacity(ssa.blocks.len());
    let mut seen = vec![false; ssa.blocks.len()];
    // Keep the entry guard: a preheader still jumps to the test, but a
    // latch can now fall through to it and branch back to the loop body.
    let mut defer = vec![false; ssa.blocks.len()];
    for (_, header, body) in ssa.detect_natural_loops() {
        if let Terminator::Branch {
            then_bb, else_bb, ..
        } = ssa.blocks[header].term
        {
            defer[header] = header != 0
                && body.contains(&then_bb)
                && !body.contains(&else_bb)
                && ssa.blocks[then_bb].phis.is_empty()
                && ssa.blocks[else_bb].phis.is_empty();
        }
    }
    let mut pending = Vec::new();
    for root in 0..ssa.blocks.len() {
        if seen[root] {
            continue;
        }
        pending.push(root);
        while let Some(id) = pending.pop() {
            if std::mem::take(&mut defer[id]) {
                if let Terminator::Branch { then_bb, .. } = ssa.blocks[id].term {
                    pending.push(id);
                    pending.push(then_bb);
                    continue;
                }
            }
            if std::mem::replace(&mut seen[id], true) {
                continue;
            }
            order.push(id);
            match ssa.blocks[id].term {
                Terminator::Jump(target) => pending.push(target),
                Terminator::Branch {
                    then_bb, else_bb, ..
                } => {
                    pending.push(else_bb);
                    pending.push(then_bb);
                }
                _ => {}
            }
        }
    }
    order
}

impl Arm64Emitter {
    /// Emit any `SsaFn` (regular function or outlined worker) directly to AArch64 machine code.
    pub(super) fn emit_full_ssa_fn(
        &mut self,
        ssa: &SsaFn,
        memo_idx: Option<usize>,
    ) -> Result<(), String> {
        let simd_loops = detect_ssa_simd_loops(ssa, self.jit_mode || self.obj_mode);
        self.emit_full_ssa_with_simd(ssa, memo_idx, &simd_loops)
    }

    pub(super) fn emit_full_ssa_with_simd(
        &mut self,
        ssa: &SsaFn,
        memo_idx: Option<usize>,
        simd_loops: &BTreeMap<BlockId, SsaSimdLoop>,
    ) -> Result<(), String> {
        let skip_blocks: BTreeSet<BlockId> = simd_loops.values().map(|s| s.body_bb).collect();
        let mut layout = self.build_full_ssa_layout(ssa, memo_idx.is_some());

        // Prologue: STP X29, X30, [SP, #-16]!; MOV X29, SP; SUB SP, SP, #frame_bytes; save X19..X28
        self.emit(0xa9bf_7bfd);
        self.emit(0x9100_03fd);
        self.emit_sub_sp_imm(layout.frame_bytes);
        self.emit(enc_stp_fp_neg(19, 20, 16));
        self.emit(enc_stp_fp_neg(21, 22, 32));
        self.emit(enc_stp_fp_neg(23, 24, 48));
        self.emit(enc_stp_fp_neg(25, 26, 64));
        self.emit(enc_stp_fp_neg(27, 28, 80));
        // SIMD emitters only use caller-saved scratch registers (X0..X16, V0..V5), so callee-saved
        // global interference-graph pinning (X21..X28) stays active across the entire function!
        self.reg_cache
            .configure_function_pins(ssa, &layout.val_words, 8);
        if simd_loops.is_empty() {
            layout.plan_vec_data(ssa, &mut self.reg_cache);
        }
        let hits_before = self.reg_cache.hits;

        // Save AAPCS64 indirect result pointer (X8) BEFORE `param_store_start` so TCO preserves it.
        if let Some(sret_off) = layout.sret_ptr_off {
            self.emit_store_fp_neg(8, sret_off);
        }

        // Store flattened parameter registers X0..X7 (and caller stack overflow words `[FP + 16 + j*8]`)
        // into parameter value slots (TCO tail-recursive jumps branch directly back here with fresh X0..X7!).
        let param_store_start = self.words.len();
        self.reg_cache.clear();
        let mut arg_reg = 0usize;
        for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
            let is_mut = ssa.param_modes.get(idx) == Some(&ParamMode::Mut);
            let w = if is_mut {
                1
            } else {
                self.ssa_type_word_width(pty)
            };
            for k in 0..w {
                if arg_reg < 8 {
                    self.emit_store_val_word(&layout, *pid, k, arg_reg as u32);
                } else {
                    let stack_word = arg_reg - 8;
                    self.emit_ldr_base_word(9, 29, 2 + stack_word); // LDR X9, [FP, #(16 + stack_word*8)]
                    self.emit_store_val_word(&layout, *pid, k, 9);
                }
                arg_reg += 1;
            }
        }
        let total_param_words = arg_reg;

        // @memo lookup right after saving param 0. Threads share the table without a lock: each key
        // below 4096 has its own slot [ready, value], every thread writes the same value into it, and
        // `ready` is published after the value.
        if let (Some(midx), Some(key_off)) = (memo_idx, layout.memo_key_off) {
            self.emit_store_fp_neg(0, key_off); // X0 is still param 0
            self.emit(0xd34c_fc0a); // LSR X10, X0, #12
            let j_miss1 = self.emit(0);
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, midx));
            self.emit(0x8b00_1129); // ADD X9, X9, X0, LSL #4
            self.emit(0xc8df_fd2b); // LDAR X11, [X9]
            let j_miss2 = self.emit(0);
            self.emit(0xf940_0520); // LDR X0, [X9, #8]
            self.emit_full_ssa_raw_epilogue();
            let miss_pos = self.words.len();
            self.words[j_miss1] = enc_cbnz(10, j_miss1, miss_pos);
            self.words[j_miss2] = enc_cbz(11, j_miss2, miss_pos);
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

        let mut forwarded: Vec<_> = (0..ssa.blocks.len()).collect();
        let order = emission_order(ssa);
        for (pos, &id) in order.iter().enumerate() {
            let bb = &ssa.blocks[id];
            let next = order.get(pos + 1).copied().unwrap_or(ssa.blocks.len());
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

            self.emit_dot_groups(ssa, bb, &layout)?;
            if let Some((p, data)) =
                conditional::plan(ssa, bb, &layout.val_types, &layout.const_ints)
                    .and_then(|p| layout.cached_vec_data(p.element).map(|data| (p, data)))
            {
                for (value, reg) in p.broadcasts() {
                    self.emit_load_val_word(&layout, value, 0, 13);
                    self.emit(conditional::dup(13, reg));
                }
                self.emit_load_val_word(&layout, p.iv, 0, 10);
                self.emit_load_val_word(&layout, p.end, 0, 11);
                self.emit_load_val_word(&layout, p.sum, 0, 9);
                p.emit(&mut self.words, 10, 9, 11, conditional::Base::Data(data));
                self.emit_store_val_word(&layout, p.sum, 0, 9);
                self.emit_store_val_word(&layout, p.iv, 0, 10);
                self.reg_cache.clear();
                self.simd_loops_vectorized += 1;
            }

            if let Some((base, iv, limit, fill)) = crate::backend::vec_stream::full_fill(
                ssa,
                bb.id,
                &layout.const_ints,
                &layout.val_types,
            ) {
                self.emit_load_val_word(&layout, base, 0, 9);
                self.emit_load_val_word(&layout, iv, 0, 10);
                self.emit_load_val_word(&layout, limit, 0, 11);
                crate::backend::codegen_ssa_arm64::unroll::emit_fill(
                    &mut self.words,
                    fill,
                    9,
                    10,
                    11,
                );
                self.emit_store_val_word(&layout, iv, 0, 10);
                self.simd_loops_vectorized += 1;
            }

            // Detect direct self-recursive tail call (TCO):
            //   `%rv = Call(self, args)` immediately followed by `Return(Some(%rv))`
            let tco_call_args: Option<Vec<(ParamMode, ValueId)>> =
                if memo_idx.is_none() && total_param_words <= 8 {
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
            let mut insts = bb.insts[..inst_count].iter().peekable();
            while let Some(inst) = insts.next() {
                if let Some(select) = insts.peek() {
                    if self.try_cmp_select(inst, select, &layout, &use_counts) {
                        insts.next();
                        continue;
                    }
                }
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
                    (bb, next),
                    ssa,
                    &layout,
                    memo_idx,
                    fused_cmp,
                    &mut branch_patches,
                )?;
                // A phi edge can become a bare jump after register coalescing.
                // Keep its code for fallthrough but bypass it on direct branches.
                if let Some(&(site, to, BranchPatchKind::Uncond)) = branch_patches.last() {
                    if site == block_starts[id] {
                        forwarded[id] = to;
                    }
                }
            }
        }

        for (site, tgt_bb, kind) in branch_patches {
            let direct = block_starts[forwarded[tgt_bb]];
            // Keep the original hop if the short conditional encoding may not fit.
            let tgt = if site.abs_diff(direct) < (1 << 18) {
                direct
            } else {
                block_starts[tgt_bb]
            };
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

    // Forward flags directly from a single-use compare. All inputs are
    // already live at the compare, so neither arm is speculatively evaluated.
    fn try_cmp_select(
        &mut self,
        cmp: &SsaInst,
        select: &SsaInst,
        layout: &FullSsaLayout,
        uses: &HashMap<ValueId, usize>,
    ) -> bool {
        let SsaOp::Select {
            cond,
            then_val,
            else_val,
        } = select.op
        else {
            return false;
        };
        let SsaOp::BinOp { op, lhs, rhs } = cmp.op else {
            return false;
        };
        if cond != cmp.id
            || uses.get(&cond) != Some(&1)
            || !matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            )
            || !matches!(
                layout.val_types.get(&select.id),
                Some(SsaType::I64 | SsaType::U64)
            )
        {
            return false;
        }
        let signed = match (layout.val_types.get(&lhs), layout.val_types.get(&rhs)) {
            (Some(SsaType::U64), Some(SsaType::U64)) => false,
            (Some(SsaType::I64), Some(SsaType::I64)) => true,
            _ => return false,
        };
        let left = self.full_operand(layout, lhs, 0);
        let right = self.full_operand(layout, rhs, 1);
        let yes = self.full_operand(layout, then_val, 2);
        let no = self.full_operand(layout, else_val, 3);
        self.emit(enc_cmp_reg(left, right));
        let dest = self.reg_cache.pinned_reg(select.id).unwrap_or(0);
        self.emit(enc_csel(dest, yes, no, cmp_cond_true(op, signed)));
        if dest == 0 {
            self.emit_store_val_word(layout, select.id, 0, 0);
        }
        true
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

    // Only pinned registers survive materialization of the other operands.
    // The ordinary cache can evict an entry on the very next load.
    fn full_operand(&mut self, layout: &FullSsaLayout, id: ValueId, scratch: u32) -> u32 {
        if let Some(reg) = self.reg_cache.pinned_reg(id) {
            self.reg_cache.hits += 1;
            reg
        } else {
            self.emit_load_val_word(layout, id, 0, scratch);
            scratch
        }
    }

    fn emit_full_ssa_term(
        &mut self,
        (bb, next): (&BasicBlock, BlockId),
        ssa: &SsaFn,
        layout: &FullSsaLayout,
        memo_idx: Option<usize>,
        fused_cmp: Option<(BinOp, ValueId, ValueId, bool)>,
        branch_patches: &mut Vec<(usize, BlockId, BranchPatchKind)>,
    ) -> Result<(), String> {
        match bb.term {
            Terminator::Jump(tgt) => {
                self.emit_phi_moves(bb.id, tgt, ssa, layout);
                if tgt != next {
                    let site = self.emit(0);
                    branch_patches.push((site, tgt, BranchPatchKind::Uncond));
                }
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let has_then_phi = !ssa.blocks[then_bb].phis.is_empty();
                let has_else_phi = !ssa.blocks[else_bb].phis.is_empty();
                let inv_cond_opt = if let Some((op, lhs, rhs, signed)) = fused_cmp {
                    let left = self.full_operand(layout, lhs, 0);
                    if let Some(&c) = layout
                        .const_ints
                        .get(&rhs)
                        .filter(|&&n| (0..4096).contains(&n))
                    {
                        self.emit(enc_cmp_imm(left, c as u32));
                    } else {
                        let right = self.full_operand(layout, rhs, 1);
                        self.emit(enc_cmp_reg(left, right));
                    }
                    Some(cmp_cond_true(op, signed) ^ 1)
                } else {
                    self.emit_load_val_word(layout, cond, 0, 0);
                    None
                };
                if !has_then_phi && !has_else_phi {
                    if else_bb == next {
                        if let Some(ic) = inv_cond_opt {
                            branch_patches.push((
                                self.emit(0),
                                then_bb,
                                BranchPatchKind::BCond(ic ^ 1),
                            ));
                            return Ok(());
                        }
                    }
                    let j_else = self.emit(0);
                    let patch_kind = match inv_cond_opt {
                        Some(ic) => BranchPatchKind::BCond(ic),
                        None => BranchPatchKind::Cbz(0),
                    };
                    branch_patches.push((j_else, else_bb, patch_kind));
                    if then_bb != next {
                        branch_patches.push((self.emit(0), then_bb, BranchPatchKind::Uncond));
                    }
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
                    if else_bb != next {
                        branch_patches.push((self.emit(0), else_bb, BranchPatchKind::Uncond));
                    }
                }
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let w = self.ssa_type_word_width(&ssa.ret_ty);
                    if w > 4 {
                        let Some(sret_off) = layout.sret_ptr_off else {
                            return Err(format!(
                                "`--fast` ARM64 `main` cannot return >4 flattened fields (`{}` needs {})",
                                ssa.name, w
                            ));
                        };
                        self.emit_load_fp_neg(9, sret_off); // X9 = caller sret buffer
                        for k in 0..w {
                            self.emit_load_val_word(layout, rv, k, 0);
                            self.emit_str_base_word(0, 9, k);
                        }
                        self.emit(enc_mov_reg(0, 9));
                    } else if w == 0 {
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
}
