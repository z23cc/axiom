//! WebAssembly SIMD128 (`v128`) general loop vectorizer for Full-SSA linear-memory functions.
//!
//! Lowers SSA-recognized loops (`detect_ssa_simd_loops`) directly to 128-bit WASM SIMD128
//! (`i64x2`, `f64x2`, `v128.{and,or,xor}`) with bounds-hoisted pre-checks and scalar odd-tail
//! handling:
//!   - `VecStream`: `for i in start..end { acc op= v[i] }` (`i64x2.add` / `v128.xor`, and
//!     `f64x2.add` when `@fast_math` is set on the enclosing function)
//!   - `VecMap2`: `for i in start..end { dst[i] = a[i] op b[i] }` (strict IEEE-754 exact!)
//!   - `VecAxpy`: `for i in start..end { dst[i] = y[i] +/- x[i] * s }` (strict IEEE-754 exact!)
//!   - `VecAxpyReduce`: `for i in start..end { acc +/-= y[i] +/- x[i] * s }` (strict IEEE-754 exact!)

use super::*;
use crate::opt::ssa::{SsaSimdKind, SsaSimdLoop, VecSimdOp};

pub(super) const VAL_V128: u8 = 0x7B;

pub(super) struct SimdLocals {
    pub(super) ptr_b: u32, // i32
    pub(super) ptr_c: u32, // i32
    pub(super) end64: u32, // i64
    pub(super) f64b: u32,  // f64
    pub(super) v_acc: u32, // v128
    pub(super) v_tmp: u32, // v128
}

pub(super) fn wasm_simd_loop_supported(sl: &SsaSimdLoop, fast_math: bool) -> bool {
    match &sl.kind {
        SsaSimdKind::VecStream { .. } => sl.rop <= 2 || (fast_math && (sl.rop == 3 || sl.rop == 4)),
        SsaSimdKind::VecMap2 { op, is_f64, .. } => {
            if *is_f64 {
                matches!(op, VecSimdOp::Add | VecSimdOp::Sub | VecSimdOp::Mul)
            } else {
                matches!(
                    op,
                    VecSimdOp::Add
                        | VecSimdOp::Sub
                        | VecSimdOp::Mul
                        | VecSimdOp::BitXor
                        | VecSimdOp::BitAnd
                        | VecSimdOp::BitOr
                )
            }
        }
        SsaSimdKind::VecAxpy { .. } | SsaSimdKind::VecAxpyReduce { .. } => true,
        SsaSimdKind::PureCompute { .. } => false,
    }
}

fn emit_load_vec_ptr_i32(
    vec_val: ValueId,
    vec_slot: Option<ValueId>,
    val_locals: &BTreeMap<ValueId, u32>,
    code: &mut Vec<u8>,
) -> Option<()> {
    if let Some(slot) = vec_slot {
        let loc = *val_locals.get(&slot)?;
        code.push(0x20); // local.get slot_addr (i64)
        write_u32_leb(code, loc);
        code.push(0xA7); // i32.wrap_i64
        code.push(0x29); // i64.load offset=0
        code.push(0x03);
        write_u32_leb(code, 0);
        code.push(0xA7); // i32.wrap_i64
    } else {
        let loc = *val_locals.get(&vec_val)?;
        code.push(0x20);
        write_u32_leb(code, loc);
        code.push(0xA7); // i32.wrap_i64
    }
    Some(())
}

