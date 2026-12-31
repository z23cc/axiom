use super::enc::*;
use crate::backend::narrow::Plan;

// V0..3 hold successive numerator groups, V4 the stride, V5..6 the
// reciprocal and divisor. V24..27 accumulate independently, V28..29
// are temporaries. None are assigned by the scalar register allocator.
pub(super) fn emit(words: &mut Vec<u32>, p: &Plan, iv: u32, acc: u32, bias: u32) {
    let skip = words.len();
    words.push(0); // On a scalar-tail backedge, leave the loop state untouched.
    let add = |d: u32, n: u32, m: u32| 0x4ea0_8400 | (m << 16) | (n << 5) | d;
    words.push(0x4e04_0c00 | (bias << 5)); // DUP V0.4S, Wbias
    for lane in 1..4u32 {
        emit_imm64_reg(words, 1, u64::from(p.scale) * u64::from(lane));
        words.push(enc_add_reg(1, bias, 1));
        words.push(0x4e04_1c20 | (lane << 19)); // INS V0.S[lane], W1
    }
    for (v, x) in [
        (4, p.scale.wrapping_mul(4)),
        (5, p.multiplier),
        (6, p.divisor),
    ] {
        emit_imm64_reg(words, 1, x as u64);
        words.push(0x4e04_0c20 | v);
    }
    for v in 1..4 {
        words.push(add(v, v - 1, 4));
    }
    words.push(add(4, 4, 4));
    words.push(add(4, 4, 4));
    for v in 24..28 {
        words.push(0x4f00_0400 | v);
    }
    emit_imm64_reg(words, 1, u64::from(p.count / 16));
    let top = words.len();
    for v in 0..4 {
        words.push(0x2ea5_c01c | (v << 5)); // UMULL
        words.push(0x6ea5_c01d | (v << 5)); // UMULL2
        words.push(0x4e9d_5b9c); // UZP2 extracts four high words
        words.push(0x6f00_079c | ((64 - p.shift) << 16)); // USHR
        words.push(add(24 + v, 24 + v, v));
        words.push(0x6ea6_9780 | (24 + v)); // MLS sum, quotient, divisor
        words.push(add(v, v, 4));
    }
    words.push(enc_subs_imm(1, 1, 1));
    words.push(enc_b_cond(words.len(), top, COND_NE));
    words.push(add(24, 24, 25));
    words.push(add(26, 26, 27));
    words.push(add(24, 24, 26));
    words.push(0x4eb1_bb18); // ADDV S24, V24.4S
    words.push(0x1e26_0300 | acc); // FMOV Wacc, S24 zero-extends the sum
    emit_imm64_reg(words, iv, u64::from(p.count & !15));
    words[skip] = enc_cbnz(iv, skip, words.len());
}
