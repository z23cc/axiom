//! Axiom v3.1 SSA-Direct Register-Allocated x86_64 Machine Code Backend (`codegen_ssa_x86_64.rs`).
//!
//! Compiles verified Middle-End SSA IR (`SsaFn`) DIRECTLY to System V AMD64 machine bytes:
//!   - **Poletto–Sarkar Linear-Scan Register Allocation + Stack Spilling**:
//!     - 9 GPRs (`R8..R11` leaf + `RBX, R12..R15` callee-saved) + 8 SSE2 `f64` FPRs (`XMM8..XMM15`
//!       in leaf fns) with automatic eviction to `[RBP + disp32]` stack spill slots — supporting
//!       arbitrary 30+/50+/100+ live-variable functions with ZERO AST fallback!
//!   - **Native SSE2 IEEE-754 `f64` Codegen**:
//!     - Direct `ADDSD`/`SUBSD`/`MULSD`/`DIVSD`/`XORPD`/`UCOMISD`/`MOVSD`/`MOVQ` in `XMM8..XMM15`,
//!       including `f64` loop phis & 4× hardware loop unrolling.
//!   - **3-Operand `LEA` Add**, strength reduction, Phi-Latch Coalescing, compare-branch fusion,
//!     and 4× hardware loop unrolling!

use crate::ast::{BinOp, UnaryOp};
use crate::opt::ssa::{BlockId, SsaFn, SsaInst, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeSet, HashMap};

pub struct SsaX86Code {
    pub bytes: Vec<u8>,
    pub call_patches: Vec<(usize, String)>, // rel32 offset inside `bytes`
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
    Gpr(u8),
    Fpr(u8),
    Spill(usize),
}

// x86_64 GP register codes
const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
const RSP: u8 = 4;
const RBP: u8 = 5;
const RSI: u8 = 6;
const RDI: u8 = 7;
const R8: u8 = 8;
const R9: u8 = 9;
const R10: u8 = 10;
const R11: u8 = 11;
const R12: u8 = 12;
const R13: u8 = 13;
const R14: u8 = 14;
const R15: u8 = 15;

// x86_64 condition codes (for Jcc / SETcc)
const CC_B: u8 = 0x2; // unsigned <
const CC_AE: u8 = 0x3; // unsigned >=
const CC_E: u8 = 0x4; // ==
const CC_NE: u8 = 0x5; // !=
const CC_BE: u8 = 0x6; // unsigned <=
const CC_A: u8 = 0x7; // unsigned >
const CC_L: u8 = 0xc; // signed <
const CC_GE: u8 = 0xd; // signed >=
const CC_LE: u8 = 0xe; // signed <=
const CC_G: u8 = 0xf; // signed >

#[inline]
fn rex(w: bool, r: u8, x: u8, b: u8) -> u8 {
    0x40 | (if w { 8 } else { 0 }) | (((r >> 3) & 1) << 2) | (((x >> 3) & 1) << 1) | ((b >> 3) & 1)
}
#[inline]
fn modrm(m: u8, reg: u8, rm: u8) -> u8 {
    ((m & 3) << 6) | ((reg & 7) << 3) | (rm & 7)
}

fn emit_push(code: &mut Vec<u8>, r: u8) {
    if r >= 8 {
        code.push(0x41);
    }
    code.push(0x50 | (r & 7));
}
fn emit_pop(code: &mut Vec<u8>, r: u8) {
    if r >= 8 {
        code.push(0x41);
    }
    code.push(0x58 | (r & 7));
}
fn emit_mov_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    if dst == src {
        return;
    }
    code.push(rex(true, src, 0, dst));
    code.push(0x89);
    code.push(modrm(3, src, dst));
}
fn emit_mov_ri64(code: &mut Vec<u8>, dst: u8, val: u64) {
    if val == 0 {
        if dst >= 8 {
            code.push(rex(false, dst, 0, dst));
        }
        code.push(0x31);
        code.push(modrm(3, dst, dst));
    } else if val <= 0xffff_ffff {
        if dst >= 8 {
            code.push(0x41);
        }
        code.push(0xb8 | (dst & 7));
        code.extend_from_slice(&(val as u32).to_le_bytes());
    } else {
        code.push(rex(true, 0, 0, dst));
        code.push(0xb8 | (dst & 7));
        code.extend_from_slice(&val.to_le_bytes());
    }
}
fn emit_alu_rr(code: &mut Vec<u8>, op: u8, dst: u8, src: u8) {
    code.push(rex(true, src, 0, dst));
    code.push(op);
    code.push(modrm(3, src, dst));
}
fn emit_alu_ri32(code: &mut Vec<u8>, ext: u8, dst: u8, imm: i32) {
    code.push(rex(true, 0, 0, dst));
    if (-128..=127).contains(&imm) {
        code.push(0x83);
        code.push(modrm(3, ext, dst));
        code.push(imm as i8 as u8);
    } else {
        code.push(0x81);
        code.push(modrm(3, ext, dst));
        code.extend_from_slice(&imm.to_le_bytes());
    }
}
fn emit_imul_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    code.push(rex(true, dst, 0, src));
    code.push(0x0f);
    code.push(0xaf);
    code.push(modrm(3, dst, src));
}
fn emit_lea_add(code: &mut Vec<u8>, dst: u8, a: u8, b: u8) {
    let (base, idx) = if (b & 7) == 4 || (a & 7) == 5 {
        (b, a)
    } else {
        (a, b)
    };
    if (idx & 7) == 4 {
        emit_mov_rr(code, dst, a);
        emit_alu_rr(code, 0x01, dst, b);
        return;
    }
    code.push(rex(true, dst, idx, base));
    code.push(0x8d);
    if (base & 7) == 5 {
        code.push(modrm(1, dst, 4));
        code.push(((idx & 7) << 3) | (base & 7));
        code.push(0);
    } else {
        code.push(modrm(0, dst, 4));
        code.push(((idx & 7) << 3) | (base & 7));
    }
}
fn emit_sh_imm(code: &mut Vec<u8>, ext: u8, dst: u8, imm: u8) {
    code.push(rex(true, 0, 0, dst));
    code.push(0xc1);
    code.push(modrm(3, ext, dst));
    code.push(imm & 63);
}
fn emit_sh_cl(code: &mut Vec<u8>, ext: u8, dst: u8) {
    code.push(rex(true, 0, 0, dst));
    code.push(0xd3);
    code.push(modrm(3, ext, dst));
}
fn emit_cmp_rr(code: &mut Vec<u8>, a: u8, b: u8) {
    code.push(rex(true, b, 0, a));
    code.push(0x39);
    code.push(modrm(3, b, a));
}
fn emit_cmp_ri32(code: &mut Vec<u8>, a: u8, imm: i32) {
    emit_alu_ri32(code, 7, a, imm);
}
fn emit_setcc(code: &mut Vec<u8>, dst: u8, cc: u8) {
    if dst >= 4 {
        code.push(rex(false, 0, 0, dst));
    }
    code.push(0x0f);
    code.push(0x90 | (cc & 0xf));
    code.push(modrm(3, 0, dst));
    code.push(rex(true, dst, 0, dst));
    code.push(0x0f);
    code.push(0xb6);
    code.push(modrm(3, dst, dst));
}
fn emit_cmovcc(code: &mut Vec<u8>, dst: u8, src: u8, cc: u8) {
    code.push(rex(true, dst, 0, src));
    code.push(0x0f);
    code.push(0x40 | (cc & 0xf));
    code.push(modrm(3, dst, src));
}
fn emit_test_rr(code: &mut Vec<u8>, a: u8, b: u8) {
    code.push(rex(true, b, 0, a));
    code.push(0x85);
    code.push(modrm(3, b, a));
}

