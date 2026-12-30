//! AArch64 / scalar FP register constants, `PhysLoc`, and machine instruction encoders.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum PhysLoc {
    Gpr(u32),
    Fpr(u32),
    Spill(usize),
}

// AArch64 condition codes
pub(super) const COND_EQ: u32 = 0x0;
pub(super) const COND_NE: u32 = 0x1;
pub(super) const COND_CS: u32 = 0x2; // unsigned >=
pub(super) const COND_CC: u32 = 0x3; // unsigned < (LO)
pub(super) const COND_MI: u32 = 0x4; // N==1 (IEEE-754 FP <)
pub(super) const COND_HI: u32 = 0x8; // unsigned >
pub(super) const COND_LS: u32 = 0x9; // unsigned <= (and IEEE-754 FP <=)
pub(super) const COND_GE: u32 = 0xa; // signed >= (and IEEE-754 FP >=)
pub(super) const COND_LT: u32 = 0xb; // signed <
pub(super) const COND_GT: u32 = 0xc; // signed > (and IEEE-754 FP >)
pub(super) const COND_LE: u32 = 0xd; // signed <=

#[inline]
pub(super) fn enc_mov_reg(rd: u32, rm: u32) -> u32 {
    0xaa00_03e0 | ((rm & 31) << 16) | (rd & 31)
}
#[inline]
pub(super) fn enc_add_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8b00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_add_reg_lsl(rd: u32, rn: u32, rm: u32, shift: u32) -> u32 {
    0x8b00_0000 | ((rm & 31) << 16) | ((shift & 63) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_sub_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xcb00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_sub_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0xd100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_subs_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0xf100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_subs_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xeb00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_mul(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9b00_7c00 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_udiv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_0800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_sdiv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_0c00 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_msub(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 {
    0x9b00_8000 | ((rm & 31) << 16) | ((ra & 31) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_and_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8a00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_orr_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xaa00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_eor_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xca00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_lslv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_lsrv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2400 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_asrv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_lsl_imm(rd: u32, rn: u32, shift: u32) -> u32 {
    let immr = (64 - shift) & 63;
    let imms = 63 - shift;
    0xd340_0000 | (immr << 16) | (imms << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_lsr_imm(rd: u32, rn: u32, shift: u32) -> u32 {
    0xd340_fc00 | ((shift & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_cmp_reg(rn: u32, rm: u32) -> u32 {
    0xeb00_001f | ((rm & 31) << 16) | ((rn & 31) << 5)
}
#[inline]
pub(super) fn enc_cmp_imm(rn: u32, imm12: u32) -> u32 {
    0xf100_001f | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5)
}
#[inline]
pub(super) fn enc_cset(rd: u32, cond: u32) -> u32 {
    0x9a9f_07e0 | (((cond ^ 1) & 0xf) << 12) | (rd & 31)
}
#[inline]
pub(super) fn enc_csel(rd: u32, rn: u32, rm: u32, cond: u32) -> u32 {
    0x9a80_0000 | ((rm & 31) << 16) | ((cond & 0xf) << 12) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_fcsel(dd: u32, dn: u32, dm: u32, cond: u32) -> u32 {
    0x1e60_0c00 | ((dm & 31) << 16) | ((cond & 0xf) << 12) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_crc32b(rd: u32, rn: u32, rm: u32) -> u32 {
    0x1ac0_4000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_b(from: usize, to: usize) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0x1400_0000 | ((off as u32) & 0x03ff_ffff)
}
#[inline]
pub(super) fn enc_b_cond(from: usize, to: usize, cond: u32) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0x5400_0000 | (((off as u32) & 0x7ffff) << 5) | (cond & 0xf)
}
/// For targets outside the local instruction sequence, check the signed imm19
/// at the actual branch site before encoding it.
pub(super) fn try_enc_b_cond(from: usize, to: usize, cond: u32) -> Option<u32> {
    let delta = to as isize - from as isize;
    (-(1 << 18)..(1 << 18))
        .contains(&delta)
        .then(|| enc_b_cond(from, to, cond))
}

#[test]
fn conditional_branch_checks_both_ends_of_a_distant_kernel() {
    let entry = 16;
    let start = entry + (1 << 18) - 1;
    assert!(try_enc_b_cond(entry, start, COND_CS).is_some());
    assert!(try_enc_b_cond(entry, start + 1, COND_CS).is_none());
    // The entry can reach the kernel even if the tail cannot reach the scalar loop.
    let scalar = entry + 1;
    assert!(try_enc_b_cond(start + 2, scalar, COND_LS).is_some());
    assert!(try_enc_b_cond(start + 3, scalar, COND_LS).is_none());
    assert!(try_enc_b_cond(start + 26, scalar, COND_LS).is_none());
}

#[inline]
pub(super) fn enc_cbz(rt: u32, from: usize, to: usize) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0xb400_0000 | (((off as u32) & 0x7ffff) << 5) | (rt & 31)
}
#[inline]
pub(super) fn enc_cbnz(rt: u32, from: usize, to: usize) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0xb500_0000 | (((off as u32) & 0x7ffff) << 5) | (rt & 31)
}
#[inline]
pub(super) fn enc_cbz_w(rt: u32, from: usize, to: usize) -> u32 {
    let off = (to as isize - from as isize) as i32;
    0x3400_0000 | (((off as u32) & 0x7ffff) << 5) | (rt & 31)
}
#[inline]
pub(super) fn enc_tst_imm1(rn: u32) -> u32 {
    // ANDS XZR, Xn, #1
    0xf240_001f | ((rn & 31) << 5)
}
#[inline]
pub(super) fn enc_ldp_post16(rt1: u32, rt2: u32, rn: u32) -> u32 {
    // LDP Xt1, Xt2, [Xn], #16
    0xa8c1_0000 | ((rt2 & 31) << 10) | ((rn & 31) << 5) | (rt1 & 31)
}

// Frame-pointer [X29, #slot*8] spill loads/stores (GPR & FPR)
#[inline]
pub(super) fn enc_ldr_x_fp(rd: u32, slot: usize) -> u32 {
    0xf940_03a0 | (((slot as u32) & 0xfff) << 10) | (rd & 31)
}
#[inline]
pub(super) fn enc_str_x_fp(rs: u32, slot: usize) -> u32 {
    0xf900_03a0 | (((slot as u32) & 0xfff) << 10) | (rs & 31)
}
#[inline]
pub(super) fn enc_ldr_x_uoff(rd: u32, rn: u32, word_off: u32) -> u32 {
    0xf940_0000 | ((word_off & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_str_x_uoff(rs: u32, rn: u32, word_off: u32) -> u32 {
    0xf900_0000 | ((word_off & 0xfff) << 10) | ((rn & 31) << 5) | (rs & 31)
}
#[inline]
pub(super) fn enc_ldr_x_reg_lsl3(rd: u32, rn: u32, rm: u32) -> u32 {
    0xf860_7800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}
#[inline]
pub(super) fn enc_str_x_reg_lsl3(rs: u32, rn: u32, rm: u32) -> u32 {
    0xf820_7800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rs & 31)
}
#[inline]
pub(super) fn enc_blr(rn: u32) -> u32 {
    0xd63f_0000 | ((rn & 31) << 5)
}
#[inline]
pub(super) fn enc_ldr_d_fp(dd: u32, slot: usize) -> u32 {
    0xfd40_03a0 | (((slot as u32) & 0xfff) << 10) | (dd & 31)
}
#[inline]
pub(super) fn enc_str_d_fp(ds: u32, slot: usize) -> u32 {
    0xfd00_03a0 | (((slot as u32) & 0xfff) << 10) | (ds & 31)
}

// IEEE-754 double-precision FP instructions
#[inline]
pub(super) fn enc_fmov_d(dd: u32, dn: u32) -> u32 {
    0x1e60_4000 | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fmov_d_from_x(dd: u32, xn: u32) -> u32 {
    0x9e67_0000 | ((xn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fmov_x_from_d(xd: u32, dn: u32) -> u32 {
    0x9e66_0000 | ((dn & 31) << 5) | (xd & 31)
}
#[inline]
pub(super) fn enc_fadd(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_2800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fsub(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_3800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fmul(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_0800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fdiv(dd: u32, dn: u32, dm: u32) -> u32 {
    0x1e60_1800 | ((dm & 31) << 16) | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fneg(dd: u32, dn: u32) -> u32 {
    0x1e61_4000 | ((dn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_fcmp(dn: u32, dm: u32) -> u32 {
    0x1e60_2000 | ((dm & 31) << 16) | ((dn & 31) << 5)
}

// NEON instructions on two 64-bit lanes
#[inline]
fn enc_neon_3same(base: u32, vd: u32, vn: u32, vm: u32) -> u32 {
    base | ((vm & 31) << 16) | ((vn & 31) << 5) | (vd & 31)
}
#[inline]
pub(super) fn enc_add_2d(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x4ee0_8400, vd, vn, vm)
}
#[inline]
pub(super) fn enc_and_16b(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x4e20_1c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_bic_16b(vd: u32, vn: u32, vm: u32) -> u32 {
    // Vd = Vn & !Vm
    enc_neon_3same(0x4e60_1c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_orr_16b(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x4ea0_1c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_eor_16b(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x6e20_1c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_shr_2d(vd: u32, vn: u32, count: u32, signed: bool) -> u32 {
    // SSHR or USHR by 1 to 64
    let base = if signed { 0x4f00_0400 } else { 0x6f00_0400 };
    base | ((128 - count) << 16) | ((vn & 31) << 5) | (vd & 31)
}
#[inline]
pub(super) fn enc_cmtst_2d(vd: u32, vn: u32, vm: u32) -> u32 {
    // Vd = (Vn & Vm) != 0 ? -1 : 0
    enc_neon_3same(0x4ee0_8c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_cmeq_2d(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x6ee0_8c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_cmhi_2d(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x6ee0_3400, vd, vn, vm)
}
#[inline]
pub(super) fn enc_cmhs_2d(vd: u32, vn: u32, vm: u32) -> u32 {
    enc_neon_3same(0x6ee0_3c00, vd, vn, vm)
}
#[inline]
pub(super) fn enc_dup_2d(vd: u32, xn: u32) -> u32 {
    0x4e08_0c00 | ((xn & 31) << 5) | (vd & 31)
}
#[inline]
pub(super) fn enc_movi_2d_zero(vd: u32) -> u32 {
    0x6f00_e400 | (vd & 31)
}
#[inline]
pub(super) fn enc_addp_d(dd: u32, vn: u32) -> u32 {
    // ADDP Dd, Vn.2D
    0x5ef1_b800 | ((vn & 31) << 5) | (dd & 31)
}
#[inline]
pub(super) fn enc_ldp_q_post32(qt1: u32, qt2: u32, xn: u32) -> u32 {
    // LDP Qt1, Qt2, [Xn], #32
    0xacc1_0000 | ((qt2 & 31) << 10) | ((xn & 31) << 5) | (qt1 & 31)
}

pub(super) fn emit_imm64_reg(words: &mut Vec<u32>, rd: u32, val: u64) {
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

pub(super) fn cond_for_cmp(op: BinOp, is_signed: bool) -> Option<u32> {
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

pub(super) fn cond_for_fcmp(op: BinOp) -> Option<u32> {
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
