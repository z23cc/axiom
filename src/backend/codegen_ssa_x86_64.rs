//! Axiom v3.0 SSA-Direct Register-Allocated System V x86_64 Machine Code Backend (`codegen_ssa_x86_64.rs`).
//!
//! Compiles verified Middle-End SSA IR (`SsaFn`) DIRECTLY to x86_64 machine bytes —
//! eliminating AST stack pushing (`PUSH RAX` / `POP RCX`) inside hot compute loops:
//!   - **SSA Physical Register Allocation**: up to 9 live 64-bit values pinned directly in
//!     `RBX, R12, R13, R14, R15` (callee-saved) + `R8, R9, R10, R11` (leaf caller-saved),
//!     keeping `RAX/RCX/RDX` as scratch (`RCX` for shifts, `RAX/RDX` for `DIV/MOD`).
//!   - **3-Operand `LEA Rd, [Rn + Rm]`**, direct register `ADD`/`SUB`/`IMUL`/`XOR`/`AND`/`OR`,
//!     power-of-2 strength reduction, and compare-branch fusion (`CMP Rn, Rm; Jcc rel32`).
//!   - **4× Hardware Loop Unrolling** on counting SSA loops (4 iterations per single branch!).

use crate::ast::{BinOp, UnaryOp};
use crate::opt::ssa::{BlockId, SsaFn, SsaInst, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct SsaX86Code {
    pub bytes: Vec<u8>,
    pub call_patches: Vec<(usize, String)>,
    pub loops_unrolled: usize,
    pub regs_allocated: usize,
    pub reused_regs: usize,
    pub spills_avoided: usize,
}

// x86_64 4-bit register encoding
const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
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

// Jcc / SETcc low nibble opcodes
const CC_E: u8 = 0x4;
const CC_NE: u8 = 0x5;
const CC_B: u8 = 0x2; // unsigned <
const CC_AE: u8 = 0x3; // unsigned >=
const CC_BE: u8 = 0x6; // unsigned <=
const CC_A: u8 = 0x7; // unsigned >
const CC_L: u8 = 0xc; // signed <
const CC_GE: u8 = 0xd; // signed >=
const CC_LE: u8 = 0xe; // signed <=
const CC_G: u8 = 0xf; // signed >

#[inline]
fn rex(w: bool, r: u8, x: u8, b: u8) -> u8 {
    0x40 | (u8::from(w) << 3) | ((r >> 3) << 2) | ((x >> 3) << 1) | (b >> 3)
}
#[inline]
fn modrm(md: u8, reg: u8, rm: u8) -> u8 {
    (md << 6) | ((reg & 7) << 3) | (rm & 7)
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
        // XOR r32, r32 (zero-extends to 64-bit!)
        if dst >= 8 {
            code.push(rex(false, dst, 0, dst));
        }
        code.push(0x31);
        code.push(modrm(3, dst, dst));
        return;
    }
    code.push(rex(true, 0, 0, dst));
    code.push(0xb8 | (dst & 7));
    code.extend_from_slice(&val.to_le_bytes());
}

