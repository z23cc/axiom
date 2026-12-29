//! WebAssembly 1.0 Full-SSA linear-memory compiler:
//! Compiles Full-SSA functions with bump-allocated structs, payload enums (`match`),
//! dynamic `str` (`len`, `byte_at`, `eq`, `concat`, `slice`, `starts_with`, `ends_with`),
//! dynamic `Vec` (`new`, `push`, `get`, `set`, `len`, `pop`, `sum`, `sum_f64`), `mut`
//! references, and internal helper calls directly to standalone `.wasm` bytecode.

use super::collections::{RtHelper, WasmRtHelpers};
use super::{
    emit_wasm_coerce, emit_wasm_phi_copies, emit_wasm_ssa_inst, emit_wasm_zero, wasm_val_ty,
    write_i64_sleb, write_u32_leb, WasmMemPool, VAL_F64, VAL_I32, VAL_I64,
};
use crate::ast::*;
use crate::backend::layout::NativeTypeLayout;
use crate::opt::ssa::{SsaFn, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) fn full_ssa_wasm_val_ty(ty: &SsaType) -> Option<u8> {
    match ty {
        SsaType::U64
        | SsaType::I64
        | SsaType::Unit
        | SsaType::Str
        | SsaType::Ptr(_)
        | SsaType::Agg(_) => Some(VAL_I64),
        SsaType::F64 => Some(VAL_F64),
        SsaType::Bool => Some(VAL_I32),
    }
}

pub(super) fn wasm_param_val_ty(p: &Param) -> u8 {
    if p.mode == ParamMode::Mut {
        VAL_I64
    } else {
        wasm_val_ty(&p.ty)
    }
}

/// True when `ty` is a by-value linear-memory aggregate (struct or payload enum),
/// as opposed to a 1-word heap handle like `Vec` / `Vec<T>`.
fn is_linear_mem_agg(ty: &TypeExpr, layout: &NativeTypeLayout) -> bool {
    match ty {
        TypeExpr::Named(n) => {
            layout.struct_widths.contains_key(n) || layout.enum_widths.contains_key(n)
        }
        TypeExpr::Typestate(n, _) => layout.enum_widths.contains_key(n),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_linear_mem_agg(inner, layout),
        _ => false,
    }
}

/// Collect transitively called non-exported internal helper functions reachable from `roots`
/// by inspecting lowered Full-SSA `SsaOp::Call` targets (handles `impl` methods, `MethodCallExpr`,
/// and `Drop` calls with 100% precision) and returning their pre-lowered `SsaFn`s.
pub(super) fn collect_reachable_internal_helpers<'a>(
    m: &'a Module,
    roots: &[&'a FnDef],
    lowering: &crate::opt::ssa::SsaLowering<'a>,
) -> (Vec<&'a FnDef>, BTreeMap<String, SsaFn>) {
    let mut by_name: BTreeMap<&str, &'a FnDef> = BTreeMap::new();
    let mut order: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, it) in m.items.iter().enumerate() {
        if let Item::Fn(f) = it {
            if f.type_params.is_empty() {
                by_name.insert(f.name.as_str(), f);
                order.insert(f.name.as_str(), idx);
            }
        }
    }

    let root_names: BTreeSet<&str> = roots.iter().map(|f| f.name.as_str()).collect();
    let mut visited: BTreeSet<&str> = root_names.clone();
    let mut queue: VecDeque<&'a FnDef> = roots.iter().copied().collect();
    let mut helpers: Vec<&'a FnDef> = Vec::new();
    let mut lowered_cache: BTreeMap<String, SsaFn> = BTreeMap::new();

    while let Some(f) = queue.pop_front() {
        if super::block_has_tier_rpc(&f.body) {
            continue;
        }
        let mut par_counter = 0usize;
        let Ok((ssa, extra)) = lowering.lower_full(f, false, &mut par_counter) else {
            continue;
        };
        if !extra.is_empty() {
            continue;
        }
        for bb in &ssa.blocks {
            for inst in &bb.insts {
                if let SsaOp::Call { callee, .. } = &inst.op {
                    if let Some(&hf) = by_name.get(callee.as_str()) {
                        if visited.insert(hf.name.as_str()) && !super::block_has_tier_rpc(&hf.body)
                        {
                            helpers.push(hf);
                            queue.push_back(hf);
                        }
                    }
                }
            }
        }
        lowered_cache.insert(f.name.clone(), ssa);
    }
    helpers.sort_by_key(|f| order.get(f.name.as_str()).copied().unwrap_or(usize::MAX));
    (helpers, lowered_cache)
}

