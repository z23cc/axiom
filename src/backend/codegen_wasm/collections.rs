//! WebAssembly 1.0 linear-memory runtime helper library for dynamic `Map`, `SMap`,
//! and rich `Str` operations (`contains`, `to_u64`, `trim`, `replace`, `eq_slice`, `slice_eq`).
//!
//! Helpers are registered lazily by `emit_wasm_body_from_full_ssa` and emitted as internal
//! (non-exported) WASM functions appended after user functions so call sites stay compact.

use super::{write_i64_sleb, write_u32_leb, WasmMemPool, VAL_I32, VAL_I64};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RtHelper {
    BumpAlloc,
    StrAlloc,
    StrPtr,
    StrByteLen,
    StrEqI32,
    StrHashI32,
    StrContains,
    StrToU64,
    StrTrim,
    StrReplace,
    StrEqSlice,
    StrSliceEq,
    MapNew,
    MapSet,
    MapGet,
    MapHas,
    MapRemove,
    SMapSet,
    SMapGet,
    SMapHas,
    SMapRemove,
}

impl RtHelper {
    pub(super) fn signature(self) -> (Vec<u8>, Vec<u8>) {
        match self {
            RtHelper::BumpAlloc => (vec![VAL_I32], vec![VAL_I32]),
            RtHelper::StrAlloc => (vec![VAL_I32], vec![VAL_I64]),
            RtHelper::StrPtr | RtHelper::StrByteLen => (vec![VAL_I64], vec![VAL_I32]),
            RtHelper::StrEqI32 => (vec![VAL_I64, VAL_I64], vec![VAL_I32]),
            RtHelper::StrHashI32 => (vec![VAL_I64], vec![VAL_I32]),
            RtHelper::StrContains => (vec![VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::StrToU64 => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::StrTrim => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::StrReplace => (vec![VAL_I64, VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::StrEqSlice => (vec![VAL_I64, VAL_I64, VAL_I64, VAL_I64], vec![VAL_I32]),
            RtHelper::StrSliceEq => (
                vec![VAL_I64, VAL_I64, VAL_I64, VAL_I64, VAL_I64],
                vec![VAL_I32],
            ),
            RtHelper::MapNew => (vec![], vec![VAL_I64]),
            RtHelper::MapSet | RtHelper::SMapSet => (vec![VAL_I64, VAL_I64, VAL_I64], vec![]),
            RtHelper::MapGet | RtHelper::SMapGet | RtHelper::SMapHas | RtHelper::SMapRemove => {
                (vec![VAL_I64, VAL_I64], vec![VAL_I64])
            }
            RtHelper::MapHas | RtHelper::MapRemove => (vec![VAL_I64, VAL_I64], vec![VAL_I32]),
        }
    }
}

pub(super) struct WasmRtHelpers {
    base_fn_idx: u32,
    indices: BTreeMap<RtHelper, u32>,
    order: Vec<RtHelper>,
}

impl WasmRtHelpers {
    pub(super) fn new(base_fn_idx: u32) -> Self {
        Self {
            base_fn_idx,
            indices: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    pub(super) fn require(&mut self, helper: RtHelper, mem_pool: &mut WasmMemPool) -> u32 {
        if let Some(&idx) = self.indices.get(&helper) {
            return idx;
        }
        // Register dependencies first (strictly acyclic DAG).
        match helper {
            RtHelper::BumpAlloc => {
                mem_pool.uses_heap = true;
            }
            RtHelper::StrAlloc
            | RtHelper::StrTrim
            | RtHelper::StrReplace
            | RtHelper::MapNew
            | RtHelper::MapSet => {
                self.require(RtHelper::BumpAlloc, mem_pool);
            }
            RtHelper::SMapSet => {
                self.require(RtHelper::BumpAlloc, mem_pool);
                self.require(RtHelper::StrHashI32, mem_pool);
                self.require(RtHelper::StrEqI32, mem_pool);
            }
            RtHelper::SMapGet | RtHelper::SMapHas | RtHelper::SMapRemove => {
                self.require(RtHelper::StrHashI32, mem_pool);
                self.require(RtHelper::StrEqI32, mem_pool);
            }
            RtHelper::StrPtr
            | RtHelper::StrByteLen
            | RtHelper::StrEqI32
            | RtHelper::StrHashI32
            | RtHelper::StrContains
            | RtHelper::StrToU64
            | RtHelper::StrEqSlice
            | RtHelper::StrSliceEq
            | RtHelper::MapGet
            | RtHelper::MapHas
            | RtHelper::MapRemove => {}
        }
        let idx = self.base_fn_idx + self.order.len() as u32;
        self.indices.insert(helper, idx);
        self.order.push(helper);
        idx
    }

    fn idx(&self, helper: RtHelper) -> u32 {
        self.indices[&helper]
    }

    /// Emit all required helper signatures + code bodies into the module tables.
    pub(super) fn emit_into(
        &self,
        types: &mut Vec<(Vec<u8>, Vec<u8>)>,
        fn_type_indices: &mut Vec<u32>,
        code_bodies: &mut Vec<Vec<u8>>,
    ) {
        for &h in &self.order {
            let sig = h.signature();
            let tidx = if let Some(pos) = types.iter().position(|t| t == &sig) {
                pos as u32
            } else {
                let pos = types.len() as u32;
                types.push(sig);
                pos
            };
            fn_type_indices.push(tidx);
            code_bodies.push(self.emit_body(h));
        }
    }

    fn emit_body(&self, helper: RtHelper) -> Vec<u8> {
        match helper {
            RtHelper::BumpAlloc => emit_bump_alloc(),
            RtHelper::StrAlloc => emit_str_alloc(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrPtr => emit_str_ptr(),
            RtHelper::StrByteLen => emit_str_byte_len(),
            RtHelper::StrEqI32 => emit_str_eq_i32(),
            RtHelper::StrHashI32 => emit_str_hash_i32(),
            RtHelper::StrContains => emit_str_contains(),
            RtHelper::StrToU64 => emit_str_to_u64(),
            RtHelper::StrTrim => emit_str_trim(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrReplace => emit_str_replace(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrEqSlice => emit_str_eq_slice(),
            RtHelper::StrSliceEq => emit_str_slice_eq(),
            RtHelper::MapNew => emit_map_new(self.idx(RtHelper::BumpAlloc)),
            RtHelper::MapSet => emit_map_set(false, self.idx(RtHelper::BumpAlloc), 0, 0),
            RtHelper::SMapSet => emit_map_set(
                true,
                self.idx(RtHelper::BumpAlloc),
                self.idx(RtHelper::StrHashI32),
                self.idx(RtHelper::StrEqI32),
            ),
            RtHelper::MapGet => emit_map_lookup(false, MapLookupOp::Get, VAL_I64, 0, 0),
            RtHelper::MapHas => emit_map_lookup(false, MapLookupOp::Has, VAL_I32, 0, 0),
            RtHelper::MapRemove => emit_map_lookup(false, MapLookupOp::Remove, VAL_I32, 0, 0),
            RtHelper::SMapGet => emit_map_lookup(
                true,
                MapLookupOp::Get,
                VAL_I64,
                self.idx(RtHelper::StrHashI32),
                self.idx(RtHelper::StrEqI32),
            ),
            RtHelper::SMapHas => emit_map_lookup(
                true,
                MapLookupOp::Has,
                VAL_I64,
                self.idx(RtHelper::StrHashI32),
                self.idx(RtHelper::StrEqI32),
            ),
            RtHelper::SMapRemove => emit_map_lookup(
                true,
                MapLookupOp::Remove,
                VAL_I64,
                self.idx(RtHelper::StrHashI32),
                self.idx(RtHelper::StrEqI32),
            ),
        }
    }
}

struct WasmAsm {
    buf: Vec<u8>,
}

impl WasmAsm {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn finish(mut self, extra_locals: &[u8]) -> Vec<u8> {
        self.end(); // end function
        let mut body = Vec::new();
        write_u32_leb(&mut body, extra_locals.len() as u32);
        for &lty in extra_locals {
            write_u32_leb(&mut body, 1);
            body.push(lty);
        }
        body.extend_from_slice(&self.buf);
        body
    }

    fn block(&mut self) {
        self.buf.extend_from_slice(&[0x02, 0x40]);
    }
    fn loop_(&mut self) {
        self.buf.extend_from_slice(&[0x03, 0x40]);
    }
    fn if_void(&mut self) {
        self.buf.extend_from_slice(&[0x04, 0x40]);
    }
    fn else_(&mut self) {
        self.buf.push(0x05);
    }
    fn end(&mut self) {
        self.buf.push(0x0B);
    }
    fn br(&mut self, depth: u32) {
        self.buf.push(0x0C);
        write_u32_leb(&mut self.buf, depth);
    }
    fn br_if(&mut self, depth: u32) {
        self.buf.push(0x0D);
        write_u32_leb(&mut self.buf, depth);
    }
    fn ret(&mut self) {
        self.buf.push(0x0F);
    }
    fn call(&mut self, fn_idx: u32) {
        self.buf.push(0x10);
        write_u32_leb(&mut self.buf, fn_idx);
    }
    fn drop_(&mut self) {
        self.buf.push(0x1A);
    }

    fn local_get(&mut self, idx: u32) {
        self.buf.push(0x20);
        write_u32_leb(&mut self.buf, idx);
    }
    fn local_set(&mut self, idx: u32) {
        self.buf.push(0x21);
        write_u32_leb(&mut self.buf, idx);
    }
    fn local_tee(&mut self, idx: u32) {
        self.buf.push(0x22);
        write_u32_leb(&mut self.buf, idx);
    }
    fn global_get(&mut self, idx: u32) {
        self.buf.push(0x23);
        write_u32_leb(&mut self.buf, idx);
    }
    fn global_set(&mut self, idx: u32) {
        self.buf.push(0x24);
        write_u32_leb(&mut self.buf, idx);
    }

    fn i32_load(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x28, 0x02]);
        write_u32_leb(&mut self.buf, off);
    }
    fn i64_load(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x29, 0x03]);
        write_u32_leb(&mut self.buf, off);
    }
    fn i32_load8_u(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x2D, 0x00]);
        write_u32_leb(&mut self.buf, off);
    }
    fn i32_store(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x36, 0x02]);
        write_u32_leb(&mut self.buf, off);
    }
    fn i64_store(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x37, 0x03]);
        write_u32_leb(&mut self.buf, off);
    }
    fn i32_store8(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x3A, 0x00]);
        write_u32_leb(&mut self.buf, off);
    }
    fn memory_size(&mut self) {
        self.buf.extend_from_slice(&[0x3F, 0x00]);
    }
    fn memory_grow(&mut self) {
        self.buf.extend_from_slice(&[0x40, 0x00]);
    }

    fn i32_const(&mut self, v: i32) {
        self.buf.push(0x41);
        write_i64_sleb(&mut self.buf, v as i64);
    }
    fn i64_const(&mut self, v: i64) {
        self.buf.push(0x42);
        write_i64_sleb(&mut self.buf, v);
    }

    fn i32_eqz(&mut self) {
        self.buf.push(0x45);
    }
    fn i32_eq(&mut self) {
        self.buf.push(0x46);
    }
    fn i32_ne(&mut self) {
        self.buf.push(0x47);
    }
    fn i32_lt_u(&mut self) {
        self.buf.push(0x49);
    }
    fn i32_gt_u(&mut self) {
        self.buf.push(0x4B);
    }
    fn i32_le_u(&mut self) {
        self.buf.push(0x4D);
    }
    fn i32_ge_u(&mut self) {
        self.buf.push(0x4F);
    }
    fn i32_add(&mut self) {
        self.buf.push(0x6A);
    }
    fn i32_sub(&mut self) {
        self.buf.push(0x6B);
    }
    fn i32_mul(&mut self) {
        self.buf.push(0x6C);
    }
    fn i32_and(&mut self) {
        self.buf.push(0x71);
    }
    fn i32_or(&mut self) {
        self.buf.push(0x72);
    }
    fn i32_xor(&mut self) {
        self.buf.push(0x73);
    }
    fn i32_shl(&mut self) {
        self.buf.push(0x74);
    }
    fn i32_shr_u(&mut self) {
        self.buf.push(0x76);
    }

    fn i64_eqz(&mut self) {
        self.buf.push(0x50);
    }
    fn i64_eq(&mut self) {
        self.buf.push(0x51);
    }
    fn i64_ne(&mut self) {
        self.buf.push(0x52);
    }
    fn i64_gt_u(&mut self) {
        self.buf.push(0x56);
    }
    fn i64_add(&mut self) {
        self.buf.push(0x7C);
    }
    fn i64_sub(&mut self) {
        self.buf.push(0x7D);
    }
    fn i64_mul(&mut self) {
        self.buf.push(0x7E);
    }
    fn i64_shr_u(&mut self) {
        self.buf.push(0x88);
    }

    fn i32_wrap_i64(&mut self) {
        self.buf.push(0xA7);
    }
    fn i64_extend_i32_u(&mut self) {
        self.buf.push(0xAD);
    }

    /// Push `1` iff byte in `b_local` is ASCII whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`).
    fn emit_is_ascii_ws(&mut self, b_local: u32) {
        self.local_get(b_local);
        self.i32_const(32);
        self.i32_eq();
        self.local_get(b_local);
        self.i32_const(9);
        self.i32_eq();
        self.i32_or();
        self.local_get(b_local);
        self.i32_const(13);
        self.i32_eq();
        self.i32_or();
        self.local_get(b_local);
        self.i32_const(10);
        self.i32_eq();
        self.i32_or();
    }
}

