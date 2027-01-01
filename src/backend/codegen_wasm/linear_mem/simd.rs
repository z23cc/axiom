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
use crate::opt::ssa::{Affine, AffineReduction, Guard, SsaSimdKind, SsaSimdLoop, VecSimdOp};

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
        SsaSimdKind::PureCompute { .. } | SsaSimdKind::VecMapReduce { .. } => false,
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
            b_first,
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

            let mut reads = [(checked_a, sc.aux), (checked_b, simdl.ptr_b)];
            if *b_first {
                reads.reverse();
            }
            for (checked, ptr) in reads {
                if *checked {
                    emit_vec_range_check(ptr, sc.i64a, simdl.end64, code);
                }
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
        SsaSimdKind::PureCompute { .. } | SsaSimdKind::VecMapReduce { .. } => return None,
    }

    code.push(0x0B); // end if (start < end)
    Some(())
}

/// Phi-form SSA loop computing a branchless `Select` / map-filter-reduce over contiguous
/// 64-bit integer `Vec` element(s) using WASM SIMD128 (`i64x2` + `v128.bitselect`).
pub(super) struct WasmSelectVecLoop {
    pub(super) body_bb: usize,
    pub(super) iv_phi: ValueId,
    pub(super) acc_phi: ValueId,
    pub(super) end_val: ValueId,
    pub(super) end_const: Option<i64>,
    pub(super) signed_iv: bool,
    pub(super) is_xor: bool,
    /// `(vec_get_result_id, invariant_vec_val_id, unchecked)`
    pub(super) vec_gets: Vec<(ValueId, ValueId, bool)>,
    /// Ordered indices into `ssa.blocks[body_bb].insts` to evaluate as `v128` lanes.
    pub(super) ops: Vec<usize>,
    pub(super) delta_mode: SelectDeltaMode,
    /// A map to apply after the loop to the sum and the number of the kept elements.
    pub(super) after: Option<Affine>,
}

pub(super) enum SelectDeltaMode {
    /// `acc_next = acc_phi op delta_val`
    Direct(ValueId),
    /// `acc_next = select(cond, acc_phi op mapped_val, acc_phi)`
    SelectThen { cond: ValueId, mapped: ValueId },
    /// `acc_next = select(cond, acc_phi, acc_phi op mapped_val)`
    SelectElse { cond: ValueId, mapped: ValueId },
}

pub(super) struct SelectVecLocals {
    pub(super) vec_ptrs: Vec<u32>, // i32 data pointer per VecGet
    pub(super) v_vals: BTreeMap<ValueId, u32>, // v128 local per vectorized body inst
}

/// Detect Phi-form single-block `VecGet` integer reduction loops (especially `if`-converted
/// `filter().map().fold()` loops using `SsaOp::Select`) for WASM SIMD128 vectorization.
pub(super) fn detect_wasm_select_vec_loops(
    ssa: &SsaFn,
    val_tys: &BTreeMap<ValueId, SsaType>,
) -> BTreeMap<usize, WasmSelectVecLoop> {
    let mut const_ints: BTreeMap<ValueId, i64> = BTreeMap::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            if let SsaOp::ConstInt(c) = inst.op {
                const_ints.insert(inst.id, c as i64);
            }
        }
    }

    let affine = ssa.affine_reductions();
    let mut out = BTreeMap::new();
    for hdr in &ssa.blocks {
        let affine = affine.get(&hdr.id).filter(|r| r.hoist_pays());
        if let Some(svl) = match_wasm_select_vec_loop(ssa, hdr.id, val_tys, &const_ints, affine) {
            out.insert(hdr.id, svl);
        }
    }
    out
}

