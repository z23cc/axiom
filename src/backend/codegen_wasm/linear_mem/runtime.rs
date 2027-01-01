//! WebAssembly Full-SSA `RuntimeCall` lowering (`Str.*`, `Vec.*`, `Map.*`, `SMap.*`).

use super::super::collections::sort::SortKey;
use super::*;

/// Makes the value on the stack the word that a map or a vector keeps.
fn word_from_wasm(from: u8, code: &mut Vec<u8>) {
    match from {
        VAL_F64 => code.push(0xBD), // i64.reinterpret_f64
        VAL_I32 => code.push(0xAD), // i64.extend_i32_u
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_wasm_runtime_call(
    inst: &crate::opt::ssa::SsaInst,
    fast_math: bool,
    is_wasi: bool,
    sc: &ScratchLocals,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    mem_pool: &mut WasmMemPool,
    rt_helpers: &mut WasmRtHelpers,
    code: &mut Vec<u8>,
) -> Option<Option<bool>> {
    let get = |v: &ValueId, o: &mut Vec<u8>| -> Option<()> {
        let loc = *val_locals.get(v)?;
        o.push(0x20);
        write_u32_leb(o, loc);
        Some(())
    };
    let mut has_result = true;
    match &inst.op {
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_len" => {
            get(&args[0].1, code)?;
            code.push(0xA7); // i32.wrap_i64
            code.push(0x28); // i32.load align=2 offset=0
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0xAD); // i64.extend_i32_u
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_byte_at" => {
            get(&args[1].1, code)?; // idx (i64)
            get(&args[0].1, code)?; // addr (i64)
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.ptr);
            code.push(0x28); // i32.load len
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0xAD);
            code.push(0x5A); // i64.ge_u
            code.push(0x04); // if (result i64)
            code.push(VAL_I64);
            code.push(0x42);
            write_i64_sleb(code, 0);
            code.push(0x05); // else
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x6A);
            code.push(0x2D); // i32.load8_u offset=4
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0xAD);
            code.push(0x0B);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_eq" => {
            // Returns i64 (0 or 1); followed by `IntToBool` in SSA.
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x21);
            write_u32_leb(code, sc.ptr);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x21);
            write_u32_leb(code, sc.src);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x28); // len1
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x22);
            write_u32_leb(code, sc.len);
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x28); // len2
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x46); // i32.eq
            code.push(0x04); // if (result i64)
            code.push(VAL_I64);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x21); // sc.aux = 1 (equal)
            write_u32_leb(code, sc.aux);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21); // sc.idx = 0
            write_u32_leb(code, sc.idx);
            code.push(0x02); // block (void)
            code.push(0x40);
            code.push(0x03); // loop (void)
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x4F); // i32.ge_u
            code.push(0x0D); // br_if 1
            write_u32_leb(code, 1);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D); // load8_u offset=4
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D);
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x47); // i32.ne
            code.push(0x04); // if (void)
            code.push(0x40);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            code.push(0x0C); // br 2 (exit block)
            write_u32_leb(code, 2);
            code.push(0x0B); // end if
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C); // br 0
            write_u32_leb(code, 0);
            code.push(0x0B); // end loop
            code.push(0x0B); // end block
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0xAD); // i64.extend_i32_u
            code.push(0x05); // else
            code.push(0x42);
            write_i64_sleb(code, 0);
            code.push(0x0B); // end if
        }
        SsaOp::RuntimeCall { callee, args }
            if callee == "axiom_str_starts_with" || callee == "axiom_str_ends_with" =>
        {
            let is_ends = callee == "axiom_str_ends_with";
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x21); // sc.ptr = s
            write_u32_leb(code, sc.ptr);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x21); // sc.src = sub
            write_u32_leb(code, sc.src);
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x28);
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x22); // sc.len = sub_len
            write_u32_leb(code, sc.len);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x28); // s_len
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x22); // sc.sz = s_len
            write_u32_leb(code, sc.sz);
            code.push(0x4D); // sub_len <= s_len (i32.le_u)
            code.push(0x04); // if (result i64)
            code.push(VAL_I64);
            if is_ends {
                // sc.ptr = sc.ptr + (s_len - sub_len)
                code.push(0x20);
                write_u32_leb(code, sc.ptr);
                code.push(0x20);
                write_u32_leb(code, sc.sz);
                code.push(0x20);
                write_u32_leb(code, sc.len);
                code.push(0x6B);
                code.push(0x6A);
                code.push(0x21);
                write_u32_leb(code, sc.ptr);
            }
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x02);
            code.push(0x40);
            code.push(0x03);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x4F);
            code.push(0x0D);
            write_u32_leb(code, 1);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D);
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D);
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x47);
            code.push(0x04);
            code.push(0x40);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            code.push(0x0C);
            write_u32_leb(code, 2);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.push(0x0B);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0xAD);
            code.push(0x05);
            code.push(0x42);
            write_i64_sleb(code, 0);
            code.push(0x0B);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_concat" => {
            // len1 = load(a), len2 = load(b), tot = len1 + len2
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x28); // len1
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x22); // sc.len = len1
            write_u32_leb(code, sc.len);
            code.push(0xAD);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x28); // len2
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0xAD);
            code.push(0x7C); // tot = len1 + len2
            code.push(0x22); // sc.i64a = tot
            write_u32_leb(code, sc.i64a);
            code.extend([0x42, 5, 0x7C]); // tot + 5
            emit_wasm_alloc(sc.ptr, rt_helpers, mem_pool, code);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0xA7);
            code.push(0x21); // sc.aux = tot
            write_u32_leb(code, sc.aux);
            // store tot at [sc.ptr + 0]
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x36); // i32.store offset=0
            code.push(0x02);
            write_u32_leb(code, 0);
            // copy len1 bytes from (a + 4) to (sc.ptr + 4)
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x41);
            write_i64_sleb(code, 4);
            code.push(0x6A);
            code.push(0x21); // sc.sz = dst + 4
            write_u32_leb(code, sc.sz);
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x41);
            write_i64_sleb(code, 4);
            code.push(0x6A);
            code.push(0x21); // sc.src = a + 4
            write_u32_leb(code, sc.src);
            emit_wasm_memcpy_bytes(sc.sz, sc.src, sc.len, sc.idx, code);
            // copy len2 bytes from (b + 4) to (dst + 4 + len1)
            code.push(0x20);
            write_u32_leb(code, sc.sz);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x6A);
            code.push(0x21); // sc.sz = dst + 4 + len1
            write_u32_leb(code, sc.sz);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.src);
            code.push(0x28); // len2
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x21); // sc.len = len2
            write_u32_leb(code, sc.len);
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x41);
            write_i64_sleb(code, 4);
            code.push(0x6A);
            code.push(0x21); // sc.src = b + 4
            write_u32_leb(code, sc.src);
            emit_wasm_memcpy_bytes(sc.sz, sc.src, sc.len, sc.idx, code);
            // NUL terminator at [sc.ptr + 4 + tot]
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x6A);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x3A); // i32.store8 offset=4
            code.push(0x00);
            write_u32_leb(code, 4);
            // Result: i64.extend_i32_u(sc.ptr)
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0xAD);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_slice" => {
            let empty_addr = mem_pool.intern_str("");
            // sc.src = s (i32), sc.i64a = len (i64)
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.src);
            code.push(0x28); // i32.load len
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0xAD);
            code.push(0x21); // sc.i64a = len
            write_u32_leb(code, sc.i64a);
            // If start >= len || end <= start -> empty string
            get(&args[1].1, code)?; // start
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x5A); // start >= len (i64.ge_u)
            get(&args[2].1, code)?; // end
            get(&args[1].1, code)?; // start
            code.push(0x58); // end <= start (i64.le_u)
            code.push(0x72); // i32.or
            code.push(0x04); // if (result i64)
            code.push(VAL_I64);
            code.push(0x42);
            write_i64_sleb(code, empty_addr as i64);
            code.push(0x05); // else
            // clamped_end = if end > len { len } else { end }
            code.push(0x20);
            write_u32_leb(code, sc.i64a); // len
            get(&args[2].1, code)?; // end
            get(&args[2].1, code)?; // end
            code.push(0x20);
            write_u32_leb(code, sc.i64a); // len
            code.push(0x56); // i64.gt_u
            code.push(0x1B); // select -> clamped_end (i64)
            get(&args[1].1, code)?; // start
            code.push(0x7D); // clamped_end - start
            code.push(0x22); // sc.i64a = n
            write_u32_leb(code, sc.i64a);
            code.push(0xA7);
            code.push(0x21); // sc.len = n
            write_u32_leb(code, sc.len);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.extend([0x42, 5, 0x7C]); // n + 5
            emit_wasm_alloc(sc.ptr, rt_helpers, mem_pool, code);
            // store n at [sc.ptr + 0]
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x36);
            code.push(0x02);
            write_u32_leb(code, 0);
            // sc.sz = sc.ptr + 4, sc.src = sc.src + 4 + i32(start)
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x41);
            write_i64_sleb(code, 4);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.sz);
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.push(0x41);
            write_i64_sleb(code, 4);
            code.push(0x6A);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.src);
            emit_wasm_memcpy_bytes(sc.sz, sc.src, sc.len, sc.idx, code);
            // NUL at [sc.ptr + 4 + n]
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x6A);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x3A);
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0xAD);
            code.push(0x0B); // end if
        }
        SsaOp::RuntimeCall { callee, .. }
            if matches!(callee.as_str(), "axiom_vec_new" | "axiom_vec_u8_new") =>
        {
            code.push(0x10);
            write_u32_leb(code, rt_helpers.require(RtHelper::VecNew, mem_pool));
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_reserve_wide" => {
            has_result = false;
            get(&args[0].1, code)?;
            code.push(0xA7); // i32.wrap_i64
            get(&args[1].1, code)?;
            get(&args[2].1, code)?;
            code.push(0x10);
            write_u32_leb(code, rt_helpers.require(RtHelper::MulU64, mem_pool));
            code.push(0x10);
            write_u32_leb(
                code,
                rt_helpers.require(RtHelper::VecReserveWords, mem_pool),
            );
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(callee.as_str(), "axiom_vec_push" | "axiom_vec_u8_push") =>
        {
            has_result = false;
            let v = args[1].1;
            let vty = val_tys.get(&v)?;
            emit_wasm_vec_push(
                args[0].1,
                v,
                vty,
                callee == "axiom_vec_u8_push",
                val_locals,
                sc,
                rt_helpers,
                mem_pool,
                code,
            )?;
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_vec_len" | "axiom_vec_bytes" | "axiom_vec_u8_len" | "axiom_vec_u8_bytes"
            ) =>
        {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x28);
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0xAD);
            if callee == "axiom_vec_bytes" {
                code.extend([0x42, 3, 0x86]); // i64.shl(len, 3)
            }
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_vec_u8_get"
                    | "axiom_vec_u8_get_unchecked"
                    | "axiom_vec_u8_set"
                    | "axiom_vec_u8_set_unchecked"
            ) =>
        {
            if !callee.ends_with("_unchecked") {
                get(&args[1].1, code)?;
                get(&args[0].1, code)?;
                code.extend([0xA7, 0x28, 2, 4, 0xAD]); // header.len as i64
                code.extend([0x5A, 0x04, 0x40, 0x00, 0x0B]); // trap if index >= len
            }
            get(&args[0].1, code)?;
            code.extend([0xA7, 0x28, 2, 0]); // header.data
            get(&args[1].1, code)?;
            code.extend([0xA7, 0x6A]); // data + index
            if let Some((_, val)) = args.get(2) {
                has_result = false;
                get(val, code)?;
                code.extend([0x3C, 0, 0]); // i64.store8
            } else {
                code.extend([0x31, 0, 0]); // i64.load8_u
            }
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_pop" => {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.aux);
            code.push(0x28); // len
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0x22);
            write_u32_leb(code, sc.len);
            code.push(0x45); // i32.eqz
            code.push(0x04); // if (result i64)
            code.push(VAL_I64);
            code.push(0x42);
            write_i64_sleb(code, 0);
            code.push(0x05); // else
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x6B); // len - 1
            code.push(0x21);
            write_u32_leb(code, sc.len);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x36); // store new len
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x28); // data
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x41);
            write_i64_sleb(code, 3);
            code.push(0x74);
            code.push(0x6A);
            code.push(0x29); // i64.load
            code.push(0x03);
            write_u32_leb(code, 0);
            code.push(0x0B); // end if
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_sum" => {
            // Hardware WASM SIMD128 (`v128.load` + `i64x2.add` 2-lane vector sum + odd tail)
            get(&args[0].1, code)?;
            let helper_idx = rt_helpers.require(RtHelper::VecSumSimd, mem_pool);
            code.push(0x10);
            write_u32_leb(code, helper_idx);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_sum_f64" => {
            if fast_math {
                // Hardware WASM SIMD128 (`v128.load` + `f64x2.add` 2-lane vector sum + odd tail)
                get(&args[0].1, code)?;
                let helper_idx = rt_helpers.require(RtHelper::VecSumF64Simd, mem_pool);
                code.push(0x10);
                write_u32_leb(code, helper_idx);
            } else {
                get(&args[0].1, code)?;
                code.push(0xA7);
                code.push(0x22);
                write_u32_leb(code, sc.aux);
                code.push(0x28);
                code.push(0x02);
                write_u32_leb(code, 0);
                code.push(0x21);
                write_u32_leb(code, sc.ptr);
                code.push(0x20);
                write_u32_leb(code, sc.aux);
                code.push(0x28);
                code.push(0x02);
                write_u32_leb(code, 4);
                code.push(0x21);
                write_u32_leb(code, sc.len);
                code.push(0x44);
                code.extend_from_slice(&0.0f64.to_le_bytes());
                code.push(0x21);
                write_u32_leb(code, sc.f64a);
                code.push(0x41);
                write_i64_sleb(code, 0);
                code.push(0x21);
                write_u32_leb(code, sc.idx);
                code.push(0x02);
                code.push(0x40);
                code.push(0x03);
                code.push(0x40);
                code.push(0x20);
                write_u32_leb(code, sc.idx);
                code.push(0x20);
                write_u32_leb(code, sc.len);
                code.push(0x4F);
                code.push(0x0D);
                write_u32_leb(code, 1);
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
                code.push(0x2B); // f64.load
                code.push(0x03);
                write_u32_leb(code, 0);
                code.push(0xA0); // f64.add
                code.push(0x21);
                write_u32_leb(code, sc.f64a);
                code.push(0x20);
                write_u32_leb(code, sc.idx);
                code.push(0x41);
                write_i64_sleb(code, 1);
                code.push(0x6A);
                code.push(0x21);
                write_u32_leb(code, sc.idx);
                code.push(0x0C);
                write_u32_leb(code, 0);
                code.push(0x0B);
                code.push(0x0B);
                code.push(0x20);
                write_u32_leb(code, sc.f64a);
            }
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_vec_with_capacity"
                    | "axiom_vec_u8_with_capacity"
                    | "axiom_vec_zeroed"
                    | "axiom_vec_u8_zeroed"
            ) =>
        {
            get(&args[0].1, code)?;
            let helper = match callee.as_str() {
                "axiom_vec_u8_with_capacity" => RtHelper::VecU8WithCap,
                "axiom_vec_zeroed" => RtHelper::VecZeroed,
                "axiom_vec_u8_zeroed" => RtHelper::VecU8Zeroed,
                _ => RtHelper::VecWithCap,
            };
            code.push(0x10);
            write_u32_leb(code, rt_helpers.require(helper, mem_pool));
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_find_byte" => {
            // (s, byte, from) -> i64 index or -1
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.ptr);
            code.push(0x28); // len
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.len);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x41);
            write_i64_sleb(code, 255);
            code.push(0x71); // i32.and
            code.push(0x21);
            write_u32_leb(code, sc.aux); // target byte
            emit_clamp_index(*val_locals.get(&args[2].1)?, sc.len, code);
            code.push(0x21);
            write_u32_leb(code, sc.idx); // i = from
            code.push(0x42);
            write_i64_sleb(code, -1);
            code.push(0x21);
            write_u32_leb(code, sc.i64a); // res = -1
            code.push(0x02);
            code.push(0x40);
            code.push(0x03);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x4F); // i32.ge_u
            code.push(0x0D);
            write_u32_leb(code, 1);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D); // load8_u offset=4
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x46); // i32.eq
            code.push(0x04);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0xAD);
            code.push(0x21);
            write_u32_leb(code, sc.i64a);
            code.push(0x0C);
            write_u32_leb(code, 2);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.push(0x0B);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_count_byte" => {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.ptr);
            code.push(0x28);
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.len);
            get(&args[1].1, code)?;
            code.push(0xA7);
            code.push(0x41);
            write_i64_sleb(code, 255);
            code.push(0x71);
            code.push(0x21);
            write_u32_leb(code, sc.aux);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x42);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.i64a);
            code.push(0x02);
            code.push(0x40);
            code.push(0x03);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x4F);
            code.push(0x0D);
            write_u32_leb(code, 1);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D);
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x46);
            code.push(0x04);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x42);
            write_i64_sleb(code, 1);
            code.push(0x7C); // i64.add
            code.push(0x21);
            write_u32_leb(code, sc.i64a);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.push(0x0B);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_parse_u64_at" => {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.ptr);
            code.push(0x28);
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.len);
            emit_clamp_index(*val_locals.get(&args[1].1)?, sc.len, code);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x42);
            write_i64_sleb(code, 0);
            code.push(0x21);
            write_u32_leb(code, sc.i64a);
            code.push(0x02);
            code.push(0x40);
            code.push(0x03);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.push(0x4F);
            code.push(0x0D);
            write_u32_leb(code, 1);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x6A);
            code.push(0x2D);
            code.push(0x00);
            write_u32_leb(code, 4);
            code.push(0x41);
            write_i64_sleb(code, 48);
            code.push(0x6B); // i32.sub ('0')
            code.push(0x22);
            write_u32_leb(code, sc.aux);
            code.push(0x41);
            write_i64_sleb(code, 10);
            code.push(0x4F); // i32.ge_u (>= 10 -> stop)
            code.push(0x0D);
            write_u32_leb(code, 1);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
            code.push(0x42);
            write_i64_sleb(code, 10);
            code.push(0x7E); // i64.mul
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0xAD);
            code.push(0x7C); // i64.add
            code.push(0x21);
            write_u32_leb(code, sc.i64a);
            code.push(0x20);
            write_u32_leb(code, sc.idx);
            code.push(0x41);
            write_i64_sleb(code, 1);
            code.push(0x6A);
            code.push(0x21);
            write_u32_leb(code, sc.idx);
            code.push(0x0C);
            write_u32_leb(code, 0);
            code.push(0x0B);
            code.push(0x0B);
            code.push(0x20);
            write_u32_leb(code, sc.i64a);
        }
        SsaOp::RuntimeCall { callee, .. }
            if matches!(
                callee.as_str(),
                "axiom_vec_u8_reserve"
                    | "axiom_vec_reserve"
                    | "axiom_map_reserve"
                    | "axiom_smap_reserve"
            ) =>
        {
            // A container grows when it has to, so a hint about its size changes nothing.
            has_result = false;
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_vec_drop"
                    | "axiom_vec_u8_drop"
                    | "axiom_strbuf_drop"
                    | "axiom_map_drop"
                    | "axiom_smap_drop"
                    | "axiom_vec_retain"
                    | "axiom_vec_u8_retain"
                    | "axiom_strbuf_retain"
                    | "axiom_map_retain"
                    | "axiom_smap_retain"
                    | "axiom_smap_clear"
                    | "axiom_arena_enter"
                    | "axiom_arena_exit"
            ) =>
        {
            has_result = false;
            for (_, av) in args {
                get(av, code)?;
            }
            let helper = match callee.as_str() {
                "axiom_vec_drop" | "axiom_vec_u8_drop" => RtHelper::VecDrop,
                "axiom_strbuf_drop" => RtHelper::StrBufDrop,
                "axiom_map_drop" => RtHelper::MapDrop,
                "axiom_smap_drop" => RtHelper::SMapDrop,
                "axiom_smap_clear" => RtHelper::SMapClear,
                "axiom_arena_enter" => RtHelper::ScopeEnter,
                "axiom_arena_exit" => RtHelper::ScopeExit,
                _ => RtHelper::Retain,
            };
            code.push(0x10);
            write_u32_leb(code, rt_helpers.require(helper, mem_pool));
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_strbuf_len" => {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x28); // i32.load offset=4 (len)
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0xAD); // i64.extend_i32_u
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_vec_u8_freeze_utf8" | "axiom_vec_u8_copy_utf8"
            ) =>
        {
            get(&args[0].1, code)?;
            code.extend([0xa7, 0x22]);
            write_u32_leb(code, sc.aux);
            code.extend([0x28, 2, 4, 0x22]); // length
            write_u32_leb(code, sc.len);
            code.extend([0x04, VAL_I32, 0x20]); // if nonempty
            write_u32_leb(code, sc.aux);
            code.extend([0x28, 2, 0, 0x21]); // data
            write_u32_leb(code, sc.ptr);
            if callee == "axiom_vec_u8_copy_utf8" {
                code.push(0x20);
                write_u32_leb(code, sc.ptr);
                code.push(0x21);
                write_u32_leb(code, sc.src);
                code.push(0x20);
                write_u32_leb(code, sc.len);
                code.extend([0xAD, 0x42, 5, 0x7C]); // length prefix and NUL
                emit_wasm_alloc(sc.ptr, rt_helpers, mem_pool, code);
                code.push(0x20);
                write_u32_leb(code, sc.ptr);
                code.extend([0x41, 4, 0x6a, 0x21]);
                write_u32_leb(code, sc.ptr);
                emit_wasm_memcpy_bytes(sc.ptr, sc.src, sc.len, sc.idx, code);
            }
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.extend([0x41, 4, 0x6b, 0x22]); // string = data - 4
            write_u32_leb(code, sc.src);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.extend([0x36, 2, 0, 0x20]); // string[0..4] = length
            write_u32_leb(code, sc.ptr);
            code.push(0x20);
            write_u32_leb(code, sc.len);
            code.extend([0x6a, 0x41, 0, 0x3a, 0, 0]); // data[length] = 0
            if callee == "axiom_vec_u8_freeze_utf8" {
                // The text owns the data now: data = length = 0, capacity = 0.
                code.push(0x20);
                write_u32_leb(code, sc.aux);
                code.extend([0x42, 0, 0x37, 3, 0, 0x20]);
                write_u32_leb(code, sc.aux);
                code.extend([0x41, 0, 0x36, 2, 8]);
            }
            code.push(0x20);
            write_u32_leb(code, sc.src);
            code.extend([0x05, 0x41]); // independent of future vector growth
            write_i64_sleb(code, mem_pool.intern_str("") as i64);
            code.extend([0x0b, 0xad]);
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_strbuf_as_str" | "axiom_strbuf_borrow_str"
            ) =>
        {
            // The data of a buffer has the layout of a `str`, but the buffer goes on changing it.
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x28); // i32.load offset=0 (data)
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0xAD); // i64.extend_i32_u
            if callee == "axiom_strbuf_as_str" {
                push_scope(code);
                code.push(0x10);
                write_u32_leb(code, rt_helpers.require(RtHelper::StrCopy, mem_pool));
            }
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_strbuf_clear" => {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.ptr);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x36); // sb.len = 0
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x28); // data
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x22);
            write_u32_leb(code, sc.aux);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x36); // data.str_len = 0
            code.push(0x02);
            write_u32_leb(code, 0);
            code.push(0x20);
            write_u32_leb(code, sc.aux);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x3A); // data.bytes[0] = NUL
            code.push(0x00);
            write_u32_leb(code, 4);
            has_result = false;
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_strbuf_new"
                    | "axiom_strbuf_with_capacity"
                    | "axiom_strbuf_push_str"
                    | "axiom_strbuf_push_byte"
                    | "axiom_strbuf_push_u64"
                    | "axiom_strbuf_push_slice"
            ) =>
        {
            for (_, av) in args {
                get(av, code)?;
                match full_ssa_wasm_val_ty(val_tys.get(av)?)? {
                    VAL_F64 => code.push(0xBD),
                    VAL_I32 => code.push(0xAD),
                    _ => {}
                }
            }
            let (helper, void_ret) = match callee.as_str() {
                "axiom_strbuf_new" => (RtHelper::StrBufNew, false),
                "axiom_strbuf_with_capacity" => (RtHelper::StrBufWithCap, false),
                "axiom_strbuf_push_str" => (RtHelper::StrBufPushStr, true),
                "axiom_strbuf_push_byte" => (RtHelper::StrBufPushByte, true),
                "axiom_strbuf_push_u64" => (RtHelper::StrBufPushU64, true),
                "axiom_strbuf_push_slice" => (RtHelper::StrBufPushSlice, true),
                _ => unreachable!(),
            };
            let helper_idx = rt_helpers.require(helper, mem_pool);
            code.push(0x10);
            write_u32_leb(code, helper_idx);
            if void_ret {
                has_result = false;
            }
        }
        SsaOp::RuntimeCall { callee, .. }
            if matches!(
                callee.as_str(),
                "axiom_map_with_capacity" | "axiom_smap_with_capacity"
            ) =>
        {
            let helper_idx = rt_helpers.require(RtHelper::MapNew, mem_pool);
            code.push(0x10); // call $map_new
            write_u32_leb(code, helper_idx);
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(callee.as_str(), "axiom_map_len" | "axiom_smap_len") =>
        {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x28); // i32.load offset=4 (len)
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0xAD); // i64.extend_i32_u
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(callee.as_str(), "axiom_map_packet" | "axiom_smap_packet") =>
        {
            get(&args[2].1, code)?;
            code.push(0x42);
            write_i64_sleb(code, 3);
            code.push(0x86); // i64.shl: words to bytes
            code.push(0x10);
            write_u32_leb(code, rt_helpers.require(RtHelper::CallAlloc, mem_pool));
            code.push(0x21);
            write_u32_leb(code, sc.ptr);
            for (_, arg) in &args[..2] {
                get(arg, code)?;
                word_from_wasm(full_ssa_wasm_val_ty(val_tys.get(arg)?)?, code);
            }
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0xAD); // i64.extend_i32_u
            let set = if callee == "axiom_map_packet" {
                RtHelper::MapSet
            } else {
                RtHelper::SMapSet
            };
            let helper_idx = rt_helpers.require(set, mem_pool);
            code.push(0x10);
            write_u32_leb(code, helper_idx);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0xAD);
        }
        SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_clear" => {
            get(&args[0].1, code)?;
            code.push(0xA7);
            code.push(0x22);
            write_u32_leb(code, sc.ptr);
            code.push(0x45); // i32.eqz
            code.push(0x45); // != 0
            code.push(0x04);
            code.push(0x40);
            code.push(0x20);
            write_u32_leb(code, sc.ptr);
            code.push(0x41);
            write_i64_sleb(code, 0);
            code.push(0x36); // i32.store offset=4 (len = 0)
            code.push(0x02);
            write_u32_leb(code, 4);
            code.push(0x0B);
            has_result = false;
        }
        SsaOp::RuntimeCall { callee, args }
            if is_wasi
                && matches!(
                    callee.as_str(),
                    "axiom_io_argc"
                        | "axiom_io_arg"
                        | "axiom_io_find_env"
                        | "axiom_io_exit"
                        | "axiom_io_read_file"
                        | "axiom_fs_find_text"
                        | "axiom_fs_write_text"
                        | "axiom_time_now_ns"
                        | "axiom_time_now_ms"
                ) =>
        {
            for (_, av) in args {
                get(av, code)?;
            }
            let (helper, void_ret) = match callee.as_str() {
                "axiom_io_argc" => (RtHelper::WasiArgc, false),
                "axiom_io_arg" => (RtHelper::WasiArg, false),
                "axiom_io_find_env" => (RtHelper::WasiEnv, false),
                "axiom_io_exit" => (RtHelper::WasiExit, true),
                "axiom_io_read_file" | "axiom_fs_find_text" => (RtHelper::WasiFsRead, false),
                "axiom_fs_write_text" => (RtHelper::WasiFsWrite, false),
                "axiom_time_now_ns" => (RtHelper::WasiClockNs, false),
                "axiom_time_now_ms" => (RtHelper::WasiClockMs, false),
                _ => unreachable!(),
            };
            let helper_idx = rt_helpers.require(helper, mem_pool);
            code.push(0x10);
            write_u32_leb(code, helper_idx);
            // `WasiEnv` and `WasiFsRead` give 0 if there is no text.
            let found = match callee.as_str() {
                "axiom_io_read_file" => Some(RtHelper::FoundOrEmpty),
                "axiom_io_find_env" | "axiom_fs_find_text" => Some(RtHelper::FoundText),
                _ => None,
            };
            if let Some(found) = found {
                let found = rt_helpers.require(found, mem_pool);
                code.push(0x10);
                write_u32_leb(code, found);
            }
            if void_ret {
                has_result = false;
            }
        }
        SsaOp::RuntimeCall { callee, args }
            if matches!(
                callee.as_str(),
                "axiom_str_contains"
                    | "axiom_str_to_u64"
                    | "axiom_str_trim"
                    | "axiom_str_replace"
                    | "axiom_str_split"
                    | "axiom_str_join"
                    | "axiom_str_to_lower"
                    | "axiom_str_to_upper"
                    | "axiom_str_eq_slice"
                    | "axiom_str_slice_eq"
                    | "axiom_vec_sort"
                    | "axiom_vec_sort_i64"
                    | "axiom_vec_sort_f64"
                    | "axiom_vec_sort_str"
                    | "axiom_vec_reverse"
                    | "axiom_vec_slice"
                    | "axiom_vec_contains"
                    | "axiom_vec_contains_f64"
                    | "axiom_vec_contains_str"
                    | "axiom_map_new"
                    | "axiom_smap_new"
                    | "axiom_map_set"
                    | "axiom_smap_set"
                    | "axiom_map_at"
                    | "axiom_map_remove"
                    | "axiom_map_clear"
                    | "axiom_map_keys"
                    | "axiom_map_values"
                    | "axiom_smap_at"
                    | "axiom_smap_remove"
                    | "axiom_smap_keys"
                    | "axiom_smap_values"
                    | "axiom_vec_get_wide"
                    | "axiom_vec_set_wide"
                    | "axiom_vec_push_wide"
                    | "axiom_vec_last"
                    | "axiom_map_last"
                    | "axiom_smap_last"
            ) =>
        {
            for (_, av) in args {
                get(av, code)?;
                word_from_wasm(full_ssa_wasm_val_ty(val_tys.get(av)?)?, code);
            }
            let (helper, void_ret) = match callee.as_str() {
                "axiom_str_contains" => (RtHelper::StrContains, false),
                "axiom_str_to_u64" => (RtHelper::StrToU64, false),
                "axiom_str_trim" => (RtHelper::StrTrim, false),
                "axiom_str_replace" => (RtHelper::StrReplace, false),
                "axiom_str_split" => (RtHelper::StrSplit, false),
                "axiom_str_join" => (RtHelper::StrJoin, false),
                "axiom_str_to_lower" => (RtHelper::StrToLower, false),
                "axiom_str_to_upper" => (RtHelper::StrToUpper, false),
                "axiom_str_eq_slice" => (RtHelper::StrEqSlice, false),
                "axiom_str_slice_eq" => (RtHelper::StrSliceEq, false),
                "axiom_vec_sort" => (RtHelper::VecSort(SortKey::U64), true),
                "axiom_vec_sort_i64" => (RtHelper::VecSort(SortKey::I64), true),
                "axiom_vec_sort_f64" => (RtHelper::VecSort(SortKey::F64), true),
                "axiom_vec_sort_str" => (RtHelper::VecSort(SortKey::Str), true),
                "axiom_vec_reverse" => (RtHelper::VecReverse, true),
                "axiom_vec_slice" => (RtHelper::VecSlice, false),
                "axiom_vec_contains" => (RtHelper::VecContains, false),
                "axiom_vec_contains_f64" => (RtHelper::VecContainsF64, false),
                "axiom_vec_contains_str" => (RtHelper::VecContainsStr, false),
                "axiom_map_new" | "axiom_smap_new" => (RtHelper::MapNew, false),
                "axiom_map_set" => (RtHelper::MapSet, true),
                "axiom_smap_set" => (RtHelper::SMapSet, true),
                "axiom_map_at" => (RtHelper::MapAt, false),
                "axiom_map_remove" => (RtHelper::MapRemove, false),
                "axiom_map_clear" => (RtHelper::MapClear, true),
                "axiom_map_keys" => (RtHelper::MapKeys, false),
                "axiom_smap_keys" => (RtHelper::SMapKeys, false),
                "axiom_map_values" | "axiom_smap_values" => (RtHelper::MapValues, false),
                "axiom_smap_at" => (RtHelper::SMapAt, false),
                "axiom_smap_remove" => (RtHelper::SMapRemove, false),
                "axiom_vec_get_wide" | "axiom_vec_set_wide" => (RtHelper::VecWideAt, false),
                "axiom_vec_push_wide" => (RtHelper::VecWidePush, false),
                "axiom_vec_last" | "axiom_map_last" | "axiom_smap_last" => (RtHelper::Last, false),
                _ => unreachable!(),
            };
            let helper_idx = rt_helpers.require(helper, mem_pool);
            code.push(0x10); // call
            write_u32_leb(code, helper_idx);
            if void_ret {
                has_result = false;
            }
        }
        _ => return Some(None),
    }
    Some(Some(has_result))
}
