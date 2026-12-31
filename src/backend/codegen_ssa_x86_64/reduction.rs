//! SSE2 prefix for wrapping sums. The scalar unroller handles the last 0..7 elements.
use super::enc::*;
use crate::opt::ssa::{AffineKernel, LaneTest};

const PADDQ: u8 = 0xd4;
const PSUBQ: u8 = 0xfb;
const PAND: u8 = 0xdb;
const PANDN: u8 = 0xdf;
const PXOR: u8 = 0xef;
const PCMPEQD: u8 = 0x76;
const MOVDQA: u8 = 0x6f;

fn packed(code: &mut Vec<u8>, op: u8, dst: u8, src: u8) {
    code.extend([0x66, 0x0f, op, modrm(3, dst, src)]);
}

fn shuffle(code: &mut Vec<u8>, dst: u8, src: u8, order: u8) {
    packed(code, 0x70, dst, src);
    code.push(order);
}

fn splat(code: &mut Vec<u8>, dst: u8, value: u64) {
    emit_mov_ri64(code, RAX, value);
    emit_movq_xmm_gpr(code, dst, RAX);
    shuffle(code, dst, dst, 0x44);
}

fn horizontal(code: &mut Vec<u8>, dst: u8, src: u8) {
    shuffle(code, 7, src, 0x4e);
    packed(code, PADDQ, 7, src);
    emit_movq_gpr_xmm(code, dst, 7);
}

/// Inputs may be spilled. The caller materializes them into registers or the
/// corresponding scratch (RDX, RCX, RSI). Return the partial sum in RAX and
/// the first unprocessed index in RCX. XMM0..7 are reserved by the allocator.
pub(super) fn emit(
    code: &mut Vec<u8>,
    plan: &AffineKernel,
    vec: u8,
    iv: u8,
    limit: u8,
) -> Option<[usize; 2]> {
    // Normalize to (element & mask) == expected. SSE2 has no packed u64 order comparison.
    let (mask, expected, invert) = match plan.filter {
        None => (None, 0, false),
        Some(f) => match f.test {
            LaneTest::Bits => (Some(f.with), 0, f.keeps_passing),
            LaneTest::Eq => (f.bits, f.with, !f.keeps_passing),
            _ => return None,
        },
    };
    let count_equal = plan.filter.is_some() && plan.map.b != 0;
    let parity = mask == Some(1) && expected == 0;

    emit_mov_rr(code, RCX, iv);
    emit_mov_rr(code, RSI, limit);
    emit_alu_rr(code, 0x29, RSI, RCX);
    code.extend([0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
    let past_end = code.len() - 4;
    emit_cmp_ri32(code, RSI, 16);
    code.extend([0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
    let short = code.len() - 4;
    emit_alu_ri32(code, 4, RSI, -8);
    emit_lea_add(code, RDI, RCX, RSI);
    packed(code, PXOR, 0, 0);
    packed(code, PXOR, 1, 1);
    if count_equal {
        packed(code, PXOR, 2, 2);
    }
    if let Some(m) = mask {
        splat(code, 3, m);
    }
    if parity {
        packed(code, PCMPEQD, 4, 4);
    } else if plan.filter.is_some() {
        splat(code, 4, expected);
    }
    emit_load_mem_off(code, RAX, vec, 0);
    let top = code.len();
    for pair in 0..4 {
        // MOVDQU xmm5, [rax + rcx * 8 + disp8]
        code.extend([0xf3, 0x0f, 0x6f, 0x6c, 0xc8, pair * 16]);
        if plan.filter.is_some() {
            packed(code, MOVDQA, 6, 5);
            if mask.is_some() {
                packed(code, PAND, 6, 3);
            }
            if parity {
                // (x & 1) - 1 gives a full qword mask for even elements.
                packed(code, PADDQ, 6, 4);
            } else {
                // Test both halves of each qword, including high bits of the element.
                packed(code, PCMPEQD, 6, 4);
                shuffle(code, 7, 6, 0xb1);
                packed(code, PAND, 6, 7);
            }
            if count_equal {
                packed(code, PSUBQ, 2, 6);
            }
            packed(code, if invert { PANDN } else { PAND }, 6, 5);
            packed(code, PADDQ, pair % 2, 6);
        } else {
            packed(code, PADDQ, pair % 2, 5);
        }
    }
    emit_alu_ri32(code, 0, RCX, 8);
    emit_cmp_rr(code, RCX, RDI);
    code.extend([0x0f, 0x80 | CC_B]);
    let back = -((code.len() + 4 - top) as i32);
    code.extend(back.to_le_bytes());

    packed(code, PADDQ, 0, 1);
    horizontal(code, RAX, 0);
    if plan.map.a != 1 {
        emit_mov_ri64(code, RDI, plan.map.a);
        emit_imul_rr(code, RAX, RDI);
    }
    if plan.map.b != 0 {
        if count_equal {
            horizontal(code, RDI, 2);
            if invert {
                emit_alu_rr(code, 0x29, RSI, RDI);
            } else {
                emit_mov_rr(code, RSI, RDI);
            }
        }
        if plan.map.b != 1 {
            emit_mov_ri64(code, RDI, plan.map.b);
            emit_imul_rr(code, RSI, RDI);
        }
        emit_alu_rr(code, 0x01, RAX, RSI);
    }
    Some([past_end, short])
}

/// Sum four affine remainders per round. PMULUDQ takes the low dword
/// of each qword, so keep two pairs of numerators in XMM0 and XMM1.
/// XMM0..7 and RAX/RCX are scratch. Return the prefix sum in RAX.
pub(super) fn emit_narrow(code: &mut Vec<u8>, plan: &crate::backend::narrow::Plan, offset: u8) {
    const PMULUDQ: u8 = 0xf4;
    let scale = u64::from(plan.scale);
    emit_movq_xmm_gpr(code, 0, offset);
    splat(code, 1, scale);
    packed(code, PADDQ, 1, 0);
    packed(code, 0x6c, 0, 1); // PUNPCKLQDQ: [offset, offset + scale]
    splat(code, 1, 2 * scale);
    packed(code, PADDQ, 1, 0);
    splat(code, 4, u64::from(plan.multiplier));
    splat(code, 5, u64::from(plan.divisor));
    packed(code, PXOR, 6, 6);
    splat(code, 7, 4 * scale);
    emit_mov_ri64(code, RCX, u64::from(plan.count / 4));

    let top = code.len();
    for pair in 0..2 {
        packed(code, MOVDQA, pair + 2, pair);
        packed(code, PMULUDQ, pair + 2, 4);
    }
    for product in [2, 3] {
        // The shared plan proves this quotient exact over the entire loop.
        packed(code, 0x73, 2, product); // PSRLQ /2, imm8
        code.push((32 + plan.shift) as u8);
        packed(code, PMULUDQ, product, 5);
    }
    for pair in 0..2 {
        packed(code, PADDQ, 6, pair);
        packed(code, PADDQ, pair, 7);
        packed(code, PSUBQ, 6, pair + 2);
    }
    emit_alu_ri32(code, 5, RCX, 1);
    code.extend([0x0f, 0x80 | CC_NE]);
    let back = top as i32 - code.len() as i32 - 4;
    code.extend(back.to_le_bytes());
    horizontal(code, RAX, 6);
}
