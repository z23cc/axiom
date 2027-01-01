//! Axiom v3.1 SSA-Direct 3-Operand Register ARM64 Machine Code Backend (`codegen_ssa_arm64.rs`).
//!
//! Compiles verified Middle-End SSA IR (`SsaFn`) DIRECTLY to AArch64 machine words —
//! completely eliminating AST expression stack traffic (`STR/LDR [SP]`):
//!   - **Poletto–Sarkar Linear-Scan Register Allocation + Stack Spilling**:
//!     - 16 GPRs (`X9..X14` caller-saved + `X19..X28` callee-saved) + 16 IEEE-754 FPRs (`D16..D23` caller-saved +
//!       `D8..D15` callee-saved) with automatic eviction of longest-lived intervals to `[SP, #off]`
//!       spill slots — supporting arbitrary 30+/50+/100+ live-variable functions with ZERO AST fallback!
//!   - **Native IEEE-754 `f64` Hardware FP Codegen**:
//!     - Direct `FADD`/`FSUB`/`FMUL`/`FDIV`/`FNEG`/`FCMP`/`FMOV` in `D8..D23`, including `f64`
//!       loop phis & 4× hardware loop unrolling, matching Axiom's raw-bit `X0..X7` JIT ABI seamlessly.
//!   - **Phi-Latch Coalescing**: accumulators update IN-PLACE with 0 back-edge `MOV` instructions.
//!   - **3-Operand Register-Direct ALU**: immediate folding, power-of-2 strength reduction,
//!     compare-branch fusion (`CMP/FCMP + B.cond`), and 4× hardware loop unrolling.

use crate::ast::{BinOp, UnaryOp};
use crate::opt::concurrent::CTX;
use crate::opt::ssa::{BlockId, SsaFn, SsaInst, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct SsaArm64Code {
    pub words: Vec<u32>,
    pub call_patches: Vec<(usize, String)>,
    pub ext_call_patches: Vec<(usize, String)>,
    pub loops_unrolled: usize,
    pub loops_data_hoisted: usize,
    pub loops_vectorized: usize,
    pub regs_allocated: usize,
    pub reused_regs: usize,
    pub spills_avoided: usize,
    pub spills_used: usize,
    pub f64_ops: usize,
    pub uses_jit_rt: bool,
}

pub(crate) mod conditional;
mod enc;
mod narrow;
mod pipeline;
mod regalloc;
pub(super) mod unroll;

use enc::*;
use pipeline::{
    ColdKernel, Kernel, MIN_ELEMS, ReductionRegs, ReductionValues, begin_rounds,
    emit_affine_reduction, emit_lane_sum, emit_offsets, end_rounds, match_kernel,
};
use regalloc::{Arm64RegAlloc, allocate_arm64_regs};
use unroll::*;

fn is_scalar_ssa_ty(ty: &SsaType) -> bool {
    matches!(
        ty,
        SsaType::U64 | SsaType::I64 | SsaType::F64 | SsaType::Bool
    )
}

fn is_scalar_or_vec_ssa_ty(ty: &SsaType, allow_jit_rt: bool) -> bool {
    is_scalar_ssa_ty(ty)
        || (allow_jit_rt
            && matches!(
                ty,
                SsaType::Ptr(n)
                    if n == "Vec"
                        || n == CTX
                        || n == "Vec<f64>"
                        || n == "StrBuf"
                        || n == "str"
                        || n == "Str"
                        || n == "StrMap"
                        || n == "Map"
                        || n.starts_with("Map<")
            ))
}

/// Check if an `SsaFn` is eligible for SSA-Direct ARM64 emission (supports u64, i64, f64, bool, calls, & spilling!).
pub fn is_ssa_direct_arm64_eligible(ssa: &SsaFn) -> bool {
    is_ssa_direct_arm64_eligible_with_rt(ssa, false)
}

pub(crate) fn is_ssa_direct_arm64_eligible_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> bool {
    if ssa.params.len() > 8 {
        return false;
    }
    if !is_scalar_or_vec_ssa_ty(&ssa.ret_ty, allow_jit_rt) && ssa.ret_ty != SsaType::Unit {
        return false;
    }
    if ssa
        .params
        .iter()
        .any(|(_, t, _)| !is_scalar_or_vec_ssa_ty(t, allow_jit_rt))
    {
        return false;
    }
    let rpo = ssa.compute_rpo();
    let mut ty_of: HashMap<ValueId, &SsaType> = HashMap::new();
    for (_, t, id) in &ssa.params {
        ty_of.insert(*id, t);
    }
    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            ty_of.insert(phi.id, &phi.ty);
        }
        for inst in &bb.insts {
            ty_of.insert(inst.id, &inst.ty);
        }
    }
    let is_vec64 = |vid: ValueId| {
        matches!(
            ty_of.get(&vid),
            Some(SsaType::Ptr(n)) if n == "Vec" || n == "Vec<f64>"
        )
    };
    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            if !is_scalar_or_vec_ssa_ty(&phi.ty, allow_jit_rt) {
                return false;
            }
        }
        for inst in &bb.insts {
            if !is_scalar_or_vec_ssa_ty(&inst.ty, allow_jit_rt) && inst.ty != SsaType::Unit {
                return false;
            }
            match &inst.op {
                SsaOp::Param(_, _)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::Copy(_)
                | SsaOp::BinOp { .. }
                | SsaOp::UnaryOp { .. }
                | SsaOp::Select { .. }
                | SsaOp::Assert { .. }
                | SsaOp::IntToBool(_)
                | SsaOp::Load { .. }
                | SsaOp::Store { .. }
                | SsaOp::Crc32Byte { .. } => {}
                SsaOp::RuntimeCall { args, .. }
                    if allow_jit_rt
                        && args.len() <= 4
                        && inst.ty != SsaType::F64
                        && args
                            .iter()
                            .all(|(_, a)| ty_of.get(a) != Some(&&SsaType::F64)) => {}
                SsaOp::Call { args, .. }
                    if args.len() <= 8
                        && args.iter().all(|(m, _)| *m != crate::ast::ParamMode::Mut) => {}
                SsaOp::VecGet { vec_val, .. }
                | SsaOp::VecSet { vec_val, .. }
                | SsaOp::VecLen { vec_val, .. }
                    if allow_jit_rt && is_vec64(*vec_val) => {}
                SsaOp::MethodCall {
                    receiver_val,
                    receiver_name,
                    method,
                    args,
                    ..
                } if allow_jit_rt => match (
                    *receiver_val,
                    receiver_name.as_str(),
                    method.as_str(),
                    args.len(),
                ) {
                    (None, "Vec", "new" | "new_f64", 0)
                    | (None, "Vec", "with_capacity" | "with_capacity_f64", 1) => {}
                    (Some(rv), _, "push" | "push_unchecked" | "reserve" | "__set_len", 1)
                    | (Some(rv), _, "pop" | "sum" | "wrapping_sum" | "__drop", 0)
                        if is_vec64(rv) => {}
                    _ => return false,
                },
                _ => return false,
            }
        }
    }
    true
}

/// Compile a verified `SsaFn` directly into 3-operand register-allocated AArch64 machine code.
pub fn emit_ssa_fn_arm64(ssa: &SsaFn) -> Option<SsaArm64Code> {
    emit_ssa_fn_arm64_with_rt(ssa, false)
}

/// Compile a verified `SsaFn` directly into 3-operand register-allocated AArch64 machine code,
/// optionally inlining `AxVec` memory ops (`LDR/STR [data, idx, LSL #3]`) & JIT runtime helpers.
pub(crate) fn emit_ssa_fn_arm64_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> Option<SsaArm64Code> {
    emit_ssa_fn_arm64_inner(ssa, allow_jit_rt, false)
}

/// Compile a verified `SsaFn` into relocatable Mach-O/ELF object machine code (`--fast`),
/// emitting `BL` symbol relocations in `ext_call_patches` for external C runtime symbols.
pub fn emit_ssa_fn_arm64_obj(ssa: &SsaFn) -> Option<SsaArm64Code> {
    emit_ssa_fn_arm64_inner(ssa, true, true)
}

// AxMap and ax_swiss_hash_u64 in axiom_core.c. Probe the mirrored first
// group only. Keep X0/X1 intact for the runtime on a group with no empty byte or a tag collision.
pub(crate) fn map_probe(words: &mut Vec<u32>) -> usize {
    let null = words.len();
    words.push(0);
    words.push(enc_ldr_x_uoff(4, 0, 4)); // cap
    words.push(0xa940_0c02); // LDP X2, X3, [X0] (ctrl, entries)
    let empty = words.len();
    words.push(0);
    words.push(enc_sub_imm(4, 4, 1));
    emit_imm64_reg(words, 7, 0xff51_afd7_ed55_8ccd);
    words.push(0xca41_8425); // EOR X5, X1, X1, LSR #33
    words.push(enc_mul(5, 5, 7));
    words.push(0xca45_84a5); // EOR X5, X5, X5, LSR #33
    words.push(0x8a45_1c86); // AND X6, X4, X5, LSR #7
    words.push(0x9240_18a5); // AND X5, X5, #127
    words.push(0x3ce6_6840); // LDR Q0, [X2, X6]
    words.push(0x4e01_0ca1); // DUP V1.16B, W5
    words.push(0x6e21_8c01); // CMEQ V1.16B, V0.16B, V1.16B
    words.push(0x0f0c_8421); // SHRN V1.8B, V1.8H, #4 (four bits per match)
    words.push(enc_fmov_x_from_d(7, 1));
    let miss = words.len();
    words.push(0);
    words.push(0xdac0_00e7); // RBIT X7, X7
    words.push(0xdac0_10e7); // CLZ X7, X7
    words.push(0x8b47_08c6); // ADD X6, X6, X7, LSR #2
    words.push(enc_and_reg(6, 6, 4));
    words.push(enc_ldr_x_uoff(5, 0, 5)); // slots
    words.push(0x3780_0064); // TBNZ X4, #16, wide (cap - 1 >= 65536)
    words.push(0x7866_78a6); // LDRH W6, [X5, X6, LSL #1]
    words.push(0x1400_0002); // B loaded
    words.push(0xb866_78a6); // LDR W6, [X5, X6, LSL #2]
    words.push(enc_add_reg_lsl(3, 3, 6, 4));
    words.push(enc_ldr_x_uoff(2, 3, 0));
    words.push(enc_cmp_reg(2, 1));
    let collision = words.len();
    words.push(0);
    words.push(enc_add_imm(0, 3, 8)); // the value
    let hit = words.len();
    words.push(0);
    // No key has the tag, and an empty byte ends the search.
    words[miss] = enc_cbz(7, miss, words.len());
    words.push(0x4f04_e401); // MOVI V1.16B, #AX_CTRL_EMPTY
    words.push(0x6e21_8c00); // CMEQ V0.16B, V0.16B, V1.16B
    words.push(0x0f0c_8400); // SHRN V0.8B, V0.8H, #4
    words.push(enc_fmov_x_from_d(7, 0));
    let full = words.len();
    words.push(0);
    words.push(enc_mov_reg(0, 31));
    words.push(enc_b(words.len(), hit));
    let slow = words.len();
    words[full] = enc_cbz(7, full, slow);
    words[null] = enc_cbz(0, null, slow);
    words[empty] = enc_cbz(4, empty, slow);
    words[collision] = enc_b_cond(collision, slow, COND_NE);
    hit
}

