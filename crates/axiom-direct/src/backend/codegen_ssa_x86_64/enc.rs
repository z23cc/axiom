//! x86_64 / SSE2 register constants, `PhysLoc`, and machine instruction encoders.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum PhysLoc {
    Gpr(u8),
    Fpr(u8),
    Spill(usize),
}

// x86_64 GP register codes
pub(super) const RAX: u8 = 0;
pub(super) const RCX: u8 = 1;
pub(super) const RDX: u8 = 2;
pub(super) const RBX: u8 = 3;
pub(super) const RSP: u8 = 4;
pub(super) const RBP: u8 = 5;
pub(super) const RSI: u8 = 6;
pub(super) const RDI: u8 = 7;
pub(super) const R8: u8 = 8;
pub(super) const R9: u8 = 9;
pub(super) const R10: u8 = 10;
pub(super) const R11: u8 = 11;
pub(super) const R12: u8 = 12;
pub(super) const R13: u8 = 13;
pub(super) const R14: u8 = 14;
pub(super) const R15: u8 = 15;

// x86_64 condition codes (for Jcc / SETcc)
pub(super) const CC_B: u8 = 0x2; // unsigned <
pub(super) const CC_AE: u8 = 0x3; // unsigned >=
pub(super) const CC_E: u8 = 0x4; // ==
pub(super) const CC_NE: u8 = 0x5; // !=
pub(super) const CC_BE: u8 = 0x6; // unsigned <=
pub(super) const CC_A: u8 = 0x7; // unsigned >
pub(super) const CC_L: u8 = 0xc; // signed <
pub(super) const CC_GE: u8 = 0xd; // signed >=
pub(super) const CC_LE: u8 = 0xe; // signed <=
pub(super) const CC_G: u8 = 0xf; // signed >

#[inline]
pub(super) fn rex(w: bool, r: u8, x: u8, b: u8) -> u8 {
    0x40 | (if w { 8 } else { 0 }) | (((r >> 3) & 1) << 2) | (((x >> 3) & 1) << 1) | ((b >> 3) & 1)
}
#[inline]
pub(super) fn modrm(m: u8, reg: u8, rm: u8) -> u8 {
    ((m & 3) << 6) | ((reg & 7) << 3) | (rm & 7)
}