struct ScratchLocals {
    ptr: u32,  // i32
    src: u32,  // i32
    len: u32,  // i32
    idx: u32,  // i32
    aux: u32,  // i32
    sz: u32,   // i32
    end: u32,  // i32
    i64a: u32, // i64
    f64a: u32, // f64
}

/// Dynamic bump-allocation of `sz_local` bytes (rounded up to 8-byte alignment) from
/// global 0 (`$heap_ptr`) with automatic `memory.grow`, writing the `i32` base pointer
/// into `dst_ptr_local` and leaving stack depth unchanged.
fn emit_wasm_bump_alloc_dyn(sz_local: u32, dst_ptr_local: u32, end_local: u32, out: &mut Vec<u8>) {
    out.push(0x20); // local.get sz_local
    write_u32_leb(out, sz_local);
    out.push(0x41); // i32.const 7
    write_i64_sleb(out, 7);
    out.push(0x6A); // i32.add
    out.push(0x41); // i32.const -8
    write_i64_sleb(out, -8);
    out.push(0x71); // i32.and
    out.push(0x23); // global.get 0 ($heap_ptr)
    write_u32_leb(out, 0);
    out.push(0x22); // local.tee dst_ptr_local
    write_u32_leb(out, dst_ptr_local);
    out.push(0x6A); // i32.add
    out.push(0x22); // local.tee end_local
    write_u32_leb(out, end_local);
    out.push(0x3F); // memory.size 0
    out.push(0x00);
    out.push(0x41); // i32.const 16
    write_i64_sleb(out, 16);
    out.push(0x74); // i32.shl (current memory bytes)
    out.push(0x4B); // i32.gt_u
    out.push(0x04); // if (void)
    out.push(0x40);
    out.push(0x20); // local.get end_local
    write_u32_leb(out, end_local);
    out.push(0x3F); // memory.size 0
    out.push(0x00);
    out.push(0x41); // i32.const 16
    write_i64_sleb(out, 16);
    out.push(0x74); // i32.shl
    out.push(0x6B); // i32.sub
    out.push(0x41); // i32.const 65535
    write_i64_sleb(out, 65535);
    out.push(0x6A); // i32.add
    out.push(0x41); // i32.const 16
    write_i64_sleb(out, 16);
    out.push(0x76); // i32.shr_u
    out.push(0x40); // memory.grow 0
    out.push(0x00);
    out.push(0x1A); // drop
    out.push(0x0B); // end if
    out.push(0x20); // local.get end_local
    write_u32_leb(out, end_local);
    out.push(0x24); // global.set 0
    write_u32_leb(out, 0);
}

/// Constant-size bump allocation leaving `i32` base pointer in `sc.ptr` and pushing `i64` ptr.
fn emit_wasm_bump_alloc(nbytes: u32, sc: &ScratchLocals, out: &mut Vec<u8>) {
    out.push(0x41); // i32.const nbytes
    write_i64_sleb(out, nbytes as i64);
    out.push(0x21); // local.set sc.sz
    write_u32_leb(out, sc.sz);
    emit_wasm_bump_alloc_dyn(sc.sz, sc.ptr, sc.end, out);
    out.push(0x20); // local.get sc.ptr
    write_u32_leb(out, sc.ptr);
    out.push(0xAD); // i64.extend_i32_u
}