fn match_wasm_select_vec_loop(
    ssa: &SsaFn,
    hdr_id: usize,
    val_tys: &BTreeMap<ValueId, SsaType>,
    const_ints: &BTreeMap<ValueId, i64>,
    affine: Option<&AffineReduction>,
) -> Option<WasmSelectVecLoop> {
    let hdr = ssa.blocks.get(hdr_id)?;
    if hdr.phis.len() != 2 {
        return None;
    }
    let Terminator::Branch {
        cond,
        then_bb: body_bb,
        else_bb: exit_bb,
    } = hdr.term
    else {
        return None;
    };
    if body_bb == hdr_id || exit_bb == hdr_id || body_bb == exit_bb {
        return None;
    }
    let cmp_inst = hdr.insts.iter().find(|i| i.id == cond)?;
    let SsaOp::BinOp {
        op: BinOp::Lt,
        lhs: iv_phi,
        rhs: end_val,
    } = cmp_inst.op
    else {
        return None;
    };

    let iv_phi_node = hdr.phis.iter().find(|p| p.id == iv_phi)?;
    let acc_phi_node = hdr.phis.iter().find(|p| p.id != iv_phi)?;
    if !matches!(iv_phi_node.ty, SsaType::U64 | SsaType::I64)
        || !matches!(acc_phi_node.ty, SsaType::U64 | SsaType::I64)
    {
        return None;
    }
    // Match scalar '<', including a signed limit with an unsigned index.
    let signed_iv = iv_phi_node.ty == SsaType::I64 || val_tys.get(&end_val) == Some(&SsaType::I64);

    let body = ssa.blocks.get(body_bb)?;
    if !body.phis.is_empty() || body.term != Terminator::Jump(hdr_id) || body.insts.len() < 3 {
        return None;
    }

    // `end_val` must be loop-invariant (not defined in `body`, and if in `hdr` must be a `ConstInt`).
    if hdr.phis.iter().any(|p| p.id == end_val) || body.insts.iter().any(|i| i.id == end_val) {
        return None;
    }
    let end_const = if hdr.insts.iter().any(|i| i.id == end_val) {
        Some(*const_ints.get(&end_val)?)
    } else {
        const_ints.get(&end_val).copied()
    };

    let iv_next = iv_phi_node.incoming.iter().find(|(p, _)| *p == body_bb)?.1;
    let acc_next = acc_phi_node.incoming.iter().find(|(p, _)| *p == body_bb)?.1;

    // Verify `iv_next == iv_phi + 1` in `body`.
    let iv_next_idx = body.insts.iter().position(|i| i.id == iv_next)?;
    let iv_one_id = match body.insts[iv_next_idx].op {
        SsaOp::BinOp {
            op: BinOp::Add | BinOp::WrapAdd,
            lhs,
            rhs,
        } if lhs == iv_phi && const_ints.get(&rhs) == Some(&1) => rhs,
        SsaOp::BinOp {
            op: BinOp::Add | BinOp::WrapAdd,
            lhs,
            rhs,
        } if rhs == iv_phi && const_ints.get(&lhs) == Some(&1) => lhs,
        _ => return None,
    };

    // SIMD integer arithmetic wraps. The induction increment is safe under
    // the strict loop bound. Other checked operations, including conditional
    // reductions, need a proof before we may reorder or speculate them.
    if body
        .insts
        .iter()
        .any(|inst| inst.id != iv_next && inst.may_overflow())
    {
        return None;
    }

    // Verify `acc_next` is an associative Add/WrapAdd/BitXor reduction into `acc_phi`
    // (either directly or wrapped in a top-level `Select(cond, acc op mapped, acc)`).
    let acc_next_idx = body.insts.iter().position(|i| i.id == acc_next)?;
    let mut skip_indices: BTreeSet<usize> = BTreeSet::new();
    skip_indices.insert(iv_next_idx);
    skip_indices.insert(acc_next_idx);

    let match_acc_binop = |v: ValueId| -> Option<(usize, ValueId, bool)> {
        let idx = body.insts.iter().position(|i| i.id == v)?;
        let SsaOp::BinOp { op, lhs, rhs } = body.insts[idx].op else {
            return None;
        };
        let is_xor = match op {
            BinOp::Add | BinOp::WrapAdd => false,
            BinOp::BitXor => true,
            _ => return None,
        };
        let other = if lhs == acc_phi_node.id {
            rhs
        } else if rhs == acc_phi_node.id {
            lhs
        } else {
            return None;
        };
        if other == acc_phi_node.id {
            return None;
        }
        Some((idx, other, is_xor))
    };

    let (delta_mode, is_xor) = match body.insts[acc_next_idx].op {
        SsaOp::BinOp { .. } => {
            let (_, delta, is_xor) = match_acc_binop(acc_next)?;
            (SelectDeltaMode::Direct(delta), is_xor)
        }
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => {
            if else_val == acc_phi_node.id {
                let (bidx, mapped, is_xor) = match_acc_binop(then_val)?;
                skip_indices.insert(bidx);
                (SelectDeltaMode::SelectThen { cond, mapped }, is_xor)
            } else if then_val == acc_phi_node.id {
                let (bidx, mapped, is_xor) = match_acc_binop(else_val)?;
                skip_indices.insert(bidx);
                (SelectDeltaMode::SelectElse { cond, mapped }, is_xor)
            } else {
                return None;
            }
        }
        _ => return None,
    };

    // Ensure no body instruction other than `iv_next` and `acc_next` escapes `body_bb`.
    let body_defs: BTreeSet<ValueId> = body.insts.iter().map(|i| i.id).collect();
    for bb in &ssa.blocks {
        if bb.id == body_bb {
            continue;
        }
        for phi in &bb.phis {
            for (_, v) in &phi.incoming {
                if body_defs.contains(v) && *v != iv_next && *v != acc_next {
                    return None;
                }
            }
        }
        for inst in &bb.insts {
            for opv in inst.op.operands() {
                if body_defs.contains(&opv) {
                    return None;
                }
            }
        }
        match bb.term {
            Terminator::Branch { cond: c, .. } if body_defs.contains(&c) => return None,
            Terminator::Return(Some(v)) if body_defs.contains(&v) => return None,
            _ => {}
        }
    }

    // Validate every remaining instruction in `body` is pure & 100% vectorizable in `i64x2`.
    let hdr_defs: BTreeSet<ValueId> = hdr.insts.iter().map(|i| i.id).collect();
    let mut vec_gets: Vec<(ValueId, ValueId, bool)> = Vec::new();
    let mut ops: Vec<usize> = Vec::new();
    let mut has_select = !matches!(delta_mode, SelectDeltaMode::Direct(_));

    for (idx, inst) in body.insts.iter().enumerate() {
        if skip_indices.contains(&idx) {
            continue;
        }
        // Skip dead constant `1` used solely by `iv_next`.
        if inst.id == iv_one_id
            && !body.insts.iter().enumerate().any(|(j, other)| {
                !skip_indices.contains(&j) && other.op.operands().contains(&inst.id)
            })
        {
            continue;
        }
        if !matches!(inst.ty, SsaType::U64 | SsaType::I64 | SsaType::Bool) {
            return None;
        }
        match &inst.op {
            SsaOp::VecGet {
                vec_val,
                idx: elem_idx,
                unchecked,
                ..
            } => {
                if *elem_idx != iv_phi
                    || !matches!(inst.ty, SsaType::U64 | SsaType::I64)
                    || body_defs.contains(vec_val)
                    || hdr_defs.contains(vec_val)
                {
                    return None;
                }
                vec_gets.push((inst.id, *vec_val, *unchecked));
            }
            SsaOp::ConstInt(_) | SsaOp::ConstBool(_) => {}
            SsaOp::Copy(v) | SsaOp::Coerce { val: v, .. } | SsaOp::IntToBool(v) => {
                if !matches!(
                    val_tys.get(v),
                    Some(SsaType::U64 | SsaType::I64 | SsaType::Bool)
                ) {
                    return None;
                }
            }
            SsaOp::UnaryOp { op, val } => match op {
                UnaryOp::Not if val_tys.get(val) == Some(&SsaType::Bool) => {}
                UnaryOp::Neg if matches!(val_tys.get(val), Some(SsaType::I64 | SsaType::U64)) => {}
                _ => return None,
            },
            SsaOp::BinOp { op, lhs, rhs } => {
                let lty = val_tys.get(lhs)?;
                let rty = val_tys.get(rhs)?;
                if !matches!(lty, SsaType::U64 | SsaType::I64 | SsaType::Bool)
                    || !matches!(rty, SsaType::U64 | SsaType::I64 | SsaType::Bool)
                {
                    return None;
                }
                match op {
                    BinOp::Add
                    | BinOp::WrapAdd
                    | BinOp::Sub
                    | BinOp::WrapSub
                    | BinOp::Mul
                    | BinOp::WrapMul
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor
                    | BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Gt
                    | BinOp::Le
                    | BinOp::Ge => {}
                    BinOp::Shl | BinOp::Shr => {
                        // WASM `i64x2.shl/shr_*` takes a uniform scalar shift count (`i32`),
                        // so `rhs` must be loop-invariant or a constant.
                        if body_defs.contains(rhs) && !const_ints.contains_key(rhs) {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
            SsaOp::Select { cond, .. } => {
                if val_tys.get(cond) != Some(&SsaType::Bool) {
                    return None;
                }
                has_select = true;
            }
            _ => return None,
        }
        ops.push(idx);
    }

    if vec_gets.is_empty() || !(has_select || affine.is_some()) {
        return None;
    }

    let mut delta_mode = delta_mode;
    if let Some(r) = affine {
        // The lanes only add and count the elements that the guard keeps.
        let mapped = r.elem;
        delta_mode = match r.guard {
            Some(Guard { cond, keeps: true }) => SelectDeltaMode::SelectThen { cond, mapped },
            Some(Guard { cond, keeps: false }) => SelectDeltaMode::SelectElse { cond, mapped },
            None => SelectDeltaMode::Direct(mapped),
        };
        let mut needed = BTreeSet::from([mapped]);
        needed.extend(r.guard.map(|g| g.cond));
        for inst in body.insts.iter().rev() {
            if needed.contains(&inst.id) {
                needed.extend(inst.op.operands());
            }
        }
        ops.retain(|&idx| needed.contains(&body.insts[idx].id));
    }

    // The vector prefix runs before the scalar header. A splat can read only
    // a value from outside the loop, never a skipped update or header local.
    let mut unavailable = body_defs;
    unavailable.extend(hdr_defs);
    unavailable.extend([iv_phi, acc_phi_node.id]);
    for &index in &ops {
        let inst = &body.insts[index];
        // VecGet uses the explicitly advanced pointer checked above.
        if !matches!(inst.op, SsaOp::VecGet { .. }) {
            let mut missing = false;
            inst.op
                .visit_operands(|v| missing |= unavailable.contains(&v));
            if missing {
                return None;
            }
        }
        unavailable.remove(&inst.id);
    }
    let missing = match delta_mode {
        SelectDeltaMode::Direct(v) => unavailable.contains(&v),
        SelectDeltaMode::SelectThen { cond, mapped }
        | SelectDeltaMode::SelectElse { cond, mapped } => {
            unavailable.contains(&cond) || unavailable.contains(&mapped)
        }
    };
    if missing {
        return None;
    }

    Some(WasmSelectVecLoop {
        body_bb,
        iv_phi,
        acc_phi: acc_phi_node.id,
        end_val,
        end_const,
        signed_iv,
        is_xor,
        vec_gets,
        ops,
        delta_mode,
        after: affine.map(|r| r.map),
    })
}

/// Push a `v128` value onto the WASM stack for operand `v` (either a vectorized body local
/// in `v_vals`, or a loop-invariant scalar splatted via `i64x2.splat`).
fn emit_v128_operand(
    v: ValueId,
    v_vals: &BTreeMap<ValueId, u32>,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    code: &mut Vec<u8>,
) -> Option<()> {
    if let Some(&vloc) = v_vals.get(&v) {
        code.push(0x20);
        write_u32_leb(code, vloc);
        return Some(());
    }
    let sloc = *val_locals.get(&v)?;
    if val_tys.get(&v) == Some(&SsaType::Bool) {
        // Convert scalar i32 bool (0/1) -> i64 mask (0 / -1) -> i64x2.splat
        code.push(0x42);
        write_i64_sleb(code, 0);
        code.push(0x20);
        write_u32_leb(code, sloc);
        code.push(0xAD); // i64.extend_i32_u
        code.push(0x7D); // i64.sub (0 -> 0, 1 -> -1)
        code.extend_from_slice(&[0xFD, 0x12]); // i64x2.splat
    } else {
        code.push(0x20);
        write_u32_leb(code, sloc);
        code.extend_from_slice(&[0xFD, 0x12]); // i64x2.splat
    }
    Some(())
}

/// Emit a 2-lane WASM SIMD128 (`i64x2` + `v128.bitselect`) fast-path loop at the top of
/// `svl.header_bb`, updating `iv_phi` and `acc_phi` in-place so the normal scalar `header_bb`
/// + `body_bb` handles 0 or 1 trailing odd element with zero code duplication!
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_wasm_select_vec_loop(
    svl: &WasmSelectVecLoop,
    ssa: &SsaFn,
    sc: &ScratchLocals,
    simdl: &SimdLocals,
    svl_locs: &SelectVecLocals,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    code: &mut Vec<u8>,
) -> Option<()> {
    let iv_loc = *val_locals.get(&svl.iv_phi)?;
    let acc_loc = *val_locals.get(&svl.acc_phi)?;

    // simdl.end64 = end
    if let Some(c) = svl.end_const {
        code.push(0x42);
        write_i64_sleb(code, c);
    } else {
        let end_loc = *val_locals.get(&svl.end_val)?;
        code.push(0x20);
        write_u32_leb(code, end_loc);
    }
    code.push(0x21);
    write_u32_leb(code, simdl.end64);

    // if (iv < end)
    code.push(0x20);
    write_u32_leb(code, iv_loc);
    code.push(0x20);
    write_u32_leb(code, simdl.end64);
    code.push(if svl.signed_iv { 0x53 } else { 0x54 }); // i64.lt_s / i64.lt_u
    code.push(0x04);
    code.push(0x40);

    // sc.i64a = count = end - iv; if (count >= 2 && count <= 0x7FFF_FFFE)
    code.push(0x20);
    write_u32_leb(code, simdl.end64);
    code.push(0x20);
    write_u32_leb(code, iv_loc);
    code.push(0x7D); // i64.sub
    code.push(0x22); // local.tee sc.i64a
    write_u32_leb(code, sc.i64a);
    code.push(0x42);
    write_i64_sleb(code, 2);
    code.push(0x5A); // i64.ge_u
    code.push(0x20);
    write_u32_leb(code, sc.i64a);
    code.push(0x42);
    write_i64_sleb(code, 0x7FFF_FFFE);
    code.push(0x58); // i64.le_u
    code.push(0x71); // i32.and
    code.push(0x04);
    code.push(0x40);

    // sc.end = (count as i32) & -2 (even >= 2); simdl.end64 = iv + (sc.end as u64) for range checks
    code.push(0x20);
    write_u32_leb(code, sc.i64a);
    code.push(0xA7); // i32.wrap_i64
    code.push(0x41);
    write_i64_sleb(code, -2);
    code.push(0x71); // i32.and
    code.push(0x22);
    write_u32_leb(code, sc.end);
    code.push(0xAD); // i64.extend_i32_u
    code.push(0x20);
    write_u32_leb(code, iv_loc);
    code.push(0x7C); // i64.add
    code.push(0x21);
    write_u32_leb(code, simdl.end64);

    // Hoist & bounds-check each Vec data pointer
    let mut vg_ptr_map: BTreeMap<ValueId, u32> = BTreeMap::new();
    for (k, &(vg_id, vec_val, unchecked)) in svl.vec_gets.iter().enumerate() {
        let vptr_loc = svl_locs.vec_ptrs[k];
        emit_load_vec_ptr_i32(vec_val, None, val_locals, code)?;
        code.push(0x21);
        write_u32_leb(code, sc.aux);
        if !unchecked {
            emit_vec_range_check(sc.aux, iv_loc, simdl.end64, code);
        }
        emit_vec_data_at_start(sc.aux, iv_loc, vptr_loc, code);
        vg_ptr_map.insert(vg_id, vptr_loc);
    }

    // simdl.v_acc = v128.const 0; sc.idx = 0
    code.extend_from_slice(&[0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    code.push(0x21);
    write_u32_leb(code, simdl.v_acc);
    // The kept elements to count, by lane, as a mask that is all ones for one of them.
    let counted = match svl.delta_mode {
        SelectDeltaMode::SelectThen { cond, .. } => Some((cond, true)),
        SelectDeltaMode::SelectElse { cond, .. } => Some((cond, false)),
        SelectDeltaMode::Direct(_) => None,
    }
    .filter(|_| svl.after.is_some_and(|map| map.b != 0));
    let v_count = simdl.v_tmp;
    if counted.is_some() {
        code.extend_from_slice(&[0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        code.push(0x21);
        write_u32_leb(code, v_count);
    }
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

    // sc.sz = sc.idx << 3 (byte offset)
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.push(0x41);
    write_i64_sleb(code, 3);
    code.push(0x74); // i32.shl
    code.push(0x21);
    write_u32_leb(code, sc.sz);

    let body = &ssa.blocks[svl.body_bb];
    let mut const_ints: BTreeMap<ValueId, i64> = BTreeMap::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            if let SsaOp::ConstInt(c) = inst.op {
                const_ints.insert(inst.id, c as i64);
            }
        }
    }

    for &idx in &svl.ops {
        let inst = &body.insts[idx];
        let dst_v = *svl_locs.v_vals.get(&inst.id)?;
        match &inst.op {
            SsaOp::VecGet { .. } => {
                let dptr = *vg_ptr_map.get(&inst.id)?;
                code.push(0x20);
                write_u32_leb(code, dptr);
                code.push(0x20);
                write_u32_leb(code, sc.sz);
                code.push(0x6A); // i32.add
                code.extend_from_slice(&[0xFD, 0x00, 0x03, 0x00]); // v128.load align=3 offset=0
            }
            SsaOp::ConstInt(c) => {
                code.push(0x42);
                write_i64_sleb(code, *c as i64);
                code.extend_from_slice(&[0xFD, 0x12]); // i64x2.splat
            }
            SsaOp::ConstBool(b) => {
                code.push(0x42);
                write_i64_sleb(code, if *b { -1 } else { 0 });
                code.extend_from_slice(&[0xFD, 0x12]); // i64x2.splat
            }
            SsaOp::Copy(v) | SsaOp::Coerce { val: v, .. } => {
                emit_v128_operand(*v, &svl_locs.v_vals, val_locals, val_tys, code)?;
            }
            SsaOp::IntToBool(v) => {
                emit_v128_operand(*v, &svl_locs.v_vals, val_locals, val_tys, code)?;
                code.extend_from_slice(&[
                    0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ]);
                code.extend_from_slice(&[0xFD, 0xD7, 0x01]); // i64x2.ne
            }
            SsaOp::UnaryOp { op, val } => match op {
                UnaryOp::Not => {
                    emit_v128_operand(*val, &svl_locs.v_vals, val_locals, val_tys, code)?;
                    code.extend_from_slice(&[0xFD, 0x4D]); // v128.not
                }
                UnaryOp::Neg => {
                    code.extend_from_slice(&[
                        0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    ]);
                    emit_v128_operand(*val, &svl_locs.v_vals, val_locals, val_tys, code)?;
                    code.extend_from_slice(&[0xFD, 0xD1, 0x01]); // i64x2.sub
                }
            },
            SsaOp::BinOp { op, lhs, rhs } => {
                let is_signed = val_tys.get(lhs) == Some(&SsaType::I64)
                    || val_tys.get(rhs) == Some(&SsaType::I64);
                match op {
                    BinOp::Shl | BinOp::Shr => {
                        emit_v128_operand(*lhs, &svl_locs.v_vals, val_locals, val_tys, code)?;
                        if let Some(&c) = const_ints.get(rhs) {
                            code.push(0x41);
                            write_i64_sleb(code, (c as u32 & 63) as i64);
                        } else {
                            let rloc = *val_locals.get(rhs)?;
                            code.push(0x20);
                            write_u32_leb(code, rloc);
                            code.push(0xA7); // i32.wrap_i64
                        }
                        match op {
                            BinOp::Shl => code.extend_from_slice(&[0xFD, 0xCB, 0x01]),
                            BinOp::Shr if is_signed => code.extend_from_slice(&[0xFD, 0xCC, 0x01]),
                            BinOp::Shr => code.extend_from_slice(&[0xFD, 0xCD, 0x01]),
                            _ => unreachable!(),
                        }
                    }
                    BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge if !is_signed => {
                        // Unsigned 64-bit comparison via sign-bit flip (`x ^ i64::MIN`) + signed cmp
                        emit_v128_operand(*lhs, &svl_locs.v_vals, val_locals, val_tys, code)?;
                        code.push(0x42);
                        write_i64_sleb(code, i64::MIN);
                        code.extend_from_slice(&[0xFD, 0x12]); // i64x2.splat
                        code.extend_from_slice(&[0xFD, 0x51]); // v128.xor
                        emit_v128_operand(*rhs, &svl_locs.v_vals, val_locals, val_tys, code)?;
                        code.push(0x42);
                        write_i64_sleb(code, i64::MIN);
                        code.extend_from_slice(&[0xFD, 0x12]);
                        code.extend_from_slice(&[0xFD, 0x51]);
                        match op {
                            BinOp::Lt => code.extend_from_slice(&[0xFD, 0xD8, 0x01]),
                            BinOp::Gt => code.extend_from_slice(&[0xFD, 0xD9, 0x01]),
                            BinOp::Le => code.extend_from_slice(&[0xFD, 0xDA, 0x01]),
                            BinOp::Ge => code.extend_from_slice(&[0xFD, 0xDB, 0x01]),
                            _ => unreachable!(),
                        }
                    }
                    _ => {
                        emit_v128_operand(*lhs, &svl_locs.v_vals, val_locals, val_tys, code)?;
                        emit_v128_operand(*rhs, &svl_locs.v_vals, val_locals, val_tys, code)?;
                        match op {
                            BinOp::Add | BinOp::WrapAdd => {
                                code.extend_from_slice(&[0xFD, 0xCE, 0x01])
                            }
                            BinOp::Sub | BinOp::WrapSub => {
                                code.extend_from_slice(&[0xFD, 0xD1, 0x01])
                            }
                            BinOp::Mul | BinOp::WrapMul => {
                                code.extend_from_slice(&[0xFD, 0xD5, 0x01])
                            }
                            BinOp::BitAnd => code.extend_from_slice(&[0xFD, 0x4E]),
                            BinOp::BitOr => code.extend_from_slice(&[0xFD, 0x50]),
                            BinOp::BitXor => code.extend_from_slice(&[0xFD, 0x51]),
                            BinOp::Eq => code.extend_from_slice(&[0xFD, 0xD6, 0x01]),
                            BinOp::Ne => code.extend_from_slice(&[0xFD, 0xD7, 0x01]),
                            BinOp::Lt => code.extend_from_slice(&[0xFD, 0xD8, 0x01]),
                            BinOp::Gt => code.extend_from_slice(&[0xFD, 0xD9, 0x01]),
                            BinOp::Le => code.extend_from_slice(&[0xFD, 0xDA, 0x01]),
                            BinOp::Ge => code.extend_from_slice(&[0xFD, 0xDB, 0x01]),
                            _ => return None,
                        }
                    }
                }
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                // v128.bitselect(then_v, else_v, cond_mask)
                emit_v128_operand(*then_val, &svl_locs.v_vals, val_locals, val_tys, code)?;
                emit_v128_operand(*else_val, &svl_locs.v_vals, val_locals, val_tys, code)?;
                emit_v128_operand(*cond, &svl_locs.v_vals, val_locals, val_tys, code)?;
                code.extend_from_slice(&[0xFD, 0x52]); // v128.bitselect
            }
            _ => return None,
        }
        code.push(0x21);
        write_u32_leb(code, dst_v);
    }

    // Accumulate lane delta into `simdl.v_acc`
    code.push(0x20);
    write_u32_leb(code, simdl.v_acc);
    match svl.delta_mode {
        SelectDeltaMode::Direct(delta) => {
            emit_v128_operand(delta, &svl_locs.v_vals, val_locals, val_tys, code)?;
        }
        SelectDeltaMode::SelectThen { cond, mapped } => {
            emit_v128_operand(mapped, &svl_locs.v_vals, val_locals, val_tys, code)?;
            code.extend_from_slice(&[0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            emit_v128_operand(cond, &svl_locs.v_vals, val_locals, val_tys, code)?;
            code.extend_from_slice(&[0xFD, 0x52]); // v128.bitselect
        }
        SelectDeltaMode::SelectElse { cond, mapped } => {
            code.extend_from_slice(&[0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            emit_v128_operand(mapped, &svl_locs.v_vals, val_locals, val_tys, code)?;
            emit_v128_operand(cond, &svl_locs.v_vals, val_locals, val_tys, code)?;
            code.extend_from_slice(&[0xFD, 0x52]); // v128.bitselect
        }
    }
    if svl.is_xor {
        code.extend_from_slice(&[0xFD, 0x51]); // v128.xor
    } else {
        code.extend_from_slice(&[0xFD, 0xCE, 0x01]); // i64x2.add
    }
    code.push(0x21);
    write_u32_leb(code, simdl.v_acc);
    if let Some((cond, keeps)) = counted {
        code.push(0x20);
        write_u32_leb(code, v_count);
        emit_v128_operand(cond, &svl_locs.v_vals, val_locals, val_tys, code)?;
        if !keeps {
            code.extend_from_slice(&[0xFD, 0x4D]); // v128.not
        }
        code.extend_from_slice(&[0xFD, 0xD1, 0x01]); // i64x2.sub
        code.push(0x21);
        write_u32_leb(code, v_count);
    }

    // sc.idx += 2; br 0
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.push(0x41);
    write_i64_sleb(code, 2);
    code.push(0x6A);
    code.push(0x21);
    write_u32_leb(code, sc.idx);
    code.push(0x0C);
    write_u32_leb(code, 0);
    code.extend_from_slice(&[0x0B, 0x0B]); // end loop; end block

    // Horizontal reduce `simdl.v_acc` into `acc_phi`
    let red_op = if svl.is_xor { 0x85 } else { 0x7C }; // i64.xor / i64.add
    let emit_total = |lanes: u32, code: &mut Vec<u8>| {
        code.push(0x20);
        write_u32_leb(code, lanes);
        code.extend_from_slice(&[0xFD, 0x1D, 0]); // i64x2.extract_lane 0
        code.push(0x20);
        write_u32_leb(code, lanes);
        code.extend_from_slice(&[0xFD, 0x1D, 1]); // i64x2.extract_lane 1
        code.push(red_op);
    };
    let emit_scale = |by: u64, code: &mut Vec<u8>| {
        if by != 1 {
            code.push(0x42);
            write_i64_sleb(code, by as i64);
            code.push(0x7E); // i64.mul
        }
    };
    code.push(0x20);
    write_u32_leb(code, acc_loc);
    emit_total(simdl.v_acc, code);
    if let Some(Affine { a, b }) = svl.after {
        emit_scale(a, code);
        if b != 0 {
            code.push(0x7C); // i64.add
            if counted.is_some() {
                emit_total(v_count, code);
            } else {
                // Without a guard, the lanes keep each element.
                code.push(0x20);
                write_u32_leb(code, sc.end);
                code.push(0xAD); // i64.extend_i32_u
            }
            emit_scale(b, code);
        }
    }
    code.push(red_op);
    code.push(0x21);
    write_u32_leb(code, acc_loc);

    // Advance `iv_phi += sc.end as u64`
    code.push(0x20);
    write_u32_leb(code, iv_loc);
    code.push(0x20);
    write_u32_leb(code, sc.end);
    code.push(0xAD); // i64.extend_i32_u
    code.push(0x7C); // i64.add
    code.push(0x21);
    write_u32_leb(code, iv_loc);

    code.push(0x0B); // end if (count >= 2)
    code.push(0x0B); // end if (iv < end)
    Some(())
}
