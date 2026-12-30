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
        TypeExpr::Union(states) => states.iter().any(|s| is_linear_mem_agg(s, layout)),
        TypeExpr::U64
        | TypeExpr::I64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Str
        | TypeExpr::Unit
        | TypeExpr::Key(_) => false,
    }
}

/// True for a union with members of two or more named types. The tag in its value does not say
/// which of the types it belongs to.
pub(super) fn is_mixed_union(ty: &TypeExpr) -> bool {
    let names = union_members(ty)
        .into_iter()
        .filter_map(|member| match member {
            TypeExpr::Typestate(n, _) | TypeExpr::Named(n) => Some(n),
            _ => None,
        });
    names.collect::<BTreeSet<_>>().len() > 1
}

/// True for a union that can hold a number, a str or a collection next to an enum or struct. Such
/// a value would be read as the address of an aggregate.
pub(super) fn has_scalar_member(ty: &TypeExpr, layout: &NativeTypeLayout) -> bool {
    let members = union_members(ty);
    members.len() > 1 && !members.iter().all(|m| is_linear_mem_agg(m, layout))
}

/// The types that a value of `ty` can have. An alias in a union is itself a union.
fn union_members(ty: &TypeExpr) -> Vec<&TypeExpr> {
    match ty {
        TypeExpr::Union(members) => members.iter().flat_map(union_members).collect(),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => union_members(inner),
        ty => vec![ty],
    }
}

/// An enum value is its tag, then the payload.
pub(super) const ENUM_TAG_WORDS: usize = 1;

/// Stores a value (its local and type) in a field of the new aggregate at `sc.ptr`, whose fields
/// start `base` words after that address.
pub(super) fn emit_store_field(
    (value, value_ty): (u32, &SsaType),
    (_, field_ty, offset, words): &FieldLayout,
    base: usize,
    layout: &NativeTypeLayout,
    sc: &ScratchLocals,
    out: &mut Vec<u8>,
) -> Option<()> {
    // A `()` has no place in memory, and its offset can be the end of the aggregate.
    if *words == 0 {
        return Some(());
    }
    let byte_off = ((base + offset) * 8) as u32;
    if is_linear_mem_agg(field_ty, layout) {
        out.push(0x20);
        write_u32_leb(out, value);
        out.push(0xA7); // i32.wrap_i64
        out.push(0x21); // local.set
        write_u32_leb(out, sc.src);
        for k in 0..*words as u32 {
            out.push(0x20);
            write_u32_leb(out, sc.ptr);
            out.push(0x20);
            write_u32_leb(out, sc.src);
            out.extend([0x29, 0x03]); // i64.load
            write_u32_leb(out, k * 8);
            out.extend([0x37, 0x03]); // i64.store
            write_u32_leb(out, byte_off + k * 8);
        }
        return Some(());
    }
    out.push(0x20);
    write_u32_leb(out, sc.ptr);
    out.push(0x20);
    write_u32_leb(out, value);
    let wty = full_ssa_wasm_val_ty(value_ty)?;
    if wty == VAL_I32 {
        out.push(0xAD); // i64.extend_i32_u
    }
    out.push(if wty == VAL_F64 { 0x39 } else { 0x37 }); // store
    out.push(0x03);
    write_u32_leb(out, byte_off);
    Some(())
}

/// Collect transitively called non-exported internal helper functions reachable from `roots`
/// by inspecting lowered Full-SSA `SsaOp::Call` targets (handles `impl` methods, `MethodCallExpr`,
/// and `Drop` calls with 100% precision) and returning their pre-lowered `SsaFn`s. No function is
/// lowered without a layout: a type can have no end.
pub(in super::super) fn collect_reachable_internal_helpers<'a>(
    m: &'a Module,
    roots: &[&'a FnDef],
    lowering: &crate::opt::ssa::SsaLowering<'a>,
    layout: Result<&NativeTypeLayout, &String>,
) -> (Vec<&'a FnDef>, BTreeMap<String, Result<SsaFn, String>>) {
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
    let mut lowered = BTreeMap::new();

    while let Some(f) = queue.pop_front() {
        let ssa = match layout.map(|_| lowering.lower_full(f, &mut 0)) {
            Ok(Ok((ssa, workers))) if workers.is_empty() => Ok(ssa),
            Ok(Ok(_)) => Err("it starts a task, and a Wasm module has one thread".to_string()),
            Ok(Err(reason)) => Err(reason),
            Err(reason) => Err(reason.clone()),
        };
        let insts = ssa
            .iter()
            .flat_map(|ssa| &ssa.blocks)
            .flat_map(|bb| &bb.insts);
        let formatter = ssa.iter().any(prints_f64).then_some(F64_TEXT);
        let calls = insts.filter_map(|inst| match &inst.op {
            SsaOp::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        });
        for callee in calls.chain(formatter) {
            if let Some(&hf) = by_name.get(callee) {
                if visited.insert(hf.name.as_str()) {
                    helpers.push(hf);
                    queue.push_back(hf);
                }
            }
        }
        lowered.insert(f.name.clone(), ssa);
    }
    helpers.sort_by_key(|f| order.get(f.name.as_str()).copied().unwrap_or(usize::MAX));
    (helpers, lowered)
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

/// Pops the size (`i64`) and leaves the address of a new block in `dst` (`i32`).
pub(super) fn emit_wasm_alloc(
    dst: u32,
    helpers: &mut WasmRtHelpers,
    mem_pool: &mut WasmMemPool,
    out: &mut Vec<u8>,
) {
    out.push(0x10);
    write_u32_leb(out, helpers.require(RtHelper::BumpAlloc, mem_pool));
    out.push(0x21); // local.set
    write_u32_leb(out, dst);
}

/// Leaves the address of a new block of `nbytes` in `sc.ptr`.
pub(super) fn emit_wasm_alloc_const(
    nbytes: u32,
    sc: &ScratchLocals,
    helpers: &mut WasmRtHelpers,
    mem_pool: &mut WasmMemPool,
    out: &mut Vec<u8>,
) {
    out.push(0x42); // i64.const
    write_i64_sleb(out, nbytes as i64);
    emit_wasm_alloc(sc.ptr, helpers, mem_pool, out);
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

/// Emit inline linear-memory `Vec.push(h, val)` (header `[data: i32, len: i32, cap: i32, pad: i32]`).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_wasm_vec_push(
    h_vid: ValueId,
    val_vid: ValueId,
    val_ty: &SsaType,
    packed: bool,
    val_locals: &BTreeMap<ValueId, u32>,
    sc: &ScratchLocals,
    helpers: &mut WasmRtHelpers,
    mem_pool: &mut WasmMemPool,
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
    // new_cap (sc.i64a) = if cap == 0 { 8 } else { cap * 2 }
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.push(0x45); // i32.eqz
    code.push(0x04); // if (result i64)
    code.push(VAL_I64);
    code.push(0x42);
    write_i64_sleb(code, 8);
    code.push(0x05); // else
    code.push(0x20);
    write_u32_leb(code, sc.idx);
    code.extend([0xAD, 0x42, 1, 0x86]); // i64(cap) << 1
    code.push(0x0B); // end if
    code.push(0x22); // local.tee sc.i64a (new_cap)
    write_u32_leb(code, sc.i64a);
    if packed {
        code.extend([0x42, 5, 0x7C]); // new_cap + length prefix + NUL
    } else {
        code.extend([0x42, 3, 0x86]); // new_cap * 8
    }
    emit_wasm_alloc(sc.ptr, helpers, mem_pool, code);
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
    write_u32_leb(code, sc.i64a);
    code.push(0xA7); // i32.wrap_i64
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
