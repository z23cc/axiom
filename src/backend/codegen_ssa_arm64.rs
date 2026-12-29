//! Axiom v3.1 SSA-Direct 3-Operand Register ARM64 Machine Code Backend (`codegen_ssa_arm64.rs`).
//!
//! Compiles verified Middle-End SSA IR (`SsaFn`) DIRECTLY to AArch64 machine words —
//! completely eliminating AST expression stack traffic (`STR/LDR [SP]`):
//!   - **Poletto–Sarkar Linear-Scan Register Allocation + Stack Spilling**:
//!     - 16 GPRs (`X9..X14` leaf + `X19..X28` callee-saved) + 16 IEEE-754 FPRs (`D16..D23` leaf +
//!       `D8..D15` callee-saved) with automatic eviction of longest-lived intervals to `[X29, #off]`
//!       spill slots — supporting arbitrary 30+/50+/100+ live-variable functions with ZERO AST fallback!
//!   - **Native IEEE-754 `f64` Hardware FP Codegen**:
//!     - Direct `FADD`/`FSUB`/`FMUL`/`FDIV`/`FNEG`/`FCMP`/`FMOV` in `D8..D23`, including `f64`
//!       loop phis & 4× hardware loop unrolling, matching Axiom's raw-bit `X0..X7` JIT ABI seamlessly.
//!   - **Phi-Latch Coalescing**: accumulators update IN-PLACE with 0 back-edge `MOV` instructions.
//!   - **3-Operand Register-Direct ALU**: immediate folding, power-of-2 strength reduction,
//!     compare-branch fusion (`CMP/FCMP + B.cond`), and 4× hardware loop unrolling.

use crate::ast::{BinOp, UnaryOp};
use crate::opt::ssa::{BlockId, SsaFn, SsaInst, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeSet, HashMap};