/// `(sz: i32) -> (ptr: i32)` 8-byte-aligned linear-memory bump allocator with auto `memory.grow`.
fn emit_bump_alloc() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sz; locals: 1=ptr, 2=end
    a.local_get(0);
    a.i32_const(7);
    a.i32_add();
    a.i32_const(-8);
    a.i32_and();
    a.global_get(0);
    a.local_tee(1);
    a.i32_add();
    a.local_tee(2);
    a.memory_size();
    a.i32_const(16);
    a.i32_shl();
    a.i32_gt_u();
    a.if_void();
    a.local_get(2);
    a.memory_size();
    a.i32_const(16);
    a.i32_shl();
    a.i32_sub();
    a.i32_const(65535);
    a.i32_add();
    a.i32_const(16);
    a.i32_shr_u();
    a.memory_grow();
    a.drop_();
    a.end();
    a.local_get(2);
    a.global_set(0);
    a.local_get(1);
    a.finish(&[VAL_I32, VAL_I32])
}

/// `(len: i32) -> (str_handle: i64)` allocates `[len: u32][len bytes][0]` in linear memory.
fn emit_str_alloc(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=len; locals: 1=dst
    a.local_get(0);
    a.i32_const(5);
    a.i32_add();
    a.call(bump_alloc_idx);
    a.local_tee(1);
    a.local_get(0);
    a.i32_store(0);
    a.local_get(1);
    a.local_get(0);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);
    a.local_get(1);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32])
}