pub(super) fn emit_push(code: &mut Vec<u8>, r: u8) {
    if r >= 8 {
        code.push(0x41);
    }
    code.push(0x50 | (r & 7));
}
pub(super) fn emit_pop(code: &mut Vec<u8>, r: u8) {
    if r >= 8 {
        code.push(0x41);
    }
    code.push(0x58 | (r & 7));
}
pub(super) fn emit_mov_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    if dst == src {
        return;
    }
    code.push(rex(true, src, 0, dst));
    code.push(0x89);
    code.push(modrm(3, src, dst));
}
pub(super) fn emit_mov_ri64(code: &mut Vec<u8>, dst: u8, val: u64) {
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
pub(super) fn emit_alu_rr(code: &mut Vec<u8>, op: u8, dst: u8, src: u8) {
    code.push(rex(true, src, 0, dst));
    code.push(op);
    code.push(modrm(3, src, dst));
}
pub(super) fn emit_alu_ri32(code: &mut Vec<u8>, ext: u8, dst: u8, imm: i32) {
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
pub(super) fn emit_imul_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    code.push(rex(true, dst, 0, src));
    code.push(0x0f);
    code.push(0xaf);
    code.push(modrm(3, dst, src));
}
pub(super) fn emit_lea_add(code: &mut Vec<u8>, dst: u8, a: u8, b: u8) {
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
pub(super) fn emit_sh_imm(code: &mut Vec<u8>, ext: u8, dst: u8, imm: u8) {
    code.push(rex(true, 0, 0, dst));
    code.push(0xc1);
    code.push(modrm(3, ext, dst));
    code.push(imm & 63);
}
pub(super) fn emit_sh_cl(code: &mut Vec<u8>, ext: u8, dst: u8) {
    code.push(rex(true, 0, 0, dst));
    code.push(0xd3);
    code.push(modrm(3, ext, dst));
}
pub(super) fn emit_cmp_rr(code: &mut Vec<u8>, a: u8, b: u8) {
    code.push(rex(true, b, 0, a));
    code.push(0x39);
    code.push(modrm(3, b, a));
}
pub(super) fn emit_cmp_ri32(code: &mut Vec<u8>, a: u8, imm: i32) {
    emit_alu_ri32(code, 7, a, imm);
}
pub(super) fn emit_setcc(code: &mut Vec<u8>, dst: u8, cc: u8) {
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
pub(super) fn emit_cmovcc(code: &mut Vec<u8>, dst: u8, src: u8, cc: u8) {
    code.push(rex(true, dst, 0, src));
    code.push(0x0f);
    code.push(0x40 | (cc & 0xf));
    code.push(modrm(3, dst, src));
}
pub(super) fn emit_test_rr(code: &mut Vec<u8>, a: u8, b: u8) {
    code.push(rex(true, b, 0, a));
    code.push(0x85);
    code.push(modrm(3, b, a));
}

// Frame-pointer `[RBP + disp32]` spill loads/stores (GPR & SSE2 FPR)
pub(super) fn emit_load_gpr_rbp(code: &mut Vec<u8>, dst: u8, disp: i32) {
    code.push(rex(true, dst, 0, RBP));
    code.push(0x8b);
    code.push(modrm(2, dst, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}
pub(super) fn emit_store_gpr_rbp(code: &mut Vec<u8>, src: u8, disp: i32) {
    code.push(rex(true, src, 0, RBP));
    code.push(0x89);
    code.push(modrm(2, src, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}
pub(super) fn emit_load_mem_off(code: &mut Vec<u8>, dst: u8, base: u8, disp8: i8) {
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
pub(super) fn emit_store_mem_off(code: &mut Vec<u8>, base: u8, disp8: i8, src: u8) {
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
pub(super) fn emit_load_rax_rcx8(code: &mut Vec<u8>, dst: u8) {
    code.push(rex(true, dst, 0, 0));
    code.push(0x8b);
    code.push(modrm(0, dst, 4));
    code.push(0xc8);
}
/// `MOV [RAX + RCX*8], src` (safe for any src; base=RAX(0), idx=RCX(1))
pub(super) fn emit_store_rax_rcx8(code: &mut Vec<u8>, src: u8) {
    code.push(rex(true, src, 0, 0));
    code.push(0x89);
    code.push(modrm(0, src, 4));
    code.push(0xc8);
}
pub(super) fn emit_load_xmm_rbp(code: &mut Vec<u8>, dst: u8, disp: i32) {
    code.push(0xf2);
    if dst >= 8 {
        code.push(rex(false, dst, 0, RBP));
    }
    code.push(0x0f);
    code.push(0x10);
    code.push(modrm(2, dst, RBP));
    code.extend_from_slice(&disp.to_le_bytes());
}
pub(super) fn emit_store_xmm_rbp(code: &mut Vec<u8>, src: u8, disp: i32) {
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
pub(super) fn emit_movsd_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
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
pub(super) fn emit_movq_xmm_gpr(code: &mut Vec<u8>, dst_xmm: u8, src_gpr: u8) {
    code.push(0x66);
    code.push(rex(true, dst_xmm, 0, src_gpr));
    code.push(0x0f);
    code.push(0x6e);
    code.push(modrm(3, dst_xmm, src_gpr));
}
pub(super) fn emit_movq_gpr_xmm(code: &mut Vec<u8>, dst_gpr: u8, src_xmm: u8) {
    code.push(0x66);
    code.push(rex(true, src_xmm, 0, dst_gpr));
    code.push(0x0f);
    code.push(0x7e);
    code.push(modrm(3, src_xmm, dst_gpr));
}
pub(super) fn emit_sse_sd(code: &mut Vec<u8>, opcode: u8, dst: u8, src: u8) {
    code.push(0xf2);
    if dst >= 8 || src >= 8 {
        code.push(rex(false, dst, 0, src));
    }
    code.push(0x0f);
    code.push(opcode);
    code.push(modrm(3, dst, src));
}
pub(super) fn emit_xorpd_rr(code: &mut Vec<u8>, dst: u8, src: u8) {
    code.push(0x66);
    if dst >= 8 || src >= 8 {
        code.push(rex(false, dst, 0, src));
    }
    code.push(0x0f);
    code.push(0x57);
    code.push(modrm(3, dst, src));
}
pub(super) fn emit_ucomisd(code: &mut Vec<u8>, a: u8, b: u8) {
    code.push(0x66);
    if a >= 8 || b >= 8 {
        code.push(rex(false, a, 0, b));
    }
    code.push(0x0f);
    code.push(0x2e);
    code.push(modrm(3, a, b));
}

pub(super) fn cc_for_cmp(op: BinOp, is_signed: bool) -> Option<u8> {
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
pub(super) fn emit_fcmp_x86(code: &mut Vec<u8>, op: BinOp, a: u8, b: u8) -> Option<u8> {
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