fn emit_alu_rr(code: &mut Vec<u8>, opcode: u8, dst: u8, src: u8) {
    code.push(rex(true, src, 0, dst));
    code.push(opcode);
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

/// 3-operand `LEA dst, [base + idx]` (only when base != RBP/R13 & idx != RSP).
fn emit_lea_add(code: &mut Vec<u8>, dst: u8, base: u8, idx: u8) {
    if (base & 7) != 5 && (idx & 7) != 4 {
        code.push(rex(true, dst, idx, base));
        code.push(0x8d);
        code.push(modrm(0, dst, 4)); // SIB follows
        code.push(((idx & 7) << 3) | (base & 7));
    } else {
        emit_mov_rr(code, RAX, base);
        emit_alu_rr(code, 0x01, RAX, idx);
        emit_mov_rr(code, dst, RAX);
    }
}

fn emit_sh_imm(code: &mut Vec<u8>, ext: u8, dst: u8, sh: u8) {
    code.push(rex(true, 0, 0, dst));
    code.push(0xc1);
    code.push(modrm(3, ext, dst));
    code.push(sh & 63);
}

fn emit_sh_cl(code: &mut Vec<u8>, ext: u8, dst: u8) {
    code.push(rex(true, 0, 0, dst));
    code.push(0xd3);
    code.push(modrm(3, ext, dst));
}

fn emit_cmp_rr(code: &mut Vec<u8>, lhs: u8, rhs: u8) {
    code.push(rex(true, rhs, 0, lhs));
    code.push(0x39);
    code.push(modrm(3, rhs, lhs));
}

fn emit_cmp_ri32(code: &mut Vec<u8>, lhs: u8, imm: i32) {
    emit_alu_ri32(code, 7, lhs, imm);
}

fn emit_setcc(code: &mut Vec<u8>, dst: u8, cc: u8) {
    if dst >= 4 {
        code.push(rex(false, 0, 0, dst));
    }
    code.push(0x0f);
    code.push(0x90 | (cc & 0xf));
    code.push(modrm(3, 0, dst));
    // MOVZX r64, r8
    code.push(rex(true, dst, 0, dst));
    code.push(0x0f);
    code.push(0xb6);
    code.push(modrm(3, dst, dst));
}

fn emit_push(code: &mut Vec<u8>, r: u8) {
    if r >= 8 {
        code.push(rex(false, 0, 0, r));
    }
    code.push(0x50 | (r & 7));
}

fn emit_pop(code: &mut Vec<u8>, r: u8) {
    if r >= 8 {
        code.push(rex(false, 0, 0, r));
    }
    code.push(0x58 | (r & 7));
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

pub fn is_ssa_direct_x86_eligible(ssa: &SsaFn) -> bool {
    if ssa.params.len() > 6 {
        return false;
    }
    if !matches!(
        ssa.ret_ty,
        SsaType::U64 | SsaType::I64 | SsaType::Bool | SsaType::Unit
    ) {
        return false;
    }
    if ssa
        .params
        .iter()
        .any(|(_, t, _)| !matches!(t, SsaType::U64 | SsaType::I64 | SsaType::Bool))
    {
        return false;
    }
    let rpo = ssa.compute_rpo();
    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            if !matches!(phi.ty, SsaType::U64 | SsaType::I64 | SsaType::Bool) {
                return false;
            }
        }
        for inst in &bb.insts {
            if !matches!(
                inst.ty,
                SsaType::U64 | SsaType::I64 | SsaType::Bool | SsaType::Unit
            ) {
                return false;
            }
            match &inst.op {
                SsaOp::Param(_, _)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstBool(_)
                | SsaOp::Copy(_)
                | SsaOp::BinOp { .. }
                | SsaOp::UnaryOp { .. } => {}
                SsaOp::Call { args, .. } if args.len() <= 6 => {}
                _ => return false,
            }
        }
    }
    true
}