/// Ends the call for the other cases that follows a `map_probe`.
pub(crate) fn map_hit(words: &mut [u32], hit: usize) {
    words[hit] = enc_b(hit, words.len());
}

fn emit_ssa_fn_arm64_inner(
    ssa: &SsaFn,
    allow_jit_rt: bool,
    obj_reloc: bool,
) -> Option<SsaArm64Code> {
    if !is_ssa_direct_arm64_eligible_with_rt(ssa, allow_jit_rt) {
        return None;
    }
    let rpo = ssa.compute_rpo();
    if rpo.is_empty() {
        return None;
    }

    let Arm64RegAlloc {
        uses_jit_rt,
        has_calls,
        const_ints,
        const_floats,
        const_bools,
        val_types,
        inst_by_id,
        fused_cmps,
        loc_of,
        mut used_callee_gpr,
        used_callee_fpr,
        spill_frame,
        next_spill_slot,
        reused_regs,
        spills_avoided,
        unroll_plans,
    } = allocate_arm64_regs(ssa, &rpo, allow_jit_rt)?;
    let mut words: Vec<u32> = Vec::with_capacity(160);
    let mut call_patches: Vec<(usize, String)> = Vec::new();
    let mut ext_call_patches: Vec<(usize, String)> = Vec::new();
    let mut loops_unrolled = 0usize;
    let mut loops_data_hoisted = 0usize;
    let mut loops_vectorized = 0usize;
    let mut f64_ops = 0usize;

    // Use only registers left free after allocation. Rebuilding a reciprocal
    // can otherwise take four MOV instructions per unrolled lane.
    let mut division_constants = BTreeMap::new();
    for &header in &rpo {
        let Some(plan) = unroll_plans.get(&header) else {
            continue;
        };
        for inst in plan.body_chain.iter().flat_map(|&bb| &ssa.blocks[bb].insts) {
            let SsaOp::BinOp {
                op: op @ (BinOp::Div | BinOp::Mod),
                rhs,
                ..
            } = inst.op
            else {
                continue;
            };
            let Some(&c) = const_ints.get(&rhs) else {
                continue;
            };
            let d = c as u64;
            if inst.ty != SsaType::U64 || d == 0 || d.is_power_of_two() {
                continue;
            }
            let magic = super::integer::Reciprocal::new(d);
            for value in [Some(magic.multiplier), (op == BinOp::Mod).then_some(d)]
                .into_iter()
                .flatten()
            {
                if let Some(reg) = (19..=28).find(|r| !used_callee_gpr.contains(r)) {
                    division_constants.entry(value).or_insert_with(|| {
                        used_callee_gpr.insert(reg);
                        reg
                    });
                }
            }
        }
    }

    // Only calls overwrite LR. Spill accesses use SP directly.
    let save_gpr_pairs: Vec<(u32, u32)> = {
        let mut pairs = Vec::new();
        if has_calls {
            pairs.push((29, 30));
        }
        for p in [(19, 20), (21, 22), (23, 24), (25, 26), (27, 28)] {
            if used_callee_gpr.contains(&p.0) || used_callee_gpr.contains(&p.1) {
                pairs.push(p);
            }
        }
        pairs
    };
    let save_fpr_pairs: Vec<(u32, u32)> = [(8, 9), (10, 11), (12, 13), (14, 15)]
        .into_iter()
        .filter(|p| used_callee_fpr.contains(&p.0) || used_callee_fpr.contains(&p.1))
        .collect();

    for &(r1, r2) in &save_gpr_pairs {
        words.push(0xa9bf_03e0 | ((r2 & 31) << 10) | (r1 & 31)); // STP X_r1, X_r2, [SP, #-16]!
    }
    for &(d1, d2) in &save_fpr_pairs {
        words.push(0x6dbf_03e0 | ((d2 & 31) << 10) | (d1 & 31)); // STP D_d1, D_d2, [SP, #-16]!
    }
    if spill_frame > 0 {
        words.push(enc_sub_imm(31, 31, spill_frame as u32)); // SUB SP, SP, #spill_frame
    }

    for (&value, &reg) in &division_constants {
        emit_imm64_reg(&mut words, reg, value);
    }
    let division_operand = |words: &mut Vec<u32>, value| {
        division_constants.get(&value).copied().unwrap_or_else(|| {
            emit_imm64_reg(words, 16, value);
            16
        })
    };

    // Copy parameters (Axiom JIT ABI passes u64/i64/bool AND raw f64 bits in X0..X7!)
    for &(_, ref pty, pid) in &ssa.params {
        if let Some(&loc) = loc_of.get(&pid)
            && let Some(SsaInst {
                op: SsaOp::Param(idx, _),
                ..
            }) = inst_by_id.get(&pid)
        {
            let arg_x = *idx as u32;
            match loc {
                PhysLoc::Gpr(rd) => {
                    if rd != arg_x {
                        words.push(enc_mov_reg(rd, arg_x));
                    }
                }
                PhysLoc::Fpr(dd) => {
                    words.push(enc_fmov_d_from_x(dd, arg_x));
                    let _ = pty;
                }
                PhysLoc::Spill(slot) => {
                    words.push(enc_str_x_sp(arg_x, slot));
                }
            }
        }
    }

    // Materialize a GPR ValueId into a physical GPR (reloading from spill or imm into `scratch`)
    let mat_gpr = |words: &mut Vec<u32>, vid: ValueId, scratch: u32| -> Option<u32> {
        if let Some(&c) = const_ints.get(&vid) {
            emit_imm64_reg(words, scratch, c as u64);
            return Some(scratch);
        }
        if let Some(&b) = const_bools.get(&vid) {
            emit_imm64_reg(words, scratch, u64::from(b));
            return Some(scratch);
        }
        match *loc_of.get(&vid)? {
            PhysLoc::Gpr(r) => Some(r),
            PhysLoc::Spill(slot) => {
                words.push(enc_ldr_x_sp(scratch, slot));
                Some(scratch)
            }
            PhysLoc::Fpr(d) => {
                words.push(enc_fmov_x_from_d(scratch, d));
                Some(scratch)
            }
        }
    };

    // Materialize an `f64` ValueId into a physical FPR (reloading from spill or bits into `dscratch`)
    let mat_fpr =
        |words: &mut Vec<u32>, vid: ValueId, dscratch: u32, xscratch: u32| -> Option<u32> {
            if let Some(&bits) = const_floats.get(&vid) {
                emit_imm64_reg(words, xscratch, bits);
                words.push(enc_fmov_d_from_x(dscratch, xscratch));
                return Some(dscratch);
            }
            match *loc_of.get(&vid)? {
                PhysLoc::Fpr(d) => Some(d),
                PhysLoc::Spill(slot) => {
                    words.push(enc_ldr_d_sp(dscratch, slot));
                    Some(dscratch)
                }
                PhysLoc::Gpr(r) => {
                    words.push(enc_fmov_d_from_x(dscratch, r));
                    Some(dscratch)
                }
            }
        };

    // Store a computed GPR value `src_r` into destination `PhysLoc`
    let store_gpr = |words: &mut Vec<u32>, dst: PhysLoc, src_r: u32| match dst {
        PhysLoc::Gpr(rd) => {
            if rd != src_r {
                words.push(enc_mov_reg(rd, src_r));
            }
        }
        PhysLoc::Spill(slot) => words.push(enc_str_x_sp(src_r, slot)),
        PhysLoc::Fpr(dd) => words.push(enc_fmov_d_from_x(dd, src_r)),
    };

    // Store a computed FPR value `src_d` into destination `PhysLoc`
    let store_fpr = |words: &mut Vec<u32>, dst: PhysLoc, src_d: u32| match dst {
        PhysLoc::Fpr(dd) => {
            if dd != src_d {
                words.push(enc_fmov_d(dd, src_d));
            }
        }
        PhysLoc::Spill(slot) => words.push(enc_str_d_sp(src_d, slot)),
        PhysLoc::Gpr(rd) => words.push(enc_fmov_x_from_d(rd, src_d)),
    };

    // Parallel-copy-safe Phi move emission supporting arbitrary GPR + FPR + Spill locations!
    let emit_phi_moves = |words: &mut Vec<u32>, from_bb: BlockId, to_bb: BlockId| -> Option<()> {
        let mut loc_moves: Vec<(PhysLoc, PhysLoc, bool)> = Vec::new();
        let mut const_int_moves: Vec<(PhysLoc, u64)> = Vec::new();
        let mut const_fp_moves: Vec<(PhysLoc, u64)> = Vec::new();

        for phi in &ssa.blocks[to_bb].phis {
            let Some(&dst) = loc_of.get(&phi.id) else {
                continue;
            };
            let is_fp = phi.ty == SsaType::F64;
            if let Some(&(_, src_v)) = phi.incoming.iter().find(|(p, _)| *p == from_bb) {
                if let Some(&c) = const_ints.get(&src_v) {
                    const_int_moves.push((dst, c as u64));
                } else if let Some(&b) = const_bools.get(&src_v) {
                    const_int_moves.push((dst, u64::from(b)));
                } else if let Some(&bits) = const_floats.get(&src_v) {
                    const_fp_moves.push((dst, bits));
                } else {
                    let src_loc = *loc_of.get(&src_v)?;
                    if src_loc != dst {
                        loc_moves.push((dst, src_loc, is_fp));
                    }
                }
            }
        }

        let copy_loc = |words: &mut Vec<u32>, dst: PhysLoc, src: PhysLoc, is_fp: bool| {
            if is_fp {
                match (dst, src) {
                    (PhysLoc::Fpr(dd), PhysLoc::Fpr(ds)) => words.push(enc_fmov_d(dd, ds)),
                    (PhysLoc::Fpr(dd), PhysLoc::Spill(sl)) => words.push(enc_ldr_d_sp(dd, sl)),
                    (PhysLoc::Spill(sl), PhysLoc::Fpr(ds)) => words.push(enc_str_d_sp(ds, sl)),
                    (PhysLoc::Spill(dl), PhysLoc::Spill(sl)) => {
                        words.push(enc_ldr_d_sp(5, sl));
                        words.push(enc_str_d_sp(5, dl));
                    }
                    _ => {}
                }
            } else {
                match (dst, src) {
                    (PhysLoc::Gpr(rd), PhysLoc::Gpr(rs)) => words.push(enc_mov_reg(rd, rs)),
                    (PhysLoc::Gpr(rd), PhysLoc::Spill(sl)) => words.push(enc_ldr_x_sp(rd, sl)),
                    (PhysLoc::Spill(sl), PhysLoc::Gpr(rs)) => words.push(enc_str_x_sp(rs, sl)),
                    (PhysLoc::Spill(dl), PhysLoc::Spill(sl)) => {
                        words.push(enc_ldr_x_sp(15, sl));
                        words.push(enc_str_x_sp(15, dl));
                    }
                    _ => {}
                }
            }
        };

        while !loc_moves.is_empty() {
            if let Some(idx) = loc_moves
                .iter()
                .position(|(d, _, _)| !loc_moves.iter().any(|(_, s, _)| s == d))
            {
                let (d, s, is_fp) = loc_moves.remove(idx);
                copy_loc(words, d, s, is_fp);
            } else {
                // Break parallel cycle via X16 (int) or D6 (fp)!
                let (_, s0, is_fp) = loc_moves[0];
                let tmp = if is_fp {
                    PhysLoc::Fpr(6)
                } else {
                    PhysLoc::Gpr(16)
                };
                copy_loc(words, tmp, s0, is_fp);
                for (_, s, _) in &mut loc_moves {
                    if *s == s0 {
                        *s = tmp;
                    }
                }
            }
        }
        for (dst, c) in const_int_moves {
            match dst {
                PhysLoc::Gpr(rd) => emit_imm64_reg(words, rd, c),
                PhysLoc::Spill(sl) => {
                    emit_imm64_reg(words, 15, c);
                    words.push(enc_str_x_sp(15, sl));
                }
                PhysLoc::Fpr(dd) => {
                    emit_imm64_reg(words, 15, c);
                    words.push(enc_fmov_d_from_x(dd, 15));
                }
            }
        }
        for (dst, bits) in const_fp_moves {
            emit_imm64_reg(words, 15, bits);
            match dst {
                PhysLoc::Fpr(dd) => words.push(enc_fmov_d_from_x(dd, 15)),
                PhysLoc::Spill(sl) => words.push(enc_str_x_sp(15, sl)),
                PhysLoc::Gpr(rd) => words.push(enc_mov_reg(rd, 15)),
            }
        }
        Some(())
    };

    // Helper: emit a fused compare (`CMP`, `TST #1`, or `FCMP`) and return its branch/select condition code.
    let emit_fused_cmp = |words: &mut Vec<u32>, cond: ValueId| -> Option<u32> {
        let Some(SsaInst {
            op: SsaOp::BinOp { op, lhs, rhs },
            ..
        }) = inst_by_id.get(&cond)
        else {
            return None;
        };
        if val_types.get(lhs) == Some(&SsaType::F64) || val_types.get(rhs) == Some(&SsaType::F64) {
            let dn = mat_fpr(words, *lhs, 5, 15)?;
            let dm = mat_fpr(words, *rhs, 6, 16)?;
            words.push(enc_fcmp(dn, dm));
            return cond_for_fcmp(*op);
        }
        // Peephole: `Eq/Ne(BitAnd(x, 1), 0)` -> single-instruction `TST X_x, #1`!
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            let maybe_mask = if const_ints.get(rhs) == Some(&0) {
                Some(*lhs)
            } else if const_ints.get(lhs) == Some(&0) {
                Some(*rhs)
            } else {
                None
            };
            if let Some(m) = maybe_mask
                && fused_cmps.contains(&m)
                && let Some(SsaInst {
                    op:
                        SsaOp::BinOp {
                            op: BinOp::BitAnd,
                            lhs: ml,
                            rhs: mr,
                        },
                    ..
                }) = inst_by_id.get(&m)
            {
                let x_val = if const_ints.get(mr) == Some(&1) {
                    Some(*ml)
                } else if const_ints.get(ml) == Some(&1) {
                    Some(*mr)
                } else {
                    None
                };
                if let Some(xv) = x_val {
                    let rx = mat_gpr(words, xv, 15)?;
                    words.push(enc_tst_imm1(rx));
                    return Some(if *op == BinOp::Eq { COND_EQ } else { COND_NE });
                }
            }
        }
        let is_signed =
            val_types.get(lhs) == Some(&SsaType::I64) || val_types.get(rhs) == Some(&SsaType::I64);
        let cc = cond_for_cmp(*op, is_signed)?;
        if let Some(&c) = const_ints.get(rhs)
            && (0..4096).contains(&c)
        {
            let rn = mat_gpr(words, *lhs, 15)?;
            words.push(enc_cmp_imm(rn, c as u32));
            return Some(cc);
        }
        let rn = mat_gpr(words, *lhs, 15)?;
        let rm = mat_gpr(words, *rhs, 16)?;
        words.push(enc_cmp_reg(rn, rm));
        Some(cc)
    };

    // Set the flags for a `bool` and return the condition code that means `true`.
    let emit_test = |words: &mut Vec<u32>, cond: ValueId| -> Option<u32> {
        if fused_cmps.contains(&cond) {
            return emit_fused_cmp(words, cond);
        }
        let rc = mat_gpr(words, cond, 17)?;
        words.push(enc_cmp_imm(rc, 0));
        Some(COND_NE)
    };

    // Emit a single SSA instruction (GPR or FPR, register or spilled!)
    // Cold OOB traps `(bhs_site, trap_sym, rv, ri, opt_rval)` are deferred out-of-line after `RET`
    // so hot Vec loops stay 100% straight-line with zero cold code polluting I-cache!
    type ColdOobTrap = (usize, &'static str, u32, u32, Option<u32>);
    let mut cold_oobs: Vec<ColdOobTrap> = Vec::new();
    let mut cold_pushes = Vec::new();
    let emit_rt_call = |words: &mut Vec<u32>,
                        ext_call_patches: &mut Vec<(usize, String)>,
                        sym: &str|
     -> Option<bool> {
        if obj_reloc {
            ext_call_patches.push((words.len(), sym.to_string()));
            words.push(0x9400_0000); // BL <reloc>
            Some(sym == "axiom_vec_sum_f64")
        } else {
            let (addr, ret_fp) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym)?;
            emit_imm64_reg(words, 16, addr);
            words.push(enc_blr(16));
            Some(ret_fp)
        }
    };
    let mut emit_inst = |words: &mut Vec<u32>,
                         call_patches: &mut Vec<(usize, String)>,
                         ext_call_patches: &mut Vec<(usize, String)>,
                         cold_oobs: &mut Vec<ColdOobTrap>,
                         inst: &SsaInst|
     -> Option<()> {
        if fused_cmps.contains(&inst.id)
            || matches!(
                inst.op,
                SsaOp::Param(_, _)
                    | SsaOp::ConstInt(_)
                    | SsaOp::ConstFloat(_)
                    | SsaOp::ConstBool(_)
            )
        {
            return Some(());
        }
        let dst_opt = loc_of.get(&inst.id).copied();
        match &inst.op {
            SsaOp::Copy(src) => {
                if let Some(dst) = dst_opt {
                    if inst.ty == SsaType::F64 {
                        let d_target = match dst {
                            PhysLoc::Fpr(d) => d,
                            _ => 5,
                        };
                        let ds = mat_fpr(words, *src, d_target, 15)?;
                        store_fpr(words, dst, ds);
                    } else {
                        let r_target = match dst {
                            PhysLoc::Gpr(r) => r,
                            _ => 15,
                        };
                        let rs = mat_gpr(words, *src, r_target)?;
                        store_gpr(words, dst, rs);
                    }
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let dst = dst_opt?;
                if inst.ty == SsaType::F64 || val_types.get(val) == Some(&SsaType::F64) {
                    f64_ops += 1;
                    let ds = mat_fpr(words, *val, 5, 15)?;
                    let dd = match dst {
                        PhysLoc::Fpr(d) => d,
                        _ => 7,
                    };
                    match op {
                        UnaryOp::Neg => words.push(enc_fneg(dd, ds)),
                        UnaryOp::Not => return None,
                    }
                    store_fpr(words, dst, dd);
                } else {
                    let rs = mat_gpr(words, *val, 15)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => 15,
                    };
                    match op {
                        UnaryOp::Neg => words.push(enc_sub_reg(rd, 31, rs)),
                        UnaryOp::Not => {
                            words.push(enc_cmp_imm(rs, 0));
                            words.push(enc_cset(rd, COND_EQ));
                        }
                    }
                    store_gpr(words, dst, rd);
                }
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let dst = dst_opt?;
                let is_fp = val_types.get(lhs) == Some(&SsaType::F64)
                    || val_types.get(rhs) == Some(&SsaType::F64)
                    || inst.ty == SsaType::F64;

                if is_fp {
                    f64_ops += 1;
                    let dn = mat_fpr(words, *lhs, 5, 15)?;
                    let dm = mat_fpr(words, *rhs, 6, 16)?;
                    match op {
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                            let dd = match dst {
                                PhysLoc::Fpr(d) => d,
                                _ => 7,
                            };
                            match op {
                                BinOp::Add => words.push(enc_fadd(dd, dn, dm)),
                                BinOp::Sub => words.push(enc_fsub(dd, dn, dm)),
                                BinOp::Mul => words.push(enc_fmul(dd, dn, dm)),
                                BinOp::Div => words.push(enc_fdiv(dd, dn, dm)),
                                _ => unreachable!(),
                            }
                            store_fpr(words, dst, dd);
                        }
                        _ => {
                            let cond = cond_for_fcmp(*op)?;
                            let rd = match dst {
                                PhysLoc::Gpr(r) => r,
                                _ => 15,
                            };
                            words.push(enc_fcmp(dn, dm));
                            words.push(enc_cset(rd, cond));
                            store_gpr(words, dst, rd);
                        }
                    }
                    return Some(());
                }

                let rd = match dst {
                    PhysLoc::Gpr(r) => r,
                    _ => 15,
                };
                let is_signed = val_types.get(lhs) == Some(&SsaType::I64)
                    || val_types.get(rhs) == Some(&SsaType::I64);
                let rc = const_ints.get(rhs).copied();
                let lc = const_ints.get(lhs).copied();

                if super::integer::needs_check(*op, rc) {
                    let rn = mat_gpr(words, *lhs, 15)?;
                    let rm = mat_gpr(words, *rhs, 16)?;
                    checked_binop(words, call_patches, *op, is_signed, [rd, rn, rm]);
                    store_gpr(words, dst, rd);
                    return Some(());
                }
                if let Some(c) = rc {
                    if matches!(op, BinOp::Add | BinOp::WrapAdd) && (0..4096).contains(&c) {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        words.push(enc_add_imm(rd, rn, c as u32));
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                    if matches!(op, BinOp::Sub | BinOp::WrapSub) && (0..4096).contains(&c) {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        words.push(enc_sub_imm(rd, rn, c as u32));
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                    if matches!(op, BinOp::Mul | BinOp::WrapMul)
                        && c > 0
                        && (c as u64).is_power_of_two()
                    {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        let sh = (c as u64).trailing_zeros();
                        if sh == 0 {
                            if rd != rn {
                                words.push(enc_mov_reg(rd, rn));
                            }
                        } else {
                            words.push(enc_lsl_imm(rd, rn, sh));
                        }
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                    if *op == BinOp::WrapMul && (c as u64).wrapping_sub(1).is_power_of_two() {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        let sh = (c as u64 - 1).trailing_zeros();
                        words.push(enc_add_reg_lsl(rd, rn, rn, sh));
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                    if matches!(op, BinOp::Div | BinOp::Mod) && !is_signed {
                        let d = c as u64;
                        let rn = mat_gpr(words, *lhs, 15)?;
                        if d.is_power_of_two() {
                            let bits = d.trailing_zeros();
                            if *op == BinOp::Mod && bits != 0 {
                                // UBFX Xd, Xn, #0, #bits
                                words.push(0xd340_0000 | ((bits - 1) << 10) | (rn << 5) | rd);
                            } else if *op == BinOp::Mod {
                                words.push(enc_mov_reg(rd, 31));
                            } else if bits != 0 {
                                words.push(enc_lsr_imm(rd, rn, bits));
                            } else if rd != rn {
                                words.push(enc_mov_reg(rd, rn));
                            }
                        } else {
                            let magic = super::integer::Reciprocal::new(d);
                            let rm = division_operand(words, magic.multiplier);
                            words.push(0x9bc0_7c11 | (rm << 16) | (rn << 5)); // UMULH X17, Xn, Xm
                            if magic.correct {
                                words.push(enc_sub_reg(16, rn, 17));
                                words.push(0x8b50_0631); // ADD X17, X17, X16, LSR #1
                            }
                            if *op == BinOp::Mod {
                                words.push(enc_lsr_imm(17, 17, magic.shift));
                                let divisor = division_operand(words, d);
                                words.push(enc_msub(rd, 17, divisor, rn));
                            } else {
                                words.push(enc_lsr_imm(rd, 17, magic.shift));
                            }
                        }
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                    if *op == BinOp::Shl && (1..64).contains(&c) {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        words.push(enc_lsl_imm(rd, rn, c as u32));
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                    if *op == BinOp::Shr && !is_signed && (1..64).contains(&c) {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        words.push(enc_lsr_imm(rd, rn, c as u32));
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
                }
                if let Some(c) = lc
                    && matches!(op, BinOp::Add | BinOp::WrapAdd)
                    && (0..4096).contains(&c)
                {
                    let rm = mat_gpr(words, *rhs, 15)?;
                    words.push(enc_add_imm(rd, rm, c as u32));
                    store_gpr(words, dst, rd);
                    return Some(());
                }

                let rn = mat_gpr(words, *lhs, 15)?;
                let rm = mat_gpr(words, *rhs, 16)?;
                match op {
                    BinOp::Add | BinOp::WrapAdd => words.push(enc_add_reg(rd, rn, rm)),
                    BinOp::Sub | BinOp::WrapSub => words.push(enc_sub_reg(rd, rn, rm)),
                    BinOp::Mul | BinOp::WrapMul => words.push(enc_mul(rd, rn, rm)),
                    BinOp::Div => {
                        if is_signed {
                            words.push(enc_sdiv(rd, rn, rm));
                        } else {
                            words.push(enc_udiv(rd, rn, rm));
                        }
                    }
                    BinOp::Mod => {
                        if is_signed {
                            words.push(enc_sdiv(17, rn, rm));
                        } else {
                            words.push(enc_udiv(17, rn, rm));
                        }
                        words.push(enc_msub(rd, 17, rm, rn));
                    }
                    BinOp::BitAnd | BinOp::And => words.push(enc_and_reg(rd, rn, rm)),
                    BinOp::BitOr | BinOp::Or => words.push(enc_orr_reg(rd, rn, rm)),
                    BinOp::BitXor => words.push(enc_eor_reg(rd, rn, rm)),
                    BinOp::Shl => words.push(enc_lslv(rd, rn, rm)),
                    BinOp::Shr => {
                        if is_signed {
                            words.push(enc_asrv(rd, rn, rm));
                        } else {
                            words.push(enc_lsrv(rd, rn, rm));
                        }
                    }
                    _ => {
                        let cond = cond_for_cmp(*op, is_signed)?;
                        words.push(enc_cmp_reg(rn, rm));
                        words.push(enc_cset(rd, cond));
                    }
                }
                store_gpr(words, dst, rd);
            }
            SsaOp::RuntimeCall { callee, args }
                if callee == "axiom_strbuf_len" && args.len() == 1 =>
            {
                let rsb = mat_gpr(words, args[0].1, 15)?;
                words.push(0xd280_0000); // MOVZ X0, #0
                let j_null = words.len();
                words.push(0); // CBZ rsb, .done
                words.push(enc_ldr_x_uoff(0, rsb, 1)); // X0 = sb->len
                let done = words.len();
                words[j_null] = enc_cbz(rsb, j_null, done);
                if let Some(dst) = dst_opt {
                    store_gpr(words, dst, 0);
                }
            }
            SsaOp::RuntimeCall { callee, args }
                if callee == "axiom_strbuf_push_u64" && args.len() == 2 =>
            {
                let rsb = mat_gpr(words, args[0].1, 15)?;
                if rsb != 15 {
                    words.push(enc_mov_reg(15, rsb));
                }
                let rv = mat_gpr(words, args[1].1, 16)?;
                if rv != 16 {
                    words.push(enc_mov_reg(16, rv));
                }
                let j_null = words.len();
                words.push(0);
                words.push(enc_ldr_x_uoff(14, 15, 1)); // X14 = len
                words.push(enc_ldr_x_uoff(13, 15, 2)); // X13 = cap
                words.push(enc_sub_reg(12, 13, 14)); // avail
                words.push(enc_cmp_imm(12, 24));
                let j_slow = words.len();
                words.push(0); // B.LO .slow
                words.push(0xd100_83ff); // SUB SP, SP, #32
                words.push(0x9100_63eb); // ADD X11, SP, #24 (pos)
                words.push(enc_mov_reg(10, 11)); // X10 = end
                words.push(enc_mov_reg(9, 16)); // X9 = cur
                words.push(0xd280_0148); // MOVZ X8, #10
                let dig_top = words.len();
                words.push(enc_udiv(7, 9, 8)); // X7 = q
                words.push(enc_msub(6, 7, 8, 9)); // X6 = r
                words.push(enc_add_imm(6, 6, 48));
                words.push(0x381f_fd66); // STRB W6, [X11, #-1]!
                words.push(enc_mov_reg(9, 7));
                let back_dig = words.len();
                words.push(enc_cbnz(9, back_dig, dig_top));
                words.push(enc_ldr_x_uoff(7, 15, 0)); // X7 = data
                words.push(enc_add_reg(6, 7, 14)); // X6 = dst
                let cp_top = words.len();
                words.push(0x3840_1565); // LDRB W5, [X11], #1
                words.push(0x3800_14c5); // STRB W5, [X6], #1
                words.push(enc_cmp_reg(11, 10));
                let back_cp = words.len();
                words.push(enc_b_cond(back_cp, cp_top, COND_CC));
                words.push(0x3900_00df); // STRB WZR, [X6]
                words.push(enc_sub_reg(14, 6, 7));
                words.push(enc_str_x_uoff(14, 15, 1));
                words.push(0x9100_83ff); // ADD SP, SP, #32
                let j_done = words.len();
                words.push(0);
                let slow_pos = words.len();
                words.push(enc_mov_reg(0, 15));
                words.push(enc_mov_reg(1, 16));
                emit_rt_call(words, ext_call_patches, "axiom_strbuf_push_u64")?;
                let done = words.len();
                words[j_null] = enc_cbz(15, j_null, done);
                words[j_slow] = enc_b_cond(j_slow, slow_pos, COND_CC);
                words[j_done] = enc_b(j_done, done);
            }
            SsaOp::RuntimeCall { callee, args }
                if callee == "axiom_strbuf_push_byte" && args.len() == 2 =>
            {
                let rsb = mat_gpr(words, args[0].1, 15)?;
                if rsb != 15 {
                    words.push(enc_mov_reg(15, rsb));
                }
                let rb = mat_gpr(words, args[1].1, 1)?;
                if rb != 1 {
                    words.push(enc_mov_reg(1, rb));
                }
                let j_null = words.len();
                words.push(0); // CBZ X15, .done
                words.push(enc_ldr_x_uoff(16, 15, 1)); // X16 = len
                words.push(enc_ldr_x_uoff(17, 15, 2)); // X17 = cap
                words.push(enc_add_imm(2, 16, 1)); // X2 = len + 1
                words.push(enc_cmp_reg(2, 17)); // len + 1 < cap?
                let j_slow = words.len();
                words.push(0); // B.HS .slow
                words.push(enc_ldr_x_uoff(17, 15, 0)); // X17 = data
                words.push(enc_add_reg(17, 17, 16)); // data + len
                words.push(0x3900_0221); // STRB W1, [X17]
                words.push(0x3900_063f); // STRB WZR, [X17, #1]
                words.push(enc_str_x_uoff(2, 15, 1)); // sb->len = len + 1
                let j_done = words.len();
                words.push(0); // B .done
                let slow_pos = words.len();
                words[j_slow] = enc_b_cond(j_slow, slow_pos, COND_CS);
                words.push(enc_mov_reg(0, 15));
                emit_rt_call(words, ext_call_patches, "axiom_strbuf_push_byte")?;
                let done = words.len();
                words[j_null] = enc_cbz(15, j_null, done);
                words[j_done] = enc_b(j_done, done);
            }
            SsaOp::RuntimeCall { callee, args } if callee == "axiom_map_at" && args.len() == 2 => {
                for (rd, (_, value)) in args.iter().enumerate() {
                    let rd = rd as u32;
                    let src = mat_gpr(words, *value, rd)?;
                    if src != rd {
                        words.push(enc_mov_reg(rd, src));
                    }
                }
                let hit = map_probe(words);
                emit_rt_call(words, ext_call_patches, callee)?;
                map_hit(words, hit);
                if let Some(dst) = dst_opt {
                    store_gpr(words, dst, 0);
                }
            }
            SsaOp::RuntimeCall { callee, args } | SsaOp::Call { callee, args, .. } => {
                // X0..X7 are outside both allocation pools. Keeping SP fixed also
                // lets later arguments reload spills directly from the current frame.
                for (i, (_, av)) in args.iter().enumerate() {
                    let dst = i as u32;
                    if val_types.get(av) == Some(&SsaType::F64) {
                        let d = mat_fpr(words, *av, 5, dst)?;
                        words.push(enc_fmov_x_from_d(dst, d));
                    } else {
                        let src = mat_gpr(words, *av, dst)?;
                        if src != dst {
                            words.push(enc_mov_reg(dst, src));
                        }
                    }
                }
                if matches!(inst.op, SsaOp::RuntimeCall { .. }) {
                    emit_rt_call(words, ext_call_patches, callee)?;
                    if inst.ty == SsaType::Bool {
                        words.push(0x9240_0000);
                    } // AND X0, X0, #1 (C int8_t)
                } else {
                    let bl_site = words.len();
                    call_patches.push((bl_site, callee.clone()));
                    words.push(0x9400_0000); // BL placeholder
                }
                if let Some(dst) = dst_opt {
                    if inst.ty == SsaType::F64 {
                        match dst {
                            PhysLoc::Fpr(dd) => words.push(enc_fmov_d_from_x(dd, 0)),
                            PhysLoc::Spill(sl) => words.push(enc_str_x_sp(0, sl)),
                            PhysLoc::Gpr(rd) => {
                                if rd != 0 {
                                    words.push(enc_mov_reg(rd, 0));
                                }
                            }
                        }
                    } else {
                        store_gpr(words, dst, 0);
                    }
                }
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                if let Some(dst) = dst_opt {
                    // Emit comparison FIRST: `emit_fused_cmp` uses scratch regs `X15`/`X16`/`D5`/`D6`,
                    // while `mat_gpr`/`mat_fpr` never modify NZCV flags!
                    let cc = emit_test(words, *cond)?;
                    if inst.ty == SsaType::F64 {
                        f64_ops += 1;
                        let dt = mat_fpr(words, *then_val, 5, 15)?;
                        let de = mat_fpr(words, *else_val, 6, 16)?;
                        let dd = match dst {
                            PhysLoc::Fpr(d) => d,
                            _ => 7,
                        };
                        words.push(enc_fcsel(dd, dt, de, cc));
                        store_fpr(words, dst, dd);
                    } else {
                        let rt = if const_ints.get(then_val) == Some(&0) {
                            31
                        } else {
                            mat_gpr(words, *then_val, 15)?
                        };
                        let re = if const_ints.get(else_val) == Some(&0) {
                            31
                        } else {
                            mat_gpr(words, *else_val, 16)?
                        };
                        let rd = match dst {
                            PhysLoc::Gpr(r) => r,
                            _ => 15,
                        };
                        words.push(enc_csel(rd, rt, re, cc));
                        store_gpr(words, dst, rd);
                    }
                }
            }
            SsaOp::IntToBool(v) => {
                if let Some(dst) = dst_opt {
                    let rn = mat_gpr(words, *v, 15)?;
                    words.push(enc_cmp_imm(rn, 0));
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => 15,
                    };
                    words.push(enc_cset(rd, COND_NE));
                    store_gpr(words, dst, rd);
                }
            }
            SsaOp::Load { ptr, .. } => {
                if let Some(dst) = dst_opt {
                    let rn = mat_gpr(words, *ptr, 15)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => 15,
                    };
                    words.push(enc_ldr_x_uoff(rd, rn, 0));
                    store_gpr(words, dst, rd);
                }
            }
            SsaOp::Store { ptr, val } => {
                let rn = mat_gpr(words, *ptr, 15)?;
                let rs = if val_types.get(val) == Some(&SsaType::F64) {
                    let d = mat_fpr(words, *val, 5, 0)?;
                    words.push(enc_fmov_x_from_d(0, d));
                    0
                } else {
                    mat_gpr(words, *val, 0)?
                };
                words.push(enc_str_x_uoff(rs, rn, 0));
            }
            SsaOp::Assert { cond, fault } => {
                let holds = emit_test(words, *cond)?;
                words.push(enc_b_cond(0, 2, holds));
                call_patches.push((words.len(), fault.label().into()));
                words.push(0x9400_0000);
            }
            SsaOp::Crc32Byte { val } => {
                if let Some(dst) = dst_opt {
                    let rn = mat_gpr(words, *val, 15)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => 15,
                    };
                    // Hardware ARMv8 IEEE 802.3 8-bit CRC32 step in 1 single cycle!
                    words.push(enc_crc32b(rd, rn, 31)); // CRC32B Wd, Wn, WZR
                    store_gpr(words, dst, rd);
                }
            }
            SsaOp::VecLen { vec_val, .. } => {
                if let Some(dst) = dst_opt {
                    let rv = mat_gpr(words, *vec_val, 15)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => 15,
                    };
                    words.push(enc_ldr_x_uoff(rd, rv, 1)); // LDR Xd, [X_vec, #8] (AxVec.len)
                    store_gpr(words, dst, rd);
                }
            }
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked,
                ..
            } => {
                let rv = mat_gpr(words, *vec_val, 15)?;
                let ri = mat_gpr(words, *idx, 16)?;
                if !*unchecked {
                    if !obj_reloc {
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")?;
                    }
                    words.push(enc_ldr_x_uoff(17, rv, 1)); // X17 = vec->len
                    words.push(enc_cmp_reg(ri, 17)); // CMP idx, len
                    let j_oob = words.len();
                    words.push(0); // B.HS .cold_oob (NEVER taken on valid accesses!)
                    cold_oobs.push((j_oob, "axiom_vec_get", rv, ri, None));
                }
                words.push(enc_ldr_x_uoff(17, rv, 0)); // X17 = vec->data
                if let Some(dst) = dst_opt {
                    if inst.ty == SsaType::F64 {
                        words.push(enc_ldr_x_reg_lsl3(15, 17, ri));
                        match dst {
                            PhysLoc::Fpr(dd) => words.push(enc_fmov_d_from_x(dd, 15)),
                            PhysLoc::Spill(sl) => words.push(enc_str_x_sp(15, sl)),
                            PhysLoc::Gpr(rd) => {
                                if rd != 15 {
                                    words.push(enc_mov_reg(rd, 15));
                                }
                            }
                        }
                    } else {
                        let rd = match dst {
                            PhysLoc::Gpr(r) => r,
                            _ => 15,
                        };
                        words.push(enc_ldr_x_reg_lsl3(rd, 17, ri)); // LDR Xd, [X17, X_idx, LSL #3]
                        store_gpr(words, dst, rd);
                    }
                }
            }
            SsaOp::VecSet {
                vec_val,
                idx,
                val,
                unchecked,
                ..
            } => {
                let rv = mat_gpr(words, *vec_val, 15)?;
                let ri = mat_gpr(words, *idx, 16)?;
                let rval = if val_types.get(val) == Some(&SsaType::F64) {
                    let d = mat_fpr(words, *val, 5, 0)?;
                    words.push(enc_fmov_x_from_d(0, d));
                    0
                } else {
                    mat_gpr(words, *val, 0)?
                };
                if !*unchecked {
                    if !obj_reloc {
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_set")?;
                    }
                    words.push(enc_ldr_x_uoff(17, rv, 1)); // X17 = vec->len
                    words.push(enc_cmp_reg(ri, 17));
                    let j_oob = words.len();
                    words.push(0); // B.HS .cold_oob
                    cold_oobs.push((j_oob, "axiom_vec_set", rv, ri, Some(rval)));
                }
                words.push(enc_ldr_x_uoff(17, rv, 0)); // X17 = vec->data
                words.push(enc_str_x_reg_lsl3(rval, 17, ri)); // STR X_val, [X17, X_idx, LSL #3]
            }
            SsaOp::MethodCall {
                receiver_val,
                receiver_name,
                method,
                args,
                ..
            } => {
                if receiver_val.is_none()
                    && receiver_name == "Vec"
                    && matches!(method.as_str(), "new" | "new_f64")
                {
                    emit_rt_call(words, ext_call_patches, "axiom_vec_new")?;
                    if let Some(dst) = dst_opt {
                        store_gpr(words, dst, 0);
                    }
                } else if receiver_val.is_none()
                    && receiver_name == "Vec"
                    && matches!(method.as_str(), "with_capacity" | "with_capacity_f64")
                    && args.len() == 1
                {
                    let rcap = mat_gpr(words, args[0].1, 0)?;
                    if rcap != 0 {
                        words.push(enc_mov_reg(0, rcap));
                    }
                    emit_rt_call(words, ext_call_patches, "axiom_vec_with_capacity")?;
                    if let Some(dst) = dst_opt {
                        store_gpr(words, dst, 0);
                    }
                } else if let Some(v_id) = receiver_val {
                    match method.as_str() {
                        "reserve" if args.len() == 1 => {
                            let rv = mat_gpr(words, *v_id, 15)?;
                            let rcap = mat_gpr(words, args[0].1, 1)?;
                            if rv != 15 {
                                words.push(enc_mov_reg(15, rv));
                            }
                            if rcap != 1 {
                                words.push(enc_mov_reg(1, rcap));
                            }
                            words.push(enc_mov_reg(0, 15));
                            emit_rt_call(words, ext_call_patches, "axiom_vec_reserve")?;
                        }
                        "push" if args.len() == 1 => {
                            let rv = mat_gpr(words, *v_id, 15)?;
                            let av = args[0].1;
                            let rval = if val_types.get(&av) == Some(&SsaType::F64) {
                                let d = mat_fpr(words, av, 5, 16)?;
                                words.push(enc_fmov_x_from_d(1, d));
                                1
                            } else {
                                mat_gpr(words, av, 1)?
                            };
                            // Inline fast path: if len < cap { data[len++] = val; } else { axiom_vec_push }
                            words.push(enc_ldr_x_uoff(16, rv, 1)); // X16 = len
                            words.push(enc_ldr_x_uoff(17, rv, 2)); // X17 = cap
                            words.push(enc_cmp_reg(16, 17));
                            let j_slow = words.len();
                            words.push(0); // B.HS .slow
                            words.push(enc_ldr_x_uoff(17, rv, 0)); // X17 = data
                            words.push(enc_str_x_reg_lsl3(rval, 17, 16)); // data[len] = val
                            words.push(enc_add_imm(16, 16, 1)); // len + 1
                            words.push(enc_str_x_uoff(16, rv, 1)); // vec->len = len + 1
                            cold_pushes.push((j_slow, words.len(), rv, rval));
                        }
                        "__set_len" if args.len() == 1 => {
                            let rv = mat_gpr(words, *v_id, 15)?;
                            let rn = mat_gpr(words, args[0].1, 16)?;
                            words.push(enc_str_x_uoff(rn, rv, 1)); // vec->len = n
                        }
                        "push_unchecked" if args.len() == 1 => {
                            let rv = mat_gpr(words, *v_id, 15)?;
                            let av = args[0].1;
                            let rval = if val_types.get(&av) == Some(&SsaType::F64) {
                                let d = mat_fpr(words, av, 5, 16)?;
                                words.push(enc_fmov_x_from_d(1, d));
                                1
                            } else {
                                mat_gpr(words, av, 1)?
                            };
                            words.push(enc_ldr_x_uoff(16, rv, 1)); // X16 = len
                            words.push(enc_ldr_x_uoff(17, rv, 0)); // X17 = data
                            words.push(enc_str_x_reg_lsl3(rval, 17, 16)); // data[len] = val
                            words.push(enc_add_imm(16, 16, 1)); // len + 1
                            words.push(enc_str_x_uoff(16, rv, 1)); // vec->len = len + 1
                        }
                        "pop" | "sum" | "wrapping_sum" | "__drop" => {
                            let sym = match (method.as_str(), &inst.ty) {
                                ("pop", _) => "axiom_vec_pop",
                                ("sum", SsaType::F64) => "axiom_vec_sum_f64",
                                ("wrapping_sum", SsaType::U64) => "axiom_vec_sum",
                                ("__drop", _) => "axiom_vec_drop",
                                _ => return None,
                            };
                            let rv = mat_gpr(words, *v_id, 0)?;
                            if rv != 0 {
                                words.push(enc_mov_reg(0, rv));
                            }
                            let ret_fp = emit_rt_call(words, ext_call_patches, sym)?;
                            if let Some(dst) = dst_opt {
                                if ret_fp {
                                    store_fpr(words, dst, 0);
                                } else {
                                    store_gpr(words, dst, 0);
                                }
                            }
                        }
                        _ => return None,
                    }
                } else {
                    return None;
                }
            }
            _ => return None,
        }
        Some(())
    };

    // Emit basic blocks in RPO, intercepting 4×-unrollable counting loops!
    let mut bb_offsets: HashMap<BlockId, usize> = HashMap::new();
    let mut b_patches: Vec<(usize, BlockId)> = Vec::new();
    let mut bcond_patches: Vec<(usize, BlockId, u32)> = Vec::new();
    let mut cbz_patches: Vec<(usize, BlockId, u32)> = Vec::new();
    let mut cold_kernels: Vec<ColdKernel> = Vec::new();

    for (position, &bid) in rpo.iter().enumerate() {
        bb_offsets.insert(bid, words.len());

        if let Some(plan) = unroll_plans.get(&bid) {
            let prefix = conditional::plan(ssa, &ssa.blocks[bid], &val_types, &const_ints)
                .and_then(|p| {
                    let &PhysLoc::Gpr(iv) = loc_of.get(&p.iv)? else {
                        return None;
                    };
                    let &PhysLoc::Gpr(acc) = loc_of.get(&p.sum)? else {
                        return None;
                    };
                    Some((p, iv, acc))
                });
            if let Some((p, iv, acc)) = prefix {
                for (value, reg) in p.broadcasts() {
                    let from = mat_gpr(&mut words, value, 15)?;
                    words.push(conditional::dup(from, reg));
                }
                let handle = mat_gpr(&mut words, p.vec_val, 15)?;
                let limit = mat_gpr(&mut words, p.end, 16)?;
                p.emit(
                    &mut words,
                    iv,
                    acc,
                    limit,
                    conditional::Base::Handle(handle),
                );
                loops_vectorized += 1;
                loops_unrolled += 1;
                loops_data_hoisted += 1;
            } else if let Some(stride) = &plan.stride {
                if let (Some(&PhysLoc::Gpr(iv)), Some(&PhysLoc::Gpr(acc))) =
                    (loc_of.get(&plan.iv_phi), loc_of.get(&stride.acc))
                {
                    let handle = mat_gpr(&mut words, stride.vec, 15)?;
                    let limit = mat_gpr(&mut words, plan.limit_val, 16)?;
                    stride.emit(&mut words, handle, limit, iv, acc);
                    loops_data_hoisted += 1;
                    loops_unrolled += 1;
                }
            } else {
                let iv_loc = loc_of.get(&plan.iv_phi);
                if let Some(&PhysLoc::Gpr(iv_reg)) = iv_loc {
                    let const_lim = const_ints.get(&plan.limit_val).copied();
                    let lim_reg_opt = match loc_of.get(&plan.limit_val) {
                        Some(&PhysLoc::Gpr(r)) => Some(r),
                        _ => None,
                    };
                    let can_unroll = match const_lim {
                        Some(c) => c >= 4,
                        None => lim_reg_opt.is_some(),
                    };
                    let fill = super::vec_stream::pure_fill(
                        ssa,
                        plan.header,
                        &plan.body_chain,
                        &const_ints,
                        &const_floats,
                    )
                    .filter(|_| const_lim.is_none_or(|n| n >= 8));
                    let packed = super::narrow::plan(ssa, bid).and_then(|p| {
                        if p.iv != plan.iv_phi || p.limit != plan.limit_val {
                            return None;
                        }
                        let &PhysLoc::Gpr(acc) = loc_of.get(&p.acc)? else {
                            return None;
                        };
                        Some((p, acc))
                    });
                    if let Some((p, acc)) = packed {
                        let bias = mat_gpr(&mut words, p.offset, 15)?;
                        narrow::emit(&mut words, &p, iv_reg, acc, bias);
                        loops_vectorized += 1;
                        loops_unrolled += 1;
                    } else if let Some((vec, fill)) = fill {
                        let handle = mat_gpr(&mut words, vec, 15)?;
                        let limit = mat_gpr(&mut words, plan.limit_val, 16)?;
                        emit_fill(&mut words, fill, handle, iv_reg, limit);
                        loops_data_hoisted += 1;
                        loops_unrolled += 1;
                        loops_vectorized += 1;
                    } else if can_unroll {
                        // Detect 4-way split-accumulator + `LDP` hoisted-pointer Vec reduction loop:
                        // single body block, 2 header phis (iv + integer Add/WrapAdd/BitXor acc),
                        // single `VecGet(unchecked, inv_vec, iv_phi)` whose element drives an
                        // independent delta accumulated into `acc`. Uses always-free scratch `X0..X7`!
                        #[allow(clippy::type_complexity)]
                        let split_red: Option<(
                            u32,
                            u32,
                            ValueId,
                            u32,
                            ValueId,
                            ValueId,
                            ValueId,
                            bool,
                        )> = (|| {
                            if plan.body_chain.len() != 1 {
                                return None;
                            }
                            let hdr_phis = &ssa.blocks[plan.header].phis;
                            if hdr_phis.len() != 2 {
                                return None;
                            }
                            let acc_phi = hdr_phis.iter().find(|p| p.id != plan.iv_phi)?;
                            if !matches!(acc_phi.ty, SsaType::U64 | SsaType::I64) {
                                return None;
                            }
                            let &PhysLoc::Gpr(acc_reg) = loc_of.get(&acc_phi.id)? else {
                                return None;
                            };
                            let acc_next =
                                acc_phi.incoming.iter().find(|(p, _)| *p == plan.latch)?.1;
                            let iv_next = hdr_phis
                                .iter()
                                .find(|p| p.id == plan.iv_phi)?
                                .incoming
                                .iter()
                                .find(|(p, _)| *p == plan.latch)?
                                .1;
                            // Split lanes advance the index once per group and skip both
                            // recurrence instructions. Neither index is a per-lane value.
                            let uses_state = |v| {
                                v == plan.iv_phi || v == iv_next || v == acc_phi.id || v == acc_next
                            };
                            let body_insts = &ssa.blocks[plan.body_chain[0]].insts;
                            let mut vget_info: Option<(ValueId, u32, u32)> = None;
                            let mut acc_op_info: Option<(ValueId, bool)> = None;
                            for inst in body_insts {
                                if matches!(inst.op, SsaOp::VecSet { .. }) {
                                    return None;
                                }
                                if let SsaOp::VecGet {
                                    vec_val,
                                    idx,
                                    unchecked: true,
                                    ..
                                } = inst.op
                                {
                                    if idx == plan.iv_phi
                                        && matches!(inst.ty, SsaType::U64 | SsaType::I64)
                                        && vget_info.is_none()
                                    {
                                        let &PhysLoc::Gpr(vec_reg) = loc_of.get(&vec_val)? else {
                                            return None;
                                        };
                                        let &PhysLoc::Gpr(vget_reg) = loc_of.get(&inst.id)? else {
                                            return None;
                                        };
                                        // vec_val must be loop-invariant
                                        if body_insts.iter().any(|bi| bi.id == vec_val) {
                                            return None;
                                        }
                                        vget_info = Some((inst.id, vec_reg, vget_reg));
                                        continue;
                                    } else {
                                        return None;
                                    }
                                }
                                if inst.id == acc_next {
                                    if let SsaOp::BinOp { op, lhs, rhs } = inst.op {
                                        let is_xor = match op {
                                            BinOp::Add | BinOp::WrapAdd if !inst.may_overflow() => {
                                                false
                                            }
                                            BinOp::BitXor => true,
                                            _ => return None,
                                        };
                                        let delta = if lhs == acc_phi.id {
                                            rhs
                                        } else if rhs == acc_phi.id {
                                            lhs
                                        } else {
                                            return None;
                                        };
                                        if uses_state(delta) {
                                            return None;
                                        }
                                        acc_op_info = Some((delta, is_xor));
                                        continue;
                                    } else {
                                        return None;
                                    }
                                }
                                if inst.id == iv_next {
                                    continue;
                                }
                                let mut dependent = false;
                                inst.op.visit_operands(|v| dependent |= uses_state(v));
                                if dependent {
                                    return None;
                                }
                            }
                            let (vget_id, vec_reg, vget_reg) = vget_info?;
                            let (delta_val, is_xor) = acc_op_info?;
                            Some((
                                vec_reg, vget_reg, vget_id, acc_reg, acc_next, iv_next, delta_val,
                                is_xor,
                            ))
                        })();

                        // An affine pipeline does its whole NEON rounds first.
                        let kernel = split_red
                            .filter(|_| const_lim.is_none_or(|c| c >= i128::from(MIN_ELEMS)))
                            .and_then(|(vec, _, elem, acc, acc_next, iv_next, delta, is_xor)| {
                                if is_xor {
                                    return None;
                                }
                                let body = &ssa.blocks[plan.body_chain[0]].insts;
                                let vals = ReductionValues {
                                    elem,
                                    delta,
                                    acc_next,
                                    iv_next,
                                };
                                let regs = ReductionRegs {
                                    vec,
                                    iv: iv_reg,
                                    acc,
                                };
                                let affine = ssa
                                    .affine_reduction_at(bid, &const_ints, &val_types)
                                    .and_then(|r| r.kernel);
                                let kernel =
                                    match_kernel(affine, body, &vals, &const_ints, &val_types)?;
                                Some((kernel, body, vals, regs))
                            });

                        let mut j_skip1 = None;
                        if let Some(c) = const_lim {
                            emit_imm64_reg(&mut words, 17, (c - 4) as u64);
                        } else {
                            let lim_reg = lim_reg_opt.unwrap();
                            if kernel.is_some() {
                                words.push(enc_subs_imm(17, lim_reg, 4)); // X17 = limit - 4
                            } else {
                                words.push(enc_cmp_imm(lim_reg, 4));
                            }
                            j_skip1 = Some(words.len());
                            words.push(0); // B.LO .scalar_hdr
                            if kernel.is_none() {
                                words.push(enc_sub_imm(17, lim_reg, 4)); // X17 = limit - 4
                            }
                        }
                        let (j_skip2, skip2_cond);
                        let mut j_kernel = 0;
                        if kernel.is_some() {
                            // One compare and a branch that short vectors do not take. The kernel
                            // itself is after the function, away from the scalar loop.
                            words.push(enc_subs_reg(16, 17, iv_reg)); // X16 = remaining - 4
                            (j_skip2, skip2_cond) = (words.len(), COND_CC);
                            words.push(0); // B.LO .scalar_hdr
                            words.push(enc_cmp_imm(16, MIN_ELEMS - 4));
                            j_kernel = words.len();
                            words.push(0); // B.HS .kernel
                        } else {
                            words.push(enc_cmp_reg(iv_reg, 17));
                            (j_skip2, skip2_cond) = (words.len(), COND_HI);
                            words.push(0); // B.HI .scalar_hdr
                        }
                        let scalar_rounds = words.len();

                        if let Some((
                            vec_reg,
                            vget_reg,
                            vget_id,
                            acc_reg,
                            acc_next,
                            iv_next,
                            delta_val,
                            is_xor,
                        )) = split_red
                        {
                            // Hoist `X3 = vec->data + (iv << 3)` + zero split accumulators `X0, X1, X2`
                            words.push(enc_ldr_x_uoff(3, vec_reg, 0));
                            words.push(enc_add_reg_lsl(3, 3, iv_reg, 3));
                            words.push(0xd280_0000); // MOVZ X0, #0
                            words.push(0xd280_0001); // MOVZ X1, #0
                            words.push(0xd280_0002); // MOVZ X2, #0

                            let unroll_top = words.len();
                            // Load 4 elements with 2 post-increment `LDP`s into X4, X5, X6, X7
                            words.push(enc_ldp_post16(4, 5, 3));
                            words.push(enc_ldp_post16(6, 7, 3));
                            let body_insts = &ssa.blocks[plan.body_chain[0]].insts;
                            let lane_elem_regs = [4u32, 5, 6, 7];
                            let lane_acc_regs = [acc_reg, 0, 1, 2];
                            for lane in 0..4 {
                                words.push(enc_mov_reg(vget_reg, lane_elem_regs[lane]));
                                for inst in body_insts {
                                    if inst.id == vget_id
                                        || inst.id == acc_next
                                        || inst.id == iv_next
                                    {
                                        continue;
                                    }
                                    emit_inst(
                                        &mut words,
                                        &mut call_patches,
                                        &mut ext_call_patches,
                                        &mut cold_oobs,
                                        inst,
                                    )?;
                                }
                                let rd = mat_gpr(&mut words, delta_val, 15)?;
                                let la = lane_acc_regs[lane];
                                if is_xor {
                                    words.push(enc_eor_reg(la, la, rd));
                                } else {
                                    words.push(enc_add_reg(la, la, rd));
                                }
                            }
                            words.push(enc_add_imm(iv_reg, iv_reg, 4));
                            if let Some(c) = const_lim {
                                emit_imm64_reg(&mut words, 17, (c - 4) as u64);
                            } else {
                                let lim_reg = lim_reg_opt.unwrap();
                                words.push(enc_sub_imm(17, lim_reg, 4));
                            }
                            words.push(enc_cmp_reg(iv_reg, 17));
                            let back_pos = words.len();
                            words.push(enc_b_cond(back_pos, unroll_top, COND_LS));

                            // Merge split accumulators X0, X1, X2 into acc_reg!
                            if is_xor {
                                words.push(enc_eor_reg(0, 0, 1));
                                words.push(enc_eor_reg(acc_reg, acc_reg, 2));
                                words.push(enc_eor_reg(acc_reg, acc_reg, 0));
                            } else {
                                words.push(enc_add_reg(0, 0, 1));
                                words.push(enc_add_reg(acc_reg, acc_reg, 2));
                                words.push(enc_add_reg(acc_reg, acc_reg, 0));
                            }
                        } else {
                            let stream = super::vec_stream::stable_data(
                                ssa,
                                plan.header,
                                &plan.body_chain,
                                plan.iv_phi,
                            );
                            if let Some(vec) = stream {
                                loops_data_hoisted += 1;
                                let handle = mat_gpr(&mut words, vec, 15)?;
                                words.push(enc_ldr_x_uoff(3, handle, 0));
                                words.push(enc_add_reg_lsl(3, 3, iv_reg, 3));
                            }
                            let unroll_top = words.len();
                            for lane in 0..4 {
                                for &lb in &plan.body_chain {
                                    for inst in &ssa.blocks[lb].insts {
                                        if stream.is_some() {
                                            match inst.op {
                                                SsaOp::VecGet { .. } => {
                                                    if let Some(&dst) = loc_of.get(&inst.id) {
                                                        let rd = if let PhysLoc::Gpr(r) = dst {
                                                            r
                                                        } else {
                                                            15
                                                        };
                                                        words.push(enc_ldr_x_uoff(rd, 3, lane));
                                                        store_gpr(&mut words, dst, rd);
                                                    }
                                                    continue;
                                                }
                                                SsaOp::VecSet { val, .. } => {
                                                    let src = if let Some(&bits) =
                                                        const_floats.get(&val)
                                                    {
                                                        emit_imm64_reg(&mut words, 15, bits);
                                                        15
                                                    } else {
                                                        mat_gpr(&mut words, val, 15)?
                                                    };
                                                    words.push(enc_str_x_uoff(src, 3, lane));
                                                    continue;
                                                }
                                                _ => {}
                                            }
                                        }
                                        emit_inst(
                                            &mut words,
                                            &mut call_patches,
                                            &mut ext_call_patches,
                                            &mut cold_oobs,
                                            inst,
                                        )?;
                                    }
                                }
                                emit_phi_moves(&mut words, plan.latch, plan.header)?;
                            }
                            if stream.is_some() {
                                words.push(enc_add_imm(3, 3, 32));
                            }
                            if let Some(c) = const_lim {
                                emit_imm64_reg(&mut words, 17, (c - 4) as u64);
                            } else {
                                let lim_reg = lim_reg_opt.unwrap();
                                words.push(enc_sub_imm(17, lim_reg, 4));
                            }
                            words.push(enc_cmp_reg(iv_reg, 17));
                            let back_pos = words.len();
                            words.push(enc_b_cond(back_pos, unroll_top, COND_LS));
                        }

                        let scalar_hdr = words.len();
                        if let Some(s1) = j_skip1 {
                            words[s1] = enc_b_cond(s1, scalar_hdr, COND_CC);
                        }
                        words[j_skip2] = enc_b_cond(j_skip2, scalar_hdr, skip2_cond);
                        if let Some((kernel, body, vals, regs)) = kernel {
                            cold_kernels.push(ColdKernel {
                                kernel,
                                body,
                                vals,
                                regs,
                                entry: j_kernel,
                                scalar_rounds,
                                scalar_hdr,
                            });
                        }
                        loops_unrolled += 1;
                    }
                }
            }
        }

        let bb = &ssa.blocks[bid];
        for inst in &bb.insts {
            emit_inst(
                &mut words,
                &mut call_patches,
                &mut ext_call_patches,
                &mut cold_oobs,
                inst,
            )?;
        }

        // The final edge can fall through after its phi moves.
        let finish_edge = |words: &mut Vec<u32>, patches: &mut Vec<_>, target| {
            if rpo.get(position + 1) != Some(&target) {
                patches.push((words.len(), target));
                words.push(0);
            }
        };
        match bb.term {
            Terminator::Jump(target) => {
                emit_phi_moves(&mut words, bid, target)?;
                finish_edge(&mut words, &mut b_patches, target);
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let then_has_phis = ssa.blocks[then_bb]
                    .phis
                    .iter()
                    .any(|p| p.incoming.iter().any(|(pr, _)| *pr == bid));
                let else_has_phis = ssa.blocks[else_bb]
                    .phis
                    .iter()
                    .any(|p| p.incoming.iter().any(|(pr, _)| *pr == bid));
                if then_has_phis || else_has_phis {
                    let cond_code = if fused_cmps.contains(&cond) {
                        emit_fused_cmp(&mut words, cond)?
                    } else {
                        let cr = mat_gpr(&mut words, cond, 15)?;
                        words.push(enc_cmp_imm(cr, 0));
                        COND_NE
                    };
                    let j_else = words.len();
                    words.push(0);
                    emit_phi_moves(&mut words, bid, then_bb)?;
                    let j_then = words.len();
                    b_patches.push((j_then, then_bb));
                    words.push(0);
                    let else_tramp = words.len();
                    words[j_else] = enc_b_cond(j_else, else_tramp, cond_code ^ 1);
                    emit_phi_moves(&mut words, bid, else_bb)?;
                    finish_edge(&mut words, &mut b_patches, else_bb);
                } else if fused_cmps.contains(&cond) {
                    let cc = emit_fused_cmp(&mut words, cond)?;
                    let site1 = words.len();
                    bcond_patches.push((site1, then_bb, cc));
                    words.push(0);
                    finish_edge(&mut words, &mut b_patches, else_bb);
                } else {
                    let cr = mat_gpr(&mut words, cond, 15)?;
                    let site1 = words.len();
                    cbz_patches.push((site1, else_bb, cr));
                    words.push(0);
                    finish_edge(&mut words, &mut b_patches, then_bb);
                }
            }
            Terminator::Return(ret_v) => {
                if let Some(v) = ret_v {
                    if ssa.ret_ty == SsaType::F64 || val_types.get(&v) == Some(&SsaType::F64) {
                        let d = mat_fpr(&mut words, v, 5, 15)?;
                        words.push(enc_fmov_x_from_d(0, d));
                    } else {
                        let r = mat_gpr(&mut words, v, 0)?;
                        if r != 0 {
                            words.push(enc_mov_reg(0, r));
                        }
                    }
                } else {
                    emit_imm64_reg(&mut words, 0, 0);
                }
                if spill_frame > 0 {
                    words.push(enc_add_imm(31, 31, spill_frame as u32)); // ADD SP, SP, #spill_frame
                }
                for &(d1, d2) in save_fpr_pairs.iter().rev() {
                    words.push(0x6cc1_03e0 | ((d2 & 31) << 10) | (d1 & 31)); // LDP D_d1, D_d2, [SP], #16
                }
                for &(r1, r2) in save_gpr_pairs.iter().rev() {
                    words.push(0xa8c1_03e0 | ((r2 & 31) << 10) | (r1 & 31)); // LDP X_r1, X_r2, [SP], #16
                }
                words.push(0xd65f_03c0); // RET
            }
            Terminator::Unreachable => {}
        }
    }

    for cold in &cold_kernels {
        let start = words.len();
        words[cold.entry] = try_enc_b_cond(cold.entry, start, COND_CS)?;
        let (vals, regs) = (&cold.vals, &cold.regs);
        begin_rounds(&mut words, regs);
        let rounds = match &cold.kernel {
            Kernel::Affine(red) => emit_affine_reduction(&mut words, red, regs),
            Kernel::LaneSum(sum) => {
                let rounds = emit_lane_sum(&mut words, &sum.ops, |w, v| mat_gpr(w, v, 0))?;
                // Runs the map with X0 as the lane value.
                let mut map_x0 = |words: &mut Vec<u32>| -> Option<u32> {
                    for inst in cold.body {
                        if inst.id == sum.lane {
                            store_gpr(words, *loc_of.get(&inst.id)?, 0);
                        } else if ![vals.elem, vals.acc_next, vals.iv_next].contains(&inst.id)
                            && !sum.inner.contains(&inst.id)
                        {
                            emit_inst(
                                words,
                                &mut call_patches,
                                &mut ext_call_patches,
                                &mut cold_oobs,
                                inst,
                            )?;
                        }
                    }
                    mat_gpr(words, vals.delta, 15)
                };
                let of_sum = map_x0(&mut words)?;
                words.push(enc_add_reg(regs.acc, regs.acc, of_sum));
                if sum.offset {
                    emit_imm64_reg(&mut words, 0, 0);
                    let of_zero = map_x0(&mut words)?;
                    emit_offsets(&mut words, regs.acc, of_zero);
                }
                rounds
            }
        };
        end_rounds(&mut words, cold, rounds)?;
        loops_vectorized += 1;
    }

    for (site, target) in b_patches {
        let to = *bb_offsets.get(&target)?;
        let delta = (to as isize) - (site as isize);
        if !(-(1 << 25)..(1 << 25)).contains(&delta) {
            return None;
        }
        words[site] = enc_b(site, to);
    }
    for (site, target, cc) in bcond_patches {
        let to = *bb_offsets.get(&target)?;
        words[site] = try_enc_b_cond(site, to, cc)?;
    }
    for (site, target, rt) in cbz_patches {
        let to = *bb_offsets.get(&target)?;
        let delta = (to as isize) - (site as isize);
        if !(-(1 << 18)..(1 << 18)).contains(&delta) {
            return None;
        }
        words[site] = enc_cbz(rt, site, to);
    }

    // Only growth pays for a branch back to the continuation.
    for (site, resume, rv, rval) in cold_pushes {
        words[site] = try_enc_b_cond(site, words.len(), COND_CS)?;
        if rval != 1 {
            words.push(enc_mov_reg(1, rval));
        }
        if rv != 0 {
            words.push(enc_mov_reg(0, rv));
        }
        emit_rt_call(&mut words, &mut ext_call_patches, "axiom_vec_push")?;
        words.push(enc_b(words.len(), resume));
    }

    // Emit out-of-line cold Vec OOB trap stubs at the tail of the function (zero I-cache pollution!)
    for (bhs_site, oob_sym, rv, ri, opt_rval) in cold_oobs {
        let stub_pos = words.len();
        words[bhs_site] = try_enc_b_cond(bhs_site, stub_pos, COND_CS)?; // B.HS stub_pos
        if !has_calls && spill_frame == 0 {
            words.push(enc_sub_imm(31, 31, 16));
        }
        if let Some(rval) = opt_rval
            && rval != 2
        {
            words.push(enc_mov_reg(2, rval));
        }
        if ri != 1 {
            words.push(enc_mov_reg(1, ri));
        }
        if rv != 0 {
            words.push(enc_mov_reg(0, rv));
        }
        if obj_reloc {
            ext_call_patches.push((words.len(), oob_sym.to_string()));
            words.push(0x9400_0000);
        } else {
            let (oob_addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(oob_sym)?;
            emit_imm64_reg(&mut words, 17, oob_addr);
            words.push(enc_blr(17));
        }
    }

    Some(SsaArm64Code {
        words,
        call_patches,
        ext_call_patches,
        loops_unrolled,
        loops_data_hoisted,
        loops_vectorized,
        regs_allocated: loc_of.len(),
        reused_regs,
        spills_avoided,
        spills_used: next_spill_slot,
        f64_ops,
        uses_jit_rt,
    })
}

use super::integer::Fault;

/// X17 is reserved. Read the high half before MUL can overwrite an input.
pub(super) fn checked_binop(
    words: &mut Vec<u32>,
    patches: &mut Vec<(usize, String)>,
    op: BinOp,
    signed: bool,
    [rd, rn, rm]: [u32; 3],
) {
    let (success, fault) = match op {
        BinOp::Add | BinOp::Sub => {
            let add = op == BinOp::Add;
            let base = if add {
                enc_add_reg(rd, rn, rm)
            } else {
                enc_sub_reg(rd, rn, rm)
            };
            words.push(base | 0x2000_0000); // ADDS / SUBS
            if signed {
                (7, Fault::Overflow)
            }
            // VC
            else if add {
                (COND_CC, Fault::Overflow)
            } else {
                (COND_CS, Fault::Underflow)
            }
        }
        BinOp::Mul => {
            let high = if signed { 0x9b40_7c00 } else { 0x9bc0_7c00 }; // SMULH / UMULH
            words.push(high | (rm << 16) | (rn << 5) | 17);
            words.push(enc_mul(rd, rn, rm));
            if signed {
                words.push(0xeb80_fc1f | (rd << 16) | (17 << 5)); // CMP X17, Xd, ASR #63
            } else {
                words.push(enc_cmp_imm(17, 0));
            }
            (COND_EQ, Fault::Overflow)
        }
        BinOp::Div | BinOp::Mod => {
            words.push(enc_cmp_imm(rm, 0));
            (COND_NE, Fault::Zero)
        }
        _ => unreachable!(),
    };
    words.push(enc_b_cond(0, 2, success));
    patches.push((words.len(), fault.label().into()));
    words.push(0x9400_0000);
    if matches!(op, BinOp::Div | BinOp::Mod) {
        let q = if op == BinOp::Mod { 17 } else { rd };
        words.push(if signed {
            enc_sdiv(q, rn, rm)
        } else {
            enc_udiv(q, rn, rm)
        });
        if op == BinOp::Mod {
            words.push(enc_msub(rd, q, rm, rn));
        }
    }
}

pub(super) fn jit_fault_stub(words: &mut Vec<u32>, fault: Fault) {
    emit_imm64_reg(words, 0, fault as u64);
    emit_imm64_reg(
        words,
        16,
        crate::backend::jit_rt::axiom_fault as *const () as usize as u64,
    );
    words.push(enc_blr(16));
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
#[test]
fn jit_map_get_checks_the_full_key_and_reloads_after_growth() {
    use crate::codegen_arm64::{JitValue, jit_run_arm64};

    // 0 and 3704 share the tag and initial slot for a 16-entry AxMap.
    let module = crate::parser::parse_module(
        "module map_probe
        fn main() -> u64 {
            let mut m = Map<u64, u64>.new();
            m[0] = 42;
            let missing = m.get_or(3704, 0);
            m[3704] = 11;
            let collision = m.get_or(3704, 0);
            for i in 1..256 { m[i] = i + 1; }
            m[3704] = 99;
            let mut sum = missing + collision + m.get_or(3704, 0);
            for i in 0..256 { sum += m.get_or(i, 0); }
            sum + m.get_or(5000, 0)
        }",
    )
    .unwrap();
    let result = jit_run_arm64(&module).unwrap();
    assert_eq!(result.ssa_direct_fns, 1);
    assert_eq!(result.value, JitValue::U64(11 + 99 + 42 + 255 * 258 / 2));
}