// Frame-pointer `[RBP + disp32]` spill loads/stores (GPR & SSE2 FPR)
fn emit_load_gpr_rbp(code: &mut Vec<u8>, dst: u8, disp: i32) {
    code.push(rex(true, dst, 0, RBP));
    code.push(0x8b);
    code.push(modrm(2, dst, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}
fn emit_store_gpr_rbp(code: &mut Vec<u8>, src: u8, disp: i32) {
    code.push(rex(true, src, 0, RBP));
    code.push(0x89);
    code.push(modrm(2, src, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}
fn emit_load_mem_off(code: &mut Vec<u8>, dst: u8, base: u8, disp8: i8) {
    code.push(rex(true, dst, 0, base));
    code.push(0x8b);
    if disp8 == 0 && (base & 7) != 5 {
        code.push(modrm(0, dst, base & 7));
        if (base & 7) == 4 {
            code.push(0x24);
        }
    } else {
        code.push(modrm(1, dst, base & 7));
        if (base & 7) == 4 {
            code.push(0x24);
        }
        code.push(disp8 as u8);
    }
}
fn emit_store_mem_off(code: &mut Vec<u8>, base: u8, disp8: i8, src: u8) {
    code.push(rex(true, src, 0, base));
    code.push(0x89);
    if disp8 == 0 && (base & 7) != 5 {
        code.push(modrm(0, src, base & 7));
        if (base & 7) == 4 {
            code.push(0x24);
        }
    } else {
        code.push(modrm(1, src, base & 7));
        if (base & 7) == 4 {
            code.push(0x24);
        }
        code.push(disp8 as u8);
    }
}
/// `MOV dst, [RAX + RCX*8]` (safe for any dst; base=RAX(0), idx=RCX(1))
fn emit_load_rax_rcx8(code: &mut Vec<u8>, dst: u8) {
    code.push(rex(true, dst, 0, 0));
    code.push(0x8b);
    code.push(modrm(0, dst, 4));
    code.push(0xc8);
}
/// `MOV [RAX + RCX*8], src` (safe for any src; base=RAX(0), idx=RCX(1))
fn emit_store_rax_rcx8(code: &mut Vec<u8>, src: u8) {
    code.push(rex(true, src, 0, 0));
    code.push(0x89);
    code.push(modrm(0, src, 4));
    code.push(0xc8);
}
fn emit_load_xmm_rbp(code: &mut Vec<u8>, dst: u8, disp: i32) {
    code.push(0xf2);
    if dst >= 8 {
        code.push(rex(false, dst, 0, RBP));
    }
    code.push(0x0f);
    code.push(0x10);
    code.push(modrm(2, dst, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}
fn emit_store_xmm_rbp(code: &mut Vec<u8>, src: u8, disp: i32) {
    code.push(0xf2);
    if src >= 8 {
        code.push(rex(false, src, 0, RBP));
    }
    code.push(0x0f);
    code.push(0x11);
    code.push(modrm(2, src, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}

// SSE2 IEEE-754 double-precision FP instructions
fn emit_movsd_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    if dst == src {
        return;
    }
    code.push(0xf2);
    if dst >= 8 || src >= 8 {
        code.push(rex(false, dst, 0, src));
    }
    code.push(0x0f);
    code.push(0x10);
    code.push(modrm(3, dst, src));
}
fn emit_movq_xmm_gpr(code: &mut Vec<u8>, dst_xmm: u8, src_gpr: u8) {
    code.push(0x66);
    code.push(rex(true, dst_xmm, 0, src_gpr));
    code.push(0x0f);
    code.push(0x6e);
    code.push(modrm(3, dst_xmm, src_gpr));
}
fn emit_movq_gpr_xmm(code: &mut Vec<u8>, dst_gpr: u8, src_xmm: u8) {
    code.push(0x66);
    code.push(rex(true, src_xmm, 0, dst_gpr));
    code.push(0x0f);
    code.push(0x7e);
    code.push(modrm(3, src_xmm, dst_gpr));
}
fn emit_sse_sd(code: &mut Vec<u8>, opcode: u8, dst: u8, src: u8) {
    code.push(0xf2);
    if dst >= 8 || src >= 8 {
        code.push(rex(false, dst, 0, src));
    }
    code.push(0x0f);
    code.push(opcode);
    code.push(modrm(3, dst, src));
}
fn emit_xorpd_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    code.push(0x66);
    if dst >= 8 || src >= 8 {
        code.push(rex(false, dst, 0, src));
    }
    code.push(0x0f);
    code.push(0x57);
    code.push(modrm(3, dst, src));
}
fn emit_ucomisd(code: &mut Vec<u8>, a: u8, b: u8) {
    code.push(0x66);
    if a >= 8 || b >= 8 {
        code.push(rex(false, a, 0, b));
    }
    code.push(0x0f);
    code.push(0x2e);
    code.push(modrm(3, a, b));
}

fn cc_for_cmp(op: BinOp, is_signed: bool) -> Option<u8> {
    Some(match op {
        BinOp::Eq => CC_E,
        BinOp::Ne => CC_NE,
        BinOp::Lt => {
            if is_signed {
                CC_L
            } else {
                CC_B
            }
        }
        BinOp::Le => {
            if is_signed {
                CC_LE
            } else {
                CC_BE
            }
        }
        BinOp::Gt => {
            if is_signed {
                CC_G
            } else {
                CC_A
            }
        }
        BinOp::Ge => {
            if is_signed {
                CC_GE
            } else {
                CC_AE
            }
        }
        _ => return None,
    })
}

/// Emit `UCOMISD` for `lhs op rhs` (swapping operands for `<`/`<=` so NaN yields false!) and return `cc`.
fn emit_fcmp_x86(code: &mut Vec<u8>, op: BinOp, a: u8, b: u8) -> Option<u8> {
    match op {
        BinOp::Eq => {
            emit_ucomisd(code, a, b);
            Some(CC_E)
        }
        BinOp::Ne => {
            emit_ucomisd(code, a, b);
            Some(CC_NE)
        }
        BinOp::Gt => {
            emit_ucomisd(code, a, b);
            Some(CC_A)
        }
        BinOp::Ge => {
            emit_ucomisd(code, a, b);
            Some(CC_AE)
        }
        BinOp::Lt => {
            emit_ucomisd(code, b, a);
            Some(CC_A)
        }
        BinOp::Le => {
            emit_ucomisd(code, b, a);
            Some(CC_AE)
        }
        _ => None,
    }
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

pub fn is_ssa_direct_x86_eligible(ssa: &SsaFn) -> bool {
    is_ssa_direct_x86_eligible_with_rt(ssa, false)
}

pub fn is_ssa_direct_x86_eligible_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> bool {
    if ssa.params.len() > 6 {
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
                SsaOp::Call { args, .. } if args.len() <= 6 => {}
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

pub fn emit_ssa_fn_x86_64(ssa: &SsaFn) -> Option<SsaX86Code> {
    emit_ssa_fn_x86_64_with_rt(ssa, false)
}

pub fn emit_ssa_fn_x86_64_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> Option<SsaX86Code> {
    if !is_ssa_direct_x86_eligible_with_rt(ssa, allow_jit_rt) {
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

    // GPR & FPR register pools (SysV AMD64 XMM regs are caller-saved, so use XMM8..XMM15 in leaf fns!)
    let gpr_pool: Vec<u8> = if has_calls {
        vec![RBX, R12, R13, R14, R15]
    } else {
        vec![R8, R9, R10, R11, RBX, R12, R13, R14, R15]
    };
    let fpr_pool: Vec<u8> = if has_calls {
        vec![] // caller-saved across calls -> spill cleanly to [RBP + disp]
    } else {
        vec![8, 9, 10, 11, 12, 13, 14, 15]
    };

    let mut loc_of: HashMap<ValueId, PhysLoc> = HashMap::new();
    let mut used_callee: Vec<u8> = Vec::new();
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

    // Allocate GPRs with Poletto-Sarkar longest-end eviction spilling!
    {
        let mut active: Vec<(usize, u8, ValueId)> = Vec::new();
        let mut free_regs: Vec<u8> = gpr_pool.iter().rev().copied().collect();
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
                if matches!(reg, RBX | R12 | R13 | R14 | R15) && !used_callee.contains(&reg) {
                    used_callee.push(reg);
                }
                loc_of.insert(vid, PhysLoc::Gpr(reg));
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

    // Allocate SSE2 FPRs (`f64`) with Poletto-Sarkar spilling!
    {
        let mut active: Vec<(usize, u8, ValueId)> = Vec::new();
        let mut free_regs: Vec<u8> = fpr_pool.iter().rev().copied().collect();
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

    let total_intervals = intervals.len();
    let unique_phys_regs: BTreeSet<PhysLoc> = loc_of
        .values()
        .copied()
        .filter(|l| !matches!(l, PhysLoc::Spill(_)))
        .collect();
    let reused_regs = total_intervals.saturating_sub(unique_phys_regs.len() + next_spill_slot);
    let spills_avoided = total_intervals.saturating_sub(5 + next_spill_slot);

    let unroll_plan = detect_unrollable_loop_x86(
        ssa,
        &loops,
        &inst_by_id,
        &const_ints,
        &val_types,
        &fused_cmps,
    );

    let mut code: Vec<u8> = Vec::with_capacity(256);
    let mut call_patches: Vec<(usize, String)> = Vec::new();
    let mut loops_unrolled = 0usize;
    let mut f64_ops = 0usize;

    // Frame setup: push RBP whenever spills exist so `[RBP + disp32]` is 100% Call-safe!
    let use_rbp = next_spill_slot > 0;
    if use_rbp {
        emit_push(&mut code, RBP);
        emit_mov_rr(&mut code, RBP, RSP);
    }
    for &r in &used_callee {
        emit_push(&mut code, r);
    }
    // Maintain 16-byte stack alignment: entry RSP is 8 mod 16 (return addr).
    let pushed_count = usize::from(use_rbp) + used_callee.len();
    let raw_spill_bytes = next_spill_slot * 8;
    let total_below_entry = pushed_count * 8 + raw_spill_bytes;
    let sub_rsp = if has_calls || use_rbp {
        let rem = (8 + total_below_entry) % 16;
        raw_spill_bytes + if rem == 0 { 0 } else { 16 - rem }
    } else {
        0
    };
    if sub_rsp > 0 {
        emit_alu_ri32(&mut code, 5, RSP, sub_rsp as i32); // SUB RSP, sub_rsp
    }

    let spill_disp = |slot: usize| -> i32 { -(((used_callee.len() + slot + 1) * 8) as i32) };

    // Copy System V ABI params (RDI, RSI, RDX, RCX, R8, R9) into allocated GPR/FPR/Spill locations!
    let abi_regs: [u8; 6] = [RDI, RSI, RDX, RCX, R8, R9];
    let mut gpr_param_copies: Vec<(u8, u8)> = Vec::new();
    let mut fpr_or_spill_params: Vec<(PhysLoc, u8)> = Vec::new();
    for &(_, _, pid) in &ssa.params {
        if let Some(&dst) = loc_of.get(&pid) {
            if let Some(SsaInst {
                op: SsaOp::Param(idx, _),
                ..
            }) = inst_by_id.get(&pid)
            {
                let src = abi_regs[*idx];
                match dst {
                    PhysLoc::Gpr(rd) => {
                        if rd != src {
                            gpr_param_copies.push((rd, src));
                        }
                    }
                    other => fpr_or_spill_params.push((other, src)),
                }
            }
        }
    }
    // Emit FPR & spill param stores FIRST (before GPR copies can overwrite R8/R9!)
    for (dst, src) in fpr_or_spill_params {
        match dst {
            PhysLoc::Fpr(xd) => emit_movq_xmm_gpr(&mut code, xd, src),
            PhysLoc::Spill(slot) => emit_store_gpr_rbp(&mut code, src, spill_disp(slot)),
            PhysLoc::Gpr(_) => {}
        }
    }
    while !gpr_param_copies.is_empty() {
        if let Some(p) = gpr_param_copies
            .iter()
            .position(|(d, _)| !gpr_param_copies.iter().any(|(_, s)| s == d))
        {
            let (d, s) = gpr_param_copies.remove(p);
            emit_mov_rr(&mut code, d, s);
        } else {
            let (_, s0) = gpr_param_copies[0];
            emit_mov_rr(&mut code, RAX, s0);
            for (_, s) in &mut gpr_param_copies {
                if *s == s0 {
                    *s = RAX;
                }
            }
        }
    }

    let mat_gpr = |code: &mut Vec<u8>, vid: ValueId, scratch: u8| -> Option<u8> {
        if let Some(&c) = const_ints.get(&vid) {
            emit_mov_ri64(code, scratch, c as u64);
            return Some(scratch);
        }
        if let Some(&b) = const_bools.get(&vid) {
            emit_mov_ri64(code, scratch, u64::from(b));
            return Some(scratch);
        }
        match *loc_of.get(&vid)? {
            PhysLoc::Gpr(r) => Some(r),
            PhysLoc::Spill(slot) => {
                emit_load_gpr_rbp(code, scratch, spill_disp(slot));
                Some(scratch)
            }
            PhysLoc::Fpr(x) => {
                emit_movq_gpr_xmm(code, scratch, x);
                Some(scratch)
            }
        }
    };

    let mat_fpr = |code: &mut Vec<u8>, vid: ValueId, xscratch: u8, gscratch: u8| -> Option<u8> {
        if let Some(&bits) = const_floats.get(&vid) {
            emit_mov_ri64(code, gscratch, bits);
            emit_movq_xmm_gpr(code, xscratch, gscratch);
            return Some(xscratch);
        }
        match *loc_of.get(&vid)? {
            PhysLoc::Fpr(x) => Some(x),
            PhysLoc::Spill(slot) => {
                emit_load_xmm_rbp(code, xscratch, spill_disp(slot));
                Some(xscratch)
            }
            PhysLoc::Gpr(r) => {
                emit_movq_xmm_gpr(code, xscratch, r);
                Some(xscratch)
            }
        }
    };

    let store_gpr = |code: &mut Vec<u8>, dst: PhysLoc, src_r: u8| match dst {
        PhysLoc::Gpr(rd) => emit_mov_rr(code, rd, src_r),
        PhysLoc::Spill(slot) => emit_store_gpr_rbp(code, src_r, spill_disp(slot)),
        PhysLoc::Fpr(xd) => emit_movq_xmm_gpr(code, xd, src_r),
    };

    let store_fpr = |code: &mut Vec<u8>, dst: PhysLoc, src_x: u8| match dst {
        PhysLoc::Fpr(xd) => emit_movsd_rr(code, xd, src_x),
        PhysLoc::Spill(slot) => emit_store_xmm_rbp(code, src_x, spill_disp(slot)),
        PhysLoc::Gpr(rd) => emit_movq_gpr_xmm(code, rd, src_x),
    };

    let emit_phi_moves = |code: &mut Vec<u8>, from_bb: BlockId, to_bb: BlockId| -> Option<()> {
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
                    let sloc = *loc_of.get(&src_v)?;
                    if sloc != dst {
                        loc_moves.push((dst, sloc, is_fp));
                    }
                }
            }
        }

        let copy_loc = |code: &mut Vec<u8>, dst: PhysLoc, src: PhysLoc, is_fp: bool| {
            if is_fp {
                match (dst, src) {
                    (PhysLoc::Fpr(xd), PhysLoc::Fpr(xs)) => emit_movsd_rr(code, xd, xs),
                    (PhysLoc::Fpr(xd), PhysLoc::Spill(sl)) => {
                        emit_load_xmm_rbp(code, xd, spill_disp(sl));
                    }
                    (PhysLoc::Spill(sl), PhysLoc::Fpr(xs)) => {
                        emit_store_xmm_rbp(code, xs, spill_disp(sl));
                    }
                    (PhysLoc::Spill(dl), PhysLoc::Spill(sl)) => {
                        emit_load_xmm_rbp(code, 0, spill_disp(sl));
                        emit_store_xmm_rbp(code, 0, spill_disp(dl));
                    }
                    _ => {}
                }
            } else {
                match (dst, src) {
                    (PhysLoc::Gpr(rd), PhysLoc::Gpr(rs)) => emit_mov_rr(code, rd, rs),
                    (PhysLoc::Gpr(rd), PhysLoc::Spill(sl)) => {
                        emit_load_gpr_rbp(code, rd, spill_disp(sl));
                    }
                    (PhysLoc::Spill(sl), PhysLoc::Gpr(rs)) => {
                        emit_store_gpr_rbp(code, rs, spill_disp(sl));
                    }
                    (PhysLoc::Spill(dl), PhysLoc::Spill(sl)) => {
                        emit_load_gpr_rbp(code, RAX, spill_disp(sl));
                        emit_store_gpr_rbp(code, RAX, spill_disp(dl));
                    }
                    _ => {}
                }
            }
        };

        while !loc_moves.is_empty() {
            if let Some(p) = loc_moves
                .iter()
                .position(|(d, _, _)| !loc_moves.iter().any(|(_, s, _)| s == d))
            {
                let (d, s, is_fp) = loc_moves.remove(p);
                copy_loc(code, d, s, is_fp);
            } else {
                let (_, s0, is_fp) = loc_moves[0];
                let tmp = if is_fp {
                    PhysLoc::Fpr(1)
                } else {
                    PhysLoc::Gpr(RCX)
                };
                copy_loc(code, tmp, s0, is_fp);
                for (_, s, _) in &mut loc_moves {
                    if *s == s0 {
                        *s = tmp;
                    }
                }
            }
        }
        for (dst, c) in const_int_moves {
            match dst {
                PhysLoc::Gpr(rd) => emit_mov_ri64(code, rd, c),
                PhysLoc::Spill(sl) => {
                    emit_mov_ri64(code, RAX, c);
                    emit_store_gpr_rbp(code, RAX, spill_disp(sl));
                }
                PhysLoc::Fpr(xd) => {
                    emit_mov_ri64(code, RAX, c);
                    emit_movq_xmm_gpr(code, xd, RAX);
                }
            }
        }
        for (dst, bits) in const_fp_moves {
            emit_mov_ri64(code, RAX, bits);
            match dst {
                PhysLoc::Fpr(xd) => emit_movq_xmm_gpr(code, xd, RAX),
                PhysLoc::Spill(sl) => emit_store_gpr_rbp(code, RAX, spill_disp(sl)),
                PhysLoc::Gpr(rd) => emit_mov_rr(code, rd, RAX),
            }
        }
        Some(())
    };

    let mut emit_inst = |code: &mut Vec<u8>,
                         call_patches: &mut Vec<(usize, String)>,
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
                        let xt = match dst {
                            PhysLoc::Fpr(x) => x,
                            _ => 0,
                        };
                        let xs = mat_fpr(code, *src, xt, RAX)?;
                        store_fpr(code, dst, xs);
                    } else {
                        let rt = match dst {
                            PhysLoc::Gpr(r) => r,
                            _ => RAX,
                        };
                        let rs = mat_gpr(code, *src, rt)?;
                        store_gpr(code, dst, rs);
                    }
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let dst = dst_opt?;
                if inst.ty == SsaType::F64 || val_types.get(val) == Some(&SsaType::F64) {
                    f64_ops += 1;
                    let xs = mat_fpr(code, *val, 0, RAX)?;
                    let xd = match dst {
                        PhysLoc::Fpr(x) => x,
                        _ => 0,
                    };
                    match op {
                        UnaryOp::Neg => {
                            emit_movsd_rr(code, xd, xs);
                            emit_mov_ri64(code, RAX, 0x8000_0000_0000_0000u64);
                            emit_movq_xmm_gpr(code, 2, RAX);
                            emit_xorpd_rr(code, xd, 2);
                        }
                        UnaryOp::Not => return None,
                    }
                    store_fpr(code, dst, xd);
                } else {
                    let rs = mat_gpr(code, *val, RAX)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => RAX,
                    };
                    match op {
                        UnaryOp::Neg => {
                            emit_mov_rr(code, rd, rs);
                            code.push(rex(true, 0, 0, rd));
                            code.push(0xf7);
                            code.push(modrm(3, 3, rd)); // NEG rd
                        }
                        UnaryOp::Not => {
                            emit_cmp_ri32(code, rs, 0);
                            emit_setcc(code, rd, CC_E);
                        }
                    }
                    store_gpr(code, dst, rd);
                }
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let dst = dst_opt?;
                let is_fp = val_types.get(lhs) == Some(&SsaType::F64)
                    || val_types.get(rhs) == Some(&SsaType::F64)
                    || inst.ty == SsaType::F64;

                if is_fp {
                    f64_ops += 1;
                    let xn = mat_fpr(code, *lhs, 0, RAX)?;
                    let xm = mat_fpr(code, *rhs, 1, RCX)?;
                    match op {
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                            let opcode = match op {
                                BinOp::Add => 0x58,
                                BinOp::Sub => 0x5c,
                                BinOp::Mul => 0x59,
                                BinOp::Div => 0x5e,
                                _ => unreachable!(),
                            };
                            let xd = match dst {
                                PhysLoc::Fpr(x) => x,
                                _ => 2,
                            };
                            if xd == xm {
                                emit_movsd_rr(code, 2, xn);
                                emit_sse_sd(code, opcode, 2, xm);
                                emit_movsd_rr(code, xd, 2);
                            } else {
                                emit_movsd_rr(code, xd, xn);
                                emit_sse_sd(code, opcode, xd, xm);
                            }
                            store_fpr(code, dst, xd);
                        }
                        _ => {
                            let cc = emit_fcmp_x86(code, *op, xn, xm)?;
                            let rd = match dst {
                                PhysLoc::Gpr(r) => r,
                                _ => RAX,
                            };
                            emit_setcc(code, rd, cc);
                            if matches!(op, BinOp::Eq | BinOp::Ne) {
                                // UCOMISD sets ZF=1,PF=1,CF=1 for unordered NaN:
                                // Eq requires ZF=1 && PF=0; Ne requires ZF=0 || PF=1.
                                code.extend_from_slice(&[
                                    0x0f,
                                    if *op == BinOp::Eq { 0x9b } else { 0x9a }, // SETNP / SETP CL
                                    0xc1,
                                    0x48,
                                    0x0f,
                                    0xb6,
                                    0xc9, // MOVZX RCX, CL
                                ]);
                                if *op == BinOp::Eq {
                                    emit_alu_rr(code, 0x21, rd, RCX); // AND rd, RCX
                                } else {
                                    emit_alu_rr(code, 0x09, rd, RCX); // OR rd, RCX
                                }
                            }
                            store_gpr(code, dst, rd);
                        }
                    }
                    return Some(());
                }

                let rd = match dst {
                    PhysLoc::Gpr(r) => r,
                    _ => RAX,
                };
                let is_signed = val_types.get(lhs) == Some(&SsaType::I64)
                    || val_types.get(rhs) == Some(&SsaType::I64);
                let rc = const_ints.get(rhs).copied();

                if let Some(c) = rc {
                    if matches!(op, BinOp::Add | BinOp::WrapAdd)
                        && (i32::MIN as i128..=i32::MAX as i128).contains(&c)
                    {
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        emit_alu_ri32(code, 0, rd, c as i32);
                        store_gpr(code, dst, rd);
                        return Some(());
                    }
                    if matches!(op, BinOp::Sub | BinOp::WrapSub)
                        && (i32::MIN as i128..=i32::MAX as i128).contains(&c)
                    {
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        emit_alu_ri32(code, 5, rd, c as i32);
                        store_gpr(code, dst, rd);
                        return Some(());
                    }
                    if matches!(op, BinOp::Mul | BinOp::WrapMul)
                        && c > 0
                        && (c as u64).is_power_of_two()
                    {
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        let sh = (c as u64).trailing_zeros() as u8;
                        emit_mov_rr(code, rd, rn);
                        if sh > 0 {
                            emit_sh_imm(code, 4, rd, sh);
                        }
                        store_gpr(code, dst, rd);
                        return Some(());
                    }
                    if *op == BinOp::Div && !is_signed && c > 0 && (c as u64).is_power_of_two() {
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        let sh = (c as u64).trailing_zeros() as u8;
                        emit_mov_rr(code, rd, rn);
                        if sh > 0 {
                            emit_sh_imm(code, 5, rd, sh);
                        }
                        store_gpr(code, dst, rd);
                        return Some(());
                    }
                    if *op == BinOp::Shl && (0..64).contains(&c) {
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        if c > 0 {
                            emit_sh_imm(code, 4, rd, c as u8);
                        }
                        store_gpr(code, dst, rd);
                        return Some(());
                    }
                    if *op == BinOp::Shr && !is_signed && (0..64).contains(&c) {
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        if c > 0 {
                            emit_sh_imm(code, 5, rd, c as u8);
                        }
                        store_gpr(code, dst, rd);
                        return Some(());
                    }
                }

                let rn = mat_gpr(code, *lhs, RAX)?;
                let rm = mat_gpr(code, *rhs, RCX)?;
                match op {
                    BinOp::Add | BinOp::WrapAdd => emit_lea_add(code, rd, rn, rm),
                    BinOp::Sub | BinOp::WrapSub => {
                        if rd == rm {
                            emit_mov_rr(code, RAX, rn);
                            emit_alu_rr(code, 0x29, RAX, rm);
                            emit_mov_rr(code, rd, RAX);
                        } else {
                            emit_mov_rr(code, rd, rn);
                            emit_alu_rr(code, 0x29, rd, rm);
                        }
                    }
                    BinOp::Mul | BinOp::WrapMul => {
                        if rd == rm {
                            emit_mov_rr(code, RAX, rn);
                            emit_imul_rr(code, RAX, rm);
                            emit_mov_rr(code, rd, RAX);
                        } else {
                            emit_mov_rr(code, rd, rn);
                            emit_imul_rr(code, rd, rm);
                        }
                    }
                    BinOp::Div | BinOp::Mod => {
                        emit_mov_rr(code, RCX, rm);
                        emit_mov_rr(code, RAX, rn);
                        if is_signed {
                            code.extend_from_slice(&[0x48, 0x99]); // CQO
                            code.extend_from_slice(&[0x48, 0xf7, 0xf9]); // IDIV RCX
                        } else {
                            code.extend_from_slice(&[0x31, 0xd2]); // XOR EDX, EDX
                            code.extend_from_slice(&[0x48, 0xf7, 0xf1]); // DIV RCX
                        }
                        emit_mov_rr(code, rd, if *op == BinOp::Div { RAX } else { RDX });
                    }
                    BinOp::BitAnd | BinOp::And => {
                        if rd == rm {
                            emit_mov_rr(code, RAX, rn);
                            emit_alu_rr(code, 0x21, RAX, rm);
                            emit_mov_rr(code, rd, RAX);
                        } else {
                            emit_mov_rr(code, rd, rn);
                            emit_alu_rr(code, 0x21, rd, rm);
                        }
                    }
                    BinOp::BitOr | BinOp::Or => {
                        if rd == rm {
                            emit_mov_rr(code, RAX, rn);
                            emit_alu_rr(code, 0x09, RAX, rm);
                            emit_mov_rr(code, rd, RAX);
                        } else {
                            emit_mov_rr(code, rd, rn);
                            emit_alu_rr(code, 0x09, rd, rm);
                        }
                    }
                    BinOp::BitXor => {
                        if rd == rm {
                            emit_mov_rr(code, RAX, rn);
                            emit_alu_rr(code, 0x31, RAX, rm);
                            emit_mov_rr(code, rd, RAX);
                        } else {
                            emit_mov_rr(code, rd, rn);
                            emit_alu_rr(code, 0x31, rd, rm);
                        }
                    }
                    BinOp::Shl => {
                        emit_mov_rr(code, RAX, rn);
                        emit_mov_rr(code, RCX, rm);
                        emit_sh_cl(code, 4, RAX);
                        emit_mov_rr(code, rd, RAX);
                    }
                    BinOp::Shr => {
                        emit_mov_rr(code, RAX, rn);
                        emit_mov_rr(code, RCX, rm);
                        emit_sh_cl(code, if is_signed { 7 } else { 5 }, RAX);
                        emit_mov_rr(code, rd, RAX);
                    }
                    _ => {
                        let cc = cc_for_cmp(*op, is_signed)?;
                        emit_cmp_rr(code, rn, rm);
                        emit_setcc(code, rd, cc);
                    }
                }
                store_gpr(code, dst, rd);
            }
            SsaOp::RuntimeCall { callee, args } | SsaOp::Call { callee, args, .. } => {
                for (_, av) in args {
                    let r = if val_types.get(av) == Some(&SsaType::F64) {
                        let x = mat_fpr(code, *av, 0, RAX)?;
                        emit_movq_gpr_xmm(code, RAX, x);
                        RAX
                    } else {
                        mat_gpr(code, *av, RAX)?
                    };
                    code.extend_from_slice(&[0x48, 0x83, 0xec, 0x08]); // SUB RSP, 8
                    emit_push(code, r);
                }
                for ai in (0..args.len()).rev() {
                    emit_pop(code, abi_regs[ai]);
                    code.extend_from_slice(&[0x48, 0x83, 0xc4, 0x08]); // ADD RSP, 8
                }
                if matches!(inst.op, SsaOp::RuntimeCall { .. }) {
                    let (addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)?;
                    emit_mov_ri64(code, RAX, addr);
                    code.extend_from_slice(&[0xff, 0xd0]);
                    if inst.ty == SsaType::Bool {
                        code.extend_from_slice(&[0x0f, 0xb6, 0xc0]);
                    } // MOVZX EAX, AL
                } else {
                    code.push(0xe8); // CALL rel32
                    let rel_pos = code.len();
                    code.extend_from_slice(&[0, 0, 0, 0]);
                    call_patches.push((rel_pos, callee.clone()));
                }
                if let Some(dst) = dst_opt {
                    if inst.ty == SsaType::F64 {
                        match dst {
                            PhysLoc::Fpr(xd) => emit_movq_xmm_gpr(code, xd, RAX),
                            PhysLoc::Spill(sl) => emit_store_gpr_rbp(code, RAX, spill_disp(sl)),
                            PhysLoc::Gpr(rd) => emit_mov_rr(code, rd, RAX),
                        }
                    } else {
                        store_gpr(code, dst, RAX);
                    }
                }
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                if let Some(dst) = dst_opt {
                    let rc = mat_gpr(code, *cond, RDI)?;
                    if inst.ty == SsaType::F64 {
                        f64_ops += 1;
                        let xt = mat_fpr(code, *then_val, 0, RAX)?;
                        let xe = mat_fpr(code, *else_val, 1, RCX)?;
                        let xd = match dst {
                            PhysLoc::Fpr(x) => x,
                            _ => 2,
                        };
                        emit_test_rr(code, rc, rc);
                        code.extend_from_slice(&[0x0f, 0x80 | CC_E, 0, 0, 0, 0]); // JZ .use_else
                        let j_else = code.len() - 4;
                        emit_movsd_rr(code, xd, xt);
                        code.push(0xe9);
                        let j_done = code.len();
                        code.extend_from_slice(&[0, 0, 0, 0]);
                        let else_pos = code.len();
                        let r_e = (else_pos as isize) - ((j_else + 4) as isize);
                        code[j_else..j_else + 4].copy_from_slice(&(r_e as i32).to_le_bytes());
                        emit_movsd_rr(code, xd, xe);
                        let done_pos = code.len();
                        let r_d = (done_pos as isize) - ((j_done + 4) as isize);
                        code[j_done..j_done + 4].copy_from_slice(&(r_d as i32).to_le_bytes());
                        store_fpr(code, dst, xd);
                    } else {
                        let rt = mat_gpr(code, *then_val, RAX)?;
                        let re = mat_gpr(code, *else_val, RCX)?;
                        emit_mov_rr(code, RDX, re);
                        emit_test_rr(code, rc, rc);
                        emit_cmovcc(code, RDX, rt, CC_NE); // Branchless CMOVNE!
                        store_gpr(code, dst, RDX);
                    }
                }
            }
            SsaOp::Crc32Byte { val } => {
                if let Some(dst) = dst_opt {
                    let rn = mat_gpr(code, *val, RAX)?;
                    if rn != RAX {
                        emit_mov_rr(code, RAX, rn);
                    }
                    // Branchless 8-step IEEE 802.3 CRC32 (`TEST RDX, 1` AFTER `XOR` so flags are never clobbered!)
                    emit_mov_ri64(code, RCX, 0xEDB8_8320u64);
                    for _ in 0..8 {
                        emit_mov_rr(code, RDX, RAX); // RDX = old crc
                        emit_sh_imm(code, 5, RAX, 1); // RAX = crc >> 1
                        emit_mov_rr(code, RSI, RAX); // RSI = crc >> 1
                        emit_alu_rr(code, 0x31, RSI, RCX); // RSI = (crc >> 1) ^ 0xEDB88320
                        code.extend_from_slice(&[0x48, 0xf7, 0xc2, 0x01, 0x00, 0x00, 0x00]); // TEST RDX, 1
                        emit_cmovcc(code, RAX, RSI, CC_NE); // CMOVNE RAX, RSI
                    }
                    store_gpr(code, dst, RAX);
                }
            }
            SsaOp::VecLen { vec_val, .. } => {
                if let Some(dst) = dst_opt {
                    let rv = mat_gpr(code, *vec_val, RAX)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => RAX,
                    };
                    emit_load_mem_off(code, rd, rv, 8);
                    store_gpr(code, dst, rd);
                }
            }
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked,
                ..
            } => {
                let rv = mat_gpr(code, *vec_val, RDI)?;
                let ri = mat_gpr(code, *idx, RCX)?;
                if ri != RCX {
                    emit_mov_rr(code, RCX, ri);
                }
                if !*unchecked {
                    let (oob_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")?;
                    emit_load_mem_off(code, RAX, rv, 8);
                    emit_cmp_rr(code, RCX, RAX);
                    code.extend_from_slice(&[0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
                    let j_ok = code.len() - 4;
                    code.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]); // AND RSP, -16
                    if rv != RDI {
                        emit_mov_rr(code, RDI, rv);
                    }
                    emit_mov_rr(code, RSI, RCX);
                    emit_mov_ri64(code, RAX, oob_addr);
                    code.extend_from_slice(&[0xff, 0xd0]);
                    let ok_pos = code.len();
                    let rel = (ok_pos as isize) - ((j_ok + 4) as isize);
                    code[j_ok..j_ok + 4].copy_from_slice(&(rel as i32).to_le_bytes());
                }
                emit_load_mem_off(code, RAX, rv, 0);
                if let Some(dst) = dst_opt {
                    if inst.ty == SsaType::F64 {
                        emit_load_rax_rcx8(code, RAX);
                        match dst {
                            PhysLoc::Fpr(xd) => emit_movq_xmm_gpr(code, xd, RAX),
                            PhysLoc::Spill(sl) => emit_store_gpr_rbp(code, RAX, spill_disp(sl)),
                            PhysLoc::Gpr(rd) => emit_mov_rr(code, rd, RAX),
                        }
                    } else {
                        let rd = match dst {
                            PhysLoc::Gpr(r) => r,
                            _ => RAX,
                        };
                        emit_load_rax_rcx8(code, rd);
                        store_gpr(code, dst, rd);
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
                let rv = mat_gpr(code, *vec_val, RDI)?;
                let ri = mat_gpr(code, *idx, RCX)?;
                if ri != RCX {
                    emit_mov_rr(code, RCX, ri);
                }
                let rval = if val_types.get(val) == Some(&SsaType::F64) {
                    let x = mat_fpr(code, *val, 0, RDX)?;
                    emit_movq_gpr_xmm(code, RDX, x);
                    RDX
                } else {
                    mat_gpr(code, *val, RDX)?
                };
                if !*unchecked {
                    let (oob_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_set")?;
                    emit_load_mem_off(code, RAX, rv, 8);
                    emit_cmp_rr(code, RCX, RAX);
                    code.extend_from_slice(&[0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
                    let j_ok = code.len() - 4;
                    code.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]);
                    if rval != RDX {
                        emit_mov_rr(code, RDX, rval);
                    }
                    if rv != RDI {
                        emit_mov_rr(code, RDI, rv);
                    }
                    emit_mov_rr(code, RSI, RCX);
                    emit_mov_ri64(code, RAX, oob_addr);
                    code.extend_from_slice(&[0xff, 0xd0]);
                    let ok_pos = code.len();
                    let rel = (ok_pos as isize) - ((j_ok + 4) as isize);
                    code[j_ok..j_ok + 4].copy_from_slice(&(rel as i32).to_le_bytes());
                }
                emit_load_mem_off(code, RAX, rv, 0);
                emit_store_rax_rcx8(code, rval);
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
                    emit_mov_ri64(code, RAX, addr);
                    code.extend_from_slice(&[0xff, 0xd0]);
                    if let Some(dst) = dst_opt {
                        store_gpr(code, dst, RAX);
                    }
                } else if let Some(v_id) = receiver_val {
                    match method.as_str() {
                        "push" if args.len() == 1 => {
                            let rv = mat_gpr(code, *v_id, RDI)?;
                            let av = args[0].1;
                            let rval = if val_types.get(&av) == Some(&SsaType::F64) {
                                let x = mat_fpr(code, av, 0, RSI)?;
                                emit_movq_gpr_xmm(code, RSI, x);
                                RSI
                            } else {
                                mat_gpr(code, av, RSI)?
                            };
                            let (push_addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(
                                "axiom_vec_push",
                            )?;
                            emit_load_mem_off(code, RCX, rv, 8);
                            emit_load_mem_off(code, RAX, rv, 16);
                            emit_cmp_rr(code, RCX, RAX);
                            code.extend_from_slice(&[0x0f, 0x80 | CC_AE, 0, 0, 0, 0]);
                            let j_slow = code.len() - 4;
                            emit_load_mem_off(code, RAX, rv, 0);
                            emit_store_rax_rcx8(code, rval);
                            emit_alu_ri32(code, 0, RCX, 1);
                            emit_store_mem_off(code, rv, 8, RCX);
                            code.push(0xe9);
                            let j_done = code.len();
                            code.extend_from_slice(&[0, 0, 0, 0]);
                            let slow_pos = code.len();
                            let r_slow = (slow_pos as isize) - ((j_slow + 4) as isize);
                            code[j_slow..j_slow + 4]
                                .copy_from_slice(&(r_slow as i32).to_le_bytes());
                            if rval != RSI {
                                emit_mov_rr(code, RSI, rval);
                            }
                            if rv != RDI {
                                emit_mov_rr(code, RDI, rv);
                            }
                            emit_mov_ri64(code, RAX, push_addr);
                            code.extend_from_slice(&[0xff, 0xd0]);
                            let done_pos = code.len();
                            let r_done = (done_pos as isize) - ((j_done + 4) as isize);
                            code[j_done..j_done + 4]
                                .copy_from_slice(&(r_done as i32).to_le_bytes());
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
                            let rv = mat_gpr(code, *v_id, RDI)?;
                            if rv != RDI {
                                emit_mov_rr(code, RDI, rv);
                            }
                            emit_mov_ri64(code, RAX, addr);
                            code.extend_from_slice(&[0xff, 0xd0]);
                            if let Some(dst) = dst_opt {
                                if ret_fp {
                                    store_fpr(code, dst, 0);
                                } else {
                                    store_gpr(code, dst, RAX);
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

    let emit_fused_cmp = |code: &mut Vec<u8>, cond: ValueId| -> Option<u8> {
        let Some(SsaInst {
            op: SsaOp::BinOp { op, lhs, rhs },
            ..
        }) = inst_by_id.get(&cond)
        else {
            return None;
        };
        if val_types.get(lhs) == Some(&SsaType::F64) || val_types.get(rhs) == Some(&SsaType::F64) {
            if matches!(op, BinOp::Eq | BinOp::Ne) {
                return None; // NaN-safe Eq/Ne checks both ZF and PF
            }
            let xn = mat_fpr(code, *lhs, 0, RAX)?;
            let xm = mat_fpr(code, *rhs, 1, RCX)?;
            return emit_fcmp_x86(code, *op, xn, xm);
        }
        let is_signed =
            val_types.get(lhs) == Some(&SsaType::I64) || val_types.get(rhs) == Some(&SsaType::I64);
        let cc = cc_for_cmp(*op, is_signed)?;
        if let Some(&c) = const_ints.get(rhs) {
            if (i32::MIN as i128..=i32::MAX as i128).contains(&c) {
                let rn = mat_gpr(code, *lhs, RAX)?;
                emit_cmp_ri32(code, rn, c as i32);
                return Some(cc);
            }
        }
        let rn = mat_gpr(code, *lhs, RAX)?;
        let rm = mat_gpr(code, *rhs, RCX)?;
        emit_cmp_rr(code, rn, rm);
        Some(cc)
    };

    let mut bb_offsets: HashMap<BlockId, usize> = HashMap::new();
    let mut jmp_patches: Vec<(usize, BlockId)> = Vec::new();
    let mut jcc_patches: Vec<(usize, BlockId)> = Vec::new();

    for &bid in &rpo {
        bb_offsets.insert(bid, code.len());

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
                            emit_mov_ri64(&mut code, RDX, (c - 4) as u64);
                        } else {
                            let lim_reg = lim_reg_opt.unwrap();
                            emit_cmp_ri32(&mut code, lim_reg, 4);
                            code.extend_from_slice(&[0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
                            j_skip1 = Some(code.len() - 4);
                            emit_mov_rr(&mut code, RDX, lim_reg);
                            emit_alu_ri32(&mut code, 5, RDX, 4);
                        }
                        emit_cmp_rr(&mut code, iv_reg, RDX);
                        code.extend_from_slice(&[0x0f, 0x80 | CC_A, 0, 0, 0, 0]);
                        let j_skip2 = code.len() - 4;

                        let unroll_top = code.len();
                        for _copy in 0..4 {
                            for &lb in &plan.body_chain {
                                for inst in &ssa.blocks[lb].insts {
                                    emit_inst(&mut code, &mut call_patches, inst)?;
                                }
                            }
                            emit_phi_moves(&mut code, plan.latch, plan.header)?;
                        }
                        if let Some(c) = const_lim {
                            emit_mov_ri64(&mut code, RDX, (c - 4) as u64);
                        } else {
                            let lim_reg = lim_reg_opt.unwrap();
                            emit_mov_rr(&mut code, RDX, lim_reg);
                            emit_alu_ri32(&mut code, 5, RDX, 4);
                        }
                        emit_cmp_rr(&mut code, iv_reg, RDX);
                        code.extend_from_slice(&[0x0f, 0x80 | CC_BE]);
                        let rel = (unroll_top as isize) - ((code.len() + 4) as isize);
                        code.extend_from_slice(&(rel as i32).to_le_bytes());

                        let scalar_hdr = code.len();
                        if let Some(s1) = j_skip1 {
                            let r1 = (scalar_hdr as isize) - ((s1 + 4) as isize);
                            code[s1..s1 + 4].copy_from_slice(&(r1 as i32).to_le_bytes());
                        }
                        let r2 = (scalar_hdr as isize) - ((j_skip2 + 4) as isize);
                        code[j_skip2..j_skip2 + 4].copy_from_slice(&(r2 as i32).to_le_bytes());
                        loops_unrolled += 1;
                    }
                }
            }
        }

        let bb = &ssa.blocks[bid];
        for inst in &bb.insts {
            emit_inst(&mut code, &mut call_patches, inst)?;
        }

        match bb.term {
            Terminator::Jump(target) => {
                emit_phi_moves(&mut code, bid, target)?;
                code.push(0xe9);
                jmp_patches.push((code.len(), target));
                code.extend_from_slice(&[0, 0, 0, 0]);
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
                    let cc = if fused_cmps.contains(&cond) {
                        emit_fused_cmp(&mut code, cond)?
                    } else {
                        let cr = mat_gpr(&mut code, cond, RAX)?;
                        emit_cmp_ri32(&mut code, cr, 0);
                        CC_NE
                    };
                    code.extend_from_slice(&[0x0f, 0x80 | (cc ^ 1), 0, 0, 0, 0]);
                    let j_else_pos = code.len() - 4;
                    emit_phi_moves(&mut code, bid, then_bb)?;
                    code.push(0xe9);
                    jmp_patches.push((code.len(), then_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                    let else_tramp = code.len();
                    let rel = (else_tramp as isize) - ((j_else_pos + 4) as isize);
                    code[j_else_pos..j_else_pos + 4].copy_from_slice(&(rel as i32).to_le_bytes());
                    emit_phi_moves(&mut code, bid, else_bb)?;
                    code.push(0xe9);
                    jmp_patches.push((code.len(), else_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                } else if fused_cmps.contains(&cond) {
                    let cc = emit_fused_cmp(&mut code, cond)?;
                    code.extend_from_slice(&[0x0f, 0x80 | cc, 0, 0, 0, 0]);
                    jcc_patches.push((code.len() - 4, then_bb));
                    code.push(0xe9);
                    jmp_patches.push((code.len(), else_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    let cr = mat_gpr(&mut code, cond, RAX)?;
                    emit_cmp_ri32(&mut code, cr, 0);
                    code.extend_from_slice(&[0x0f, 0x80 | CC_NE, 0, 0, 0, 0]);
                    jcc_patches.push((code.len() - 4, then_bb));
                    code.push(0xe9);
                    jmp_patches.push((code.len(), else_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
            Terminator::Return(ret_v) => {
                if let Some(v) = ret_v {
                    if ssa.ret_ty == SsaType::F64 || val_types.get(&v) == Some(&SsaType::F64) {
                        let x = mat_fpr(&mut code, v, 0, RAX)?;
                        emit_movq_gpr_xmm(&mut code, RAX, x);
                    } else {
                        let r = mat_gpr(&mut code, v, RAX)?;
                        emit_mov_rr(&mut code, RAX, r);
                    }
                } else {
                    emit_mov_ri64(&mut code, RAX, 0);
                }
                if sub_rsp > 0 {
                    emit_alu_ri32(&mut code, 0, RSP, sub_rsp as i32); // ADD RSP, sub_rsp
                }
                for &r in used_callee.iter().rev() {
                    emit_pop(&mut code, r);
                }
                if use_rbp {
                    emit_pop(&mut code, RBP);
                }
                code.push(0xc3); // RET
            }
            Terminator::Unreachable => {}
        }
    }

    for (pos, target) in jmp_patches {
        let to = *bb_offsets.get(&target)?;
        let rel = (to as isize) - ((pos + 4) as isize);
        code[pos..pos + 4].copy_from_slice(&(rel as i32).to_le_bytes());
    }
    for (pos, target) in jcc_patches {
        let to = *bb_offsets.get(&target)?;
        let rel = (to as isize) - ((pos + 4) as isize);
        code[pos..pos + 4].copy_from_slice(&(rel as i32).to_le_bytes());
    }

    Some(SsaX86Code {
        bytes: code,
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

struct X86UnrollPlan {
    header: BlockId,
    latch: BlockId,
    body_chain: Vec<BlockId>,
    iv_phi: ValueId,
    limit_val: ValueId,
}

fn detect_unrollable_loop_x86(
    ssa: &SsaFn,
    loops: &[(BlockId, BlockId, BTreeSet<BlockId>)],
    inst_by_id: &HashMap<ValueId, &SsaInst>,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
    fused_cmps: &BTreeSet<ValueId>,
) -> Option<X86UnrollPlan> {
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
        return Some(X86UnrollPlan {
            header: *header,
            latch,
            body_chain: chain,
            iv_phi: *iv_phi,
            limit_val: *limit_val,
        });
    }
    None
}