/// `(s: i64) -> (utf8_byte_ptr: i32)` returns linear-memory offset of the first UTF-8 byte.
fn emit_str_ptr() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_const(4);
    a.i32_add();
    a.finish(&[])
}

/// `(s: i64) -> (byte_len: i32)` returns the UTF-8 byte length stored at `[s + 0]`.
fn emit_str_byte_len() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_load(0);
    a.finish(&[])
}

/// `(a: i64, b: i64) -> (eq: i32)`
fn emit_str_eq_i32() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=a, 1=b; locals: 2=pa, 3=pb, 4=len, 5=i
    a.local_get(0);
    a.local_get(1);
    a.i64_eq();
    a.if_void();
    a.i32_const(1);
    a.ret();
    a.end();

    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_load(0);
    a.local_tee(4);
    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_load(0);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.i32_const(0);
    a.local_set(5);
    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(5);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_get(3);
    a.local_get(5);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();
    a.local_get(5);
    a.i32_const(1);
    a.i32_add();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();

    a.i32_const(1);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// `(s: i64) -> (hash: i32)` FNV-1a 32-bit hash over string bytes.
fn emit_str_hash_i32() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s; locals: 1=p, 2=len, 3=i, 4=h
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_load(0);
    a.local_set(2);
    a.i32_const(0x811c_9dc5u32 as i32);
    a.local_set(4);
    a.i32_const(0);
    a.local_set(3);
    a.block();
    a.loop_();
    a.local_get(3);
    a.local_get(2);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(4);
    a.local_get(1);
    a.local_get(3);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_xor();
    a.i32_const(16_777_619);
    a.i32_mul();
    a.local_set(4);
    a.local_get(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(3);
    a.br(0);
    a.end();
    a.end();
    a.local_get(4);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// `(hay: i64, needle: i64) -> (found: i64)`
fn emit_str_contains() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=hay, 1=needle
    // locals: 2=hp, 3=np, 4=hlen, 5=nlen, 6=limit, 7=i, 8=j, 9=ok
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_load(0);
    a.local_set(4);
    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_load(0);
    a.local_tee(5);
    a.i32_eqz();
    a.if_void();
    a.i64_const(1);
    a.ret();
    a.end();

    a.local_get(5);
    a.local_get(4);
    a.i32_gt_u();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();

    a.local_get(4);
    a.local_get(5);
    a.i32_sub();
    a.local_set(6); // limit = hlen - nlen
    a.i32_const(0);
    a.local_set(7); // i = 0
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(6);
    a.i32_gt_u();
    a.br_if(1);

    a.i32_const(1);
    a.local_set(9); // ok = 1
    a.i32_const(0);
    a.local_set(8); // j = 0
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(5);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(7);
    a.i32_add();
    a.local_get(8);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_get(3);
    a.local_get(8);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.local_set(9);
    a.br(2);
    a.end();
    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.br(0);
    a.end();
    a.end();

    a.local_get(9);
    a.if_void();
    a.i64_const(1);
    a.ret();
    a.end();

    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.i64_const(0);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(s: i64) -> (val: i64)` parses leading-whitespace-tolerant unsigned ASCII decimal.
fn emit_str_to_u64() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s; locals: 1=p(i32), 2=len(i32), 3=i(i32), 4=b(i32), 5=acc(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_load(0);
    a.local_set(2);
    a.i32_const(0);
    a.local_set(3);

    a.block();
    a.loop_();
    a.local_get(3);
    a.local_get(2);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(3);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_set(4);
    a.emit_is_ascii_ws(4);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(3);
    a.br(0);
    a.end();
    a.end();

    // Optional leading '+'
    a.local_get(3);
    a.local_get(2);
    a.i32_lt_u();
    a.if_void();
    a.local_get(1);
    a.local_get(3);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_const(43);
    a.i32_eq();
    a.if_void();
    a.local_get(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(3);
    a.end();
    a.end();

    a.i64_const(0);
    a.local_set(5);
    a.block();
    a.loop_();
    a.local_get(3);
    a.local_get(2);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(3);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_tee(4);
    a.i32_const(48);
    a.i32_lt_u();
    a.local_get(4);
    a.i32_const(57);
    a.i32_gt_u();
    a.i32_or();
    a.br_if(1);
    a.local_get(5);
    a.i64_const(10);
    a.i64_mul();
    a.local_get(4);
    a.i32_const(48);
    a.i32_sub();
    a.i64_extend_i32_u();
    a.i64_add();
    a.local_set(5);
    a.local_get(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(3);
    a.br(0);
    a.end();
    a.end();

    a.local_get(5);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64])
}

/// `(s: i64) -> (trimmed: i64)`
fn emit_str_trim(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s; locals: 1=p, 2=start, 3=end, 4=b, 5=n, 6=dst, 7=i
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_load(0);
    a.local_set(3);
    a.i32_const(0);
    a.local_set(2);

    a.block();
    a.loop_();
    a.local_get(2);
    a.local_get(3);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(2);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_set(4);
    a.emit_is_ascii_ws(4);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(2);
    a.i32_const(1);
    a.i32_add();
    a.local_set(2);
    a.br(0);
    a.end();
    a.end();

    a.block();
    a.loop_();
    a.local_get(3);
    a.local_get(2);
    a.i32_le_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(3);
    a.i32_const(1);
    a.i32_sub();
    a.i32_add();
    a.i32_load8_u(4);
    a.local_set(4);
    a.emit_is_ascii_ws(4);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(3);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(3);
    a.br(0);
    a.end();
    a.end();

    a.local_get(3);
    a.local_get(2);
    a.i32_sub();
    a.local_tee(5); // n
    a.i32_const(5);
    a.i32_add();
    a.call(bump_alloc_idx);
    a.local_tee(6); // dst
    a.local_get(5);
    a.i32_store(0);

    a.i32_const(0);
    a.local_set(7);
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(5);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(6);
    a.local_get(7);
    a.i32_add();
    a.local_get(1);
    a.local_get(2);
    a.i32_add();
    a.local_get(7);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.local_get(6);
    a.local_get(5);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);

    a.local_get(6);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32; 7])
}

/// `(s: i64, from: i64, to: i64) -> (replaced: i64)`
fn emit_str_replace(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s, 1=from, 2=to
    // locals: 3=sp, 4=fp, 5=tp, 6=slen, 7=flen, 8=tlen, 9=count, 10=i, 11=j, 12=ok,
    //         13=out_len, 14=dst, 15=w, 16=limit
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_load(0);
    a.local_set(6);
    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(4);
    a.i32_load(0);
    a.local_set(7);
    a.local_get(2);
    a.i32_wrap_i64();
    a.local_tee(5);
    a.i32_load(0);
    a.local_set(8);

    a.local_get(7);
    a.i32_eqz();
    a.local_get(7);
    a.local_get(6);
    a.i32_gt_u();
    a.i32_or();
    a.if_void();
    a.local_get(0);
    a.ret();
    a.end();

    a.local_get(6);
    a.local_get(7);
    a.i32_sub();
    a.local_set(16); // limit = slen - flen

    // Pass 1: count non-overlapping occurrences
    a.i32_const(0);
    a.local_set(9); // count
    a.i32_const(0);
    a.local_set(10); // i
    a.block();
    a.loop_();
    a.local_get(10);
    a.local_get(16);
    a.i32_gt_u();
    a.br_if(1);
    a.i32_const(1);
    a.local_set(12); // ok = 1
    a.i32_const(0);
    a.local_set(11); // j = 0
    a.block();
    a.loop_();
    a.local_get(11);
    a.local_get(7);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
    a.local_get(10);
    a.i32_add();
    a.local_get(11);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_get(4);
    a.local_get(11);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.local_set(12);
    a.br(2);
    a.end();
    a.local_get(11);
    a.i32_const(1);
    a.i32_add();
    a.local_set(11);
    a.br(0);
    a.end();
    a.end();
    a.local_get(12);
    a.if_void();
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.local_get(10);
    a.local_get(7);
    a.i32_add();
    a.local_set(10);
    a.else_();
    a.local_get(10);
    a.i32_const(1);
    a.i32_add();
    a.local_set(10);
    a.end();
    a.br(0);
    a.end();
    a.end();

    a.local_get(9);
    a.i32_eqz();
    a.if_void();
    a.local_get(0);
    a.ret();
    a.end();

    // out_len = slen + count * tlen - count * flen
    a.local_get(6);
    a.local_get(9);
    a.local_get(8);
    a.i32_mul();
    a.i32_add();
    a.local_get(9);
    a.local_get(7);
    a.i32_mul();
    a.i32_sub();
    a.local_tee(13);
    a.i32_const(5);
    a.i32_add();
    a.call(bump_alloc_idx);
    a.local_tee(14); // dst
    a.local_get(13);
    a.i32_store(0);

    // Pass 2: copy chunks and replacements
    a.i32_const(0);
    a.local_set(10); // i = 0
    a.i32_const(0);
    a.local_set(15); // w = 0
    a.block();
    a.loop_();
    a.local_get(10);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);

    a.i32_const(0);
    a.local_set(12);
    a.local_get(10);
    a.local_get(16);
    a.i32_le_u();
    a.if_void();
    a.i32_const(1);
    a.local_set(12);
    a.i32_const(0);
    a.local_set(11);
    a.block();
    a.loop_();
    a.local_get(11);
    a.local_get(7);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
    a.local_get(10);
    a.i32_add();
    a.local_get(11);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_get(4);
    a.local_get(11);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.local_set(12);
    a.br(2);
    a.end();
    a.local_get(11);
    a.i32_const(1);
    a.i32_add();
    a.local_set(11);
    a.br(0);
    a.end();
    a.end();
    a.end();

    a.local_get(12);
    a.if_void();
    a.i32_const(0);
    a.local_set(11);
    a.block();
    a.loop_();
    a.local_get(11);
    a.local_get(8);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(14);
    a.local_get(15);
    a.i32_add();
    a.local_get(11);
    a.i32_add();
    a.local_get(5);
    a.local_get(11);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(11);
    a.i32_const(1);
    a.i32_add();
    a.local_set(11);
    a.br(0);
    a.end();
    a.end();
    a.local_get(15);
    a.local_get(8);
    a.i32_add();
    a.local_set(15);
    a.local_get(10);
    a.local_get(7);
    a.i32_add();
    a.local_set(10);
    a.else_();
    a.local_get(14);
    a.local_get(15);
    a.i32_add();
    a.local_get(3);
    a.local_get(10);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(15);
    a.i32_const(1);
    a.i32_add();
    a.local_set(15);
    a.local_get(10);
    a.i32_const(1);
    a.i32_add();
    a.local_set(10);
    a.end();
    a.br(0);
    a.end();
    a.end();

    a.local_get(14);
    a.local_get(13);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);

    a.local_get(14);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32; 14])
}

/// `(src: i64, start: i64, len: i64, lit: i64) -> (eq: i32)`
fn emit_str_eq_slice() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=src, 1=start, 2=len, 3=lit
    // locals: 4=sp(i32), 5=lp(i32), 6=slen(i64), 7=n(i32), 8=st(i32), 9=i(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(4);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.local_set(6);

    a.local_get(3);
    a.i32_wrap_i64();
    a.local_tee(5);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.local_get(2);
    a.i64_ne();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.local_get(1);
    a.local_get(6);
    a.i64_gt_u();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.local_get(2);
    a.local_get(6);
    a.local_get(1);
    a.i64_sub();
    a.i64_gt_u();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_wrap_i64();
    a.local_set(7);
    a.local_get(1);
    a.i32_wrap_i64();
    a.local_set(8);
    a.i32_const(0);
    a.local_set(9);
    a.block();
    a.loop_();
    a.local_get(9);
    a.local_get(7);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(4);
    a.local_get(8);
    a.i32_add();
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_get(5);
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.br(0);
    a.end();
    a.end();

    a.i32_const(1);
    a.finish(&[VAL_I32, VAL_I32, VAL_I64, VAL_I32, VAL_I32, VAL_I32])
}

/// `(src: i64, s1: i64, l1: i64, s2: i64, l2: i64) -> (eq: i32)`
fn emit_str_slice_eq() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=src, 1=s1, 2=l1, 3=s2, 4=l2
    // locals: 5=sp(i32), 6=slen(i64), 7=n(i32), 8=o1(i32), 9=o2(i32), 10=i(i32)
    a.local_get(2);
    a.local_get(4);
    a.i64_ne();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(5);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.local_set(6);

    a.local_get(1);
    a.local_get(6);
    a.i64_gt_u();
    a.local_get(3);
    a.local_get(6);
    a.i64_gt_u();
    a.i32_or();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.local_get(2);
    a.local_get(6);
    a.local_get(1);
    a.i64_sub();
    a.i64_gt_u();
    a.local_get(4);
    a.local_get(6);
    a.local_get(3);
    a.i64_sub();
    a.i64_gt_u();
    a.i32_or();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_wrap_i64();
    a.local_set(7);
    a.local_get(1);
    a.i32_wrap_i64();
    a.local_set(8);
    a.local_get(3);
    a.i32_wrap_i64();
    a.local_set(9);
    a.i32_const(0);
    a.local_set(10);
    a.block();
    a.loop_();
    a.local_get(10);
    a.local_get(7);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(5);
    a.local_get(8);
    a.i32_add();
    a.local_get(10);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_get(5);
    a.local_get(9);
    a.i32_add();
    a.local_get(10);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();
    a.local_get(10);
    a.i32_const(1);
    a.i32_add();
    a.local_set(10);
    a.br(0);
    a.end();
    a.end();

    a.i32_const(1);
    a.finish(&[VAL_I32, VAL_I64, VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

fn emit_key_hash_i32(a: &mut WasmAsm, key_local: u32, is_str_key: bool, str_hash_idx: u32) {
    a.local_get(key_local);
    if is_str_key {
        a.call(str_hash_idx);
    } else {
        a.i64_const(0x9e37_79b9_7f4a_7c15u64 as i64);
        a.i64_mul();
        a.i64_const(32);
        a.i64_shr_u();
        a.i32_wrap_i64();
    }
}

fn emit_key_eq_i32(
    a: &mut WasmAsm,
    ek_local: u32,
    key_local: u32,
    is_str_key: bool,
    str_eq_idx: u32,
) {
    a.local_get(ek_local);
    a.local_get(key_local);
    if is_str_key {
        a.call(str_eq_idx);
    } else {
        a.i64_eq();
    }
}

/// `() -> (handle: i64)`: header `[entries: i32, len: i32, cap: i32, used: i32]` with 16 slots.
fn emit_map_new(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 0=hdr, 1=entries
    a.i32_const(16);
    a.call(bump_alloc_idx);
    a.local_set(0);
    a.i32_const(16 * 24);
    a.call(bump_alloc_idx);
    a.local_set(1);

    a.local_get(0);
    a.local_get(1);
    a.i32_store(0);
    a.local_get(0);
    a.i32_const(0);
    a.i32_store(4);
    a.local_get(0);
    a.i32_const(16);
    a.i32_store(8);
    a.local_get(0);
    a.i32_const(0);
    a.i32_store(12);

    a.local_get(0);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32, VAL_I32])
}

/// `(h: i64, key: i64, val: i64) -> ()` open-addressing hash map set with automatic 2x rehash.
fn emit_map_set(
    is_str_key: bool,
    bump_alloc_idx: u32,
    str_hash_idx: u32,
    str_eq_idx: u32,
) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=h, 1=key, 2=val
    // locals: 3=hdr, 4=entries, 5=cap, 6=mask, 7=slot, 8=ep, 9=first_tomb,
    //         10=old_entries, 11=old_cap, 12=i (all i32);
    //         13=st, 14=rk, 15=rv (all i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(3);
    a.i32_load(8);
    a.local_set(5); // cap

    // Rehash if (used + 1) * 2 > cap
    a.local_get(3);
    a.i32_load(12);
    a.i32_const(1);
    a.i32_add();
    a.i32_const(1);
    a.i32_shl();
    a.local_get(5);
    a.i32_gt_u();
    a.if_void();
    a.local_get(3);
    a.i32_load(0);
    a.local_set(10); // old_entries
    a.local_get(5);
    a.local_set(11); // old_cap
    a.local_get(5);
    a.i32_const(1);
    a.i32_shl();
    a.local_tee(5); // cap *= 2
    a.i32_const(24);
    a.i32_mul();
    a.call(bump_alloc_idx);
    a.local_set(4); // new entries (zero-filled!)
    a.local_get(5);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(6); // mask

    a.i32_const(0);
    a.local_set(12); // i = 0
    a.block();
    a.loop_();
    a.local_get(12);
    a.local_get(11);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(10);
    a.local_get(12);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.local_tee(8);
    a.i64_load(0);
    a.i64_const(1);
    a.i64_eq();
    a.if_void();
    a.local_get(8);
    a.i64_load(8);
    a.local_set(14); // rk
    a.local_get(8);
    a.i64_load(16);
    a.local_set(15); // rv
    emit_key_hash_i32(&mut a, 14, is_str_key, str_hash_idx);
    a.local_get(6);
    a.i32_and();
    a.local_set(7); // slot
    a.block();
    a.loop_();
    a.local_get(4);
    a.local_get(7);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.local_tee(8);
    a.i64_load(0);
    a.i64_eqz();
    a.br_if(1);
    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_get(6);
    a.i32_and();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();
    a.local_get(8);
    a.i64_const(1);
    a.i64_store(0);
    a.local_get(8);
    a.local_get(14);
    a.i64_store(8);
    a.local_get(8);
    a.local_get(15);
    a.i64_store(16);
    a.end();
    a.local_get(12);
    a.i32_const(1);
    a.i32_add();
    a.local_set(12);
    a.br(0);
    a.end();
    a.end();

    a.local_get(3);
    a.local_get(4);
    a.i32_store(0);
    a.local_get(3);
    a.local_get(5);
    a.i32_store(8);
    a.local_get(3);
    a.local_get(3);
    a.i32_load(4);
    a.i32_store(12); // used = len
    a.end();

    // Probe and insert/update
    a.local_get(3);
    a.i32_load(0);
    a.local_set(4);
    a.local_get(5);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(6);
    emit_key_hash_i32(&mut a, 1, is_str_key, str_hash_idx);
    a.local_get(6);
    a.i32_and();
    a.local_set(7);
    a.i32_const(-1);
    a.local_set(9); // first_tomb = -1

    a.block();
    a.loop_();
    a.local_get(4);
    a.local_get(7);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.local_tee(8);
    a.i64_load(0);
    a.local_tee(13);
    a.i64_eqz();
    a.if_void();
    a.local_get(9);
    a.i32_const(-1);
    a.i32_ne();
    a.if_void();
    a.local_get(4);
    a.local_get(9);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.local_set(8);
    a.else_();
    a.local_get(3);
    a.local_get(3);
    a.i32_load(12);
    a.i32_const(1);
    a.i32_add();
    a.i32_store(12); // used++
    a.end();
    a.local_get(8);
    a.i64_const(1);
    a.i64_store(0);
    a.local_get(8);
    a.local_get(1);
    a.i64_store(8);
    a.local_get(8);
    a.local_get(2);
    a.i64_store(16);
    a.local_get(3);
    a.local_get(3);
    a.i32_load(4);
    a.i32_const(1);
    a.i32_add();
    a.i32_store(4); // len++
    a.ret();
    a.end();

    a.local_get(13);
    a.i64_const(1);
    a.i64_eq();
    a.if_void();
    a.local_get(8);
    a.i64_load(8);
    a.local_set(14);
    emit_key_eq_i32(&mut a, 14, 1, is_str_key, str_eq_idx);
    a.if_void();
    a.local_get(8);
    a.local_get(2);
    a.i64_store(16);
    a.ret();
    a.end();
    a.else_();
    a.local_get(9);
    a.i32_const(-1);
    a.i32_eq();
    a.if_void();
    a.local_get(7);
    a.local_set(9);
    a.end();
    a.end();

    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_get(6);
    a.i32_and();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
        VAL_I64, VAL_I64, VAL_I64,
    ])
}

#[derive(Clone, Copy)]
enum MapLookupOp {
    Get,
    Has,
    Remove,
}

fn emit_map_lookup(
    is_str_key: bool,
    op: MapLookupOp,
    ret_wty: u8,
    str_hash_idx: u32,
    str_eq_idx: u32,
) -> Vec<u8> {
    let mut a = WasmAsm::new();
    let emit_const = |asm: &mut WasmAsm, v: i32| {
        if ret_wty == VAL_I32 {
            asm.i32_const(v);
        } else {
            asm.i64_const(v as i64);
        }
    };
    // params: 0=h, 1=key
    // locals: 2=hdr, 3=entries, 4=mask, 5=slot, 6=ep (i32); 7=st, 8=rk (i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    emit_const(&mut a, 0);
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_load(0);
    a.local_set(3);
    a.local_get(2);
    a.i32_load(8);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(4);
    emit_key_hash_i32(&mut a, 1, is_str_key, str_hash_idx);
    a.local_get(4);
    a.i32_and();
    a.local_set(5);

    a.block();
    a.loop_();
    a.local_get(3);
    a.local_get(5);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.local_tee(6);
    a.i64_load(0);
    a.local_tee(7);
    a.i64_eqz();
    a.if_void();
    emit_const(&mut a, 0);
    a.ret();
    a.end();

    a.local_get(7);
    a.i64_const(1);
    a.i64_eq();
    a.if_void();
    a.local_get(6);
    a.i64_load(8);
    a.local_set(8);
    emit_key_eq_i32(&mut a, 8, 1, is_str_key, str_eq_idx);
    a.if_void();
    match op {
        MapLookupOp::Get => {
            a.local_get(6);
            a.i64_load(16);
            a.ret();
        }
        MapLookupOp::Has => {
            emit_const(&mut a, 1);
            a.ret();
        }
        MapLookupOp::Remove => {
            a.local_get(6);
            a.i64_const(2); // tombstone
            a.i64_store(0);
            a.local_get(6);
            a.i64_const(0);
            a.i64_store(16);
            a.local_get(2);
            a.local_get(2);
            a.i32_load(4);
            a.i32_const(1);
            a.i32_sub();
            a.i32_store(4);
            emit_const(&mut a, 1);
            a.ret();
        }
    }
    a.end();
    a.end();

    a.local_get(5);
    a.i32_const(1);
    a.i32_add();
    a.local_get(4);
    a.i32_and();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();

    emit_const(&mut a, 0);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I64,
    ])
}