/// Copy `len_loc` bytes from `src_loc` to `dst_loc` using `idx_loc` as loop counter.
fn emit_wasm_memcpy_bytes(
    dst_loc: u32,
    src_loc: u32,
    len_loc: u32,
    idx_loc: u32,
    out: &mut Vec<u8>,
) {
    out.push(0x41); // i32.const 0
    write_i64_sleb(out, 0);
    out.push(0x21); // local.set idx_loc
    write_u32_leb(out, idx_loc);
    out.push(0x02); // block (void)
    out.push(0x40);
    out.push(0x03); // loop (void)
    out.push(0x40);
    out.push(0x20); // local.get idx_loc
    write_u32_leb(out, idx_loc);
    out.push(0x20); // local.get len_loc
    write_u32_leb(out, len_loc);
    out.push(0x4F); // i32.ge_u
    out.push(0x0D); // br_if 1 (break block)
    write_u32_leb(out, 1);
    out.push(0x20); // local.get dst_loc
    write_u32_leb(out, dst_loc);
    out.push(0x20); // local.get idx_loc
    write_u32_leb(out, idx_loc);
    out.push(0x6A); // i32.add
    out.push(0x20); // local.get src_loc
    write_u32_leb(out, src_loc);
    out.push(0x20); // local.get idx_loc
    write_u32_leb(out, idx_loc);
    out.push(0x6A); // i32.add
    out.push(0x2D); // i32.load8_u align=0 offset=0
    out.push(0x00);
    write_u32_leb(out, 0);
    out.push(0x3A); // i32.store8 align=0 offset=0
    out.push(0x00);
    write_u32_leb(out, 0);
    out.push(0x20); // local.get idx_loc
    write_u32_leb(out, idx_loc);
    out.push(0x41); // i32.const 1
    write_i64_sleb(out, 1);
    out.push(0x6A); // i32.add
    out.push(0x21); // local.set idx_loc
    write_u32_leb(out, idx_loc);
    out.push(0x0C); // br 0 (continue loop)
    write_u32_leb(out, 0);
    out.push(0x0B); // end loop
    out.push(0x0B); // end block
}