pub fn emit_ssa_fn_x86_64(ssa: &SsaFn) -> Option<SsaX86Code> {
    if !is_ssa_direct_x86_eligible(ssa) {
        return None;
    }
    let rpo = ssa.compute_rpo();
    if rpo.is_empty() {
        return None;
    }

    let has_calls = rpo.iter().any(|&b| {
        ssa.blocks[b]
            .insts
            .iter()
            .any(|i| matches!(i.op, SsaOp::Call { .. }))
    });

    let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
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

    let mut fused_cmps: BTreeSet<ValueId> = BTreeSet::new();
    for &bid in &rpo {
        if let Terminator::Branch { cond, .. } = ssa.blocks[bid].term {
            if use_count.get(&cond).copied().unwrap_or(0) == 1 {
                if let Some(inst) = inst_by_id.get(&cond) {
                    if let SsaOp::BinOp { op, .. } = inst.op {
                        if cc_for_cmp(op, false).is_some()
                            && ssa.blocks[bid].insts.iter().any(|i| i.id == cond)
                        {
                            fused_cmps.insert(cond);
                        }
                    }
                }
            }
        }
    }

    // SSA Live-Interval Analysis + Register Allocation
    let mut block_start: HashMap<BlockId, usize> = HashMap::new();
    let mut block_end: HashMap<BlockId, usize> = HashMap::new();
    let mut intervals: BTreeMap<ValueId, (usize, usize)> = BTreeMap::new();
    let mut pos = 0usize;

    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        block_start.insert(bid, pos);
        for phi in &bb.phis {
            intervals.entry(phi.id).or_insert((pos, pos));
        }
        pos += 1;
        for inst in &bb.insts {
            if fused_cmps.contains(&inst.id)
                || matches!(inst.op, SsaOp::ConstInt(_) | SsaOp::ConstBool(_))
            {
                for op in inst.op.operands() {
                    if let Some(iv) = intervals.get_mut(&op) {
                        iv.1 = iv.1.max(pos);
                    }
                }
                pos += 1;
                continue;
            }
            intervals.entry(inst.id).or_insert((pos, pos));
            for op in inst.op.operands() {
                if let Some(iv) = intervals.get_mut(&op) {
                    iv.1 = iv.1.max(pos);
                }
            }
            pos += 1;
        }
        match bb.term {
            Terminator::Branch { cond, .. } => {
                if !fused_cmps.contains(&cond) {
                    if let Some(iv) = intervals.get_mut(&cond) {
                        iv.1 = iv.1.max(pos);
                    }
                } else if let Some(ci) = inst_by_id.get(&cond) {
                    for op in ci.op.operands() {
                        if let Some(iv) = intervals.get_mut(&op) {
                            iv.1 = iv.1.max(pos);
                        }
                    }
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

    // Reserve RAX, RCX, RDX as scratch; allocate from R8..R11 + RBX/R12..R15!
    // (When leaf with <= 2 params, RSI/RDI can also be avoided cleanly during param copy)
    let reg_pool: Vec<u8> = if has_calls {
        vec![RBX, R12, R13, R14, R15]
    } else {
        vec![R8, R9, R10, R11, RBX, R12, R13, R14, R15]
    };

    let mut sorted_ivs: Vec<(ValueId, usize, usize)> =
        intervals.iter().map(|(&id, &(s, e))| (id, s, e)).collect();
    sorted_ivs.sort_by_key(|&(_, s, e)| (s, e));

    let mut phi_coalesce_target: HashMap<ValueId, ValueId> = HashMap::new();
    for (_pre, header, lbody) in &loops {
        for phi in &ssa.blocks[*header].phis {
            for &(pred, src_v) in &phi.incoming {
                if lbody.contains(&pred)
                    && src_v != phi.id
                    && !const_ints.contains_key(&src_v)
                    && !const_bools.contains_key(&src_v)
                {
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

    let mut reg_of: HashMap<ValueId, u8> = HashMap::new();
    let mut active: Vec<(usize, u8, ValueId)> = Vec::new();
    let mut free_regs: Vec<u8> = reg_pool.iter().rev().copied().collect();
    let mut used_callee: Vec<u8> = Vec::new();

    for (vid, start, end) in sorted_ivs {
        active.retain(|&(aend, areg, _)| {
            if aend < start {
                free_regs.push(areg);
                false
            } else {
                true
            }
        });
        if let Some(&phi_id) = phi_coalesce_target.get(&vid) {
            if let Some(&phi_reg) = reg_of.get(&phi_id) {
                reg_of.insert(vid, phi_reg);
                continue;
            }
        }
        let reg = free_regs.pop()?;
        if matches!(reg, RBX | R12 | R13 | R14 | R15) && !used_callee.contains(&reg) {
            used_callee.push(reg);
        }
        reg_of.insert(vid, reg);
        active.push((end, reg, vid));
    }

    let total_intervals = intervals.len();
    let unique_phys_regs: BTreeSet<u8> = reg_of.values().copied().collect();
    let reused_regs = total_intervals.saturating_sub(unique_phys_regs.len());
    let spills_avoided = total_intervals.saturating_sub(5);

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

    // Prologue: maintain 16-byte stack alignment when calls exist!
    let need_align_pad = has_calls && used_callee.len().is_multiple_of(2);
    for &r in &used_callee {
        emit_push(&mut code, r);
    }
    if need_align_pad {
        code.extend_from_slice(&[0x48, 0x83, 0xec, 0x08]); // SUB RSP, 8
    }

    // Copy System V ABI params (RDI, RSI, RDX, RCX, R8, R9) into allocated registers safely!
    // Use parallel move via stack push/pop if params overlap R8/R9!
    let abi_regs: [u8; 6] = [RDI, RSI, RDX, RCX, R8, R9];
    let mut param_copies: Vec<(u8, u8)> = Vec::new();
    for &(_, _, pid) in &ssa.params {
        if let Some(&dst) = reg_of.get(&pid) {
            if let Some(SsaInst {
                op: SsaOp::Param(idx, _),
                ..
            }) = inst_by_id.get(&pid)
            {
                let src = abi_regs[*idx];
                if dst != src {
                    param_copies.push((dst, src));
                }
            }
        }
    }
    while !param_copies.is_empty() {
        if let Some(p) = param_copies
            .iter()
            .position(|(d, _)| !param_copies.iter().any(|(_, s)| s == d))
        {
            let (d, s) = param_copies.remove(p);
            emit_mov_rr(&mut code, d, s);
        } else {
            let (_, s0) = param_copies[0];
            emit_mov_rr(&mut code, RAX, s0);
            for (_, s) in &mut param_copies {
                if *s == s0 {
                    *s = RAX;
                }
            }
        }
    }

    let materialize = |code: &mut Vec<u8>, vid: ValueId, scratch: u8| -> Option<u8> {
        if let Some(&c) = const_ints.get(&vid) {
            emit_mov_ri64(code, scratch, c as u64);
            return Some(scratch);
        }
        if let Some(&b) = const_bools.get(&vid) {
            emit_mov_ri64(code, scratch, u64::from(b));
            return Some(scratch);
        }
        reg_of.get(&vid).copied()
    };

    let emit_phi_moves = |code: &mut Vec<u8>, from_bb: BlockId, to_bb: BlockId| -> Option<()> {
        let mut reg_moves: Vec<(u8, u8)> = Vec::new();
        let mut const_moves: Vec<(u8, u64)> = Vec::new();
        for phi in &ssa.blocks[to_bb].phis {
            let Some(&dst) = reg_of.get(&phi.id) else {
                continue;
            };
            if let Some(&(_, src_v)) = phi.incoming.iter().find(|(p, _)| *p == from_bb) {
                if let Some(&c) = const_ints.get(&src_v) {
                    const_moves.push((dst, c as u64));
                } else if let Some(&b) = const_bools.get(&src_v) {
                    const_moves.push((dst, u64::from(b)));
                } else {
                    let sr = *reg_of.get(&src_v)?;
                    if sr != dst {
                        reg_moves.push((dst, sr));
                    }
                }
            }
        }
        while !reg_moves.is_empty() {
            if let Some(p) = reg_moves
                .iter()
                .position(|(d, _)| !reg_moves.iter().any(|(_, s)| s == d))
            {
                let (d, s) = reg_moves.remove(p);
                emit_mov_rr(code, d, s);
            } else {
                let (_, s0) = reg_moves[0];
                emit_mov_rr(code, RAX, s0);
                for (_, s) in &mut reg_moves {
                    if *s == s0 {
                        *s = RAX;
                    }
                }
            }
        }
        for (dst, c) in const_moves {
            emit_mov_ri64(code, dst, c);
        }
        Some(())
    };

    let emit_inst = |code: &mut Vec<u8>,
                     call_patches: &mut Vec<(usize, String)>,
                     inst: &SsaInst|
     -> Option<()> {
        if fused_cmps.contains(&inst.id)
            || matches!(
                inst.op,
                SsaOp::Param(_, _) | SsaOp::ConstInt(_) | SsaOp::ConstBool(_)
            )
        {
            return Some(());
        }
        let dst = reg_of.get(&inst.id).copied();
        match &inst.op {
            SsaOp::Copy(src) => {
                if let Some(rd) = dst {
                    let rs = materialize(code, *src, rd)?;
                    emit_mov_rr(code, rd, rs);
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let rd = dst?;
                let rs = materialize(code, *val, RAX)?;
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
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let rd = dst?;
                let is_signed = val_types.get(lhs) == Some(&SsaType::I64)
                    || val_types.get(rhs) == Some(&SsaType::I64);
                let rc = const_ints.get(rhs).copied();

                // Fast immediate / 3-operand LEA / strength-reduction paths!
                if let Some(c) = rc {
                    if *op == BinOp::Add && (i32::MIN as i128..=i32::MAX as i128).contains(&c) {
                        let rn = materialize(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        emit_alu_ri32(code, 0, rd, c as i32);
                        return Some(());
                    }
                    if *op == BinOp::Sub && (i32::MIN as i128..=i32::MAX as i128).contains(&c) {
                        let rn = materialize(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        emit_alu_ri32(code, 5, rd, c as i32);
                        return Some(());
                    }
                    if *op == BinOp::Mul && c > 0 && (c as u64).is_power_of_two() {
                        let rn = materialize(code, *lhs, RAX)?;
                        let sh = (c as u64).trailing_zeros() as u8;
                        emit_mov_rr(code, rd, rn);
                        if sh > 0 {
                            emit_sh_imm(code, 4, rd, sh);
                        }
                        return Some(());
                    }
                    if *op == BinOp::Div && !is_signed && c > 0 && (c as u64).is_power_of_two() {
                        let rn = materialize(code, *lhs, RAX)?;
                        let sh = (c as u64).trailing_zeros() as u8;
                        emit_mov_rr(code, rd, rn);
                        if sh > 0 {
                            emit_sh_imm(code, 5, rd, sh);
                        }
                        return Some(());
                    }
                    if *op == BinOp::Shl && (0..64).contains(&c) {
                        let rn = materialize(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        if c > 0 {
                            emit_sh_imm(code, 4, rd, c as u8);
                        }
                        return Some(());
                    }
                    if *op == BinOp::Shr && !is_signed && (0..64).contains(&c) {
                        let rn = materialize(code, *lhs, RAX)?;
                        emit_mov_rr(code, rd, rn);
                        if c > 0 {
                            emit_sh_imm(code, 5, rd, c as u8);
                        }
                        return Some(());
                    }
                }

                let rn = materialize(code, *lhs, RAX)?;
                let rm = materialize(code, *rhs, RCX)?;
                match op {
                    BinOp::Add => emit_lea_add(code, rd, rn, rm),
                    BinOp::Sub => {
                        if rd == rm {
                            emit_mov_rr(code, RAX, rn);
                            emit_alu_rr(code, 0x29, RAX, rm);
                            emit_mov_rr(code, rd, RAX);
                        } else {
                            emit_mov_rr(code, rd, rn);
                            emit_alu_rr(code, 0x29, rd, rm);
                        }
                    }
                    BinOp::Mul => {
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
            }
            SsaOp::Call { callee, args, .. } => {
                // Stage args into SysV ABI regs (RDI, RSI, RDX, RCX, R8, R9)
                for (_, av) in args {
                    let r = materialize(code, *av, RAX)?;
                    code.extend_from_slice(&[0x48, 0x83, 0xec, 0x08]); // SUB RSP, 8
                    emit_push(code, r);
                }
                for ai in (0..args.len()).rev() {
                    emit_pop(code, abi_regs[ai]);
                    code.extend_from_slice(&[0x48, 0x83, 0xc4, 0x08]); // ADD RSP, 8
                }
                code.push(0xe8); // CALL rel32
                let rel_pos = code.len();
                code.extend_from_slice(&[0, 0, 0, 0]);
                call_patches.push((rel_pos, callee.clone()));
                if let Some(rd) = dst {
                    emit_mov_rr(code, rd, RAX);
                }
            }
            _ => return None,
        }
        Some(())
    };

    let mut bb_offsets: HashMap<BlockId, usize> = HashMap::new();
    let mut jmp_patches: Vec<(usize, BlockId)> = Vec::new();
    let mut jcc_patches: Vec<(usize, BlockId)> = Vec::new();

    for &bid in &rpo {
        bb_offsets.insert(bid, code.len());

        // 4× Hardware Loop Unrolling for single-path counting loops!
        if let Some(ref plan) = unroll_plan {
            if plan.header == bid {
                let iv_reg = *reg_of.get(&plan.iv_phi)?;
                let const_lim = const_ints.get(&plan.limit_val).copied();
                let can_unroll = match const_lim {
                    Some(c) => c >= 4,
                    None => reg_of.contains_key(&plan.limit_val),
                };
                if can_unroll {
                    let mut j_skip1 = None;
                    if let Some(c) = const_lim {
                        emit_mov_ri64(&mut code, RDX, (c - 4) as u64);
                    } else {
                        let lim_reg = reg_of[&plan.limit_val];
                        emit_cmp_ri32(&mut code, lim_reg, 4);
                        code.extend_from_slice(&[0x0f, 0x80 | CC_B, 0, 0, 0, 0]); // JB .scalar
                        j_skip1 = Some(code.len() - 4);
                        emit_mov_rr(&mut code, RDX, lim_reg);
                        emit_alu_ri32(&mut code, 5, RDX, 4); // RDX = limit - 4
                    }
                    emit_cmp_rr(&mut code, iv_reg, RDX);
                    code.extend_from_slice(&[0x0f, 0x80 | CC_A, 0, 0, 0, 0]); // JA .scalar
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
                        let lim_reg = reg_of[&plan.limit_val];
                        emit_mov_rr(&mut code, RDX, lim_reg);
                        emit_alu_ri32(&mut code, 5, RDX, 4);
                    }
                    emit_cmp_rr(&mut code, iv_reg, RDX);
                    code.extend_from_slice(&[0x0f, 0x80 | CC_BE]); // JBE unroll_top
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

        let bb = &ssa.blocks[bid];
        for inst in &bb.insts {
            emit_inst(&mut code, &mut call_patches, inst)?;
        }

        match bb.term {
            Terminator::Jump(target) => {
                emit_phi_moves(&mut code, bid, target)?;
                code.push(0xe9); // JMP rel32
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

                let mut cc = CC_NE;
                if fused_cmps.contains(&cond) {
                    if let Some(SsaInst {
                        op: SsaOp::BinOp { op, lhs, rhs },
                        ..
                    }) = inst_by_id.get(&cond)
                    {
                        let is_signed = val_types.get(lhs) == Some(&SsaType::I64)
                            || val_types.get(rhs) == Some(&SsaType::I64);
                        cc = cc_for_cmp(*op, is_signed)?;
                        let rn = materialize(&mut code, *lhs, RAX)?;
                        if let Some(&c) = const_ints.get(rhs) {
                            if (i32::MIN as i128..=i32::MAX as i128).contains(&c) {
                                emit_cmp_ri32(&mut code, rn, c as i32);
                            } else {
                                let rm = materialize(&mut code, *rhs, RCX)?;
                                emit_cmp_rr(&mut code, rn, rm);
                            }
                        } else {
                            let rm = materialize(&mut code, *rhs, RCX)?;
                            emit_cmp_rr(&mut code, rn, rm);
                        }
                    }
                } else {
                    let cr = materialize(&mut code, cond, RAX)?;
                    emit_cmp_ri32(&mut code, cr, 0);
                }

                if then_has_phis || else_has_phis {
                    code.extend_from_slice(&[0x0f, 0x80 | (cc ^ 1), 0, 0, 0, 0]);
                    let j_else = code.len() - 4;
                    emit_phi_moves(&mut code, bid, then_bb)?;
                    code.push(0xe9);
                    jmp_patches.push((code.len(), then_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                    let else_tramp = code.len();
                    let rel = (else_tramp as isize) - ((j_else + 4) as isize);
                    code[j_else..j_else + 4].copy_from_slice(&(rel as i32).to_le_bytes());
                    emit_phi_moves(&mut code, bid, else_bb)?;
                    code.push(0xe9);
                    jmp_patches.push((code.len(), else_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    code.extend_from_slice(&[0x0f, 0x80 | cc]);
                    jcc_patches.push((code.len(), then_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                    code.push(0xe9);
                    jmp_patches.push((code.len(), else_bb));
                    code.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
            Terminator::Return(ret_v) => {
                if let Some(v) = ret_v {
                    let r = materialize(&mut code, v, RAX)?;
                    emit_mov_rr(&mut code, RAX, r);
                } else {
                    emit_mov_ri64(&mut code, RAX, 0);
                }
                if need_align_pad {
                    code.extend_from_slice(&[0x48, 0x83, 0xc4, 0x08]); // ADD RSP, 8
                }
                for &r in used_callee.iter().rev() {
                    emit_pop(&mut code, r);
                }
                code.push(0xc3); // RET
            }
            Terminator::Unreachable => {}
        }
    }

    for (site, target) in jmp_patches {
        let to = *bb_offsets.get(&target)?;
        let rel = (to as isize) - ((site + 4) as isize);
        code[site..site + 4].copy_from_slice(&(rel as i32).to_le_bytes());
    }
    for (site, target) in jcc_patches {
        let to = *bb_offsets.get(&target)?;
        let rel = (to as isize) - ((site + 4) as isize);
        code[site..site + 4].copy_from_slice(&(rel as i32).to_le_bytes());
    }

    Some(SsaX86Code {
        bytes: code,
        call_patches,
        loops_unrolled,
        regs_allocated: reg_of.len(),
        reused_regs,
        spills_avoided,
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
                if matches!(inst.op, SsaOp::Call { .. }) {
                    ok = false;
                    break;
                }
                total_insts += 1;
            }
            if !ok || total_insts > 20 {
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
                            op: BinOp::Add,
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
