//! WebAssembly linear-memory type mapping, bump allocator, memcpy, and Vec push helpers.

use super::*;

pub(in super::super) fn full_ssa_wasm_val_ty(ty: &SsaType) -> Option<u8> {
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

pub(in super::super) fn wasm_param_val_ty(p: &Param) -> u8 {
    if p.mode == ParamMode::Mut {
        VAL_I64
    } else {
        wasm_val_ty(&p.ty)
    }
}

/// True when `ty` is a by-value linear-memory aggregate (struct or payload enum),
/// as opposed to a 1-word heap handle like `Vec` / `Vec<T>`.
pub(super) fn is_linear_mem_agg(ty: &TypeExpr, layout: &NativeTypeLayout) -> bool {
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
pub(in super::super) fn collect_reachable_internal_helpers<'a>(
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
        if super::super::block_has_tier_rpc(&f.body) {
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
                        if visited.insert(hf.name.as_str())
                            && !super::super::block_has_tier_rpc(&hf.body)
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

pub(super) struct ScratchLocals {
    pub(super) ptr: u32,  // i32
    pub(super) src: u32,  // i32
    pub(super) len: u32,  // i32
    pub(super) idx: u32,  // i32
    pub(super) aux: u32,  // i32
    pub(super) sz: u32,   // i32
    pub(super) end: u32,  // i32
    pub(super) i64a: u32, // i64
    pub(super) f64a: u32, // f64
}

/// Dynamic bump-allocation of `sz_local` bytes (rounded up to 8-byte alignment) from
/// global 0 (`$heap_ptr`) with automatic `memory.grow`, writing the `i32` base pointer
/// into `dst_ptr_local` and leaving stack depth unchanged.
pub(super) fn emit_wasm_bump_alloc_dyn(
    sz_local: u32,
    dst_ptr_local: u32,
    end_local: u32,
    out: &mut Vec<u8>,
) {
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
pub(super) fn emit_wasm_bump_alloc(nbytes: u32, sc: &ScratchLocals, out: &mut Vec<u8>) {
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
pub(super) fn emit_wasm_memcpy_bytes(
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

// Keep Vec indexing relative to the first byte, with space for the Wasm
// str length prefix and terminator when a uniquely owned buffer is frozen.
pub(super) fn packed_storage_size(code: &mut Vec<u8>, scratch: u32) {
    code.push(0x22); // local.tee capacity
    write_u32_leb(code, scratch);
    code.extend([0x41, 0x00, 0x48, 0x04, 0x40, 0x00, 0x0b]); // trap on negative i32
    code.push(0x20);
    write_u32_leb(code, scratch);
    code.extend([0x41, 5, 0x6a]); // capacity + sizeof(i32) + 1
}

/// Emit inline linear-memory `Vec.push(h, val)` (header `[data: i32, len: i32, cap: i32, pad: i32]`).
pub(super) fn emit_wasm_vec_push(
    h_vid: ValueId,
    val_vid: ValueId,
    val_ty: &SsaType,
    packed: bool,
    val_locals: &BTreeMap<ValueId, u32>,
    sc: &ScratchLocals,
    code: &mut Vec<u8>,
) -> Option<()> {
    let shift = if packed { 0 } else { 3 };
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
    if packed {
        packed_storage_size(code, sc.sz);
    } else {
        code.extend([0x41, 3, 0x74]); // new_cap * 8
    }
    code.push(0x21);
    write_u32_leb(code, sc.sz);
    emit_wasm_bump_alloc_dyn(sc.sz, sc.ptr, sc.end, code);
    if packed {
        code.push(0x20);
        write_u32_leb(code, sc.ptr);
        code.extend([0x41, 4, 0x6a, 0x21]); // data = allocation + 4
        write_u32_leb(code, sc.ptr);
    }
    // Copy old_len * stride bytes from old_data (sc.src) to new_data (sc.ptr)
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
    write_i64_sleb(code, shift);
    code.push(0x74); // i32.shl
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
    write_i64_sleb(code, shift);
    code.push(0x74); // i32.shl
    code.push(0x6A); // i32.add
    code.push(0x20); // local.get v_loc
    write_u32_leb(code, v_loc);
    match full_ssa_wasm_val_ty(val_ty)? {
        VAL_F64 => code.push(0xBD), // i64.reinterpret_f64
        VAL_I32 => code.push(0xAD), // i64.extend_i32_u
        _ => {}
    }
    code.push(if packed { 0x3C } else { 0x37 }); // i64.store8 / i64.store
    code.push(shift as u8);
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