pub struct SsaArm64Code {
    pub words: Vec<u32>,
    pub call_patches: Vec<(usize, String)>,
    pub loops_unrolled: usize,
    pub regs_allocated: usize,
    pub reused_regs: usize,
    pub spills_avoided: usize,
    pub spills_used: usize,
    pub f64_ops: usize,
    pub uses_jit_rt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum PhysLoc {
    Gpr(u32),
    Fpr(u32),
    Spill(usize),
}

// AArch64 condition codes
const COND_EQ: u32 = 0x0;
const COND_NE: u32 = 0x1;
const COND_CS: u32 = 0x2; // unsigned >=
const COND_CC: u32 = 0x3; // unsigned < (LO)
const COND_MI: u32 = 0x4; // N==1 (IEEE-754 FP <)
const COND_HI: u32 = 0x8; // unsigned >
const COND_LS: u32 = 0x9; // unsigned <= (and IEEE-754 FP <=)
const COND_GE: u32 = 0xa; // signed >= (and IEEE-754 FP >=)
const COND_LT: u32 = 0xb; // signed <
const COND_GT: u32 = 0xc; // signed > (and IEEE-754 FP >)
const COND_LE: u32 = 0xd; // signed <=

#[inline]
fn enc_mov_reg(rd: u32, rm: u32) -> u32 {
    0xaa00_03e0 | ((rm & 31) << 16) | (rd & 31)
}
#[inline]
fn enc_add_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8b00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_sub_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xcb00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_sub_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0xd100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_mul(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9b00_7c00 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_udiv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_0800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_sdiv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_0c00 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_msub(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 {
    0x9b00_8000 | ((rm & 31) << 16) | ((ra & 31) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_and_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8a00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_orr_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xaa00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_eor_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xca00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_lslv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_lsrv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2400 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_asrv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_lsl_imm(rd: u32, rn: u32, shift: u32) -> u32 {
    let immr = (64 - shift) & 63;
    let imms = 63 - shift;
    0xd340_0000 | (immr << 16) | (imms << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_lsr_imm(rd: u32, rn: u32, shift: u32) -> u32 {
    0xd340_fc00 | ((shift & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_cmp_reg(rn: u32, rm: u32) -> u32 {
    0xeb00_001f | ((rm & 31) << 16) | ((rn & 31) << 5)
}
#[inline]
fn enc_cmp_imm(rn: u32, imm12: u32) -> u32 {
    0xf100_001f | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5)
}
#[inline]
fn enc_cset(rd: u32, cond: u32) -> u32 {
    0x9a9f_07e0 | (((cond ^ 1) & 0xf) << 12) | (rd & 31)
}
#[inline]
fn enc_csel(rd: u32, rn: u32, rm: u32, cond: u32) -> u32 {
    0x9a80_0000 | ((rm & 31) << 16) | ((cond & 0xf) << 12) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_fcsel(dd: u32, dn: u32, dm: u32, cond: u32) -> u32 {
    0x1e60_0c00 | ((dm & 31) << 16) | ((cond & 0xf) << 12) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_crc32b(rd: u32, rn: u32, rm: u32) -> u32 {
    0x1ac0_4000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_b(from: usize, to: usize) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0x1400_0000 | ((off as u32) & 0x03ff_ffff)
}
#[inline]
fn enc_b_cond(from: usize, to: usize, cond: u32) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0x5400_0000 | (((off as u32) & 0x7ffff) << 5) | (cond & 0xf)
}
#[inline]
fn enc_cbz(rt: u32, from: usize, to: usize) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0xb400_0000 | (((off as u32) & 0x7ffff) << 5) | (rt & 31)
}

// Frame-pointer [X29, #slot*8] spill loads/stores (GPR & FPR)
#[inline]
fn enc_ldr_x_fp(rd: u32, slot: usize) -> u32 {
    0xf940_03a0 | (((slot as u32) & 0xfff) << 10) | (rd & 31)
}
#[inline]
fn enc_str_x_fp(rs: u32, slot: usize) -> u32 {
    0xf900_03a0 | (((slot as u32) & 0xfff) << 10) | (rs & 31)
}
#[inline]
fn enc_ldr_x_uoff(rd: u32, rn: u32, word_off: u32) -> u32 {
    0xf940_0000 | ((word_off & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_str_x_uoff(rs: u32, rn: u32, word_off: u32) -> u32 {
    0xf900_0000 | ((word_off & 0xfff) << 10) | ((rn & 31) << 5) | (rs & 31)
}
#[inline]
fn enc_ldr_x_reg_lsl3(rd: u32, rn: u32, rm: u32) -> u32 {
    0xf860_7800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
fn enc_str_x_reg_lsl3(rs: u32, rn: u32, rm: u32) -> u32 {
    0xf820_7800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rs & 31)
}
#[inline]
fn enc_blr(rn: u32) -> u32 {
    0xd63f_0000 | ((rn & 31) << 5)
}
#[inline]
fn enc_ldr_d_fp(dd: u32, slot: usize) -> u32 {
    0xfd40_03a0 | (((slot as u32) & 0xfff) << 10) | (dd & 31)
}
#[inline]
fn enc_str_d_fp(ds: u32, slot: usize) -> u32 {
    0xfd00_03a0 | (((slot as u32) & 0xfff) << 10) | (ds & 31)
}

// IEEE-754 double-precision FP instructions
#[inline]
fn enc_fmov_d(dd: u32, dn: u32) -> u32 {
    0x1e60_4000 | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fmov_d_from_x(dd: u32, xn: u32) -> u32 {
    0x9e67_0000 | ((xn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fmov_x_from_d(xd: u32, dn: u32) -> u32 {
    0x9e66_0000 | ((dn & 31) << 5) | (xd & 31)
}
#[inline]
fn enc_fadd(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_2800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fsub(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_3800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fmul(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_0800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fdiv(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_1800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fneg(dd: u32, dn: u32) -> u32 {
    0x1e61_4000 | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
fn enc_fcmp(dn: u32, dm: u32) -> u32 {
    0x1e60_2000 | ((dm & 31) << 16) | ((dn & 31) << 5)
}

fn emit_imm64_reg(words: &mut Vec<u32>, rd: u32, val: u64) {
    let signed = val as i64;
    if (-65536..0).contains(&signed) {
        let inv = (!val) as u32 & 0xffff;
        words.push(0x9280_0000 | (inv << 5) | (rd & 31)); // MOVN Xd, #inv
        return;
    }
    let h0 = (val & 0xffff) as u32;
    let h1 = ((val >> 16) & 0xffff) as u32;
    let h2 = ((val >> 32) & 0xffff) as u32;
    let h3 = ((val >> 48) & 0xffff) as u32;
    words.push(0xd280_0000 | (h0 << 5) | (rd & 31)); // MOVZ Xd, #h0
    if h1 != 0 {
        words.push(0xf2a0_0000 | (h1 << 5) | (rd & 31)); // MOVK Xd, #h1, LSL #16
    }
    if h2 != 0 {
        words.push(0xf2c0_0000 | (h2 << 5) | (rd & 31)); // MOVK Xd, #h2, LSL #32
    }
    if h3 != 0 {
        words.push(0xf2e0_0000 | (h3 << 5) | (rd & 31)); // MOVK Xd, #h3, LSL #48
    }
}

fn cond_for_cmp(op: BinOp, is_signed: bool) -> Option<u32> {
    Some(match op {
        BinOp::Eq => COND_EQ,
        BinOp::Ne => COND_NE,
        BinOp::Lt => {
            if is_signed {
                COND_LT
            } else {
                COND_CC
            }
        }
        BinOp::Le => {
            if is_signed {
                COND_LE
            } else {
                COND_LS
            }
        }
        BinOp::Gt => {
            if is_signed {
                COND_GT
            } else {
                COND_HI
            }
        }
        BinOp::Ge => {
            if is_signed {
                COND_GE
            } else {
                COND_CS
            }
        }
        _ => return None,
    })
}

fn cond_for_fcmp(op: BinOp) -> Option<u32> {
    Some(match op {
        BinOp::Eq => COND_EQ,
        BinOp::Ne => COND_NE,
        BinOp::Lt => COND_MI,
        BinOp::Le => COND_LS,
        BinOp::Gt => COND_GT,
        BinOp::Ge => COND_GE,
        _ => return None,
    })
}

fn is_scalar_ssa_ty(ty: &SsaType) -> bool {
    matches!(
        ty,
        SsaType::U64 | SsaType::I64 | SsaType::F64 | SsaType::Bool
    )
}

fn is_scalar_or_vec_ssa_ty(ty: &SsaType, allow_jit_rt: bool) -> bool {
    is_scalar_ssa_ty(ty)
        || (allow_jit_rt
            && matches!(ty, SsaType::Ptr(n) if n == "Vec" || n == "Vec<f64>" || n=="Map" || n=="Map<u64,u64>"))
}

/// Check if an `SsaFn` is eligible for SSA-Direct ARM64 emission (supports u64, i64, f64, bool, calls, & spilling!).
pub fn is_ssa_direct_arm64_eligible(ssa: &SsaFn) -> bool {
    is_ssa_direct_arm64_eligible_with_rt(ssa, false)
}

pub fn is_ssa_direct_arm64_eligible_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> bool {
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
                | SsaOp::Crc32Byte { .. } => {}
                SsaOp::RuntimeCall { args, .. } if allow_jit_rt && args.len() <= 3 => {}
                SsaOp::Call { args, .. } if args.len() <= 8 => {}
                SsaOp::VecGet { .. } | SsaOp::VecSet { .. } | SsaOp::VecLen { .. }
                    if allow_jit_rt => {}
                SsaOp::MethodCall {
                    receiver_val,
                    receiver_name,
                    method,
                    args,
                    ..
                } if allow_jit_rt => match (
                    receiver_val.is_some(),
                    receiver_name.as_str(),
                    method.as_str(),
                    args.len(),
                ) {
                    (false, "Vec", "new" | "new_f64", 0)
                    | (true, _, "push", 1)
                    | (true, _, "pop" | "sum" | "__drop", 0) => {}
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
pub fn emit_ssa_fn_arm64_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> Option<SsaArm64Code> {
    if !is_ssa_direct_arm64_eligible_with_rt(ssa, allow_jit_rt) {
        return None;
    }
    let rpo = ssa.compute_rpo();
    if rpo.is_empty() {
        return None;
    }

    let uses_jit_rt = allow_jit_rt
        && rpo.iter().any(|&b| {
            ssa.blocks[b].insts.iter().any(|i| {
                matches!(
                    i.op,
                    SsaOp::RuntimeCall { .. }
                        | SsaOp::VecGet { .. }
                        | SsaOp::VecSet { .. }
                        | SsaOp::VecLen { .. }
                        | SsaOp::MethodCall { .. }
                )
            })
        });
    let has_calls = rpo.iter().any(|&b| {
        ssa.blocks[b].insts.iter().any(|i| {
            matches!(
                i.op,
                SsaOp::RuntimeCall { .. } | SsaOp::Call { .. } | SsaOp::MethodCall { .. }
            )
        })
    });

    // Collect constants & types & use counts
    let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
    let mut const_floats: HashMap<ValueId, u64> = HashMap::new();
    let mut const_bools: HashMap<ValueId, bool> = HashMap::new();
    let mut val_types: HashMap<ValueId, SsaType> = HashMap::new();
    let mut inst_by_id: HashMap<ValueId, &SsaInst> = HashMap::new();
    let mut use_count: HashMap<ValueId, usize> = HashMap::new();

    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            val_types.insert(phi.id, phi.ty.clone());
            for &(_, v) in &phi.incoming {
                *use_count.entry(v).or_insert(0) += 1;
            }
        }
        for inst in &bb.insts {
            val_types.insert(inst.id, inst.ty.clone());
            inst_by_id.insert(inst.id, inst);
            match inst.op {
                SsaOp::ConstInt(c) => {
                    const_ints.insert(inst.id, c);
                }
                SsaOp::ConstFloat(fv) => {
                    const_floats.insert(inst.id, fv.to_bits());
                }
                SsaOp::ConstBool(b) => {
                    const_bools.insert(inst.id, b);
                }
                _ => {}
            }
            for op in inst.op.operands() {
                *use_count.entry(op).or_insert(0) += 1;
            }
        }
        match bb.term {
            Terminator::Branch { cond, .. } => {
                *use_count.entry(cond).or_insert(0) += 1;
            }
            Terminator::Return(Some(v)) => {
                *use_count.entry(v).or_insert(0) += 1;
            }
            _ => {}
        }
    }

    let is_const = |vid: ValueId| -> bool {
        const_ints.contains_key(&vid)
            || const_floats.contains_key(&vid)
            || const_bools.contains_key(&vid)
    };

    // Identify fused comparisons (`cond = Cmp(a, b)` used ONLY by its own block's `Branch`)
    let mut fused_cmps: BTreeSet<ValueId> = BTreeSet::new();
    for &bid in &rpo {
        if let Terminator::Branch { cond, .. } = ssa.blocks[bid].term {
            if use_count.get(&cond).copied().unwrap_or(0) == 1 {
                if let Some(inst) = ssa.blocks[bid].insts.iter().find(|i| i.id == cond) {
                    if let SsaOp::BinOp { op, .. } = inst.op {
                        if matches!(
                            op,
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        ) {
                            fused_cmps.insert(cond);
                        }
                    }
                }
            }
        }
    }

    // Compute linear instruction positions & live intervals across RPO + natural loops!
    let mut block_start: HashMap<BlockId, usize> = HashMap::new();
    let mut block_end: HashMap<BlockId, usize> = HashMap::new();
    let mut intervals: HashMap<ValueId, (usize, usize)> = HashMap::new();
    let mut pos = 0usize;

    for &bid in &rpo {
        block_start.insert(bid, pos);
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            intervals.insert(phi.id, (pos, pos));
        }
        pos += 1;
        for inst in &bb.insts {
            if !is_const(inst.id) && !fused_cmps.contains(&inst.id) && inst.ty != SsaType::Unit {
                intervals.insert(inst.id, (pos, pos));
            }
            for op in inst.op.operands() {
                if let Some(iv) = intervals.get_mut(&op) {
                    iv.1 = iv.1.max(pos);
                }
            }
            pos += 1;
        }
        match bb.term {
            Terminator::Branch { cond, .. } => {
                if fused_cmps.contains(&cond) {
                    if let Some(ci) = inst_by_id.get(&cond) {
                        for op in ci.op.operands() {
                            if let Some(iv) = intervals.get_mut(&op) {
                                iv.1 = iv.1.max(pos);
                            }
                        }
                    }
                } else if let Some(iv) = intervals.get_mut(&cond) {
                    iv.1 = iv.1.max(pos);
                }
            }
            Terminator::Return(Some(v)) => {
                if let Some(iv) = intervals.get_mut(&v) {
                    iv.1 = iv.1.max(pos);
                }
            }
            _ => {}
        }
        block_end.insert(bid, pos);
        pos += 1;
    }

    // Extend live ranges across Phi incoming edges & natural loop bodies!
    let loops = ssa.detect_natural_loops();
    for &bid in &rpo {
        for phi in &ssa.blocks[bid].phis {
            for &(pred, val) in &phi.incoming {
                if let Some(&pend) = block_end.get(&pred) {
                    if let Some(iv) = intervals.get_mut(&val) {
                        iv.1 = iv.1.max(pend);
                    }
                }
            }
        }
    }
    for (_pre, header, lbody) in &loops {
        let Some(&h_start) = block_start.get(header) else {
            continue;
        };
        let max_end = lbody
            .iter()
            .filter_map(|b| block_end.get(b).copied())
            .max()
            .unwrap_or(h_start);
        for iv in intervals.values_mut() {
            if iv.0 <= h_start && iv.1 >= h_start {
                iv.1 = iv.1.max(max_end);
            }
        }
    }

    // Pre-compute Phi-Latch Coalescing candidates (same type, no later use in loop)
    let mut phi_coalesce_target: HashMap<ValueId, ValueId> = HashMap::new();
    for (_pre, header, lbody) in &loops {
        for phi in &ssa.blocks[*header].phis {
            for &(pred, src_v) in &phi.incoming {
                if lbody.contains(&pred) && src_v != phi.id && !is_const(src_v) {
                    if let Some(&(src_def_pos, _)) = intervals.get(&src_v) {
                        let used_after = lbody.iter().any(|&lb| {
                            let bs = block_start.get(&lb).copied().unwrap_or(0);
                            let be = block_end.get(&lb).copied().unwrap_or(bs);
                            let in_inst =
                                ssa.blocks[lb].insts.iter().enumerate().any(|(ii, inst)| {
                                    let ipos = bs + 1 + ii;
                                    ipos > src_def_pos && inst.op.operands().contains(&phi.id)
                                });
                            let in_term = be > src_def_pos
                                && match ssa.blocks[lb].term {
                                    Terminator::Branch { cond, .. } => cond == phi.id,
                                    Terminator::Return(Some(rv)) => rv == phi.id,
                                    _ => false,
                                };
                            in_inst || in_term
                        });
                        let cross_phi_read = ssa.blocks[*header].phis.iter().any(|op| {
                            op.id != phi.id
                                && op.incoming.iter().any(|&(p, v)| p == pred && v == phi.id)
                        });
                        if !used_after && !cross_phi_read {
                            phi_coalesce_target.insert(src_v, phi.id);
                        }
                    }
                }
            }
        }
    }

    // Separate Poletto–Sarkar Linear-Scan Allocation with Spilling for GPRs & FPRs!
    let gpr_pool: Vec<u32> = if has_calls {
        vec![19, 20, 21, 22, 23, 24, 25, 26, 27, 28]
    } else {
        vec![
            9, 10, 11, 12, 13, 14, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
        ]
    };
    let fpr_pool: Vec<u32> = if has_calls {
        vec![8, 9, 10, 11, 12, 13, 14, 15]
    } else {
        vec![16, 17, 18, 19, 20, 21, 22, 23, 8, 9, 10, 11, 12, 13, 14, 15]
    };

    let mut loc_of: HashMap<ValueId, PhysLoc> = HashMap::new();
    let mut used_callee_gpr: BTreeSet<u32> = BTreeSet::new();
    let mut used_callee_fpr: BTreeSet<u32> = BTreeSet::new();
    let mut next_spill_slot = 0usize;

    let mut sorted_gpr: Vec<(ValueId, usize, usize)> = Vec::new();
    let mut sorted_fpr: Vec<(ValueId, usize, usize)> = Vec::new();
    for (&vid, &(s, e)) in &intervals {
        if val_types.get(&vid) == Some(&SsaType::F64) {
            sorted_fpr.push((vid, s, e));
        } else {
            sorted_gpr.push((vid, s, e));
        }
    }
    // `intervals` iterates in random order; the id breaks ties so equal input gives equal code.
    sorted_gpr.sort_by_key(|&(vid, s, e)| (s, e, vid));
    sorted_fpr.sort_by_key(|&(vid, s, e)| (s, e, vid));

    // Allocate GPRs with longest-end eviction spilling!
    {
        let mut active: Vec<(usize, u32, ValueId)> = Vec::new();
        let mut free_regs: Vec<u32> = gpr_pool.iter().rev().copied().collect();
        for (vid, start, end) in sorted_gpr {
            active.retain(|&(aend, areg, _)| {
                if aend < start {
                    free_regs.push(areg);
                    false
                } else {
                    true
                }
            });
            if let Some(&phi_id) = phi_coalesce_target.get(&vid) {
                if let Some(&PhysLoc::Gpr(phi_reg)) = loc_of.get(&phi_id) {
                    loc_of.insert(vid, PhysLoc::Gpr(phi_reg));
                    continue;
                }
            }
            if let Some(reg) = free_regs.pop() {
                if reg >= 19 {
                    used_callee_gpr.insert(reg);
                }
                loc_of.insert(vid, PhysLoc::Gpr(reg));
                active.push((end, reg, vid));
            } else {
                // Evict the active interval with the furthest end point (Poletto-Sarkar!)
                let spill_idx = active
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, &(aend, _, _))| aend)
                    .map(|(i, _)| i);
                if let Some(si) = spill_idx {
                    if active[si].0 > end {
                        let (_ev_end, ev_reg, ev_vid) = active.remove(si);
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(ev_vid, PhysLoc::Spill(slot));
                        // If any phi-coalesced latch was sharing `ev_vid`'s reg, move it to `slot` too
                        for (&latch_v, &target_phi) in &phi_coalesce_target {
                            if target_phi == ev_vid
                                && loc_of.get(&latch_v) == Some(&PhysLoc::Gpr(ev_reg))
                            {
                                loc_of.insert(latch_v, PhysLoc::Spill(slot));
                            }
                        }
                        loc_of.insert(vid, PhysLoc::Gpr(ev_reg));
                        active.push((end, ev_reg, vid));
                    } else {
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(vid, PhysLoc::Spill(slot));
                    }
                } else {
                    let slot = next_spill_slot;
                    next_spill_slot += 1;
                    loc_of.insert(vid, PhysLoc::Spill(slot));
                }
            }
        }
    }

    // Allocate FPRs (`f64`) with longest-end eviction spilling!
    {
        let mut active: Vec<(usize, u32, ValueId)> = Vec::new();
        let mut free_regs: Vec<u32> = fpr_pool.iter().rev().copied().collect();
        for (vid, start, end) in sorted_fpr {
            active.retain(|&(aend, areg, _)| {
                if aend < start {
                    free_regs.push(areg);
                    false
                } else {
                    true
                }
            });
            if let Some(&phi_id) = phi_coalesce_target.get(&vid) {
                if let Some(&PhysLoc::Fpr(phi_reg)) = loc_of.get(&phi_id) {
                    loc_of.insert(vid, PhysLoc::Fpr(phi_reg));
                    continue;
                }
            }
            if let Some(reg) = free_regs.pop() {
                if (8..=15).contains(&reg) {
                    used_callee_fpr.insert(reg);
                }
                loc_of.insert(vid, PhysLoc::Fpr(reg));
                active.push((end, reg, vid));
            } else {
                let spill_idx = active
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, &(aend, _, _))| aend)
                    .map(|(i, _)| i);
                if let Some(si) = spill_idx {
                    if active[si].0 > end {
                        let (_ev_end, ev_reg, ev_vid) = active.remove(si);
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(ev_vid, PhysLoc::Spill(slot));
                        for (&latch_v, &target_phi) in &phi_coalesce_target {
                            if target_phi == ev_vid
                                && loc_of.get(&latch_v) == Some(&PhysLoc::Fpr(ev_reg))
                            {
                                loc_of.insert(latch_v, PhysLoc::Spill(slot));
                            }
                        }
                        loc_of.insert(vid, PhysLoc::Fpr(ev_reg));
                        active.push((end, ev_reg, vid));
                    } else {
                        let slot = next_spill_slot;
                        next_spill_slot += 1;
                        loc_of.insert(vid, PhysLoc::Spill(slot));
                    }
                } else {
                    let slot = next_spill_slot;
                    next_spill_slot += 1;
                    loc_of.insert(vid, PhysLoc::Spill(slot));
                }
            }
        }
    }

    let spill_frame = (next_spill_slot * 8).div_ceil(16) * 16;
    if spill_frame > 4080 {
        return None;
    }

    let total_intervals = intervals.len();
    let unique_phys_regs: BTreeSet<PhysLoc> = loc_of
        .values()
        .copied()
        .filter(|l| !matches!(l, PhysLoc::Spill(_)))
        .collect();
    let reused_regs = total_intervals.saturating_sub(unique_phys_regs.len() + next_spill_slot);
    let spills_avoided = total_intervals.saturating_sub(8 + next_spill_slot);

    let unroll_plan = detect_unrollable_loop(
        ssa,
        &loops,
        &inst_by_id,
        &const_ints,
        &val_types,
        &fused_cmps,
    );

    let mut words: Vec<u32> = Vec::with_capacity(160);
    let mut call_patches: Vec<(usize, String)> = Vec::new();
    let mut loops_unrolled = 0usize;
    let mut f64_ops = 0usize;

    // Save frame pointer (whenever calls OR spills exist!) + callee-saved GPR & FPR pairs!
    let save_gpr_pairs: Vec<(u32, u32)> = {
        let mut pairs = Vec::new();
        if has_calls || spill_frame > 0 {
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
        words.push(enc_add_imm(29, 31, 0)); // MOV X29, SP (stable frame base for spills!)
    }

    // Copy parameters (Axiom JIT ABI passes u64/i64/bool AND raw f64 bits in X0..X7!)
    for &(_, ref pty, pid) in &ssa.params {
        if let Some(&loc) = loc_of.get(&pid) {
            if let Some(SsaInst {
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
                        words.push(enc_str_x_fp(arg_x, slot));
                    }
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
                words.push(enc_ldr_x_fp(scratch, slot));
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
                    words.push(enc_ldr_d_fp(dscratch, slot));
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
        PhysLoc::Spill(slot) => words.push(enc_str_x_fp(src_r, slot)),
        PhysLoc::Fpr(dd) => words.push(enc_fmov_d_from_x(dd, src_r)),
    };

    // Store a computed FPR value `src_d` into destination `PhysLoc`
    let store_fpr = |words: &mut Vec<u32>, dst: PhysLoc, src_d: u32| match dst {
        PhysLoc::Fpr(dd) => {
            if dd != src_d {
                words.push(enc_fmov_d(dd, src_d));
            }
        }
        PhysLoc::Spill(slot) => words.push(enc_str_d_fp(src_d, slot)),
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
                    (PhysLoc::Fpr(dd), PhysLoc::Spill(sl)) => words.push(enc_ldr_d_fp(dd, sl)),
                    (PhysLoc::Spill(sl), PhysLoc::Fpr(ds)) => words.push(enc_str_d_fp(ds, sl)),
                    (PhysLoc::Spill(dl), PhysLoc::Spill(sl)) => {
                        words.push(enc_ldr_d_fp(5, sl));
                        words.push(enc_str_d_fp(5, dl));
                    }
                    _ => {}
                }
            } else {
                match (dst, src) {
                    (PhysLoc::Gpr(rd), PhysLoc::Gpr(rs)) => words.push(enc_mov_reg(rd, rs)),
                    (PhysLoc::Gpr(rd), PhysLoc::Spill(sl)) => words.push(enc_ldr_x_fp(rd, sl)),
                    (PhysLoc::Spill(sl), PhysLoc::Gpr(rs)) => words.push(enc_str_x_fp(rs, sl)),
                    (PhysLoc::Spill(dl), PhysLoc::Spill(sl)) => {
                        words.push(enc_ldr_x_fp(15, sl));
                        words.push(enc_str_x_fp(15, dl));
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
                    words.push(enc_str_x_fp(15, sl));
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
                PhysLoc::Spill(sl) => words.push(enc_str_x_fp(15, sl)),
                PhysLoc::Gpr(rd) => words.push(enc_mov_reg(rd, 15)),
            }
        }
        Some(())
    };

    // Emit a single SSA instruction (GPR or FPR, register or spilled!)
    // Cold OOB traps `(bhs_site, trap_addr, rv, ri, opt_rval)` are deferred out-of-line after `RET`
    // so hot Vec loops stay 100% straight-line with zero cold code polluting I-cache!
    type ColdOobTrap = (usize, u64, u32, u32, Option<u32>);
    let mut cold_oobs: Vec<ColdOobTrap> = Vec::new();
    let mut emit_inst = |words: &mut Vec<u32>,
                         call_patches: &mut Vec<(usize, String)>,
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
                    if *op == BinOp::Div && !is_signed && c > 0 && (c as u64).is_power_of_two() {
                        let rn = mat_gpr(words, *lhs, 15)?;
                        let sh = (c as u64).trailing_zeros();
                        if sh == 0 {
                            if rd != rn {
                                words.push(enc_mov_reg(rd, rn));
                            }
                        } else {
                            words.push(enc_lsr_imm(rd, rn, sh));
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
                if let Some(c) = lc {
                    if matches!(op, BinOp::Add | BinOp::WrapAdd) && (0..4096).contains(&c) {
                        let rm = mat_gpr(words, *rhs, 15)?;
                        words.push(enc_add_imm(rd, rm, c as u32));
                        store_gpr(words, dst, rd);
                        return Some(());
                    }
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
            SsaOp::RuntimeCall { callee, args } | SsaOp::Call { callee, args, .. } => {
                // Stage all args (u64/i64/bool & f64 raw bits) via stack push/pop into X0..X7!
                for (_, av) in args {
                    let r = if val_types.get(av) == Some(&SsaType::F64) {
                        let d = mat_fpr(words, *av, 5, 15)?;
                        words.push(enc_fmov_x_from_d(15, d));
                        15
                    } else {
                        mat_gpr(words, *av, 15)?
                    };
                    words.push(0xf81f_0fe0 | (r & 31)); // STR X_r, [SP, #-16]!
                }
                for ai in (0..args.len()).rev() {
                    words.push(0xf841_07e0 | (ai as u32)); // LDR X_ai, [SP], #16
                }
                if matches!(inst.op, SsaOp::RuntimeCall { .. }) {
                    let (addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)?;
                    emit_imm64_reg(words, 16, addr);
                    words.push(enc_blr(16));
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
                            PhysLoc::Spill(sl) => words.push(enc_str_x_fp(0, sl)),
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
                    let rc = mat_gpr(words, *cond, 17)?;
                    if inst.ty == SsaType::F64 {
                        f64_ops += 1;
                        let dt = mat_fpr(words, *then_val, 5, 15)?;
                        let de = mat_fpr(words, *else_val, 6, 16)?;
                        let dd = match dst {
                            PhysLoc::Fpr(d) => d,
                            _ => 7,
                        };
                        words.push(enc_cmp_imm(rc, 0));
                        words.push(enc_fcsel(dd, dt, de, COND_NE));
                        store_fpr(words, dst, dd);
                    } else {
                        let rt = mat_gpr(words, *then_val, 15)?;
                        let re = mat_gpr(words, *else_val, 16)?;
                        let rd = match dst {
                            PhysLoc::Gpr(r) => r,
                            _ => 15,
                        };
                        words.push(enc_cmp_imm(rc, 0));
                        words.push(enc_csel(rd, rt, re, COND_NE));
                        store_gpr(words, dst, rd);
                    }
                }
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
                    let (oob_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")?;
                    words.push(enc_ldr_x_uoff(17, rv, 1)); // X17 = vec->len
                    words.push(enc_cmp_reg(ri, 17)); // CMP idx, len
                    let j_oob = words.len();
                    words.push(0); // B.HS .cold_oob (NEVER taken on valid accesses!)
                    cold_oobs.push((j_oob, oob_addr, rv, ri, None));
                }
                words.push(enc_ldr_x_uoff(17, rv, 0)); // X17 = vec->data
                if let Some(dst) = dst_opt {
                    if inst.ty == SsaType::F64 {
                        words.push(enc_ldr_x_reg_lsl3(15, 17, ri));
                        match dst {
                            PhysLoc::Fpr(dd) => words.push(enc_fmov_d_from_x(dd, 15)),
                            PhysLoc::Spill(sl) => words.push(enc_str_x_fp(15, sl)),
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
                    let d = mat_fpr(words, *val, 5, 14)?;
                    words.push(enc_fmov_x_from_d(0, d));
                    0
                } else {
                    mat_gpr(words, *val, 0)?
                };
                if !*unchecked {
                    let (oob_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_set")?;
                    words.push(enc_ldr_x_uoff(17, rv, 1)); // X17 = vec->len
                    words.push(enc_cmp_reg(ri, 17));
                    let j_oob = words.len();
                    words.push(0); // B.HS .cold_oob
                    cold_oobs.push((j_oob, oob_addr, rv, ri, Some(rval)));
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
                    let (addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_new")?;
                    emit_imm64_reg(words, 16, addr);
                    words.push(enc_blr(16));
                    if let Some(dst) = dst_opt {
                        store_gpr(words, dst, 0);
                    }
                } else if let Some(v_id) = receiver_val {
                    match method.as_str() {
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
                            let (push_addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(
                                "axiom_vec_push",
                            )?;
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
                            let j_done = words.len();
                            words.push(0); // B .done
                            let slow_pos = words.len();
                            words[j_slow] = enc_b_cond(j_slow, slow_pos, COND_CS);
                            if rval != 1 {
                                words.push(enc_mov_reg(1, rval));
                            }
                            if rv != 0 {
                                words.push(enc_mov_reg(0, rv));
                            }
                            emit_imm64_reg(words, 16, push_addr);
                            words.push(enc_blr(16));
                            let done_pos = words.len();
                            words[j_done] = enc_b(j_done, done_pos);
                        }
                        "pop" | "sum" | "__drop" => {
                            let sym = match (method.as_str(), &inst.ty) {
                                ("pop", _) => "axiom_vec_pop",
                                ("sum", SsaType::F64) => "axiom_vec_sum_f64",
                                ("sum", _) => "axiom_vec_sum",
                                ("__drop", _) => "axiom_vec_drop",
                                _ => return None,
                            };
                            let (addr, ret_fp) =
                                crate::backend::jit_rt::lookup_jit_runtime_symbol(sym)?;
                            let rv = mat_gpr(words, *v_id, 0)?;
                            if rv != 0 {
                                words.push(enc_mov_reg(0, rv));
                            }
                            emit_imm64_reg(words, 16, addr);
                            words.push(enc_blr(16));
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

    // Helper: emit a fused compare (`CMP` or `FCMP`) and return its branch condition code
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
        let is_signed =
            val_types.get(lhs) == Some(&SsaType::I64) || val_types.get(rhs) == Some(&SsaType::I64);
        let cc = cond_for_cmp(*op, is_signed)?;
        if let Some(&c) = const_ints.get(rhs) {
            if (0..4096).contains(&c) {
                let rn = mat_gpr(words, *lhs, 15)?;
                words.push(enc_cmp_imm(rn, c as u32));
                return Some(cc);
            }
        }
        let rn = mat_gpr(words, *lhs, 15)?;
        let rm = mat_gpr(words, *rhs, 16)?;
        words.push(enc_cmp_reg(rn, rm));
        Some(cc)
    };

    // Emit basic blocks in RPO, intercepting 4×-unrollable counting loops!
    let mut bb_offsets: HashMap<BlockId, usize> = HashMap::new();
    let mut b_patches: Vec<(usize, BlockId)> = Vec::new();
    let mut bcond_patches: Vec<(usize, BlockId, u32)> = Vec::new();
    let mut cbz_patches: Vec<(usize, BlockId, u32)> = Vec::new();

    for &bid in &rpo {
        bb_offsets.insert(bid, words.len());

        if let Some(ref plan) = unroll_plan {
            if plan.header == bid {
                if let Some(&PhysLoc::Gpr(iv_reg)) = loc_of.get(&plan.iv_phi) {
                    let const_lim = const_ints.get(&plan.limit_val).copied();
                    let lim_reg_opt = match loc_of.get(&plan.limit_val) {
                        Some(&PhysLoc::Gpr(r)) => Some(r),
                        _ => None,
                    };
                    let can_unroll = match const_lim {
                        Some(c) => c >= 4,
                        None => lim_reg_opt.is_some(),
                    };
                    if can_unroll {
                        let mut j_skip1 = None;
                        if let Some(c) = const_lim {
                            emit_imm64_reg(&mut words, 17, (c - 4) as u64);
                        } else {
                            let lim_reg = lim_reg_opt.unwrap();
                            words.push(enc_cmp_imm(lim_reg, 4));
                            j_skip1 = Some(words.len());
                            words.push(0); // B.LO .scalar_hdr
                            words.push(enc_sub_imm(17, lim_reg, 4)); // X17 = limit - 4
                        }
                        words.push(enc_cmp_reg(iv_reg, 17));
                        let j_skip2 = words.len();
                        words.push(0); // B.HI .scalar_hdr

                        let unroll_top = words.len();
                        for _copy in 0..4 {
                            for &lb in &plan.body_chain {
                                for inst in &ssa.blocks[lb].insts {
                                    emit_inst(&mut words, &mut call_patches, &mut cold_oobs, inst)?;
                                }
                            }
                            emit_phi_moves(&mut words, plan.latch, plan.header)?;
                        }
                        if plan.uses_mod || spill_frame > 0 {
                            if let Some(c) = const_lim {
                                emit_imm64_reg(&mut words, 17, (c - 4) as u64);
                            } else {
                                let lim_reg = lim_reg_opt.unwrap();
                                words.push(enc_sub_imm(17, lim_reg, 4));
                            }
                        }
                        words.push(enc_cmp_reg(iv_reg, 17));
                        let back_pos = words.len();
                        words.push(enc_b_cond(back_pos, unroll_top, COND_LS));

                        let scalar_hdr = words.len();
                        if let Some(s1) = j_skip1 {
                            words[s1] = enc_b_cond(s1, scalar_hdr, COND_CC);
                        }
                        words[j_skip2] = enc_b_cond(j_skip2, scalar_hdr, COND_HI);
                        loops_unrolled += 1;
                    }
                }
            }
        }

        let bb = &ssa.blocks[bid];
        for inst in &bb.insts {
            emit_inst(&mut words, &mut call_patches, &mut cold_oobs, inst)?;
        }

        match bb.term {
            Terminator::Jump(target) => {
                emit_phi_moves(&mut words, bid, target)?;
                let site = words.len();
                b_patches.push((site, target));
                words.push(0);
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
                    let j_e = words.len();
                    b_patches.push((j_e, else_bb));
                    words.push(0);
                } else if fused_cmps.contains(&cond) {
                    let cc = emit_fused_cmp(&mut words, cond)?;
                    let site1 = words.len();
                    bcond_patches.push((site1, then_bb, cc));
                    words.push(0);
                    let site2 = words.len();
                    b_patches.push((site2, else_bb));
                    words.push(0);
                } else {
                    let cr = mat_gpr(&mut words, cond, 15)?;
                    let site1 = words.len();
                    cbz_patches.push((site1, else_bb, cr));
                    words.push(0);
                    let site2 = words.len();
                    b_patches.push((site2, then_bb));
                    words.push(0);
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
        let delta = (to as isize) - (site as isize);
        if !(-(1 << 18)..(1 << 18)).contains(&delta) {
            return None;
        }
        words[site] = enc_b_cond(site, to, cc);
    }
    for (site, target, rt) in cbz_patches {
        let to = *bb_offsets.get(&target)?;
        let delta = (to as isize) - (site as isize);
        if !(-(1 << 18)..(1 << 18)).contains(&delta) {
            return None;
        }
        words[site] = enc_cbz(rt, site, to);
    }

    // Emit out-of-line cold Vec OOB trap stubs at the tail of the function (zero I-cache pollution!)
    for (bhs_site, oob_addr, rv, ri, opt_rval) in cold_oobs {
        let stub_pos = words.len();
        let delta = (stub_pos as isize) - (bhs_site as isize);
        if !(-(1 << 18)..(1 << 18)).contains(&delta) {
            return None;
        }
        words[bhs_site] = enc_b_cond(bhs_site, stub_pos, COND_CS); // B.HS stub_pos
        if !has_calls && spill_frame == 0 {
            words.push(enc_sub_imm(31, 31, 16));
        }
        if let Some(rval) = opt_rval {
            if rval != 2 {
                words.push(enc_mov_reg(2, rval));
            }
        }
        if ri != 1 {
            words.push(enc_mov_reg(1, ri));
        }
        if rv != 0 {
            words.push(enc_mov_reg(0, rv));
        }
        emit_imm64_reg(&mut words, 17, oob_addr);
        words.push(enc_blr(17));
    }

    Some(SsaArm64Code {
        words,
        call_patches,
        loops_unrolled,
        regs_allocated: loc_of.len(),
        reused_regs,
        spills_avoided,
        spills_used: next_spill_slot,
        f64_ops,
        uses_jit_rt,
    })
}

struct UnrollPlan {
    header: BlockId,
    latch: BlockId,
    body_chain: Vec<BlockId>,
    iv_phi: ValueId,
    limit_val: ValueId,
    uses_mod: bool,
}

fn detect_unrollable_loop(
    ssa: &SsaFn,
    loops: &[(BlockId, BlockId, BTreeSet<BlockId>)],
    inst_by_id: &HashMap<ValueId, &SsaInst>,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
    fused_cmps: &BTreeSet<ValueId>,
) -> Option<UnrollPlan> {
    for (_pre, header, lbody) in loops {
        let Terminator::Branch {
            cond,
            then_bb,
            else_bb,
        } = ssa.blocks[*header].term
        else {
            continue;
        };
        if !fused_cmps.contains(&cond) || !lbody.contains(&then_bb) || lbody.contains(&else_bb) {
            continue;
        }
        if ssa.blocks[*header].insts.len() != 1 {
            continue;
        }
        let Some(SsaInst {
            op:
                SsaOp::BinOp {
                    op: BinOp::Lt,
                    lhs: iv_phi,
                    rhs: limit_val,
                },
            ..
        }) = inst_by_id.get(&cond)
        else {
            continue;
        };
        if val_types.get(iv_phi) != Some(&SsaType::U64)
            || val_types.get(limit_val) != Some(&SsaType::U64)
        {
            continue;
        }
        let lim_in_loop = lbody.iter().any(|&b| {
            ssa.blocks[b].phis.iter().any(|p| p.id == *limit_val)
                || ssa.blocks[b].insts.iter().any(|i| i.id == *limit_val)
        });
        if lim_in_loop {
            continue;
        }
        let mut chain = Vec::new();
        let mut cur = then_bb;
        let mut ok = true;
        let mut total_insts = 0usize;
        let mut uses_mod = false;
        while cur != *header {
            if !lbody.contains(&cur) || chain.contains(&cur) || !ssa.blocks[cur].phis.is_empty() {
                ok = false;
                break;
            }
            for inst in &ssa.blocks[cur].insts {
                if matches!(
                    inst.op,
                    SsaOp::RuntimeCall { .. } | SsaOp::Call { .. } | SsaOp::MethodCall { .. }
                ) {
                    ok = false;
                    break;
                }
                if matches!(
                    inst.op,
                    SsaOp::BinOp { op: BinOp::Mod, .. }
                        | SsaOp::VecGet { .. }
                        | SsaOp::VecSet { .. }
                        | SsaOp::VecLen { .. }
                        | SsaOp::Select { .. }
                ) {
                    uses_mod = true;
                }
                total_insts += 1;
            }
            if !ok || total_insts > 24 {
                ok = false;
                break;
            }
            chain.push(cur);
            match ssa.blocks[cur].term {
                Terminator::Jump(next) => cur = next,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || chain.is_empty() {
            continue;
        }
        let latch = *chain.last().unwrap();
        let step_is_one = ssa.blocks[*header].phis.iter().any(|phi| {
            if phi.id != *iv_phi {
                return false;
            }
            if let Some(&(_, next_v)) = phi.incoming.iter().find(|(p, _)| *p == latch) {
                if let Some(SsaInst {
                    op:
                        SsaOp::BinOp {
                            op: BinOp::Add | BinOp::WrapAdd,
                            lhs: a,
                            rhs: b,
                        },
                    ..
                }) = inst_by_id.get(&next_v)
                {
                    return (*a == *iv_phi && const_ints.get(b) == Some(&1))
                        || (*b == *iv_phi && const_ints.get(a) == Some(&1));
                }
            }
            false
        });
        if !step_is_one {
            continue;
        }
        return Some(UnrollPlan {
            header: *header,
            latch,
            body_chain: chain,
            iv_phi: *iv_phi,
            limit_val: *limit_val,
            uses_mod,
        });
    }
    None
}