/// Emit inline linear-memory `Vec.push(h, val)` (header `[data: i32, len: i32, cap: i32, pad: i32]`).
fn emit_wasm_vec_push(
    h_vid: ValueId,
    val_vid: ValueId,
    val_ty: &SsaType,
    val_locals: &BTreeMap<ValueId, u32>,
    sc: &ScratchLocals,
    code: &mut Vec<u8>,
) -> Option<()> {
    let h_loc = *val_locals.get(&h_vid)?;
    let v_loc = *val_locals.get(&val_vid)?;
    // sc.aux = h (i32)
    code.push(0x20);
    write_u32_leb(code, h_loc);
    code.push(0xA7);
    code.push(0x21);
    write_u32_leb(code, sc.aux);
    // sc.len = len, sc.idx = cap
    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x28); // i32.load offset=4
    code.push(0x02);
    write_u32_leb(code, 4);
    code.push(0x21);
    write_u32_leb(code, sc.len);

    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x28); // i32.load offset=8
    code.push(0x02);
    write_u32_leb(code, 8);
    code.push(0x22);
    write_u32_leb(code, sc.idx);
    // if len == cap { grow }
    code.push(0x20);
    write_u32_leb(code, sc.len);
    code.push(0x46); // i32.eq
    code.push(0x04); // if (void)
    code.push(0x40);
    // new_cap (sc.idx) = if cap == 0 { 8 } else { cap * 2 }
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.push(0x45); // i32.eqz
    code.push(0x04); // if (result i32)
    code.push(VAL_I32);
    code.push(0x41);
    write_i64_sleb(code, 8);
    code.push(0x05); // else
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.push(0x41);
    write_i64_sleb(code, 1);
    code.push(0x74); // i32.shl (*2)
    code.push(0x0B); // end if
    code.push(0x22); // local.tee sc.idx (new_cap)
    write_u32_leb(code, sc.idx);
    // sc.sz = new_cap * 8
    code.push(0x41);
    write_i64_sleb(code, 3);
    code.push(0x74); // i32.shl
    code.push(0x21);
    write_u32_leb(code, sc.sz);
    emit_wasm_bump_alloc_dyn(sc.sz, sc.ptr, sc.end, code);
    // Copy old_len * 8 bytes from old_data (sc.src) to new_data (sc.ptr)
    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x28); // i32.load offset=0 (old_data)
    code.push(0x02);
    write_u32_leb(code, 0);
    code.push(0x21);
    write_u32_leb(code, sc.src);
    code.push(0x20);
    write_u32_leb(code, sc.len);
    code.push(0x41);
    write_i64_sleb(code, 3);
    code.push(0x74); // i32.shl (*8)
    code.push(0x21);
    write_u32_leb(code, sc.sz);
    emit_wasm_memcpy_bytes(sc.ptr, sc.src, sc.sz, sc.end, code);
    // h.data = new_data, h.cap = new_cap
    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x20);
    write_u32_leb(code, sc.ptr);
    code.push(0x36); // i32.store offset=0
    code.push(0x02);
    write_u32_leb(code, 0);
    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.push(0x36); // i32.store offset=8
    code.push(0x02);
    write_u32_leb(code, 8);
    code.push(0x0B); // end if (len == cap)

    // data[len] = val
    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x28); // i32.load offset=0 (data)
    code.push(0x02);
    write_u32_leb(code, 0);
    code.push(0x20);
    write_u32_leb(code, sc.len);
    code.push(0x41);
    write_i64_sleb(code, 3);
    code.push(0x74); // i32.shl
    code.push(0x6A); // i32.add
    code.push(0x20); // local.get v_loc
    write_u32_leb(code, v_loc);
    match full_ssa_wasm_val_ty(val_ty)? {
        VAL_F64 => code.push(0xBD), // i64.reinterpret_f64
        VAL_I32 => code.push(0xAD), // i64.extend_i32_u
        _ => {}
    }
    code.push(0x37); // i64.store align=3 offset=0
    code.push(0x03);
    write_u32_leb(code, 0);

    // h.len = len + 1
    code.push(0x20);
    write_u32_leb(code, sc.aux);
    code.push(0x20);
    write_u32_leb(code, sc.len);
    code.push(0x41);
    write_i64_sleb(code, 1);
    code.push(0x6A); // i32.add
    code.push(0x36); // i32.store offset=4
    code.push(0x02);
    write_u32_leb(code, 4);
    Some(())
}

