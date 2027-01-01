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
use crate::opt::concurrent::CTX;
use crate::opt::ssa::{BlockId, SsaFn, SsaInst, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct SsaX86Code {
    pub bytes: Vec<u8>,
    pub call_patches: Vec<(usize, String)>, // rel32 offset inside `bytes`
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

mod enc;
#[cfg(test)]
mod narrow_tests;
mod reduction;
#[cfg(test)]
mod reductions_tests;
mod regalloc;
pub(super) mod unroll;

use enc::*;
use regalloc::{X86RegAlloc, allocate_x86_regs};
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

pub fn is_ssa_direct_x86_eligible(ssa: &SsaFn) -> bool {
    is_ssa_direct_x86_eligible_with_rt(ssa, false)
}

pub(crate) fn is_ssa_direct_x86_eligible_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> bool {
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
                    if args.len() <= 6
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

pub fn emit_ssa_fn_x86_64(ssa: &SsaFn) -> Option<SsaX86Code> {
    emit_ssa_fn_x86_64_with_rt(ssa, false)
}

pub(crate) fn emit_ssa_fn_x86_64_with_rt(ssa: &SsaFn, allow_jit_rt: bool) -> Option<SsaX86Code> {
    emit_ssa_fn_x86_64_inner(ssa, allow_jit_rt, false)
}

pub fn emit_ssa_fn_x86_64_obj(ssa: &SsaFn) -> Option<SsaX86Code> {
    emit_ssa_fn_x86_64_inner(ssa, true, true)
}

fn emit_ssa_fn_x86_64_inner(
    ssa: &SsaFn,
    allow_jit_rt: bool,
    obj_reloc: bool,
) -> Option<SsaX86Code> {
    if !is_ssa_direct_x86_eligible_with_rt(ssa, allow_jit_rt) {
        return None;
    }
    let rpo = ssa.compute_rpo();
    if rpo.is_empty() {
        return None;
    }

    let X86RegAlloc {
        uses_jit_rt,
        has_calls,
        const_ints,
        const_floats,
        const_bools,
        val_types,
        inst_by_id,
        fused_cmps,
        loc_of,
        used_callee,
        next_spill_slot,
        reused_regs,
        spills_avoided,
        unroll_plans,
    } = allocate_x86_regs(ssa, &rpo, allow_jit_rt);
    let mut code: Vec<u8> = Vec::with_capacity(256);
    let mut call_patches: Vec<(usize, String)> = Vec::new();
    let mut ext_call_patches: Vec<(usize, String)> = Vec::new();
    let mut loops_unrolled = 0usize;
    let mut loops_data_hoisted = 0usize;
    let mut loops_vectorized = 0usize;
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
        if let Some(&dst) = loc_of.get(&pid)
            && let Some(SsaInst {
                op: SsaOp::Param(idx, _),
                ..
            }) = inst_by_id.get(&pid)
        {
            let src = abi_regs[*idx];
            match dst {
                PhysLoc::Gpr(rd) if rd == src => {}
                PhysLoc::Gpr(rd) => gpr_param_copies.push((rd, src)),
                other => fpr_or_spill_params.push((other, src)),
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

    let emit_rt_call = |code: &mut Vec<u8>,
                        ext_call_patches: &mut Vec<(usize, String)>,
                        sym: &str|
     -> Option<bool> {
        if obj_reloc {
            code.push(0xe8);
            let rel_pos = code.len();
            code.extend_from_slice(&[0, 0, 0, 0]);
            ext_call_patches.push((rel_pos, sym.to_string()));
            Some(sym == "axiom_vec_sum_f64")
        } else {
            let (addr, ret_fp) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym)?;
            emit_mov_ri64(code, RAX, addr);
            code.extend_from_slice(&[0xff, 0xd0]);
            Some(ret_fp)
        }
    };

    let emit_cmp = |code: &mut Vec<u8>, inst: &SsaInst| -> Option<u8> {
        let SsaOp::BinOp { op, lhs, rhs } = &inst.op else {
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
        if let Some(&c) = const_ints.get(rhs)
            && (i32::MIN as i128..=i32::MAX as i128).contains(&c)
        {
            let rn = mat_gpr(code, *lhs, RAX)?;
            emit_cmp_ri32(code, rn, c as i32);
            return Some(cc);
        }
        let rn = mat_gpr(code, *lhs, RAX)?;
        let rm = mat_gpr(code, *rhs, RCX)?;
        emit_cmp_rr(code, rn, rm);
        Some(cc)
    };

    let mut emit_inst = |code: &mut Vec<u8>,
                         call_patches: &mut Vec<(usize, String)>,
                         ext_call_patches: &mut Vec<(usize, String)>,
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
                if cc_for_cmp(*op, is_signed).is_some() {
                    let cc = emit_cmp(code, inst)?;
                    emit_setcc(code, rd, cc);
                    store_gpr(code, dst, rd);
                    return Some(());
                }
                let rc = const_ints.get(rhs).copied();

                if super::integer::needs_check(*op, rc)
                    || (is_signed
                        && matches!(op, BinOp::Div | BinOp::Mod)
                        && rc.is_none_or(|c| c as i64 == -1))
                {
                    let rn = mat_gpr(code, *lhs, RAX)?;
                    let rm = mat_gpr(code, *rhs, RCX)?;
                    emit_mov_rr(code, RAX, rn);
                    emit_mov_rr(code, RCX, rm);
                    checked_binop(code, call_patches, *op, is_signed);
                    store_gpr(code, dst, RAX);
                    return Some(());
                }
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
                    if matches!(op, BinOp::Div | BinOp::Mod) && !is_signed {
                        let d = c as u64;
                        let rn = mat_gpr(code, *lhs, RAX)?;
                        if d.is_power_of_two() {
                            emit_mov_rr(code, rd, rn);
                            if *op == BinOp::Mod {
                                emit_mov_ri64(code, RCX, d - 1);
                                emit_alu_rr(code, 0x21, rd, RCX);
                            } else if d != 1 {
                                emit_sh_imm(code, 5, rd, d.trailing_zeros() as u8);
                            }
                        } else {
                            let magic = super::integer::Reciprocal::new(d);
                            emit_mov_rr(code, RAX, rn);
                            if magic.correct || *op == BinOp::Mod {
                                emit_mov_rr(code, RCX, RAX);
                            }
                            emit_mov_ri64(code, RDX, magic.multiplier);
                            code.extend_from_slice(&[0x48, 0xf7, 0xe2]); // MUL RDX
                            if magic.correct {
                                emit_mov_rr(code, RAX, RCX);
                                emit_alu_rr(code, 0x29, RAX, RDX);
                                emit_sh_imm(code, 5, RAX, 1);
                                emit_alu_rr(code, 0x01, RDX, RAX);
                            }
                            emit_sh_imm(code, 5, RDX, magic.shift as u8);
                            if *op == BinOp::Mod {
                                emit_mov_ri64(code, RAX, d);
                                emit_imul_rr(code, RDX, RAX);
                                emit_alu_rr(code, 0x29, RCX, RDX);
                                emit_mov_rr(code, rd, RCX);
                            } else {
                                emit_mov_rr(code, rd, RDX);
                            }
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
                    _ => return None,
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
                    let (symbol, tail) =
                        crate::backend::codegen_x86_64::intrinsics::begin(code, callee, args.len());
                    if let Some(symbol) = symbol {
                        emit_rt_call(code, ext_call_patches, symbol)?;
                    }
                    tail.finish(code);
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
            SsaOp::Assert { cond, fault } => {
                let holds = if fused_cmps.contains(cond) {
                    emit_cmp(code, inst_by_id.get(cond)?)?
                } else {
                    let rc = mat_gpr(code, *cond, RAX)?;
                    emit_test_rr(code, rc, rc);
                    CC_NE
                };
                code.extend_from_slice(&[0x0f, 0x80 | (holds ^ 1)]);
                call_patches.push((code.len(), fault.label().into()));
                code.extend_from_slice(&[0; 4]);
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
            SsaOp::IntToBool(v) => {
                if let Some(dst) = dst_opt {
                    let rv = mat_gpr(code, *v, RAX)?;
                    emit_test_rr(code, rv, rv);
                    code.extend_from_slice(&[0x0f, 0x95, 0xc0, 0x0f, 0xb6, 0xc0]); // SETNE AL; MOVZX EAX, AL
                    store_gpr(code, dst, RAX);
                }
            }
            SsaOp::Load { ptr, .. } => {
                if let Some(dst) = dst_opt {
                    let rv = mat_gpr(code, *ptr, RAX)?;
                    let rd = match dst {
                        PhysLoc::Gpr(r) => r,
                        _ => RAX,
                    };
                    emit_load_mem_off(code, rd, rv, 0);
                    store_gpr(code, dst, rd);
                }
            }
            SsaOp::Store { ptr, val } => {
                let rv = mat_gpr(code, *ptr, RAX)?;
                let rs = if val_types.get(val) == Some(&SsaType::F64) {
                    let x = mat_fpr(code, *val, 0, RDX)?;
                    emit_movq_gpr_xmm(code, RDX, x);
                    RDX
                } else {
                    mat_gpr(code, *val, RDX)?
                };
                emit_store_mem_off(code, rv, 0, rs);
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
                    emit_load_mem_off(code, RAX, rv, 8);
                    emit_cmp_rr(code, RCX, RAX);
                    code.extend_from_slice(&[0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
                    let j_ok = code.len() - 4;
                    code.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]); // AND RSP, -16
                    if rv != RDI {
                        emit_mov_rr(code, RDI, rv);
                    }
                    emit_mov_rr(code, RSI, RCX);
                    emit_rt_call(code, ext_call_patches, "axiom_vec_get")?;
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
                    emit_rt_call(code, ext_call_patches, "axiom_vec_set")?;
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
                    emit_rt_call(code, ext_call_patches, "axiom_vec_new")?;
                    if let Some(dst) = dst_opt {
                        store_gpr(code, dst, RAX);
                    }
                } else if receiver_val.is_none()
                    && receiver_name == "Vec"
                    && matches!(method.as_str(), "with_capacity" | "with_capacity_f64")
                    && args.len() == 1
                {
                    let rcap = mat_gpr(code, args[0].1, RDI)?;
                    if rcap != RDI {
                        emit_mov_rr(code, RDI, rcap);
                    }
                    emit_rt_call(code, ext_call_patches, "axiom_vec_with_capacity")?;
                    if let Some(dst) = dst_opt {
                        store_gpr(code, dst, RAX);
                    }
                } else if let Some(v_id) = receiver_val {
                    match method.as_str() {
                        "reserve" if args.len() == 1 => {
                            let rv = mat_gpr(code, *v_id, RDI)?;
                            let rcap = mat_gpr(code, args[0].1, RSI)?;
                            if rcap != RSI {
                                emit_mov_rr(code, RSI, rcap);
                            }
                            if rv != RDI {
                                emit_mov_rr(code, RDI, rv);
                            }
                            emit_rt_call(code, ext_call_patches, "axiom_vec_reserve")?;
                        }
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
                            emit_rt_call(code, ext_call_patches, "axiom_vec_push")?;
                            let done_pos = code.len();
                            let r_done = (done_pos as isize) - ((j_done + 4) as isize);
                            code[j_done..j_done + 4]
                                .copy_from_slice(&(r_done as i32).to_le_bytes());
                        }
                        "__set_len" if args.len() == 1 => {
                            let rv = mat_gpr(code, *v_id, RDI)?;
                            let rn = mat_gpr(code, args[0].1, RSI)?;
                            emit_store_mem_off(code, rv, 8, rn);
                        }
                        "push_unchecked" if args.len() == 1 => {
                            let rv = mat_gpr(code, *v_id, RDI)?;
                            let av = args[0].1;
                            let rval = if val_types.get(&av) == Some(&SsaType::F64) {
                                let x = mat_fpr(code, av, 0, RSI)?;
                                emit_movq_gpr_xmm(code, RSI, x);
                                RSI
                            } else {
                                mat_gpr(code, av, RSI)?
                            };
                            emit_load_mem_off(code, RCX, rv, 8);
                            emit_load_mem_off(code, RAX, rv, 0);
                            emit_store_rax_rcx8(code, rval);
                            emit_alu_ri32(code, 0, RCX, 1);
                            emit_store_mem_off(code, rv, 8, RCX);
                        }
                        "pop" | "sum" | "wrapping_sum" | "__drop" => {
                            let sym = match (method.as_str(), &inst.ty) {
                                ("pop", _) => "axiom_vec_pop",
                                ("sum", SsaType::F64) => "axiom_vec_sum_f64",
                                ("wrapping_sum", SsaType::U64) => "axiom_vec_sum",
                                ("__drop", _) => "axiom_vec_drop",
                                _ => return None,
                            };
                            let rv = mat_gpr(code, *v_id, RDI)?;
                            if rv != RDI {
                                emit_mov_rr(code, RDI, rv);
                            }
                            let ret_fp = emit_rt_call(code, ext_call_patches, sym)?;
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

    let mut bb_offsets: HashMap<BlockId, usize> = HashMap::new();
    let mut jmp_patches: Vec<(usize, BlockId)> = Vec::new();
    let mut jcc_patches: Vec<(usize, BlockId)> = Vec::new();

    let mut scalar_tails = HashMap::new();
    for &bid in &rpo {
        bb_offsets.insert(bid, code.len());

        if let Some(r) = ssa.affine_reduction_at(bid, &const_ints, &val_types)
            && let Some(kernel) = r
                .kernel
                .filter(|_| const_ints.get(&r.limit).is_none_or(|&n| n >= 16))
        {
            let SsaOp::VecGet { vec_val, .. } = inst_by_id.get(&r.elem)?.op else {
                return None;
            };
            // An enclosing loop can force the vector and both phis onto the stack.
            let vec = mat_gpr(&mut code, vec_val, RDX)?;
            let iv = mat_gpr(&mut code, r.iv, RCX)?;
            let limit = mat_gpr(&mut code, r.limit, RSI)?;
            if let Some(skips) = reduction::emit(&mut code, &kernel, vec, iv, limit) {
                let seed = mat_gpr(&mut code, r.acc, RDI)?;
                emit_alu_rr(&mut code, 0x01, RAX, seed);
                store_gpr(&mut code, *loc_of.get(&r.acc)?, RAX);
                store_gpr(&mut code, *loc_of.get(&r.iv)?, RCX);
                for site in skips {
                    let skip = (code.len() - site - 4) as i32;
                    code[site..site + 4].copy_from_slice(&skip.to_le_bytes());
                }
                scalar_tails.insert((r.body, bid), code.len());
                loops_vectorized += 1;
            }
        }
        if let Some(plan) = super::narrow::plan(ssa, bid) {
            // Tail backedges must not restart the zero-based vector prefix.
            let iv = mat_gpr(&mut code, plan.iv, RCX)?;
            emit_test_rr(&mut code, iv, iv);
            code.extend([0x0f, 0x80 | CC_NE]);
            let tail = code.len();
            code.extend([0; 4]);
            let offset = mat_gpr(&mut code, plan.offset, RAX)?;
            reduction::emit_narrow(&mut code, &plan, offset);
            store_gpr(&mut code, *loc_of.get(&plan.acc)?, RAX);
            emit_mov_ri64(&mut code, RCX, u64::from(plan.count & !3));
            store_gpr(&mut code, *loc_of.get(&plan.iv)?, RCX);
            let skip = (code.len() - tail - 4) as i32;
            code[tail..tail + 4].copy_from_slice(&skip.to_le_bytes());
            loops_vectorized += 1;
        } else if let Some(plan) = unroll_plans.get(&bid) {
            {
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
                    let fill = super::vec_stream::pure_fill(
                        ssa,
                        plan.header,
                        &plan.body_chain,
                        &const_ints,
                        &const_floats,
                    )
                    .filter(|_| const_lim.is_none_or(|n| n >= 8));
                    if let Some((vec, fill)) = fill {
                        let handle = mat_gpr(&mut code, vec, RAX)?;
                        let limit = mat_gpr(&mut code, plan.limit_val, RDX)?;
                        emit_fill(&mut code, fill, handle, iv_reg, limit);
                        loops_data_hoisted += 1;
                        loops_unrolled += 1;
                        loops_vectorized += 1;
                    } else if can_unroll {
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

                        let stream = super::vec_stream::stable_data(
                            ssa,
                            plan.header,
                            &plan.body_chain,
                            plan.iv_phi,
                        );
                        if let Some(vec) = stream {
                            loops_data_hoisted += 1;
                            let handle = mat_gpr(&mut code, vec, RAX)?;
                            emit_load_mem_off(&mut code, RSI, handle, 0);
                            // LEA RSI, [RSI + iv*8]. R12 as index requires REX.X.
                            code.extend_from_slice(&[
                                rex(true, RSI, iv_reg, RSI),
                                0x8d,
                                modrm(0, RSI, 4),
                                modrm(3, iv_reg, RSI),
                            ]);
                        }
                        let unroll_top = code.len();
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
                                                        RAX
                                                    };
                                                    emit_load_mem_off(&mut code, rd, RSI, lane * 8);
                                                    store_gpr(&mut code, dst, rd);
                                                }
                                                continue;
                                            }
                                            SsaOp::VecSet { val, .. } => {
                                                let src =
                                                    if let Some(&bits) = const_floats.get(&val) {
                                                        emit_mov_ri64(&mut code, RAX, bits);
                                                        RAX
                                                    } else {
                                                        mat_gpr(&mut code, val, RAX)?
                                                    };
                                                emit_store_mem_off(&mut code, RSI, lane * 8, src);
                                                continue;
                                            }
                                            _ => {}
                                        }
                                    }
                                    emit_inst(
                                        &mut code,
                                        &mut call_patches,
                                        &mut ext_call_patches,
                                        inst,
                                    )?;
                                }
                            }
                            emit_phi_moves(&mut code, plan.latch, plan.header)?;
                        }
                        if stream.is_some() {
                            emit_alu_ri32(&mut code, 0, RSI, 32);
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
            emit_inst(&mut code, &mut call_patches, &mut ext_call_patches, inst)?;
        }

        match bb.term {
            Terminator::Jump(target) => {
                emit_phi_moves(&mut code, bid, target)?;
                code.push(0xe9);
                // Only entry from outside the loop needs to test the vector threshold.
                if let Some(&tail) = scalar_tails.get(&(bid, target)) {
                    code.extend((-((code.len() + 4 - tail) as i32)).to_le_bytes());
                } else {
                    jmp_patches.push((code.len(), target));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                }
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
                        emit_cmp(&mut code, inst_by_id.get(&cond)?)?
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
                    let cc = emit_cmp(&mut code, inst_by_id.get(&cond)?)?;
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

/// Inputs in RAX and RCX. RDX is reserved for high product / remainder.
pub(super) fn checked_binop(
    code: &mut Vec<u8>,
    patches: &mut Vec<(usize, String)>,
    op: BinOp,
    signed: bool,
) {
    let (cc, fault) = match op {
        BinOp::Add | BinOp::Sub => {
            emit_alu_rr(code, if op == BinOp::Add { 0x01 } else { 0x29 }, RAX, RCX);
            if signed {
                (0x80, Fault::Overflow)
            }
            // JO
            else if op == BinOp::Add {
                (0x82, Fault::Overflow)
            }
            // JC
            else {
                (0x82, Fault::Underflow)
            }
        }
        BinOp::Mul => {
            if signed {
                emit_imul_rr(code, RAX, RCX);
            } else {
                code.extend_from_slice(&[0x48, 0xf7, 0xe1]);
            } // MUL RCX
            (0x80, Fault::Overflow)
        }
        BinOp::Div | BinOp::Mod => {
            emit_test_rr(code, RCX, RCX);
            (0x84, Fault::Zero)
        }
        _ => unreachable!(),
    };
    code.extend_from_slice(&[0x0f, cc]);
    patches.push((code.len(), fault.label().into()));
    code.extend_from_slice(&[0; 4]);
    if matches!(op, BinOp::Div | BinOp::Mod) {
        if signed {
            // IDIV traps on MIN / -1. NEG wraps exactly as Axiom requires.
            emit_cmp_ri32(code, RCX, -1);
            code.extend_from_slice(&[
                0x75, 0x07, // jne idiv
                0x48, 0xf7, 0xd8, // neg rax
                0x31, 0xd2, // xor edx,edx
                0xeb, 0x05, // jmp done
                0x48, 0x99, // cqo
                0x48, 0xf7, 0xf9, // idiv rcx
            ]);
        } else {
            code.extend_from_slice(&[0x31, 0xd2, 0x48, 0xf7, 0xf1]);
        }
        if op == BinOp::Mod {
            emit_mov_rr(code, RAX, RDX);
        }
    }
}

pub(super) fn jit_fault_stub(code: &mut Vec<u8>, fault: Fault) {
    code.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]); // align RSP, noreturn
    emit_mov_ri64(code, RDI, fault as u64);
    emit_mov_ri64(
        code,
        RAX,
        crate::backend::jit_rt::axiom_fault as *const () as usize as u64,
    );
    code.extend_from_slice(&[0xff, 0xd0]);
}
