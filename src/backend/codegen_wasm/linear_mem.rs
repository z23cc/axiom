//! WebAssembly 1.0 Full-SSA linear-memory compiler:
//! Compiles Full-SSA functions with bump-allocated structs, payload enums (`match`),
//! dynamic `str` (`len`, `byte_at`, `eq`, `concat`, `slice`, `starts_with`, `ends_with`),
//! dynamic `Vec` (`new`, `push`, `get`, `set`, `len`, `pop`, `sum`, `sum_f64`), `mut`
//! references, and internal helper calls directly to standalone `.wasm` bytecode.

use super::collections::{RtHelper, WasmRtHelpers};
use super::desugar::{rpc_id, RPC_ARGS};
use super::{
    emit_wasm_coerce, emit_wasm_phi_copies, emit_wasm_ssa_inst, emit_wasm_zero, wasm_val_ty,
    write_i64_sleb, write_u32_leb, WasmMemPool, IMPORT_CLOCK_NOW, IMPORT_RPC_CALL, VAL_F64,
    VAL_I32, VAL_I64,
};
use crate::ast::*;
use crate::backend::layout::NativeTypeLayout;
use crate::opt::ssa::{SsaFn, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod helpers;
mod runtime;
mod simd;

use helpers::*;
pub(super) use helpers::{
    collect_reachable_internal_helpers, full_ssa_wasm_val_ty, wasm_param_val_ty,
};
use simd::{
    detect_wasm_select_vec_loops, emit_wasm_select_vec_loop, emit_wasm_simd_loop,
    wasm_simd_loop_supported, SelectVecLocals, SimdLocals, VAL_V128,
};

/// Compile a Full-SSA `SsaFn` using WebAssembly Linear Memory (static UTF-8 strings +
/// `$heap_ptr` auto-growing bump allocator for structs, payload enums, `Str.*`, and `Vec.*`).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_wasm_body_from_full_ssa(
    f: &FnDef,
    ssa: &SsaFn,
    layout: &NativeTypeLayout,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
    mem_pool: &mut WasmMemPool,
    rt_helpers: &mut WasmRtHelpers,
    is_wasi: bool,
    simd_loops_vectorized: &mut usize,
) -> Option<Result<Vec<u8>, String>> {
    if ssa.params.len() != f.params.len() {
        return None;
    }

    let mut val_tys: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    let mut param_map: BTreeMap<ValueId, u32> = BTreeMap::new();
    let mut needs_heap = false;

    for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
        full_ssa_wasm_val_ty(pty)?;
        val_tys.insert(*pid, pty.clone());
        param_map.insert(*pid, idx as u32);
    }

    let rpo = ssa.compute_rpo();
    if rpo.is_empty() {
        return None;
    }

    // Pass 1: Validate every reachable instruction BEFORE mutating `mem_pool`.
    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            full_ssa_wasm_val_ty(&phi.ty)?;
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            full_ssa_wasm_val_ty(&inst.ty)?;
            val_tys.insert(inst.id, inst.ty.clone());
            match &inst.op {
                SsaOp::Param(..)
                | SsaOp::ParamPtr(..)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::ConstStr(_)
                | SsaOp::ConstUnit
                | SsaOp::Copy(_)
                | SsaOp::Coerce { .. }
                | SsaOp::IntToBool(_)
                | SsaOp::ByteToBool(_)
                | SsaOp::BoxI64(_)
                | SsaOp::UnboxI64 { .. }
                | SsaOp::Select { .. }
                | SsaOp::UnaryOp { .. }
                | SsaOp::VecGet { .. }
                | SsaOp::VecSet { .. }
                | SsaOp::VecLen { .. }
                | SsaOp::VariantTag { .. }
                | SsaOp::VariantField { .. }
                | SsaOp::Print { .. }
                | SsaOp::Assert { .. }
                | SsaOp::Trap => {}
                SsaOp::GlobalClockNow => {}
                SsaOp::GlobalRandNext if is_wasi => {}
                SsaOp::Alloca(ty) => {
                    // Unit-valued matches in generated enum drops use a scratch
                    // slot. Emission below allocates at least one Wasm word.
                    if !matches!(ty, TypeExpr::Unit) && layout.type_expr_word_width(ty) == 0 {
                        return None;
                    }
                    needs_heap = true;
                }
                SsaOp::StructInit { name, .. } => {
                    layout.struct_widths.get(name)?;
                    needs_heap = true;
                }
                SsaOp::VariantInit { typestate, .. } => {
                    layout.enum_widths.get(typestate)?;
                    needs_heap = true;
                }
                SsaOp::FieldGet {
                    struct_name,
                    field_idx,
                    ..
                }
                | SsaOp::FieldAddr {
                    struct_name,
                    field_idx,
                    ..
                } => {
                    layout
                        .struct_field_layouts
                        .get(struct_name)?
                        .get(*field_idx)?;
                }
                SsaOp::Load { ty, .. } => {
                    if is_linear_mem_agg(ty, layout) {
                        needs_heap = true;
                    }
                }
                SsaOp::Store { .. } => {}
                SsaOp::MethodCall {
                    receiver_val: Some(_),
                    method,
                    args,
                    ..
                } if matches!(method.as_str(), "push" | "push_unchecked" | "__set_len")
                    && args.len() == 1 =>
                {
                    needs_heap = true;
                }
                SsaOp::RuntimeCall { callee, args } => match callee.as_str() {
                    "axiom_str_len" | "axiom_str_to_u64" if args.len() == 1 => {}
                    "axiom_str_byte_at"
                    | "axiom_str_eq"
                    | "axiom_str_contains"
                    | "axiom_str_starts_with"
                    | "axiom_str_ends_with"
                    | "axiom_str_count_byte"
                    | "axiom_str_parse_u64_at"
                        if args.len() == 2 => {}
                    "axiom_str_find_byte" if args.len() == 3 => {}
                    "axiom_str_eq_slice" if args.len() == 4 => {}
                    "axiom_str_slice_eq" if args.len() == 5 => {}
                    "axiom_str_trim" | "axiom_str_to_lower" | "axiom_str_to_upper"
                        if args.len() == 1 =>
                    {
                        needs_heap = true;
                    }
                    "axiom_str_concat" | "axiom_str_split" | "axiom_str_join"
                        if args.len() == 2 =>
                    {
                        needs_heap = true;
                    }
                    "axiom_str_slice" | "axiom_str_replace" if args.len() == 3 => {
                        needs_heap = true;
                    }
                    "axiom_vec_new" | "axiom_vec_u8_new" | "axiom_map_new" | "axiom_smap_new"
                    | "axiom_strbuf_new"
                        if args.is_empty() =>
                    {
                        needs_heap = true;
                    }
                    "axiom_vec_with_capacity"
                    | "axiom_vec_u8_with_capacity"
                    | "axiom_map_with_capacity"
                    | "axiom_smap_with_capacity"
                    | "axiom_strbuf_with_capacity"
                        if args.len() == 1 =>
                    {
                        needs_heap = true;
                    }
                    "axiom_vec_reserve"
                    | "axiom_vec_u8_reserve"
                    | "axiom_map_reserve"
                    | "axiom_smap_reserve"
                        if args.len() == 2 => {}
                    "axiom_arena_enter" | "axiom_arena_exit" if args.is_empty() => {}
                    "axiom_vec_u8_get" | "axiom_vec_u8_get_unchecked" if args.len() == 2 => {}
                    "axiom_vec_u8_set" | "axiom_vec_u8_set_unchecked" if args.len() == 3 => {}
                    "axiom_vec_push"
                    | "axiom_vec_u8_push"
                    | "axiom_strbuf_push_str"
                    | "axiom_strbuf_push_byte"
                    | "axiom_strbuf_push_u64"
                        if args.len() == 2 =>
                    {
                        needs_heap = true;
                    }
                    "axiom_strbuf_push_slice" if args.len() == 4 => {
                        needs_heap = true;
                    }
                    "axiom_map_set" | "axiom_smap_set" if args.len() == 3 => {
                        needs_heap = true;
                    }
                    "axiom_map_get" | "axiom_map_has" | "axiom_map_remove" | "axiom_smap_get"
                    | "axiom_smap_has" | "axiom_smap_remove"
                        if args.len() == 2 => {}
                    "axiom_map_keys" | "axiom_map_values" | "axiom_smap_keys"
                    | "axiom_smap_values"
                        if args.len() == 1 =>
                    {
                        needs_heap = true;
                    }
                    "axiom_vec_contains" | "axiom_vec_contains_f64" | "axiom_vec_contains_str"
                        if args.len() == 2 => {}
                    "axiom_io_argc" | "axiom_time_now_ns" | "axiom_time_now_ms"
                        if is_wasi && args.is_empty() => {}
                    "axiom_io_arg" | "axiom_io_env" | "axiom_io_read_file"
                    | "axiom_fs_read_text"
                        if is_wasi && args.len() == 1 =>
                    {
                        needs_heap = true;
                    }
                    "axiom_io_exit" if is_wasi && args.len() == 1 => {}
                    "axiom_fs_write_text" if is_wasi && args.len() == 2 => {}
                    "axiom_vec_slice" if args.len() == 3 => {
                        needs_heap = true;
                    }
                    "axiom_vec_pop"
                    | "axiom_vec_sort"
                    | "axiom_vec_sort_f64"
                    | "axiom_vec_sort_str"
                    | "axiom_vec_reverse"
                    | "axiom_vec_clear"
                    | "axiom_vec_sum"
                    | "axiom_vec_sum_f64"
                    | "axiom_vec_len"
                    | "axiom_vec_u8_len"
                    | "axiom_vec_u8_bytes"
                    | "axiom_vec_u8_freeze_utf8"
                    | "axiom_vec_u8_copy_utf8"
                    | "axiom_vec_u8_drop"
                    | "axiom_vec_drop"
                    | "axiom_map_len"
                    | "axiom_smap_len"
                    | "axiom_map_drop"
                    | "axiom_smap_drop"
                    | "axiom_map_clear"
                    | "axiom_smap_clear"
                    | "axiom_strbuf_len"
                    | "axiom_strbuf_clear"
                    | "axiom_strbuf_as_str"
                    | "axiom_strbuf_drop"
                        if args.len() == 1 => {}
                    _ => return Some(Err(unsupported(&inst.op))),
                },
                SsaOp::BinOp { op, .. } if !matches!(op, BinOp::And | BinOp::Or) => {}
                SsaOp::Call { callee, .. } if fn_indices.contains_key(callee) => {}
                SsaOp::ExternCall { callee, .. } if rpc_id(callee).is_some() => {}
                op => return Some(Err(unsupported(op))),
            }
        }
    }

    if needs_heap {
        mem_pool.uses_heap = true;
    }

    let ret_wty = wasm_val_ty(&f.ret_ty);
    let mut val_locals: BTreeMap<ValueId, u32> = param_map.clone();
    let mut extra_local_types: Vec<u8> = Vec::new();
    let mut next_local = f.params.len() as u32;

    let alloc_local = |wty: u8, next: &mut u32, extras: &mut Vec<u8>| -> u32 {
        let id = *next;
        *next += 1;
        extras.push(wty);
        id
    };

    let pc_local = if rpo.len() > 1 {
        Some(alloc_local(
            VAL_I32,
            &mut next_local,
            &mut extra_local_types,
        ))
    } else {
        None
    };
    let sc = ScratchLocals {
        ptr: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        src: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        len: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        idx: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        aux: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        sz: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        end: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
        i64a: alloc_local(VAL_I64, &mut next_local, &mut extra_local_types),
        f64a: alloc_local(VAL_F64, &mut next_local, &mut extra_local_types),
    };

    // Detect vectorizable SIMD128 loops (`VecStream`, `VecMap2`, `VecAxpy`, `VecAxpyReduce`)
    // directly on Full-SSA. Only allocate `v128` locals when at least one loop vectorizes so
    // non-SIMD modules stay pure WebAssembly 1.0!
    let simd_loops: BTreeMap<usize, crate::opt::ssa::SsaSimdLoop> = if pc_local.is_some() {
        crate::opt::ssa::detect_ssa_simd_loops(ssa, true)
            .into_iter()
            .filter(|(_, sl)| !sl.checked_arithmetic && wasm_simd_loop_supported(sl, f.fast_math))
            .collect()
    } else {
        BTreeMap::new()
    };
    let simd_skip_blocks: BTreeSet<usize> = simd_loops.values().map(|sl| sl.body_bb).collect();
    let select_simd_loops = if pc_local.is_some() {
        detect_wasm_select_vec_loops(ssa, &val_tys)
            .into_iter()
            .filter(|(hdr, _)| !simd_loops.contains_key(hdr))
            .collect::<BTreeMap<_, _>>()
    } else {
        BTreeMap::new()
    };
    let simd_locals = if !simd_loops.is_empty() || !select_simd_loops.is_empty() {
        Some(SimdLocals {
            ptr_b: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
            ptr_c: alloc_local(VAL_I32, &mut next_local, &mut extra_local_types),
            end64: alloc_local(VAL_I64, &mut next_local, &mut extra_local_types),
            f64b: alloc_local(VAL_F64, &mut next_local, &mut extra_local_types),
            v_acc: alloc_local(VAL_V128, &mut next_local, &mut extra_local_types),
            v_tmp: alloc_local(VAL_V128, &mut next_local, &mut extra_local_types),
        })
    } else {
        None
    };
    let mut select_simd_locals: BTreeMap<usize, SelectVecLocals> = BTreeMap::new();
    for (&hdr, svl) in &select_simd_loops {
        let mut vec_ptrs = Vec::with_capacity(svl.vec_gets.len());
        for _ in &svl.vec_gets {
            vec_ptrs.push(alloc_local(
                VAL_I32,
                &mut next_local,
                &mut extra_local_types,
            ));
        }
        let mut v_vals = BTreeMap::new();
        let body = &ssa.blocks[svl.body_bb];
        for &idx in &svl.ops {
            let vid = body.insts[idx].id;
            v_vals.insert(
                vid,
                alloc_local(VAL_V128, &mut next_local, &mut extra_local_types),
            );
        }
        select_simd_locals.insert(hdr, SelectVecLocals { vec_ptrs, v_vals });
    }

    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(phi.id) {
                let wty = full_ssa_wasm_val_ty(&phi.ty)?;
                e.insert(alloc_local(wty, &mut next_local, &mut extra_local_types));
            }
        }
        for inst in &bb.insts {
            if let SsaOp::Param(pi, _) | SsaOp::ParamPtr(pi, _) = inst.op {
                val_locals.insert(inst.id, pi as u32);
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(inst.id) {
                let wty = full_ssa_wasm_val_ty(&inst.ty)?;
                e.insert(alloc_local(wty, &mut next_local, &mut extra_local_types));
            }
        }
    }

    let get = |v: &ValueId, o: &mut Vec<u8>| -> Option<()> {
        let loc = *val_locals.get(v)?;
        o.push(0x20);
        write_u32_leb(o, loc);
        Some(())
    };

    let mut code = Vec::new();
    if let Some(pc) = pc_local {
        code.push(0x41);
        write_i64_sleb(&mut code, ssa.entry as i64);
        code.push(0x21);
        write_u32_leb(&mut code, pc);
        code.push(0x03); // loop (void)
        code.push(0x40);
    }

    for &bid in &rpo {
        if simd_skip_blocks.contains(&bid) {
            continue;
        }
        let bb = &ssa.blocks[bid];
        if let Some(pc) = pc_local {
            code.push(0x20);
            write_u32_leb(&mut code, pc);
            code.push(0x41);
            write_i64_sleb(&mut code, bb.id as i64);
            code.push(0x46); // i32.eq
            code.push(0x04); // if (void)
            code.push(0x40);
        }

        if let (Some(sl), Some(ref simdl), Some(pc)) =
            (simd_loops.get(&bid), &simd_locals, pc_local)
        {
            emit_wasm_simd_loop(sl, &sc, simdl, &val_locals, &val_tys, &mut code)?;
            emit_wasm_phi_copies(sl.cond_bb, sl.end_bb, ssa, &val_locals, &mut code);
            code.push(0x41);
            write_i64_sleb(&mut code, sl.end_bb as i64);
            code.push(0x21);
            write_u32_leb(&mut code, pc);
            code.push(0x0C); // br 1 (outer dispatch loop)
            write_u32_leb(&mut code, 1);
            code.push(0x0B); // end if (pc == bb.id)
            *simd_loops_vectorized += 1;
            continue;
        }
        if let (Some(svl), Some(ref simdl), Some(svl_locs)) = (
            select_simd_loops.get(&bid),
            &simd_locals,
            select_simd_locals.get(&bid),
        ) {
            emit_wasm_select_vec_loop(
                svl,
                ssa,
                &sc,
                simdl,
                svl_locs,
                &val_locals,
                &val_tys,
                &mut code,
            )?;
            *simd_loops_vectorized += 1;
        }

        for inst in &bb.insts {
            if matches!(inst.op, SsaOp::Param(..) | SsaOp::ParamPtr(..)) {
                continue;
            }
            let mut has_result = true;
            match &inst.op {
                SsaOp::ConstStr(s) => {
                    let addr = mem_pool.intern_str(s);
                    code.push(0x42);
                    write_i64_sleb(&mut code, addr as i64);
                }
                SsaOp::IntToBool(v) | SsaOp::ByteToBool(v) => {
                    get(v, &mut code)?;
                    if val_tys.get(v) != Some(&SsaType::Bool) {
                        code.push(0x42);
                        write_i64_sleb(&mut code, 0);
                        code.push(0x52); // i64.ne -> i32
                    }
                }
                SsaOp::Coerce { val, to_ty } => {
                    get(val, &mut code)?;
                    let from_w = full_ssa_wasm_val_ty(val_tys.get(val)?)?;
                    let to_w = wasm_val_ty(to_ty);
                    emit_wasm_coerce(from_w, to_w, &mut code)?;
                }
                SsaOp::BoxI64(v) => {
                    get(v, &mut code)?;
                    match full_ssa_wasm_val_ty(val_tys.get(v)?)? {
                        VAL_F64 => code.push(0xBD), // i64.reinterpret_f64
                        VAL_I32 => code.push(0xAD), // i64.extend_i32_u
                        _ => {}
                    }
                }
                SsaOp::UnboxI64 { val, .. } => {
                    get(val, &mut code)?;
                    match full_ssa_wasm_val_ty(&inst.ty)? {
                        VAL_F64 => code.push(0xBF), // f64.reinterpret_i64
                        VAL_I32 => {
                            code.push(0x42);
                            write_i64_sleb(&mut code, 0);
                            code.push(0x52); // i64.ne
                        }
                        _ => {}
                    }
                }
                SsaOp::Call { callee, args, .. } => {
                    let target_idx = *fn_indices.get(callee)?;
                    let callee_def = fn_defs.get(callee)?;
                    for (i, (mode, av)) in args.iter().enumerate() {
                        get(av, &mut code)?;
                        if let Some(p) = callee_def.params.get(i) {
                            let from_w = full_ssa_wasm_val_ty(val_tys.get(av)?)?;
                            let to_w = if *mode == ParamMode::Mut {
                                VAL_I64
                            } else {
                                wasm_param_val_ty(p)
                            };
                            emit_wasm_coerce(from_w, to_w, &mut code)?;
                        }
                    }
                    code.push(0x10); // call
                    write_u32_leb(&mut code, target_idx);
                    let ret_w = wasm_val_ty(&callee_def.ret_ty);
                    let dst_w = full_ssa_wasm_val_ty(&inst.ty)?;
                    emit_wasm_coerce(ret_w, dst_w, &mut code)?;
                }
                SsaOp::ExternCall { callee, args, .. } => {
                    code.push(0x41); // i32.const endpoint
                    write_i64_sleb(&mut code, rpc_id(callee)? as i64);
                    for slot in 0..RPC_ARGS {
                        if let Some(av) = args.get(slot) {
                            get(av, &mut code)?;
                            if full_ssa_wasm_val_ty(val_tys.get(av)?)? == VAL_I32 {
                                code.push(0xAD); // i64.extend_i32_u
                            }
                        } else {
                            emit_wasm_zero(VAL_I64, &mut code);
                        }
                    }
                    code.push(0x10);
                    write_u32_leb(&mut code, IMPORT_RPC_CALL);
                }
                SsaOp::Alloca(aty) => {
                    let w = layout.type_expr_word_width(aty).max(1) as u32;
                    emit_wasm_bump_alloc(w * 8, &sc, &mut code);
                }
                SsaOp::StructInit { name, fields } => {
                    let total_w = *layout.struct_widths.get(name)? as u32;
                    let flayout = layout.struct_field_layouts.get(name)?;
                    emit_wasm_bump_alloc(total_w.max(1) * 8, &sc, &mut code);
                    code.push(0x1A); // drop (we reload `sc.ptr` at end)
                    for (fi, fv) in fields.iter().enumerate() {
                        let (_, ref fty, off_w, fw) = flayout[fi];
                        let byte_off = (off_w * 8) as u32;
                        if is_linear_mem_agg(fty, layout) {
                            get(fv, &mut code)?;
                            code.push(0xA7); // i32.wrap_i64
                            code.push(0x21); // local.set sc.src
                            write_u32_leb(&mut code, sc.src);
                            for k in 0..fw {
                                code.push(0x20);
                                write_u32_leb(&mut code, sc.ptr);
                                code.push(0x20);
                                write_u32_leb(&mut code, sc.src);
                                code.push(0x29); // i64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, (k * 8) as u32);
                                code.push(0x37); // i64.store
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off + (k * 8) as u32);
                            }
                        } else {
                            code.push(0x20);
                            write_u32_leb(&mut code, sc.ptr);
                            get(fv, &mut code)?;
                            match full_ssa_wasm_val_ty(val_tys.get(fv)?)? {
                                VAL_F64 => {
                                    code.push(0x39); // f64.store
                                    code.push(0x03);
                                    write_u32_leb(&mut code, byte_off);
                                }
                                VAL_I32 => {
                                    code.push(0xAD); // i64.extend_i32_u
                                    code.push(0x37); // i64.store
                                    code.push(0x03);
                                    write_u32_leb(&mut code, byte_off);
                                }
                                _ => {
                                    code.push(0x37); // i64.store
                                    code.push(0x03);
                                    write_u32_leb(&mut code, byte_off);
                                }
                            }
                        }
                    }
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::VariantInit {
                    typestate,
                    variant_idx,
                    fields,
                } => {
                    let total_w = layout.enum_widths.get(typestate).copied().unwrap_or(1) as u32;
                    emit_wasm_bump_alloc(total_w.max(1) * 8, &sc, &mut code);
                    code.push(0x1A); // drop
                                     // Store tag at offset 0
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x42);
                    write_i64_sleb(&mut code, *variant_idx as i64);
                    code.push(0x37); // i64.store offset=0
                    code.push(0x03);
                    write_u32_leb(&mut code, 0);
                    let mut written = 1usize;
                    if let Some(&pfv) = fields.first() {
                        let pty = val_tys.get(&pfv)?;
                        let pw = layout
                            .variant_payload_widths
                            .get(&(typestate.clone(), *variant_idx))
                            .copied()
                            .unwrap_or(1);
                        if matches!(pty, SsaType::Agg(te) if is_linear_mem_agg(te, layout)) {
                            get(&pfv, &mut code)?;
                            code.push(0xA7);
                            code.push(0x21);
                            write_u32_leb(&mut code, sc.src);
                            for k in 0..pw {
                                code.push(0x20);
                                write_u32_leb(&mut code, sc.ptr);
                                code.push(0x20);
                                write_u32_leb(&mut code, sc.src);
                                code.push(0x29);
                                code.push(0x03);
                                write_u32_leb(&mut code, (k * 8) as u32);
                                code.push(0x37);
                                code.push(0x03);
                                write_u32_leb(&mut code, ((1 + k) * 8) as u32);
                            }
                        } else {
                            code.push(0x20);
                            write_u32_leb(&mut code, sc.ptr);
                            get(&pfv, &mut code)?;
                            match full_ssa_wasm_val_ty(pty)? {
                                VAL_F64 => {
                                    code.push(0x39);
                                    code.push(0x03);
                                    write_u32_leb(&mut code, 8);
                                }
                                VAL_I32 => {
                                    code.push(0xAD);
                                    code.push(0x37);
                                    code.push(0x03);
                                    write_u32_leb(&mut code, 8);
                                }
                                _ => {
                                    code.push(0x37);
                                    code.push(0x03);
                                    write_u32_leb(&mut code, 8);
                                }
                            }
                        }
                        written = 1 + pw;
                    }
                    for k in written..(total_w as usize) {
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.ptr);
                        code.push(0x42);
                        write_i64_sleb(&mut code, 0);
                        code.push(0x37);
                        code.push(0x03);
                        write_u32_leb(&mut code, (k * 8) as u32);
                    }
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::VariantTag { base, .. } => {
                    get(base, &mut code)?;
                    code.push(0xA7); // i32.wrap_i64
                    code.push(0x29); // i64.load offset=0
                    code.push(0x03);
                    write_u32_leb(&mut code, 0);
                }
                SsaOp::VariantField { base, field_ty, .. } => {
                    if is_linear_mem_agg(field_ty, layout) {
                        get(base, &mut code)?;
                        code.push(0x42);
                        write_i64_sleb(&mut code, 8);
                        code.push(0x7C); // i64.add
                    } else {
                        get(base, &mut code)?;
                        code.push(0xA7); // i32.wrap_i64
                        match full_ssa_wasm_val_ty(&inst.ty)? {
                            VAL_F64 => {
                                code.push(0x2B); // f64.load offset=8
                                code.push(0x03);
                                write_u32_leb(&mut code, 8);
                            }
                            VAL_I32 => {
                                code.push(0x29); // i64.load offset=8
                                code.push(0x03);
                                write_u32_leb(&mut code, 8);
                                code.push(0x42);
                                write_i64_sleb(&mut code, 0);
                                code.push(0x52); // i64.ne
                            }
                            _ => {
                                code.push(0x29); // i64.load offset=8
                                code.push(0x03);
                                write_u32_leb(&mut code, 8);
                            }
                        }
                    }
                }
                SsaOp::FieldAddr {
                    ptr,
                    struct_name,
                    field_idx,
                    ..
                } => {
                    let (_, _, off_w, _) =
                        layout.struct_field_layouts.get(struct_name)?[*field_idx];
                    get(ptr, &mut code)?;
                    if off_w > 0 {
                        code.push(0x42);
                        write_i64_sleb(&mut code, (off_w * 8) as i64);
                        code.push(0x7C); // i64.add
                    }
                }
                SsaOp::FieldGet {
                    base,
                    struct_name,
                    field_idx,
                } => {
                    let (_, ref fty, off_w, _) =
                        layout.struct_field_layouts.get(struct_name)?[*field_idx];
                    let byte_off = (off_w * 8) as u32;
                    if is_linear_mem_agg(fty, layout) {
                        get(base, &mut code)?;
                        if byte_off > 0 {
                            code.push(0x42);
                            write_i64_sleb(&mut code, byte_off as i64);
                            code.push(0x7C);
                        }
                    } else {
                        get(base, &mut code)?;
                        code.push(0xA7); // i32.wrap_i64
                        match full_ssa_wasm_val_ty(&inst.ty)? {
                            VAL_F64 => {
                                code.push(0x2B); // f64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off);
                            }
                            VAL_I32 => {
                                code.push(0x29); // i64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off);
                                code.push(0x42);
                                write_i64_sleb(&mut code, 0);
                                code.push(0x52); // i64.ne
                            }
                            _ => {
                                code.push(0x29); // i64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off);
                            }
                        }
                    }
                }
                SsaOp::Load { ptr, ty } => {
                    if is_linear_mem_agg(ty, layout) {
                        let w = layout.type_expr_word_width(ty).max(1);
                        emit_wasm_bump_alloc((w * 8) as u32, &sc, &mut code);
                        code.push(0x1A); // drop
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        code.push(0x21);
                        write_u32_leb(&mut code, sc.src);
                        for k in 0..w {
                            let off = (k * 8) as u32;
                            code.push(0x20);
                            write_u32_leb(&mut code, sc.ptr);
                            code.push(0x20);
                            write_u32_leb(&mut code, sc.src);
                            code.push(0x29);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                            code.push(0x37);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                        }
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.ptr);
                        code.push(0xAD);
                    } else {
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        match full_ssa_wasm_val_ty(&inst.ty)? {
                            VAL_F64 => {
                                code.push(0x2B);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                            VAL_I32 => {
                                code.push(0x29);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                                code.push(0x42);
                                write_i64_sleb(&mut code, 0);
                                code.push(0x52);
                            }
                            _ => {
                                code.push(0x29);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                        }
                    }
                }
                SsaOp::Store { ptr, val } => {
                    has_result = false;
                    let vty = val_tys.get(val)?;
                    if matches!(vty, SsaType::Agg(te) if is_linear_mem_agg(te, layout)) {
                        let SsaType::Agg(te) = vty else {
                            unreachable!()
                        };
                        let w = layout.type_expr_word_width(te).max(1);
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        code.push(0x21);
                        write_u32_leb(&mut code, sc.ptr);
                        get(val, &mut code)?;
                        code.push(0xA7);
                        code.push(0x21);
                        write_u32_leb(&mut code, sc.src);
                        for k in 0..w {
                            let off = (k * 8) as u32;
                            code.push(0x20);
                            write_u32_leb(&mut code, sc.ptr);
                            code.push(0x20);
                            write_u32_leb(&mut code, sc.src);
                            code.push(0x29);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                            code.push(0x37);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                        }
                    } else {
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        get(val, &mut code)?;
                        match full_ssa_wasm_val_ty(vty)? {
                            VAL_F64 => {
                                code.push(0x39);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                            VAL_I32 => {
                                code.push(0xAD);
                                code.push(0x37);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                            _ => {
                                code.push(0x37);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                        }
                    }
                }
                SsaOp::VecLen { vec_val, .. } => {
                    get(vec_val, &mut code)?;
                    code.push(0xA7);
                    code.push(0x28); // i32.load offset=4 (len)
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::VecGet {
                    vec_val,
                    idx,
                    unchecked,
                    ..
                } => {
                    get(vec_val, &mut code)?;
                    code.push(0xA7);
                    code.push(0x21); // sc.aux = h
                    write_u32_leb(&mut code, sc.aux);
                    if !*unchecked {
                        get(idx, &mut code)?;
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.aux);
                        code.push(0x28); // i32.load len
                        code.push(0x02);
                        write_u32_leb(&mut code, 4);
                        code.push(0xAD); // i64.extend_i32_u
                        code.push(0x5A); // i64.ge_u
                        code.push(0x04); // if (void)
                        code.push(0x40);
                        code.push(0x00); // unreachable (OOB trap)
                        code.push(0x0B); // end if
                    }
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28); // i32.load data
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    get(idx, &mut code)?;
                    code.push(0xA7);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 3);
                    code.push(0x74); // i32.shl (*8)
                    code.push(0x6A); // i32.add
                    match full_ssa_wasm_val_ty(&inst.ty)? {
                        VAL_F64 => {
                            code.push(0x2B);
                            code.push(0x03);
                            write_u32_leb(&mut code, 0);
                        }
                        VAL_I32 => {
                            code.push(0x29);
                            code.push(0x03);
                            write_u32_leb(&mut code, 0);
                            code.push(0x42);
                            write_i64_sleb(&mut code, 0);
                            code.push(0x52);
                        }
                        _ => {
                            code.push(0x29);
                            code.push(0x03);
                            write_u32_leb(&mut code, 0);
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
                    has_result = false;
                    get(vec_val, &mut code)?;
                    code.push(0xA7);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.aux);
                    if !*unchecked {
                        get(idx, &mut code)?;
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.aux);
                        code.push(0x28);
                        code.push(0x02);
                        write_u32_leb(&mut code, 4);
                        code.push(0xAD);
                        code.push(0x5A); // i64.ge_u
                        code.push(0x04);
                        code.push(0x40);
                        code.push(0x00);
                        code.push(0x0B);
                    }
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28); // data
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    get(idx, &mut code)?;
                    code.push(0xA7);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 3);
                    code.push(0x74);
                    code.push(0x6A);
                    get(val, &mut code)?;
                    match full_ssa_wasm_val_ty(val_tys.get(val)?)? {
                        VAL_F64 => {
                            code.push(0x39);
                            code.push(0x03);
                            write_u32_leb(&mut code, 0);
                        }
                        VAL_I32 => {
                            code.push(0xAD);
                            code.push(0x37);
                            code.push(0x03);
                            write_u32_leb(&mut code, 0);
                        }
                        _ => {
                            code.push(0x37);
                            code.push(0x03);
                            write_u32_leb(&mut code, 0);
                        }
                    }
                }
                SsaOp::MethodCall {
                    receiver_val: Some(h),
                    method,
                    args,
                    ..
                } if method == "__set_len" && args.len() == 1 => {
                    has_result = false;
                    get(h, &mut code)?;
                    code.push(0xA7); // i32.wrap_i64 (AxVec ptr)
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7); // i32.wrap_i64 (new len)
                    code.push(0x36); // i32.store offset=4 (len)
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                }
                SsaOp::MethodCall {
                    receiver_val: Some(h),
                    method,
                    args,
                    ..
                } if matches!(method.as_str(), "push" | "push_unchecked") && args.len() == 1 => {
                    has_result = false;
                    let v = args[0].1;
                    let vty = val_tys.get(&v)?;
                    emit_wasm_vec_push(*h, v, vty, false, &val_locals, &sc, &mut code)?;
                }
                SsaOp::Print { args } => {
                    has_result = false;
                    for av in args {
                        let aty = val_tys.get(av)?;
                        if is_wasi {
                            match aty {
                                SsaType::Str => {
                                    get(av, &mut code)?;
                                    let h = rt_helpers.require(RtHelper::WasiWriteStr, mem_pool);
                                    code.push(0x10);
                                    write_u32_leb(&mut code, h);
                                }
                                SsaType::I64 => {
                                    get(av, &mut code)?;
                                    let h = rt_helpers.require(RtHelper::WasiWriteI64, mem_pool);
                                    code.push(0x10);
                                    write_u32_leb(&mut code, h);
                                }
                                SsaType::Bool => {
                                    get(av, &mut code)?;
                                    code.push(0xAD);
                                    let h = rt_helpers.require(RtHelper::WasiWriteU64, mem_pool);
                                    code.push(0x10);
                                    write_u32_leb(&mut code, h);
                                }
                                _ if full_ssa_wasm_val_ty(aty)? == VAL_I64 => {
                                    get(av, &mut code)?;
                                    let h = rt_helpers.require(RtHelper::WasiWriteU64, mem_pool);
                                    code.push(0x10);
                                    write_u32_leb(&mut code, h);
                                }
                                _ => {}
                            }
                        } else {
                            match full_ssa_wasm_val_ty(aty)? {
                                VAL_I64 => {
                                    get(av, &mut code)?;
                                    code.push(0x10);
                                    write_u32_leb(&mut code, 2); // env.console_i64
                                }
                                VAL_I32 => {
                                    get(av, &mut code)?;
                                    code.push(0xAD);
                                    code.push(0x10);
                                    write_u32_leb(&mut code, 2);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                SsaOp::Assert { cond } => {
                    has_result = false;
                    get(cond, &mut code)?;
                    if val_tys.get(cond) != Some(&SsaType::Bool) {
                        code.push(0x42);
                        write_i64_sleb(&mut code, 0);
                        code.push(0x52);
                    }
                    code.push(0x45); // i32.eqz
                    code.push(0x04);
                    code.push(0x40);
                    code.push(0x00); // trap
                    code.push(0x0B);
                }
                SsaOp::Trap => {
                    has_result = false;
                    code.push(0x00);
                }
                SsaOp::GlobalClockNow => {
                    if is_wasi {
                        let h = rt_helpers.require(RtHelper::WasiClockNs, mem_pool);
                        code.push(0x10);
                        write_u32_leb(&mut code, h);
                    } else {
                        code.push(0x10);
                        write_u32_leb(&mut code, IMPORT_CLOCK_NOW);
                    }
                }
                SsaOp::GlobalRandNext => {
                    if is_wasi {
                        let h = rt_helpers.require(RtHelper::WasiRandU64, mem_pool);
                        code.push(0x10);
                        write_u32_leb(&mut code, h);
                    } else {
                        return None;
                    }
                }
                SsaOp::RuntimeCall { .. } => {
                    if let Some(res) = runtime::emit_wasm_runtime_call(
                        inst,
                        f.fast_math,
                        is_wasi,
                        &sc,
                        &val_locals,
                        &val_tys,
                        mem_pool,
                        rt_helpers,
                        &mut code,
                    )? {
                        has_result = res;
                    } else {
                        emit_wasm_ssa_inst(
                            inst,
                            &val_locals,
                            &val_tys,
                            fn_indices,
                            fn_defs,
                            &mut super::WasmArithmetic {
                                helpers: rt_helpers,
                            },
                            &mut code,
                        )?;
                    }
                }
                _ => {
                    emit_wasm_ssa_inst(
                        inst,
                        &val_locals,
                        &val_tys,
                        fn_indices,
                        fn_defs,
                        &mut super::WasmArithmetic {
                            helpers: rt_helpers,
                        },
                        &mut code,
                    )?;
                }
            }
            if has_result {
                let dst = val_locals[&inst.id];
                code.push(0x21);
                write_u32_leb(&mut code, dst);
            }
        }

        match bb.term {
            Terminator::Jump(tgt) => {
                emit_wasm_phi_copies(bb.id, tgt, ssa, &val_locals, &mut code);
                if let Some(pc) = pc_local {
                    code.push(0x41);
                    write_i64_sleb(&mut code, tgt as i64);
                    code.push(0x21);
                    write_u32_leb(&mut code, pc);
                    code.push(0x0C);
                    write_u32_leb(&mut code, 1);
                }
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let pc = pc_local?;
                let cloc = *val_locals.get(&cond)?;
                code.push(0x20);
                write_u32_leb(&mut code, cloc);
                if val_tys.get(&cond) != Some(&SsaType::Bool) {
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x52);
                }
                code.push(0x04);
                code.push(0x40);
                emit_wasm_phi_copies(bb.id, then_bb, ssa, &val_locals, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, then_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C);
                write_u32_leb(&mut code, 2);
                code.push(0x05);
                emit_wasm_phi_copies(bb.id, else_bb, ssa, &val_locals, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, else_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C);
                write_u32_leb(&mut code, 2);
                code.push(0x0B);
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let rloc = *val_locals.get(&rv)?;
                    code.push(0x20);
                    write_u32_leb(&mut code, rloc);
                    let src_wty = full_ssa_wasm_val_ty(val_tys.get(&rv)?)?;
                    emit_wasm_coerce(src_wty, ret_wty, &mut code)?;
                } else {
                    emit_wasm_zero(ret_wty, &mut code);
                }
                if pc_local.is_some() {
                    code.push(0x0F);
                }
            }
            Terminator::Unreachable => {
                code.push(0x00);
            }
        }

        if pc_local.is_some() {
            code.push(0x0B); // end if (pc == bb.id)
        }
    }

    if pc_local.is_some() {
        code.push(0x0B); // end loop
        code.push(0x00); // unreachable
    }
    code.push(0x0B); // end function

    let mut body = Vec::new();
    write_u32_leb(&mut body, extra_local_types.len() as u32);
    for lty in &extra_local_types {
        write_u32_leb(&mut body, 1);
        body.push(*lty);
    }
    body.extend_from_slice(&code);
    Some(Ok(body))
}

/// Why a program that uses `op` is refused.
fn unsupported(op: &SsaOp) -> String {
    let what = match op {
        SsaOp::RuntimeCall { callee, .. } => format!("the runtime function `{callee}`"),
        SsaOp::MethodCall { method, .. } => format!("the method `{method}`"),
        SsaOp::Call { callee, .. } => format!("the function `{callee}`"),
        SsaOp::ExternCall { callee, .. } => format!("the extern function `{callee}`"),
        op => {
            let text = format!("{op:?}");
            let name = text.split(|c: char| !c.is_alphanumeric()).next();
            format!("the operation `{}`", name.unwrap_or_default())
        }
    };
    format!("{what} is not available on Wasm")
}