/// Compile a Full-SSA `SsaFn` using WebAssembly Linear Memory (static UTF-8 strings +
/// `$heap_ptr` auto-growing bump allocator for structs, payload enums, `Str.*`, and `Vec.*`).
pub(super) fn emit_wasm_body_from_full_ssa(
    f: &FnDef,
    ssa: &SsaFn,
    layout: &NativeTypeLayout,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
    mem_pool: &mut WasmMemPool,
    rt_helpers: &mut WasmRtHelpers,
) -> Option<Vec<u8>> {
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
                | SsaOp::GlobalClockNow
                | SsaOp::UnaryOp { .. }
                | SsaOp::VecGet { .. }
                | SsaOp::VecSet { .. }
                | SsaOp::VecLen { .. }
                | SsaOp::VariantTag { .. }
                | SsaOp::VariantField { .. }
                | SsaOp::Print { .. }
                | SsaOp::Assert { .. }
                | SsaOp::Trap => {}
                SsaOp::Alloca(ty) => {
                    if layout.type_expr_word_width(ty) == 0 {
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
                } if method == "push" && args.len() == 1 => {
                    needs_heap = true;
                }
                SsaOp::RuntimeCall { callee, args } => match callee.as_str() {
                    "axiom_str_len" | "axiom_str_to_u64" if args.len() == 1 => {}
                    "axiom_str_byte_at"
                    | "axiom_str_eq"
                    | "axiom_str_contains"
                    | "axiom_str_starts_with"
                    | "axiom_str_ends_with"
                        if args.len() == 2 => {}
                    "axiom_str_eq_slice" if args.len() == 4 => {}
                    "axiom_str_slice_eq" if args.len() == 5 => {}
                    "axiom_str_trim" if args.len() == 1 => {
                        needs_heap = true;
                    }
                    "axiom_str_concat" if args.len() == 2 => {
                        needs_heap = true;
                    }
                    "axiom_str_slice" | "axiom_str_replace" if args.len() == 3 => {
                        needs_heap = true;
                    }
                    "axiom_vec_new" | "axiom_map_new" | "axiom_smap_new" if args.is_empty() => {
                        needs_heap = true;
                    }
                    "axiom_vec_push" if args.len() == 2 => {
                        needs_heap = true;
                    }
                    "axiom_map_set" | "axiom_smap_set" if args.len() == 3 => {
                        needs_heap = true;
                    }
                    "axiom_map_get" | "axiom_map_has" | "axiom_map_remove" | "axiom_smap_get"
                    | "axiom_smap_has" | "axiom_smap_remove"
                        if args.len() == 2 => {}
                    "axiom_vec_pop" | "axiom_vec_sum" | "axiom_vec_sum_f64" | "axiom_vec_len"
                    | "axiom_vec_drop" | "axiom_map_len" | "axiom_smap_len" | "axiom_map_drop"
                    | "axiom_smap_drop"
                        if args.len() == 1 => {}
                    _ => return None,
                },
                SsaOp::BinOp { op, .. } => {
                    if matches!(op, BinOp::And | BinOp::Or) {
                        return None;
                    }
                }
                SsaOp::Call { callee, .. } => {
                    if !fn_indices.contains_key(callee) {
                        return None;
                    }
                }
                _ => return None,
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
                } if method == "push" && args.len() == 1 => {
                    has_result = false;
                    let v = args[0].1;
                    let vty = val_tys.get(&v)?;
                    emit_wasm_vec_push(*h, v, vty, &val_locals, &sc, &mut code)?;
                }
                SsaOp::Print { args } => {
                    has_result = false;
                    for av in args {
                        let aty = val_tys.get(av)?;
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
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_len" => {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7); // i32.wrap_i64
                    code.push(0x28); // i32.load align=2 offset=0
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_byte_at" => {
                    get(&args[1].1, &mut code)?; // idx (i64)
                    get(&args[0].1, &mut code)?; // addr (i64)
                    code.push(0xA7);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x28); // i32.load len
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0xAD);
                    code.push(0x5A); // i64.ge_u
                    code.push(0x04); // if (result i64)
                    code.push(VAL_I64);
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x05); // else
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x6A);
                    code.push(0x2D); // i32.load8_u offset=4
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0xAD);
                    code.push(0x0B);
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_eq" => {
                    // Returns i64 (0 or 1); followed by `IntToBool` in SSA.
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.ptr);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x28); // len1
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x28); // len2
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x46); // i32.eq
                    code.push(0x04); // if (result i64)
                    code.push(VAL_I64);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x21); // sc.aux = 1 (equal)
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21); // sc.idx = 0
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x02); // block (void)
                    code.push(0x40);
                    code.push(0x03); // loop (void)
                    code.push(0x40);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x4F); // i32.ge_u
                    code.push(0x0D); // br_if 1
                    write_u32_leb(&mut code, 1);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x6A);
                    code.push(0x2D); // load8_u offset=4
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x6A);
                    code.push(0x2D);
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0x47); // i32.ne
                    code.push(0x04); // if (void)
                    code.push(0x40);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x0C); // br 2 (exit block)
                    write_u32_leb(&mut code, 2);
                    code.push(0x0B); // end if
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x6A);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x0C); // br 0
                    write_u32_leb(&mut code, 0);
                    code.push(0x0B); // end loop
                    code.push(0x0B); // end block
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0xAD); // i64.extend_i32_u
                    code.push(0x05); // else
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x0B); // end if
                }
                SsaOp::RuntimeCall { callee, args }
                    if callee == "axiom_str_starts_with" || callee == "axiom_str_ends_with" =>
                {
                    let is_ends = callee == "axiom_str_ends_with";
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x21); // sc.ptr = s
                    write_u32_leb(&mut code, sc.ptr);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x21); // sc.src = sub
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x28);
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x22); // sc.len = sub_len
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x28); // s_len
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x22); // sc.sz = s_len
                    write_u32_leb(&mut code, sc.sz);
                    code.push(0x4D); // sub_len <= s_len (i32.le_u)
                    code.push(0x04); // if (result i64)
                    code.push(VAL_I64);
                    if is_ends {
                        // sc.ptr = sc.ptr + (s_len - sub_len)
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.ptr);
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.sz);
                        code.push(0x20);
                        write_u32_leb(&mut code, sc.len);
                        code.push(0x6B);
                        code.push(0x6A);
                        code.push(0x21);
                        write_u32_leb(&mut code, sc.ptr);
                    }
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x02);
                    code.push(0x40);
                    code.push(0x03);
                    code.push(0x40);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x4F);
                    code.push(0x0D);
                    write_u32_leb(&mut code, 1);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x6A);
                    code.push(0x2D);
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x6A);
                    code.push(0x2D);
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0x47);
                    code.push(0x04);
                    code.push(0x40);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x0C);
                    write_u32_leb(&mut code, 2);
                    code.push(0x0B);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x6A);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x0C);
                    write_u32_leb(&mut code, 0);
                    code.push(0x0B);
                    code.push(0x0B);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0xAD);
                    code.push(0x05);
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x0B);
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_concat" => {
                    // len1 = load(a), len2 = load(b), tot = len1 + len2
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x28); // len1
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x22); // sc.len = len1
                    write_u32_leb(&mut code, sc.len);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x28); // len2
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x6A); // tot = len1 + len2
                    code.push(0x22); // sc.aux = tot
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 5);
                    code.push(0x6A);
                    code.push(0x21); // sc.sz = tot + 5
                    write_u32_leb(&mut code, sc.sz);
                    emit_wasm_bump_alloc_dyn(sc.sz, sc.ptr, sc.end, &mut code);
                    // store tot at [sc.ptr + 0]
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x36); // i32.store offset=0
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    // copy len1 bytes from (a + 4) to (sc.ptr + 4)
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 4);
                    code.push(0x6A);
                    code.push(0x21); // sc.sz = dst + 4
                    write_u32_leb(&mut code, sc.sz);
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 4);
                    code.push(0x6A);
                    code.push(0x21); // sc.src = a + 4
                    write_u32_leb(&mut code, sc.src);
                    emit_wasm_memcpy_bytes(sc.sz, sc.src, sc.len, sc.idx, &mut code);
                    // copy len2 bytes from (b + 4) to (dst + 4 + len1)
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.sz);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x6A);
                    code.push(0x21); // sc.sz = dst + 4 + len1
                    write_u32_leb(&mut code, sc.sz);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x28); // len2
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x21); // sc.len = len2
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 4);
                    code.push(0x6A);
                    code.push(0x21); // sc.src = b + 4
                    write_u32_leb(&mut code, sc.src);
                    emit_wasm_memcpy_bytes(sc.sz, sc.src, sc.len, sc.idx, &mut code);
                    // NUL terminator at [sc.ptr + 4 + tot]
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x6A);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x3A); // i32.store8 offset=4
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    // Result: i64.extend_i32_u(sc.ptr)
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0xAD);
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_slice" => {
                    let empty_addr = mem_pool.intern_str("");
                    // sc.src = s (i32), sc.i64a = len (i64)
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x28); // i32.load len
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0xAD);
                    code.push(0x21); // sc.i64a = len
                    write_u32_leb(&mut code, sc.i64a);
                    // If start >= len || end <= start -> empty string
                    get(&args[1].1, &mut code)?; // start
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.i64a);
                    code.push(0x5A); // start >= len (i64.ge_u)
                    get(&args[2].1, &mut code)?; // end
                    get(&args[1].1, &mut code)?; // start
                    code.push(0x58); // end <= start (i64.le_u)
                    code.push(0x72); // i32.or
                    code.push(0x04); // if (result i64)
                    code.push(VAL_I64);
                    code.push(0x42);
                    write_i64_sleb(&mut code, empty_addr as i64);
                    code.push(0x05); // else
                                     // clamped_end = if end > len { len } else { end }
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.i64a); // len
                    get(&args[2].1, &mut code)?; // end
                    get(&args[2].1, &mut code)?; // end
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.i64a); // len
                    code.push(0x56); // i64.gt_u
                    code.push(0x1B); // select -> clamped_end (i64)
                    get(&args[1].1, &mut code)?; // start
                    code.push(0x7D); // clamped_end - start
                    code.push(0xA7); // i32.wrap_i64 -> n
                    code.push(0x22); // sc.len = n
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 5);
                    code.push(0x6A);
                    code.push(0x21); // sc.sz = n + 5
                    write_u32_leb(&mut code, sc.sz);
                    emit_wasm_bump_alloc_dyn(sc.sz, sc.ptr, sc.end, &mut code);
                    // store n at [sc.ptr + 0]
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x36);
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    // sc.sz = sc.ptr + 4, sc.src = sc.src + 4 + i32(start)
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 4);
                    code.push(0x6A);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.sz);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.src);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 4);
                    code.push(0x6A);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x6A);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.src);
                    emit_wasm_memcpy_bytes(sc.sz, sc.src, sc.len, sc.idx, &mut code);
                    // NUL at [sc.ptr + 4 + n]
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x6A);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x3A);
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0xAD);
                    code.push(0x0B); // end if
                }
                SsaOp::RuntimeCall { callee, .. } if callee == "axiom_vec_new" => {
                    emit_wasm_bump_alloc(16, &sc, &mut code);
                    code.push(0x1A); // drop
                                     // Zero 16-byte header [data=0, len=0, cap=0, pad=0]
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x37);
                    code.push(0x03);
                    write_u32_leb(&mut code, 0);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x37);
                    code.push(0x03);
                    write_u32_leb(&mut code, 8);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0xAD);
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_push" => {
                    has_result = false;
                    let v = args[1].1;
                    let vty = val_tys.get(&v)?;
                    emit_wasm_vec_push(args[0].1, v, vty, &val_locals, &sc, &mut code)?;
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_len" => {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x28);
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0xAD);
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_pop" => {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28); // len
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x45); // i32.eqz
                    code.push(0x04); // if (result i64)
                    code.push(VAL_I64);
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x05); // else
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x6B); // len - 1
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x36); // store new len
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28); // data
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 3);
                    code.push(0x74);
                    code.push(0x6A);
                    code.push(0x29); // i64.load
                    code.push(0x03);
                    write_u32_leb(&mut code, 0);
                    code.push(0x0B); // end if
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_sum" => {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28); // data
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28); // len
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.i64a);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x02);
                    code.push(0x40);
                    code.push(0x03);
                    code.push(0x40);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x4F); // i32.ge_u
                    code.push(0x0D);
                    write_u32_leb(&mut code, 1);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.i64a);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 3);
                    code.push(0x74);
                    code.push(0x6A);
                    code.push(0x29); // i64.load
                    code.push(0x03);
                    write_u32_leb(&mut code, 0);
                    code.push(0x7C); // i64.add
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.i64a);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x6A);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x0C);
                    write_u32_leb(&mut code, 0);
                    code.push(0x0B);
                    code.push(0x0B);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.i64a);
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_vec_sum_f64" => {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x22);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28);
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.aux);
                    code.push(0x28);
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x44);
                    code.extend_from_slice(&0.0f64.to_le_bytes());
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.f64a);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x02);
                    code.push(0x40);
                    code.push(0x03);
                    code.push(0x40);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.len);
                    code.push(0x4F);
                    code.push(0x0D);
                    write_u32_leb(&mut code, 1);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.f64a);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.ptr);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 3);
                    code.push(0x74);
                    code.push(0x6A);
                    code.push(0x2B); // f64.load
                    code.push(0x03);
                    write_u32_leb(&mut code, 0);
                    code.push(0xA0); // f64.add
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.f64a);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x41);
                    write_i64_sleb(&mut code, 1);
                    code.push(0x6A);
                    code.push(0x21);
                    write_u32_leb(&mut code, sc.idx);
                    code.push(0x0C);
                    write_u32_leb(&mut code, 0);
                    code.push(0x0B);
                    code.push(0x0B);
                    code.push(0x20);
                    write_u32_leb(&mut code, sc.f64a);
                }
                SsaOp::RuntimeCall { callee, .. }
                    if matches!(
                        callee.as_str(),
                        "axiom_vec_drop" | "axiom_map_drop" | "axiom_smap_drop"
                    ) =>
                {
                    // Linear-memory bump arena: drop is a zero-cost no-op.
                    has_result = false;
                }
                SsaOp::RuntimeCall { callee, args }
                    if matches!(callee.as_str(), "axiom_map_len" | "axiom_smap_len") =>
                {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7);
                    code.push(0x28); // i32.load offset=4 (len)
                    code.push(0x02);
                    write_u32_leb(&mut code, 4);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::RuntimeCall { callee, args }
                    if matches!(
                        callee.as_str(),
                        "axiom_str_contains"
                            | "axiom_str_to_u64"
                            | "axiom_str_trim"
                            | "axiom_str_replace"
                            | "axiom_str_eq_slice"
                            | "axiom_str_slice_eq"
                            | "axiom_map_new"
                            | "axiom_smap_new"
                            | "axiom_map_set"
                            | "axiom_smap_set"
                            | "axiom_map_get"
                            | "axiom_map_has"
                            | "axiom_map_remove"
                            | "axiom_smap_get"
                            | "axiom_smap_has"
                            | "axiom_smap_remove"
                    ) =>
                {
                    for (_, av) in args {
                        get(av, &mut code)?;
                        match full_ssa_wasm_val_ty(val_tys.get(av)?)? {
                            VAL_F64 => code.push(0xBD), // i64.reinterpret_f64
                            VAL_I32 => code.push(0xAD), // i64.extend_i32_u
                            _ => {}
                        }
                    }
                    let (helper, void_ret) = match callee.as_str() {
                        "axiom_str_contains" => (RtHelper::StrContains, false),
                        "axiom_str_to_u64" => (RtHelper::StrToU64, false),
                        "axiom_str_trim" => (RtHelper::StrTrim, false),
                        "axiom_str_replace" => (RtHelper::StrReplace, false),
                        "axiom_str_eq_slice" => (RtHelper::StrEqSlice, false),
                        "axiom_str_slice_eq" => (RtHelper::StrSliceEq, false),
                        "axiom_map_new" | "axiom_smap_new" => (RtHelper::MapNew, false),
                        "axiom_map_set" => (RtHelper::MapSet, true),
                        "axiom_smap_set" => (RtHelper::SMapSet, true),
                        "axiom_map_get" => (RtHelper::MapGet, false),
                        "axiom_map_has" => (RtHelper::MapHas, false),
                        "axiom_map_remove" => (RtHelper::MapRemove, false),
                        "axiom_smap_get" => (RtHelper::SMapGet, false),
                        "axiom_smap_has" => (RtHelper::SMapHas, false),
                        "axiom_smap_remove" => (RtHelper::SMapRemove, false),
                        _ => unreachable!(),
                    };
                    let helper_idx = rt_helpers.require(helper, mem_pool);
                    code.push(0x10); // call
                    write_u32_leb(&mut code, helper_idx);
                    if void_ret {
                        has_result = false;
                    }
                }
                _ => {
                    emit_wasm_ssa_inst(
                        inst,
                        &val_locals,
                        &val_tys,
                        fn_indices,
                        fn_defs,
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
    Some(body)
}