/// Emit bounds check for `vec_ptr_local` (AxVec* i32): verifies `start < len && end <= len`
/// using unsigned 64-bit comparisons (catches negative signed `start` too), trapping on OOB.
fn emit_vec_range_check(vec_ptr_local: u32, start_i64: u32, end_i64: u32, code: &mut Vec<u8>) {
    // if (start_u64 >= len_u64 || end_u64 > len_u64) { trap }
    code.push(0x20);
    write_u32_leb(code, start_i64);
    code.push(0x20);
    write_u32_leb(code, vec_ptr_local);
    code.push(0x28); // i32.load offset=4 (len)
    code.push(0x02);
    write_u32_leb(code, 4);
    code.push(0xAD); // i64.extend_i32_u
    code.push(0x5A); // i64.ge_u

    code.push(0x20);
    write_u32_leb(code, end_i64);
    code.push(0x20);
    write_u32_leb(code, vec_ptr_local);
    code.push(0x28); // i32.load offset=4 (len)
    code.push(0x02);
    write_u32_leb(code, 4);
    code.push(0xAD); // i64.extend_i32_u
    code.push(0x56); // i64.gt_u

    code.push(0x72); // i32.or
    code.push(0x04); // if (void)
    code.push(0x40);
    code.push(0x00); // unreachable (trap)
    code.push(0x0B); // end if
}

/// Compute `dst_local = vec.data + ((start_i64 as i32) << 3)`.
fn emit_vec_data_at_start(vec_ptr_local: u32, start_i64: u32, dst_local: u32, code: &mut Vec<u8>) {
    code.push(0x20);
    write_u32_leb(code, vec_ptr_local);
    code.push(0x28); // i32.load offset=0 (data)
    code.push(0x02);
    write_u32_leb(code, 0);
    code.push(0x20);
    write_u32_leb(code, start_i64);
    code.push(0xA7); // i32.wrap_i64
    code.push(0x41); // i32.const 3
    write_i64_sleb(code, 3);
    code.push(0x74); // i32.shl
    code.push(0x6A); // i32.add
    code.push(0x21);
    write_u32_leb(code, dst_local);
}

fn emit_load_scalar_f64(
    scalar_val: ValueId,
    scalar_slot: Option<ValueId>,
    scalar_const: Option<u64>,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    code: &mut Vec<u8>,
) -> Option<()> {
    if let Some(bits) = scalar_const {
        code.push(0x44); // f64.const
        code.extend_from_slice(&bits.to_le_bytes());
    } else if let Some(slot) = scalar_slot {
        let loc = *val_locals.get(&slot)?;
        code.push(0x20);
        write_u32_leb(code, loc);
        code.push(0xA7);
        code.push(0x2B); // f64.load offset=0
        code.push(0x03);
        write_u32_leb(code, 0);
    } else {
        let loc = *val_locals.get(&scalar_val)?;
        code.push(0x20);
        write_u32_leb(code, loc);
        if full_ssa_wasm_val_ty(val_tys.get(&scalar_val)?)? != VAL_F64 {
            code.push(0xBF); // f64.reinterpret_i64
        }
    }
    Some(())
}

/// Emit a complete WASM SIMD128 (`v128`) loop for `sl` inside `cond_bb`.
/// Leaves the WASM operand stack completely balanced (depth unchanged).
pub(super) fn emit_wasm_simd_loop(
    sl: &SsaSimdLoop,
    sc: &ScratchLocals,
    simdl: &SimdLocals,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    code: &mut Vec<u8>,
) -> Option<()> {
    let iv_loc = *val_locals.get(&sl.iv_slot)?;
    let end_loc = *val_locals.get(&sl.end_val)?;

    // sc.i64a = start = *iv_slot; simdl.end64 = end
    code.push(0x20);
    write_u32_leb(code, iv_loc);
    code.push(0xA7);
    code.push(0x29); // i64.load offset=0
    code.push(0x03);
    write_u32_leb(code, 0);
    code.push(0x22); // local.tee sc.i64a
    write_u32_leb(code, sc.i64a);

    code.push(0x20);
    write_u32_leb(code, end_loc);
    code.push(0x22); // local.tee simdl.end64
    write_u32_leb(code, simdl.end64);

    // if (start < end) { ... }
    code.push(if sl.signed { 0x53 } else { 0x54 }); // i64.lt_s / i64.lt_u
    code.push(0x04); // if (void)
    code.push(0x40);

    // Common: sc.len = (end - start) as i32; sc.end = sc.len & -2; sc.idx = 0
    // (Will be computed after range checks so OOB traps before storing final iv!)
    match &sl.kind {
        SsaSimdKind::VecStream {
            vec_val,
            vec_slot,
            checked,
        } => {
            let acc_loc = *val_locals.get(&sl.acc_slot)?;
            emit_load_vec_ptr_i32(*vec_val, *vec_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            if *checked {
                emit_vec_range_check(sc.aux, sc.i64a, simdl.end64, code);
            }
            // Update *iv_slot = end
            code.push(0x20);
            write_u32_leb(code, iv_loc);
            code.push(0xA7);
            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x37); // i64.store offset=0
            code.push(0x03);
            write_u32_leb(code, 0);

            emit_vec_data_at_start(sc.aux, sc.i64a, sc.ptr, code);
            // sc.len = count = (end - start) as i32; sc.end = count & -2
            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x7D); // i64.sub
            code.push(0xA7); // i32.wrap_i64
            code.push(0x22);
            write_u32_leb(code, sc.len);
            code.push(0x41);
            write_i64_sleb(code, -2);
            code.push(0x71); // i32.and
            code.push(0x21);
            write_u32_leb(code, sc.end);

            // simdl.v_acc = v128.const 0
            code.extend_from_slice(&[0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            code.push(0x21);
            write_u32_leb(code, simdl.v_acc);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.idx);

            // 2-lane SIMD128 loop
            code.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]); // block; loop
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.end);
            code.push(0x4F); // i32.ge_u
            code.push(0x0D); // br_if 1
            write_u32_leb(code, 1);

            code.push(0x20);
            write_u32_leb(code, simdl.v_acc);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74); // i32.shl
            code.push(0x6A); // i32.add
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]); // v128.load align=3 offset=0
            match sl.rop {
                0 | 1 => code.extend_from_slice(&[0xFD, 0xCE, 0x01]), // i64x2.add
                2 => code.extend_from_slice(&[0xFD, 0x51]),           // v128.xor
                3 | 4 => code.extend_from_slice(&[0xFD, 0xF0, 0x01]), // f64x2.add
                _ => return None,
            }
            code.push(0x21);
            write_u32_leb(code, simdl.v_acc);

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 2);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C); // br 0
            write_u32_leb(code, 0);
            code.extend_from_slice(&[0x0B, 0x0B]); // end loop; end block

            // Horizontal reduce + combine into *acc_slot, then odd tail element if sc.idx < sc.len
            if sl.rop <= 2 {
                // sc.i64a = lane0 op lane1
                code.push(0x20);
                write_u32_leb(code, simdl.v_acc);
                code.extend_from_slice(&[0xFD, 0x1D, 0]); // i64x2.extract_lane 0
                code.push(0x20);
                write_u32_leb(code, simdl.v_acc);
                code.extend_from_slice(&[0xFD, 0x1D, 1]); // i64x2.extract_lane 1
                code.push(if sl.rop == 2 { 0x85 } else { 0x7C }); // i64.xor / i64.add
                code.push(0x21);
                write_u32_leb(code, sc.i64a);

                // If odd tail: sc.i64a = sc.i64a op data[idx]
                code.push(0x20);
                write_u32_leb(code, sc.idx);
                code.push(0x20);
                write_u32_leb(code, sc.len);
                code.push(0x49); // i32.lt_u
                code.push(0x04);
                code.push(0x40);
                code.push(0x20);
                write_u32_leb(code, sc.i64a);
                code.push(0x20);
                write_u32_leb(code, sc.ptr);
                code.push(0x20);
                write_u32_leb(code, sc.idx);
                code.push(0x41);
                write_i64_sleb(code, 3);
                code.push(0x74);
                code.push(0x6A);
                code.push(0x29); // i64.load offset=0
                code.push(0x03);
                write_u32_leb(code, 0);
                code.push(if sl.rop == 2 { 0x85 } else { 0x7C });
                code.push(0x21);
                write_u32_leb(code, sc.i64a);
                code.push(0x0B);

                // *acc_slot = *acc_slot (add/sub/xor) sc.i64a
                code.push(0x20);
                write_u32_leb(code, acc_loc);
                code.push(0xA7);
                code.push(0x22);
                write_u32_leb(code, sc.src);
                code.push(0x20);
                write_u32_leb(code, sc.src);
                code.push(0x29);
                code.push(0x03);
                write_u32_leb(code, 0);
                code.push(0x20);
                write_u32_leb(code, sc.i64a);
                code.push(match sl.rop {
                    0 => 0x7C, // i64.add
                    1 => 0x7D, // i64.sub
                    2 => 0x85, // i64.xor
                    _ => unreachable!(),
                });
                code.push(0x37); // i64.store offset=0
                code.push(0x03);
                write_u32_leb(code, 0);
            } else {
                // f64 (@fast_math): sc.f64a = lane0 + lane1 (+ odd tail)
                code.push(0x20);
                write_u32_leb(code, simdl.v_acc);
                code.extend_from_slice(&[0xFD, 0x21, 0]); // f64x2.extract_lane 0
                code.push(0x20);
                write_u32_leb(code, simdl.v_acc);
                code.extend_from_slice(&[0xFD, 0x21, 1]); // f64x2.extract_lane 1
                code.push(0xA0); // f64.add
                code.push(0x21);
                write_u32_leb(code, sc.f64a);

                code.push(0x20);
                write_u32_leb(code, sc.idx);
                code.push(0x20);
                write_u32_leb(code, sc.len);
                code.push(0x49); // i32.lt_u
                code.push(0x04);
                code.push(0x40);
                code.push(0x20);
                write_u32_leb(code, sc.f64a);
                code.push(0x20);
                write_u32_leb(code, sc.ptr);
                code.push(0x20);
                write_u32_leb(code, sc.idx);
                code.push(0x41);
                write_i64_sleb(code, 3);
                code.push(0x74);
                code.push(0x6A);
                code.push(0x2B); // f64.load offset=0
                code.push(0x03);
                write_u32_leb(code, 0);
                code.push(0xA0); // f64.add
                code.push(0x21);
                write_u32_leb(code, sc.f64a);
                code.push(0x0B);

                // *acc_slot = *acc_slot +/- sc.f64a
                code.push(0x20);
                write_u32_leb(code, acc_loc);
                code.push(0xA7);
                code.push(0x22);
                write_u32_leb(code, sc.src);
                code.push(0x20);
                write_u32_leb(code, sc.src);
                code.push(0x2B); // f64.load offset=0
                code.push(0x03);
                write_u32_leb(code, 0);
                code.push(0x20);
                write_u32_leb(code, sc.f64a);
                code.push(if sl.rop == 4 { 0xA1 } else { 0xA0 }); // f64.sub / f64.add
                code.push(0x39); // f64.store offset=0
                code.push(0x03);
                write_u32_leb(code, 0);
            }
        }
        SsaSimdKind::VecMap2 {
            dst_vec,
            dst_slot,
            a_vec,
            a_slot,
            b_vec,
            b_slot,
            op,
            is_f64,
            checked_dst,
            checked_a,
            checked_b,
        } => {
            // Load AxVec* handles into sc.aux (a), simdl.ptr_b (b), simdl.ptr_c (dst)
            emit_load_vec_ptr_i32(*a_vec, *a_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            emit_load_vec_ptr_i32(*b_vec, *b_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, simdl.ptr_b);
            emit_load_vec_ptr_i32(*dst_vec, *dst_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, simdl.ptr_c);

            if *checked_a {
                emit_vec_range_check(sc.aux, sc.i64a, simdl.end64, code);
            }
            if *checked_b {
                emit_vec_range_check(simdl.ptr_b, sc.i64a, simdl.end64, code);
            }
            if *checked_dst {
                emit_vec_range_check(simdl.ptr_c, sc.i64a, simdl.end64, code);
            }

            // Update *iv_slot = end
            code.push(0x20);
            write_u32_leb(code, iv_loc);
            code.push(0xA7);
            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x37);
            code.push(0x03);
            write_u32_leb(code, 0);

            // Advance data pointers by start*8: sc.ptr = a_data, simdl.ptr_b = b_data, simdl.ptr_c = dst_data
            emit_vec_data_at_start(sc.aux, sc.i64a, sc.ptr, code);
            emit_vec_data_at_start(simdl.ptr_b, sc.i64a, simdl.ptr_b, code);
            emit_vec_data_at_start(simdl.ptr_c, sc.i64a, simdl.ptr_c, code);

            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x7D);
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.len);
            code.push(0x41);
            write_i64_sleb(code, -2);
            code.push(0x71);
            code.push(0x21);
            write_u32_leb(code, sc.end);

            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.idx);

            // 2-lane SIMD128 loop (sc.sz = byte_off = sc.idx << 3)
            code.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.end);
            code.push(0x4F);
            code.push(0x0D);
            write_u32_leb(code, 1);

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x21);
            write_u32_leb(code, sc.sz);

            // dst_addr
            code.push(0x20);
            write_u32_leb(code, simdl.ptr_c);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            // v128.load(a + sz)
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]);
            // v128.load(b + sz)
            code.push(0x20);
            write_u32_leb(code, simdl.ptr_b);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]);

            match (*is_f64, *op) {
                (true, VecSimdOp::Add) => code.extend_from_slice(&[0xFD, 0xF0, 0x01]),
                (true, VecSimdOp::Sub) => code.extend_from_slice(&[0xFD, 0xF1, 0x01]),
                (true, VecSimdOp::Mul) => code.extend_from_slice(&[0xFD, 0xF2, 0x01]),
                (false, VecSimdOp::Add) => code.extend_from_slice(&[0xFD, 0xCE, 0x01]),
                (false, VecSimdOp::Sub) => code.extend_from_slice(&[0xFD, 0xD1, 0x01]),
                (false, VecSimdOp::Mul) => code.extend_from_slice(&[0xFD, 0xD5, 0x01]),
                (false, VecSimdOp::BitAnd) => code.extend_from_slice(&[0xFD, 0x4E]),
                (false, VecSimdOp::BitOr) => code.extend_from_slice(&[0xFD, 0x50]),
                (false, VecSimdOp::BitXor) => code.extend_from_slice(&[0xFD, 0x51]),
                _ => return None,
            }
            code.extend_from_slice(&[0xFD, 0x0B, 0x03, 0x00]); // v128.store align=3 offset=0

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 2);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.extend_from_slice(&[0x0B, 0x0B]);

            // Odd scalar tail
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x49);
            code.push(0x04);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x21);
            write_u32_leb(code, sc.sz);

            code.push(0x20);
            write_u32_leb(code, simdl.ptr_c);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);

            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.push(if *is_f64 { 0x2B } else { 0x29 });
            code.push(0x03);
            write_u32_leb(code, 0);

            code.push(0x20);
            write_u32_leb(code, simdl.ptr_b);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.push(if *is_f64 { 0x2B } else { 0x29 });
            code.push(0x03);
            write_u32_leb(code, 0);

            match (*is_f64, *op) {
                (true, VecSimdOp::Add) => code.push(0xA0),
                (true, VecSimdOp::Sub) => code.push(0xA1),
                (true, VecSimdOp::Mul) => code.push(0xA2),
                (false, VecSimdOp::Add) => code.push(0x7C),
                (false, VecSimdOp::Sub) => code.push(0x7D),
                (false, VecSimdOp::Mul) => code.push(0x7E),
                (false, VecSimdOp::BitAnd) => code.push(0x83),
                (false, VecSimdOp::BitOr) => code.push(0x84),
                (false, VecSimdOp::BitXor) => code.push(0x85),
                _ => return None,
            }
            code.push(if *is_f64 { 0x39 } else { 0x37 });
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x0B); // end if odd tail
        }
        SsaSimdKind::VecAxpy {
            dst_vec,
            dst_slot,
            y_vec,
            y_slot,
            x_vec,
            x_slot,
            scalar_val,
            scalar_slot,
            scalar_const,
            is_sub,
            checked_dst,
            checked_y,
            checked_x,
        } => {
            emit_load_vec_ptr_i32(*y_vec, *y_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            emit_load_vec_ptr_i32(*x_vec, *x_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, simdl.ptr_b);
            emit_load_vec_ptr_i32(*dst_vec, *dst_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, simdl.ptr_c);

            if *checked_y {
                emit_vec_range_check(sc.aux, sc.i64a, simdl.end64, code);
            }
            if *checked_x {
                emit_vec_range_check(simdl.ptr_b, sc.i64a, simdl.end64, code);
            }
            if *checked_dst {
                emit_vec_range_check(simdl.ptr_c, sc.i64a, simdl.end64, code);
            }

            // Update *iv_slot = end
            code.push(0x20);
            write_u32_leb(code, iv_loc);
            code.push(0xA7);
            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x37);
            code.push(0x03);
            write_u32_leb(code, 0);

            // Load scalar into simdl.f64b and splat into simdl.v_tmp
            emit_load_scalar_f64(
                *scalar_val,
                *scalar_slot,
                *scalar_const,
                val_locals,
                val_tys,
                code,
            )?;
            code.push(0x22);
            write_u32_leb(code, simdl.f64b);
            code.extend_from_slice(&[0xFD, 0x14]); // f64x2.splat
            code.push(0x21);
            write_u32_leb(code, simdl.v_tmp);

            emit_vec_data_at_start(sc.aux, sc.i64a, sc.ptr, code);
            emit_vec_data_at_start(simdl.ptr_b, sc.i64a, simdl.ptr_b, code);
            emit_vec_data_at_start(simdl.ptr_c, sc.i64a, simdl.ptr_c, code);

            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x7D);
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.len);
            code.push(0x41);
            write_i64_sleb(code, -2);
            code.push(0x71);
            code.push(0x21);
            write_u32_leb(code, sc.end);

            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.idx);

            code.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.end);
            code.push(0x4F);
            code.push(0x0D);
            write_u32_leb(code, 1);

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x21);
            write_u32_leb(code, sc.sz);

            code.push(0x20);
            write_u32_leb(code, simdl.ptr_c);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            // y[i..i+2]
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]);
            // x[i..i+2] * s
            code.push(0x20);
            write_u32_leb(code, simdl.ptr_b);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]);
            code.push(0x20);
            write_u32_leb(code, simdl.v_tmp);
            code.extend_from_slice(&[0xFD, 0xF2, 0x01]); // f64x2.mul
            code.extend_from_slice(if *is_sub {
                &[0xFD, 0xF1, 0x01] // f64x2.sub
            } else {
                &[0xFD, 0xF0, 0x01] // f64x2.add
            });
            code.extend_from_slice(&[0xFD, 0x0B, 0x03, 0x00]); // v128.store

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 2);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.extend_from_slice(&[0x0B, 0x0B]);

            // Odd scalar tail
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x49);
            code.push(0x04);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x21);
            write_u32_leb(code, sc.sz);

            code.push(0x20);
            write_u32_leb(code, simdl.ptr_c);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);

            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.push(0x2B);
            code.push(0x03);
            write_u32_leb(code, 0);

            code.push(0x20);
            write_u32_leb(code, simdl.ptr_b);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.push(0x2B);
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x20);
            write_u32_leb(code, simdl.f64b);
            code.push(0xA2); // f64.mul
            code.push(if *is_sub { 0xA1 } else { 0xA0 });
            code.push(0x39); // f64.store
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x0B);
        }
        SsaSimdKind::VecAxpyReduce {
            y_vec,
            y_slot,
            x_vec,
            x_slot,
            scalar_val,
            scalar_slot,
            scalar_const,
            is_sub,
            checked_y,
            checked_x,
        } => {
            let acc_loc = *val_locals.get(&sl.acc_slot)?;
            emit_load_vec_ptr_i32(*y_vec, *y_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            emit_load_vec_ptr_i32(*x_vec, *x_slot, val_locals, code)?;
            code.push(0x21);
            write_u32_leb(code, simdl.ptr_b);

            if *checked_y {
                emit_vec_range_check(sc.aux, sc.i64a, simdl.end64, code);
            }
            if *checked_x {
                emit_vec_range_check(simdl.ptr_b, sc.i64a, simdl.end64, code);
            }

            // Update *iv_slot = end
            code.push(0x20);
            write_u32_leb(code, iv_loc);
            code.push(0xA7);
            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x37);
            code.push(0x03);
            write_u32_leb(code, 0);

            // Load scalar & splat
            emit_load_scalar_f64(
                *scalar_val,
                *scalar_slot,
                *scalar_const,
                val_locals,
                val_tys,
                code,
            )?;
            code.push(0x22);
            write_u32_leb(code, simdl.f64b);
            code.extend_from_slice(&[0xFD, 0x14]); // f64x2.splat
            code.push(0x21);
            write_u32_leb(code, simdl.v_tmp);

            // Load current acc into sc.f64a
            code.push(0x20);
            write_u32_leb(code, acc_loc);
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.src);
            code.push(0x2B);
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.f64a);

            emit_vec_data_at_start(sc.aux, sc.i64a, sc.ptr, code);
            emit_vec_data_at_start(simdl.ptr_b, sc.i64a, simdl.ptr_b, code);

            code.push(0x20);
            write_u32_leb(code, simdl.end64);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x7D);
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.len);
            code.push(0x41);
            write_i64_sleb(code, -2);
            code.push(0x71);
            code.push(0x21);
            write_u32_leb(code, sc.end);

            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.idx);

            let acc_op = if sl.rop == 4 { 0xA1 } else { 0xA0 }; // f64.sub / f64.add
            code.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.end);
            code.push(0x4F);
            code.push(0x0D);
            write_u32_leb(code, 1);

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x21);
            write_u32_leb(code, sc.sz);

            // simdl.v_acc = y[i..i+2] +/- x[i..i+2] * s
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]);
            code.push(0x20);
            write_u32_leb(code, simdl.ptr_b);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]);
            code.push(0x20);
            write_u32_leb(code, simdl.v_tmp);
            code.extend_from_slice(&[0xFD, 0xF2, 0x01]);
            code.extend_from_slice(if *is_sub {
                &[0xFD, 0xF1, 0x01]
            } else {
                &[0xFD, 0xF0, 0x01]
            });
            code.push(0x21);
            write_u32_leb(code, simdl.v_acc);

            // Strict left-to-right IEEE-754 accumulation: acc = (acc +/- lane0) +/- lane1
            code.push(0x20);
            write_u32_leb(code, sc.f64a);
            code.push(0x20);
            write_u32_leb(code, simdl.v_acc);
            code.extend_from_slice(&[0xFD, 0x21, 0]);
            code.push(acc_op);
            code.push(0x20);
            write_u32_leb(code, simdl.v_acc);
            code.extend_from_slice(&[0xFD, 0x21, 1]);
            code.push(acc_op);
            code.push(0x21);
            write_u32_leb(code, sc.f64a);

            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 2);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.extend_from_slice(&[0x0B, 0x0B]);

            // Odd scalar tail
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x49);
            code.push(0x04);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x21);
            write_u32_leb(code, sc.sz);

            code.push(0x20);
            write_u32_leb(code, sc.f64a);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.push(0x2B);
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x20);
            write_u32_leb(code, simdl.ptr_b);
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x6A);
            code.push(0x2B);
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x20);
            write_u32_leb(code, simdl.f64b);
            code.push(0xA2);
            code.push(if *is_sub { 0xA1 } else { 0xA0 });
            code.push(acc_op);
            code.push(0x21);
            write_u32_leb(code, sc.f64a);
            code.push(0x0B);

            // Store updated acc back to *acc_slot
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x20);
            write_u32_leb(code, sc.f64a);
            code.push(0x39);
            code.push(0x03);
            write_u32_leb(code, 0);
        }
        SsaSimdKind::PureCompute { .. } => return None,
    }

    code.push(0x0B); // end if (start < end)
    Some(())
}
