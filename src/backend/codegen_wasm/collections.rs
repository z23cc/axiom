//! WebAssembly 1.0 linear-memory runtime helper library for dynamic `Map`, `SMap`,
//! and rich `Str` operations (`contains`, `to_u64`, `trim`, `replace`, `eq_slice`, `slice_eq`).
//!
//! Helpers are registered lazily by `emit_wasm_body_from_full_ssa` and emitted as internal
//! (non-exported) WASM functions appended after user functions so call sites stay compact.

use super::{write_i64_sleb, write_u32_leb, WasmMemPool, VAL_F64, VAL_I32, VAL_I64};
use crate::ast::BinOp;
use std::collections::BTreeMap;

const VAL_V128: u8 = 0x7B;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RtHelper {
    AddU64,
    AddI64,
    SubU64,
    SubI64,
    MulU64,
    MulI64,
    DivI64,
    BumpAlloc,
    HostAlloc,
    VecWithCap,
    VecU8WithCap,
    VecPush,
    VecSort,
    VecSortF64,
    VecSortStr,
    VecReverse,
    VecSlice,
    VecContains,
    VecContainsF64,
    VecContainsStr,
    VecSumSimd,
    VecSumF64Simd,
    WasiWriteU64,
    WasiWriteI64,
    WasiWriteStr,
    WasiArgc,
    WasiArg,
    WasiClockNs,
    WasiClockMs,
    WasiRandU64,
    WasiEnv,
    WasiExit,
    WasiFsRead,
    WasiFsWrite,
    StrAlloc,
    StrPtr,
    StrByteLen,
    StrEqI32,
    StrGtI32,
    StrHashI32,
    StrContains,
    StrToU64,
    StrTrim,
    StrReplace,
    StrSplit,
    StrJoin,
    StrToLower,
    StrToUpper,
    StrEqSlice,
    StrSliceEq,
    StrBufNew,
    StrBufWithCap,
    StrBufReserve,
    StrBufPushByte,
    StrBufPushStr,
    StrBufPushSlice,
    StrBufPushU64,
    MapNew,
    MapSet,
    MapGet,
    MapHas,
    MapRemove,
    MapClear,
    MapKeys,
    MapValues,
    SMapSet,
    SMapGet,
    SMapHas,
    SMapRemove,
}

impl RtHelper {
    pub(super) fn signature(self) -> (Vec<u8>, Vec<u8>) {
        match self {
            RtHelper::BumpAlloc => (vec![VAL_I64], vec![VAL_I32]),
            RtHelper::HostAlloc => (vec![VAL_I32], vec![VAL_I32]),
            RtHelper::VecWithCap | RtHelper::VecU8WithCap => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::VecPush => (vec![VAL_I64, VAL_I64], vec![]),
            RtHelper::VecSort
            | RtHelper::VecSortF64
            | RtHelper::VecSortStr
            | RtHelper::VecReverse
            | RtHelper::MapClear => (vec![VAL_I64], vec![]),
            RtHelper::VecSlice => (vec![VAL_I64, VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::AddU64
            | RtHelper::AddI64
            | RtHelper::SubU64
            | RtHelper::SubI64
            | RtHelper::MulU64
            | RtHelper::MulI64
            | RtHelper::DivI64
            | RtHelper::VecContains
            | RtHelper::VecContainsF64
            | RtHelper::VecContainsStr => (vec![VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::VecSumSimd => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::VecSumF64Simd => (vec![VAL_I64], vec![VAL_F64]),
            RtHelper::WasiWriteU64 | RtHelper::WasiWriteI64 | RtHelper::WasiWriteStr => {
                (vec![VAL_I64], vec![])
            }
            RtHelper::WasiArgc
            | RtHelper::WasiClockNs
            | RtHelper::WasiClockMs
            | RtHelper::WasiRandU64 => (vec![], vec![VAL_I64]),
            RtHelper::WasiArg | RtHelper::WasiEnv | RtHelper::WasiFsRead => {
                (vec![VAL_I64], vec![VAL_I64])
            }
            RtHelper::WasiExit => (vec![VAL_I64], vec![]),
            RtHelper::WasiFsWrite => (vec![VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::StrAlloc => (vec![VAL_I32], vec![VAL_I64]),
            RtHelper::StrPtr | RtHelper::StrByteLen => (vec![VAL_I64], vec![VAL_I32]),
            RtHelper::StrEqI32 | RtHelper::StrGtI32 => (vec![VAL_I64, VAL_I64], vec![VAL_I32]),
            RtHelper::StrHashI32 => (vec![VAL_I64], vec![VAL_I32]),
            RtHelper::StrContains | RtHelper::StrSplit | RtHelper::StrJoin => {
                (vec![VAL_I64, VAL_I64], vec![VAL_I64])
            }
            RtHelper::StrToU64
            | RtHelper::StrTrim
            | RtHelper::StrToLower
            | RtHelper::StrToUpper => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::StrReplace => (vec![VAL_I64, VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::StrEqSlice => (vec![VAL_I64, VAL_I64, VAL_I64, VAL_I64], vec![VAL_I32]),
            RtHelper::StrSliceEq => (
                vec![VAL_I64, VAL_I64, VAL_I64, VAL_I64, VAL_I64],
                vec![VAL_I32],
            ),
            RtHelper::StrBufNew => (vec![], vec![VAL_I64]),
            RtHelper::StrBufWithCap => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::StrBufReserve => (vec![VAL_I32, VAL_I64], vec![]),
            RtHelper::StrBufPushByte | RtHelper::StrBufPushStr | RtHelper::StrBufPushU64 => {
                (vec![VAL_I64, VAL_I64], vec![])
            }
            RtHelper::StrBufPushSlice => (vec![VAL_I64, VAL_I64, VAL_I64, VAL_I64], vec![]),
            RtHelper::MapNew => (vec![], vec![VAL_I64]),
            RtHelper::MapKeys | RtHelper::MapValues => (vec![VAL_I64], vec![VAL_I64]),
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
            RtHelper::HostAlloc
            | RtHelper::VecWithCap
            | RtHelper::VecU8WithCap
            | RtHelper::VecPush
            | RtHelper::VecSlice
            | RtHelper::StrAlloc
            | RtHelper::StrTrim
            | RtHelper::StrReplace
            | RtHelper::StrBufWithCap
            | RtHelper::StrBufReserve
            | RtHelper::MapNew
            | RtHelper::MapKeys
            | RtHelper::MapValues
            | RtHelper::MapSet => {
                self.require(RtHelper::BumpAlloc, mem_pool);
            }
            RtHelper::VecSortStr => {
                self.require(RtHelper::StrGtI32, mem_pool);
            }
            RtHelper::VecContainsStr => {
                self.require(RtHelper::StrEqI32, mem_pool);
            }
            RtHelper::StrJoin | RtHelper::StrToLower | RtHelper::StrToUpper => {
                self.require(RtHelper::StrAlloc, mem_pool);
            }
            RtHelper::StrSplit => {
                self.require(RtHelper::BumpAlloc, mem_pool);
                self.require(RtHelper::StrAlloc, mem_pool);
                self.require(RtHelper::VecPush, mem_pool);
            }
            RtHelper::StrBufNew => {
                self.require(RtHelper::StrBufWithCap, mem_pool);
            }
            RtHelper::StrBufPushByte | RtHelper::StrBufPushStr | RtHelper::StrBufPushSlice => {
                self.require(RtHelper::StrBufReserve, mem_pool);
            }
            RtHelper::StrBufPushU64 => {
                self.require(RtHelper::StrBufReserve, mem_pool);
                self.require(RtHelper::StrBufPushByte, mem_pool);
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
            RtHelper::WasiArg | RtHelper::WasiEnv => {
                self.require(RtHelper::BumpAlloc, mem_pool);
                self.require(RtHelper::StrAlloc, mem_pool);
            }
            RtHelper::WasiFsRead => {
                self.require(RtHelper::BumpAlloc, mem_pool);
                self.require(RtHelper::StrAlloc, mem_pool);
                self.require(RtHelper::StrBufWithCap, mem_pool);
                self.require(RtHelper::StrBufReserve, mem_pool);
            }
            RtHelper::AddU64
            | RtHelper::AddI64
            | RtHelper::SubU64
            | RtHelper::SubI64
            | RtHelper::MulU64
            | RtHelper::MulI64
            | RtHelper::DivI64
            | RtHelper::WasiExit
            | RtHelper::WasiFsWrite => {}
            RtHelper::VecSort
            | RtHelper::VecSortF64
            | RtHelper::VecReverse
            | RtHelper::VecContains
            | RtHelper::VecContainsF64
            | RtHelper::VecSumSimd
            | RtHelper::VecSumF64Simd
            | RtHelper::WasiWriteU64
            | RtHelper::WasiWriteI64
            | RtHelper::WasiWriteStr
            | RtHelper::WasiArgc
            | RtHelper::WasiClockNs
            | RtHelper::WasiClockMs
            | RtHelper::WasiRandU64
            | RtHelper::StrPtr
            | RtHelper::StrByteLen
            | RtHelper::StrEqI32
            | RtHelper::StrGtI32
            | RtHelper::StrHashI32
            | RtHelper::StrContains
            | RtHelper::StrToU64
            | RtHelper::StrEqSlice
            | RtHelper::StrSliceEq
            | RtHelper::MapGet
            | RtHelper::MapHas
            | RtHelper::MapRemove
            | RtHelper::MapClear => {}
        }
        self.register(helper)
    }

    // Arithmetic helpers have no heap, host imports or other dependencies.
    pub(super) fn integer(&mut self, op: BinOp, signed: bool) -> Option<u32> {
        let helper = match (op, signed) {
            (BinOp::Div, true) => RtHelper::DivI64,
            (BinOp::Add, false) => RtHelper::AddU64,
            (BinOp::Add, true) => RtHelper::AddI64,
            (BinOp::Sub, false) => RtHelper::SubU64,
            (BinOp::Sub, true) => RtHelper::SubI64,
            (BinOp::Mul, false) => RtHelper::MulU64,
            (BinOp::Mul, true) => RtHelper::MulI64,
            _ => return None,
        };
        Some(
            self.indices
                .get(&helper)
                .copied()
                .unwrap_or_else(|| self.register(helper)),
        )
    }

    fn register(&mut self, helper: RtHelper) -> u32 {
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
            RtHelper::AddU64
            | RtHelper::AddI64
            | RtHelper::SubU64
            | RtHelper::SubI64
            | RtHelper::MulU64
            | RtHelper::MulI64
            | RtHelper::DivI64 => emit_integer(helper),
            RtHelper::BumpAlloc => emit_bump_alloc(),
            RtHelper::HostAlloc => emit_host_alloc(self.idx(RtHelper::BumpAlloc)),
            RtHelper::VecWithCap => emit_vec_with_cap(self.idx(RtHelper::BumpAlloc), false),
            RtHelper::VecU8WithCap => emit_vec_with_cap(self.idx(RtHelper::BumpAlloc), true),
            RtHelper::VecPush => emit_vec_push(self.idx(RtHelper::BumpAlloc)),
            RtHelper::VecSort => emit_vec_sort(VecSortKind::U64, 0),
            RtHelper::VecSortF64 => emit_vec_sort(VecSortKind::F64, 0),
            RtHelper::VecSortStr => emit_vec_sort(VecSortKind::Str, self.idx(RtHelper::StrGtI32)),
            RtHelper::VecReverse => emit_vec_reverse(),
            RtHelper::VecSlice => emit_vec_slice(self.idx(RtHelper::BumpAlloc)),
            RtHelper::VecContains => emit_vec_contains(false, 0),
            RtHelper::VecContainsF64 => emit_vec_contains(true, 0),
            RtHelper::VecContainsStr => emit_vec_contains_str(self.idx(RtHelper::StrEqI32)),
            RtHelper::VecSumSimd => emit_vec_sum_simd(),
            RtHelper::VecSumF64Simd => emit_vec_sum_f64_simd(),
            RtHelper::WasiWriteU64 => emit_wasi_write_u64(),
            RtHelper::WasiWriteI64 => emit_wasi_write_i64(),
            RtHelper::WasiWriteStr => emit_wasi_write_str(),
            RtHelper::WasiArgc => emit_wasi_argc(),
            RtHelper::WasiArg => {
                emit_wasi_arg(self.idx(RtHelper::BumpAlloc), self.idx(RtHelper::StrAlloc))
            }
            RtHelper::WasiClockNs => emit_wasi_clock_ns(),
            RtHelper::WasiClockMs => emit_wasi_clock_ms(),
            RtHelper::WasiRandU64 => emit_wasi_rand_u64(),
            RtHelper::WasiEnv => {
                emit_wasi_env(self.idx(RtHelper::BumpAlloc), self.idx(RtHelper::StrAlloc))
            }
            RtHelper::WasiExit => emit_wasi_exit(),
            RtHelper::WasiFsRead => emit_wasi_fs_read(
                self.idx(RtHelper::BumpAlloc),
                self.idx(RtHelper::StrAlloc),
                self.idx(RtHelper::StrBufWithCap),
                self.idx(RtHelper::StrBufReserve),
            ),
            RtHelper::WasiFsWrite => emit_wasi_fs_write(),
            RtHelper::StrAlloc => emit_str_alloc(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrPtr => emit_str_ptr(),
            RtHelper::StrByteLen => emit_str_byte_len(),
            RtHelper::StrEqI32 => emit_str_eq_i32(),
            RtHelper::StrGtI32 => emit_str_gt_i32(),
            RtHelper::StrHashI32 => emit_str_hash_i32(),
            RtHelper::StrContains => emit_str_contains(),
            RtHelper::StrToU64 => emit_str_to_u64(),
            RtHelper::StrTrim => emit_str_trim(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrReplace => emit_str_replace(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrSplit => emit_str_split(
                self.idx(RtHelper::BumpAlloc),
                self.idx(RtHelper::StrAlloc),
                self.idx(RtHelper::VecPush),
            ),
            RtHelper::StrJoin => emit_str_join(self.idx(RtHelper::StrAlloc)),
            RtHelper::StrToLower => emit_str_to_case(self.idx(RtHelper::StrAlloc), false),
            RtHelper::StrToUpper => emit_str_to_case(self.idx(RtHelper::StrAlloc), true),
            RtHelper::StrEqSlice => emit_str_eq_slice(),
            RtHelper::StrSliceEq => emit_str_slice_eq(),
            RtHelper::StrBufNew => emit_strbuf_new(self.idx(RtHelper::StrBufWithCap)),
            RtHelper::StrBufWithCap => emit_strbuf_with_cap(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrBufReserve => emit_strbuf_reserve(self.idx(RtHelper::BumpAlloc)),
            RtHelper::StrBufPushByte => emit_strbuf_push_byte(self.idx(RtHelper::StrBufReserve)),
            RtHelper::StrBufPushStr => emit_strbuf_push_str(self.idx(RtHelper::StrBufReserve)),
            RtHelper::StrBufPushSlice => emit_strbuf_push_slice(self.idx(RtHelper::StrBufReserve)),
            RtHelper::StrBufPushU64 => emit_strbuf_push_u64(
                self.idx(RtHelper::StrBufReserve),
                self.idx(RtHelper::StrBufPushByte),
            ),
            RtHelper::MapNew => emit_map_new(self.idx(RtHelper::BumpAlloc)),
            RtHelper::MapKeys => emit_map_proj(self.idx(RtHelper::BumpAlloc), 8),
            RtHelper::MapValues => emit_map_proj(self.idx(RtHelper::BumpAlloc), 16),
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
            RtHelper::MapClear => emit_map_clear(),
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
    fn i64_lt_s(&mut self) {
        self.buf.push(0x53);
    }
    fn i64_lt_u(&mut self) {
        self.buf.push(0x54);
    }
    fn i64_gt_u(&mut self) {
        self.buf.push(0x56);
    }
    fn i64_ge_u(&mut self) {
        self.buf.push(0x5A);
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
    fn i64_div_u(&mut self) {
        self.buf.push(0x80);
    }
    fn i64_rem_u(&mut self) {
        self.buf.push(0x82);
    }
    fn i64_shr_u(&mut self) {
        self.buf.push(0x88);
    }
    fn i64_shl(&mut self) {
        self.buf.push(0x86);
    }
    fn i64_and(&mut self) {
        self.buf.push(0x83);
    }
    fn i64_or(&mut self) {
        self.buf.push(0x84);
    }
    fn select(&mut self) {
        self.buf.push(0x1B);
    }
    fn unreachable(&mut self) {
        self.buf.push(0x00);
    }

    /// Pops a u64 and traps unless it fits 32 bits.
    fn trap_unless_u32(&mut self) {
        self.i64_const(32);
        self.i64_shr_u();
        self.i64_eqz();
        self.i32_eqz();
        self.if_void();
        self.unreachable();
        self.end();
    }
    fn v128_const_zero(&mut self) {
        self.buf
            .extend_from_slice(&[0xFD, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
    fn v128_load(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0xFD, 0x00, 0x03]);
        write_u32_leb(&mut self.buf, off);
    }
    fn i64x2_add(&mut self) {
        self.buf.extend_from_slice(&[0xFD, 0xCE, 0x01]);
    }
    fn i64x2_extract_lane(&mut self, lane: u8) {
        self.buf.extend_from_slice(&[0xFD, 0x1D, lane]);
    }
    fn f64x2_add(&mut self) {
        self.buf.extend_from_slice(&[0xFD, 0xF0, 0x01]);
    }
    fn f64x2_extract_lane(&mut self, lane: u8) {
        self.buf.extend_from_slice(&[0xFD, 0x21, lane]);
    }
    fn f64_const_zero(&mut self) {
        self.buf.push(0x44);
        self.buf.extend_from_slice(&0.0f64.to_le_bytes());
    }
    fn f64_load(&mut self, off: u32) {
        self.buf.extend_from_slice(&[0x2B, 0x03]);
        write_u32_leb(&mut self.buf, off);
    }
    fn f64_add(&mut self) {
        self.buf.push(0xA0);
    }

    fn i32_wrap_i64(&mut self) {
        self.buf.push(0xA7);
    }
    fn i64_extend_i32_u(&mut self) {
        self.buf.push(0xAD);
    }
    fn f64_reinterpret_i64(&mut self) {
        self.buf.push(0xBF);
    }
    fn f64_gt(&mut self) {
        self.buf.push(0x64);
    }
    fn f64_eq(&mut self) {
        self.buf.push(0x61);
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

/// Pushes the u64 local `pos` as an i32 position in a text of `len` bytes, or `len` when
/// it lies past the end. A position must not be cut to 32 bits before this comparison.
pub(super) fn emit_clamp_index(pos: u32, len: u32, out: &mut Vec<u8>) {
    out.push(0x20);
    write_u32_leb(out, pos);
    out.push(0xA7); // i32.wrap_i64
    out.push(0x20);
    write_u32_leb(out, len);
    out.push(0x20);
    write_u32_leb(out, pos);
    out.push(0x20);
    write_u32_leb(out, len);
    out.push(0xAD); // i64.extend_i32_u
    out.push(0x54); // i64.lt_u
    out.push(0x1B); // select
}

// Internal (i64, i64) -> i64 functions keep each call site small. Both
// operands have already been evaluated exactly once in source order.
fn emit_integer(helper: RtHelper) -> Vec<u8> {
    use RtHelper::*;
    let mut w = WasmAsm::new();
    if helper == DivI64 {
        // Axiom truncates toward zero, then keeps the low 64 bits. Wasm
        // div_s traps on MIN/-1, so negate modulo 2^64 for divisor -1.
        w.local_get(1);
        w.i64_const(-1);
        w.i64_eq();
        w.if_void();
        w.i64_const(0);
        w.local_get(0);
        w.i64_sub();
        w.ret();
        w.end();
        w.local_get(0);
        w.local_get(1);
        w.buf.push(0x7f); // i64.div_s; zero still traps
        return w.finish(&[]);
    }

    w.local_get(0);
    w.local_get(1);
    match helper {
        AddU64 | AddI64 => w.i64_add(),
        SubU64 | SubI64 => w.i64_sub(),
        MulU64 | MulI64 => w.i64_mul(),
        _ => unreachable!(),
    }
    w.local_set(2);
    match helper {
        AddU64 | SubU64 => {
            // Borrow iff rhs > lhs. Carry iff lhs > result.
            let (a, b) = if helper == AddU64 { (0, 2) } else { (1, 0) };
            w.local_get(a);
            w.local_get(b);
            w.i64_gt_u();
        }
        AddI64 | SubI64 => {
            // Overflow is the sign bit of (lhs ^ result) & (rhs ^ result)
            // for addition and (lhs ^ result) & (rhs ^ lhs) for subtraction.
            w.local_get(0);
            w.local_get(2);
            w.buf.push(0x85); // i64.xor
            w.local_get(1);
            w.local_get(if helper == AddI64 { 2 } else { 0 });
            w.buf.push(0x85);
            w.buf.push(0x83); // i64.and
            w.i64_const(0);
            w.i64_lt_s();
        }
        MulI64 | MulU64 => {
            // Check the wrapped product by dividing back. Zero always fits.
            w.local_get(1);
            w.i64_eqz();
            w.if_void();
            w.i64_const(0);
            w.ret();
            w.end();
            if helper == MulI64 {
                // Avoid div_s trapping before our overflow check on MIN * -1.
                w.local_get(1);
                w.i64_const(-1);
                w.i64_eq();
                w.if_void();
                w.local_get(0);
                w.i64_const(i64::MIN);
                w.i64_eq();
                w.if_void();
                w.buf.push(0x00); // unreachable
                w.end();
                w.local_get(2);
                w.ret();
                w.end();
            }
            w.local_get(2);
            w.local_get(1);
            w.buf.push(if helper == MulI64 { 0x7f } else { 0x80 }); // i64.div_s/u
            w.local_get(0);
            w.i64_ne();
        }
        _ => unreachable!(),
    }
    w.if_void();
    w.buf.push(0x00); // unreachable
    w.end();
    w.local_get(2);
    w.finish(&[VAL_I64])
}

/// `(size: i64) -> (ptr: i32)`: the only place that moves the heap pointer. The block is aligned to
/// 8 bytes and holds zeros, because no memory is used twice. A request that does not fit traps.
fn emit_bump_alloc() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=size; locals: 1=end(i64), 2=ptr(i32), 3=memory(i64)
    a.local_get(0);
    a.i64_const(7);
    a.i64_add();
    a.i64_const(-8);
    a.i64_and();
    a.global_get(0);
    a.local_tee(2);
    a.i64_extend_i32_u();
    a.i64_add();
    a.local_tee(1);
    a.local_get(0); // the sum above wraps for a size close to 2^64
    a.i64_or();
    a.trap_unless_u32();

    a.local_get(1);
    a.memory_size();
    a.i64_extend_i32_u();
    a.i64_const(16);
    a.i64_shl();
    a.local_tee(3);
    a.i64_gt_u();
    a.if_void();
    a.local_get(1);
    a.local_get(3);
    a.i64_sub();
    a.i64_const(65535);
    a.i64_add();
    a.i64_const(16);
    a.i64_shr_u();
    a.i32_wrap_i64();
    a.memory_grow();
    a.i32_const(-1);
    a.i32_eq();
    a.if_void();
    a.unreachable();
    a.end();
    a.end();
    a.local_get(1);
    a.i32_wrap_i64();
    a.global_set(0);
    a.local_get(2);
    a.finish(&[VAL_I64, VAL_I32, VAL_I64])
}

/// `(size: i32) -> (ptr: i32)`: the allocator as JavaScript calls it.
fn emit_host_alloc(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.local_get(0);
    a.i64_extend_i32_u();
    a.call(bump_alloc_idx);
    a.finish(&[])
}

/// `(capacity: i64) -> (vec: i64)`: header `[data: i32, len: i32, cap: i32, pad: i32]`. The data of
/// a packed vector has room for the length before it and a NUL after it, so that it can become a str.
fn emit_vec_with_cap(bump_alloc_idx: u32, packed: bool) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=capacity; locals: 1=hdr(i32)
    a.local_get(0);
    a.trap_unless_u32();
    a.i64_const(16);
    a.call(bump_alloc_idx);
    a.local_set(1);
    a.local_get(0);
    a.i64_eqz();
    a.i32_eqz();
    a.if_void();
    a.local_get(1);
    a.local_get(0);
    if packed {
        a.i64_const(5);
        a.i64_add();
        a.call(bump_alloc_idx);
        a.i32_const(4);
        a.i32_add();
    } else {
        a.i64_const(3);
        a.i64_shl();
        a.call(bump_alloc_idx);
    }
    a.i32_store(0);
    a.local_get(1);
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_store(8);
    a.end();
    a.local_get(1);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32])
}

/// `(len: i32) -> (str_handle: i64)` allocates `[len: u32][len bytes][0]` in linear memory.
fn emit_str_alloc(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=len; locals: 1=dst
    a.local_get(0);
    a.i64_extend_i32_u();
    a.i64_const(5);
    a.i64_add();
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

/// `(s: i64) -> (val: i64)`: the u64 that the whole trimmed text spells in decimal, or 0.
fn emit_str_to_u64() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s; locals: 1=p(i32), 2=len(i32), 3=i(i32), 4=b(i32), 5=acc(i64), 6=digit(i64)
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

    // Leave whitespace at the end out of the length
    a.block();
    a.loop_();
    a.local_get(2);
    a.local_get(3);
    a.i32_le_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(2);
    a.i32_add();
    a.i32_load8_u(3);
    a.local_set(4);
    a.emit_is_ascii_ws(4);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(2);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(2);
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
    a.local_get(5);
    a.i64_const((u64::MAX / 10) as i64);
    a.i64_gt_u();
    a.i32_or();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();
    a.local_get(4);
    a.i32_const(48);
    a.i32_sub();
    a.i64_extend_i32_u();
    a.local_tee(6);
    a.local_get(5);
    a.i64_const(10);
    a.i64_mul();
    a.i64_add();
    a.local_tee(5);
    a.local_get(6);
    a.i64_lt_u();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();
    a.local_get(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(3);
    a.br(0);
    a.end();
    a.end();

    a.local_get(5);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I64])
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
    a.i64_extend_i32_u();
    a.i64_const(5);
    a.i64_add();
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
    //         13=out_len, 14=dst, 15=w, 16=limit, 17=out_len(i64)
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
    a.i64_extend_i32_u();
    a.local_get(9);
    a.i64_extend_i32_u();
    a.local_get(8);
    a.i64_extend_i32_u();
    a.i64_mul();
    a.i64_add();
    a.local_get(9);
    a.i64_extend_i32_u();
    a.local_get(7);
    a.i64_extend_i32_u();
    a.i64_mul();
    a.i64_sub();
    a.local_tee(17);
    a.i64_const(5);
    a.i64_add();
    a.call(bump_alloc_idx);
    a.local_set(14); // dst
    a.local_get(17);
    a.i32_wrap_i64();
    a.local_set(13);
    a.local_get(14);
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
    let mut locals = [VAL_I32; 15];
    locals[14] = VAL_I64;
    a.finish(&locals)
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
    a.i64_const(16);
    a.call(bump_alloc_idx);
    a.local_set(0);
    a.i64_const(16 * 24);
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
    a.i64_extend_i32_u();
    a.i64_const(24);
    a.i64_mul();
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

/// WebAssembly SIMD128 (`v128`) 2-lane `i64x2.add` reduction for `Vec.sum` (`(vec: i64) -> i64`).
fn emit_vec_sum_simd() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=vec(i64)
    // locals: 1=p(i32), 2=data(i32), 3=len(i32), 4=vec_end(i32), 5=i(i32), 6=acc_v(v128), 7=sum(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // data
    a.local_get(1);
    a.i32_load(4);
    a.local_tee(3); // len
    a.i32_const(-2);
    a.i32_and();
    a.local_set(4); // vec_end = len & ~1

    a.v128_const_zero();
    a.local_set(6);
    a.i32_const(0);
    a.local_set(5);

    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(6);
    a.local_get(2);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.v128_load(0);
    a.i64x2_add();
    a.local_set(6);
    a.local_get(5);
    a.i32_const(2);
    a.i32_add();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();

    // Horizontal reduce: lane0 + lane1
    a.local_get(6);
    a.i64x2_extract_lane(0);
    a.local_get(6);
    a.i64x2_extract_lane(1);
    a.i64_add();
    a.local_set(7);

    // Odd tail element if `i < len`
    a.local_get(5);
    a.local_get(3);
    a.i32_lt_u();
    a.if_void();
    a.local_get(7);
    a.local_get(2);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.i64_add();
    a.local_set(7);
    a.end();

    a.local_get(7);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_V128, VAL_I64,
    ])
}

/// WebAssembly SIMD128 (`v128`) 2-lane `f64x2.add` reduction for `@fast_math` `Vec<f64>.sum` (`(vec: i64) -> f64`).
fn emit_vec_sum_f64_simd() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=vec(i64)
    // locals: 1=p(i32), 2=data(i32), 3=len(i32), 4=vec_end(i32), 5=i(i32), 6=acc_v(v128), 7=sum(f64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.f64_const_zero();
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // data
    a.local_get(1);
    a.i32_load(4);
    a.local_tee(3); // len
    a.i32_const(-2);
    a.i32_and();
    a.local_set(4); // vec_end = len & ~1

    a.v128_const_zero();
    a.local_set(6);
    a.i32_const(0);
    a.local_set(5);

    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(6);
    a.local_get(2);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.v128_load(0);
    a.f64x2_add();
    a.local_set(6);
    a.local_get(5);
    a.i32_const(2);
    a.i32_add();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();

    // Horizontal reduce: lane0 + lane1
    a.local_get(6);
    a.f64x2_extract_lane(0);
    a.local_get(6);
    a.f64x2_extract_lane(1);
    a.f64_add();
    a.local_set(7);

    // Odd tail element if `i < len`
    a.local_get(5);
    a.local_get(3);
    a.i32_lt_u();
    a.if_void();
    a.local_get(7);
    a.local_get(2);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.f64_load(0);
    a.f64_add();
    a.local_set(7);
    a.end();

    a.local_get(7);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_V128, VAL_F64,
    ])
}

/// WASI preview1 (`fd_write` = func 0): format unsigned `u64` + `\n` to stdout using low scratch `0..64`.
fn emit_wasi_write_u64() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=val(i64); locals: 1=pos(i32), 2=v(i64)
    a.i32_const(63);
    a.i32_const(10); // '\n'
    a.i32_store8(0);
    a.i32_const(63);
    a.local_set(1);
    a.local_get(0);
    a.local_set(2);

    a.loop_();
    a.local_get(1);
    a.i32_const(1);
    a.i32_sub();
    a.local_tee(1);
    a.local_get(2);
    a.i64_const(10);
    a.i64_rem_u();
    a.i32_wrap_i64();
    a.i32_const(48);
    a.i32_add();
    a.i32_store8(0);
    a.local_get(2);
    a.i64_const(10);
    a.i64_div_u();
    a.local_tee(2);
    a.i64_const(0);
    a.i64_ne();
    a.br_if(0);
    a.end();

    // iovec[0] at 0..8: { buf_ptr: pos, buf_len: 64 - pos }
    a.i32_const(0);
    a.local_get(1);
    a.i32_store(0);
    a.i32_const(4);
    a.i32_const(64);
    a.local_get(1);
    a.i32_sub();
    a.i32_store(0);

    // fd_write(1, 0, 1, 8)
    a.i32_const(1);
    a.i32_const(0);
    a.i32_const(1);
    a.i32_const(8);
    a.call(0);
    a.drop_();
    a.finish(&[VAL_I32, VAL_I64])
}

/// WASI preview1 (`fd_write` = func 0): format signed `i64` + `\n` to stdout using low scratch `0..64`.
fn emit_wasi_write_i64() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=val(i64); locals: 1=pos(i32), 2=v(i64), 3=neg(i32)
    a.i32_const(63);
    a.i32_const(10); // '\n'
    a.i32_store8(0);
    a.i32_const(63);
    a.local_set(1);

    a.local_get(0);
    a.i64_const(0);
    a.i64_lt_s();
    a.if_void();
    a.i32_const(1);
    a.local_set(3);
    a.i64_const(0);
    a.local_get(0);
    a.i64_sub();
    a.local_set(2);
    a.else_();
    a.i32_const(0);
    a.local_set(3);
    a.local_get(0);
    a.local_set(2);
    a.end();

    a.loop_();
    a.local_get(1);
    a.i32_const(1);
    a.i32_sub();
    a.local_tee(1);
    a.local_get(2);
    a.i64_const(10);
    a.i64_rem_u();
    a.i32_wrap_i64();
    a.i32_const(48);
    a.i32_add();
    a.i32_store8(0);
    a.local_get(2);
    a.i64_const(10);
    a.i64_div_u();
    a.local_tee(2);
    a.i64_const(0);
    a.i64_ne();
    a.br_if(0);
    a.end();

    a.local_get(3);
    a.if_void();
    a.local_get(1);
    a.i32_const(1);
    a.i32_sub();
    a.local_tee(1);
    a.i32_const(45); // '-'
    a.i32_store8(0);
    a.end();

    a.i32_const(0);
    a.local_get(1);
    a.i32_store(0);
    a.i32_const(4);
    a.i32_const(64);
    a.local_get(1);
    a.i32_sub();
    a.i32_store(0);

    a.i32_const(1);
    a.i32_const(0);
    a.i32_const(1);
    a.i32_const(8);
    a.call(0);
    a.drop_();
    a.finish(&[VAL_I32, VAL_I64, VAL_I32])
}

/// WASI preview1 (`fd_write` = func 0): write Axiom linear-memory `str` (`[len: i32, bytes...]`) + `\n`.
fn emit_wasi_write_str() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=s(i64); locals: 1=sp(i32)
    a.i32_const(32);
    a.i32_const(10); // '\n'
    a.i32_store8(0);

    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.i32_const(32);
    a.i32_store(0);
    a.i32_const(4);
    a.i32_const(1);
    a.i32_store(0);
    a.i32_const(1);
    a.i32_const(0);
    a.i32_const(1);
    a.i32_const(24);
    a.call(0);
    a.drop_();
    a.ret();
    a.end();

    // iovec[0]: { sp + 4, i32.load(sp) }, iovec[1]: { 32, 1 }
    a.i32_const(0);
    a.local_get(1);
    a.i32_const(4);
    a.i32_add();
    a.i32_store(0);
    a.i32_const(4);
    a.local_get(1);
    a.i32_load(0);
    a.i32_store(0);
    a.i32_const(8);
    a.i32_const(32);
    a.i32_store(0);
    a.i32_const(12);
    a.i32_const(1);
    a.i32_store(0);

    a.i32_const(1);
    a.i32_const(0);
    a.i32_const(2);
    a.i32_const(24);
    a.call(0);
    a.drop_();
    a.finish(&[VAL_I32])
}

/// `StrBuf.new() -> i64`: delegates to `StrBufWithCap(64)`.
fn emit_strbuf_new(with_cap_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.i64_const(64);
    a.call(with_cap_idx);
    a.finish(&[])
}

/// `StrBuf.with_capacity(cap: i64) -> i64`:
/// Header (16B): `[data_i32 (0), len_i32 (4), cap_i32 (8), pad (12)]`.
/// `data` directly uses WASM `Str` layout `[len_i32 (0), bytes... (4..4+len), NUL]` so
/// `as_str()` is O(1) zero-copy!
fn emit_strbuf_with_cap(bump_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=cap_i64(i64); locals: 1=cap(i32), 2=hdr(i32), 3=buf(i32)
    a.local_get(0);
    a.trap_unless_u32();
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_const(64);
    a.i32_lt_u();
    a.if_void();
    a.i32_const(64);
    a.local_set(1);
    a.end();

    a.i64_const(16);
    a.call(bump_idx);
    a.local_set(2);
    a.local_get(1);
    a.i64_extend_i32_u();
    a.i64_const(8);
    a.i64_add();
    a.call(bump_idx);
    a.local_set(3);

    a.local_get(2);
    a.local_get(3);
    a.i32_store(0); // hdr.data = buf
    a.local_get(2);
    a.i32_const(0);
    a.i32_store(4); // hdr.len = 0
    a.local_get(2);
    a.local_get(1);
    a.i32_store(8); // hdr.cap = cap
    a.local_get(2);
    a.i32_const(0);
    a.i32_store(12);
    a.local_get(3);
    a.i32_const(0);
    a.i32_store(0); // buf.str_len = 0
    a.local_get(3);
    a.i32_const(0);
    a.i32_store8(4); // buf.bytes[0] = NUL

    a.local_get(2);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32, VAL_I32, VAL_I32])
}

/// `(sb: i32, need: i64) -> ()` ensures `sb.cap >= need`, or traps.
fn emit_strbuf_reserve(bump_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sb, 1=need(i64)
    // locals: 2=cap(i64), 3=ncap(i64), 4=ndata, 5=odata, 6=len, 7=i
    a.local_get(0);
    a.i32_load(8);
    a.i64_extend_i32_u();
    a.local_tee(2);
    a.local_get(1);
    a.i64_ge_u();
    a.if_void();
    a.ret();
    a.end();

    // ncap = max(cap * 2, need)
    a.local_get(2);
    a.i64_const(1);
    a.i64_shl();
    a.local_tee(3);
    a.local_get(1);
    a.local_get(3);
    a.local_get(1);
    a.i64_gt_u();
    a.select();
    a.local_tee(3);
    a.i64_const(8);
    a.i64_add();
    a.call(bump_idx);
    a.local_set(4); // ndata
    a.local_get(0);
    a.i32_load(0);
    a.local_set(5); // odata
    a.local_get(0);
    a.i32_load(4);
    a.local_set(6); // len

    a.i32_const(0);
    a.local_set(7);
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(4);
    a.local_get(7);
    a.i32_add();
    a.local_get(5);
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

    a.local_get(4);
    a.local_get(6);
    a.i32_store(0);
    a.local_get(4);
    a.local_get(6);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);

    a.local_get(0);
    a.local_get(4);
    a.i32_store(0);
    a.local_get(0);
    a.local_get(3);
    a.i32_wrap_i64();
    a.i32_store(8);
    a.finish(&[VAL_I64, VAL_I64, VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// Pushes the length `len + n` of a buffer that grows. The sum does not fit 32 bits when the memory
/// is almost full, so it is only safe to use in 32 bits after `StrBufReserve` has seen it.
fn emit_strbuf_need(a: &mut WasmAsm, len: u32, n: u32) {
    a.local_get(len);
    a.i64_extend_i32_u();
    a.local_get(n);
    a.i64_extend_i32_u();
    a.i64_add();
}

/// `(sb: i64, b: i64) -> ()`
fn emit_strbuf_push_byte(reserve_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sb_i64, 1=b_i64; locals: 2=sb, 3=len, 4=nlen, 5=data
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_load(4);
    a.local_tee(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(4);

    a.local_get(2);
    a.local_get(3);
    a.i64_extend_i32_u();
    a.i64_const(1);
    a.i64_add();
    a.call(reserve_idx);

    a.local_get(2);
    a.i32_load(0);
    a.local_tee(5);
    a.local_get(3);
    a.i32_add();
    a.local_get(1);
    a.i32_wrap_i64();
    a.i32_store8(4);

    a.local_get(5);
    a.local_get(4);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);

    a.local_get(2);
    a.local_get(4);
    a.i32_store(4);
    a.local_get(5);
    a.local_get(4);
    a.i32_store(0);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// `(sb: i64, s: i64) -> ()`
fn emit_strbuf_push_str(reserve_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sb_i64, 1=s_i64; locals: 2=sb, 3=sp, 4=slen, 5=len, 6=nlen, 7=data, 8=i
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(3);
    a.i32_load(0);
    a.local_tee(4);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_load(4);
    a.local_tee(5);
    a.local_get(4);
    a.i32_add();
    a.local_set(6);

    a.local_get(2);
    emit_strbuf_need(&mut a, 5, 4);
    a.call(reserve_idx);

    a.local_get(2);
    a.i32_load(0);
    a.local_set(7);

    a.i32_const(0);
    a.local_set(8);
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(7);
    a.local_get(5);
    a.i32_add();
    a.local_get(8);
    a.i32_add();
    a.local_get(3);
    a.local_get(8);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.br(0);
    a.end();
    a.end();

    a.local_get(7);
    a.local_get(6);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);
    a.local_get(2);
    a.local_get(6);
    a.i32_store(4);
    a.local_get(7);
    a.local_get(6);
    a.i32_store(0);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(sb: i64, s: i64, start: i64, end: i64) -> ()`
fn emit_strbuf_push_slice(reserve_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sb_i64, 1=s_i64, 2=st_i64, 3=en_i64
    // locals: 4=sb, 5=sp, 6=slen, 7=st, 8=en, 9=n, 10=len, 11=nlen, 12=data, 13=i
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(4);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(5);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(5);
    a.i32_load(0);
    a.local_set(6); // slen
    emit_clamp_index(2, 6, &mut a.buf);
    a.local_set(7); // st
    emit_clamp_index(3, 6, &mut a.buf);
    a.local_set(8); // en

    a.local_get(8);
    a.local_get(7);
    a.i32_le_u();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(8);
    a.local_get(7);
    a.i32_sub();
    a.local_set(9); // n
    a.local_get(4);
    a.i32_load(4);
    a.local_tee(10); // len
    a.local_get(9);
    a.i32_add();
    a.local_set(11); // nlen

    a.local_get(4);
    emit_strbuf_need(&mut a, 10, 9);
    a.call(reserve_idx);

    a.local_get(4);
    a.i32_load(0);
    a.local_set(12); // data

    a.i32_const(0);
    a.local_set(13);
    a.block();
    a.loop_();
    a.local_get(13);
    a.local_get(9);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(12);
    a.local_get(10);
    a.i32_add();
    a.local_get(13);
    a.i32_add();
    a.local_get(5);
    a.local_get(7);
    a.i32_add();
    a.local_get(13);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(13);
    a.i32_const(1);
    a.i32_add();
    a.local_set(13);
    a.br(0);
    a.end();
    a.end();

    a.local_get(12);
    a.local_get(11);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);
    a.local_get(4);
    a.local_get(11);
    a.i32_store(4);
    a.local_get(12);
    a.local_get(11);
    a.i32_store(0);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(sb: i64, v: i64) -> ()` zero-temp decimal formatting directly into `StrBuf`.
fn emit_strbuf_push_u64(reserve_idx: u32, push_byte_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sb_i64, 1=v(i64)
    // locals: 2=sb(i32), 3=tmp(i64), 4=d(i32), 5=len(i32), 6=nlen(i32), 7=data(i32), 8=pos(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(1);
    a.i64_eqz();
    a.if_void();
    a.local_get(0);
    a.i64_const(48);
    a.call(push_byte_idx);
    a.ret();
    a.end();

    // Pass 1: count digits
    a.local_get(1);
    a.local_set(3);
    a.i32_const(0);
    a.local_set(4);
    a.loop_();
    a.local_get(3);
    a.i64_const(10);
    a.i64_div_u();
    a.local_set(3);
    a.local_get(4);
    a.i32_const(1);
    a.i32_add();
    a.local_set(4);
    a.local_get(3);
    a.i64_const(0);
    a.i64_ne();
    a.br_if(0);
    a.end();

    a.local_get(2);
    a.i32_load(4);
    a.local_tee(5);
    a.local_get(4);
    a.i32_add();
    a.local_set(6);

    a.local_get(2);
    emit_strbuf_need(&mut a, 5, 4);
    a.call(reserve_idx);

    a.local_get(2);
    a.i32_load(0);
    a.local_set(7);
    a.local_get(6);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(8);
    a.local_get(1);
    a.local_set(3);

    // Pass 2: write digits back-to-front directly into buffer
    a.loop_();
    a.local_get(7);
    a.local_get(8);
    a.i32_add();
    a.local_get(3);
    a.i64_const(10);
    a.i64_rem_u();
    a.i32_wrap_i64();
    a.i32_const(48);
    a.i32_add();
    a.i32_store8(4);
    a.local_get(3);
    a.i64_const(10);
    a.i64_div_u();
    a.local_set(3);
    a.local_get(8);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(8);
    a.local_get(3);
    a.i64_const(0);
    a.i64_ne();
    a.br_if(0);
    a.end();

    a.local_get(7);
    a.local_get(6);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);
    a.local_get(2);
    a.local_get(6);
    a.i32_store(4);
    a.local_get(7);
    a.local_get(6);
    a.i32_store(0);
    a.finish(&[
        VAL_I32, VAL_I64, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(vec: i64, val: i64) -> ()`: push an i64 word onto a linear-memory Vec with 2x growth.
fn emit_vec_push(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec(i64), 1=val(i64)
    // locals: 2=hdr(i32), 3=data(i32), 4=len(i32), 5=cap(i32), 6=new_data(i32), 7=i(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_load(0);
    a.local_set(3); // data
    a.local_get(2);
    a.i32_load(4);
    a.local_set(4); // len
    a.local_get(2);
    a.i32_load(8);
    a.local_set(5); // cap

    a.local_get(4);
    a.local_get(5);
    a.i32_eq();
    a.if_void();
    a.local_get(5);
    a.i32_eqz();
    a.if_void();
    a.i32_const(16);
    a.local_set(5);
    a.else_();
    a.local_get(5);
    a.i32_const(1);
    a.i32_shl();
    a.local_set(5);
    a.end();
    a.local_get(5);
    a.i64_extend_i32_u();
    a.i64_const(3);
    a.i64_shl();
    a.call(bump_alloc_idx);
    a.local_set(6); // new_data
    a.i32_const(0);
    a.local_set(7);
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(6);
    a.local_get(7);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(3);
    a.local_get(7);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.i64_store(0);
    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();
    a.local_get(2);
    a.local_get(6);
    a.i32_store(0);
    a.local_get(2);
    a.local_get(5);
    a.i32_store(8);
    a.local_get(6);
    a.local_set(3);
    a.end();

    a.local_get(3);
    a.local_get(4);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(1);
    a.i64_store(0);
    a.local_get(2);
    a.local_get(4);
    a.i32_const(1);
    a.i32_add();
    a.i32_store(4);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// `(a: i64, b: i64) -> i32`: returns 1 iff string `a` > string `b` lexicographically.
fn emit_str_gt_i32() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=a, 1=b
    // locals: 2=ap, 3=bp, 4=alen, 5=blen, 6=minlen, 7=i, 8=ca, 9=cb
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.local_set(4);
    a.else_();
    a.local_get(2);
    a.i32_load(0);
    a.local_set(4);
    a.end();

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.local_set(5);
    a.else_();
    a.local_get(3);
    a.i32_load(0);
    a.local_set(5);
    a.end();

    a.local_get(4);
    a.local_get(5);
    a.i32_lt_u();
    a.if_void();
    a.local_get(4);
    a.local_set(6);
    a.else_();
    a.local_get(5);
    a.local_set(6);
    a.end();

    a.i32_const(0);
    a.local_set(7);
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(7);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_set(8);
    a.local_get(3);
    a.local_get(7);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_set(9);
    a.local_get(8);
    a.local_get(9);
    a.i32_ne();
    a.if_void();
    a.local_get(8);
    a.local_get(9);
    a.i32_gt_u();
    a.ret();
    a.end();
    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.local_get(4);
    a.local_get(5);
    a.i32_gt_u();
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

#[derive(Clone, Copy)]
enum VecSortKind {
    U64,
    F64,
    Str,
}

/// `(vec: i64) -> ()`: in-place iterative Shell sort for linear-memory `Vec` / `Vec<f64>` / `Vec<str>`.
fn emit_vec_sort(kind: VecSortKind, str_gt_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=vec(i64)
    // locals: 1=hdr(i32), 2=data(i32), 3=len(i32), 4=gap(i32), 5=i(i32), 6=j(i32), 7=key(i64), 8=prev(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // data
    a.local_get(1);
    a.i32_load(4);
    a.local_tee(3); // len
    a.i32_const(2);
    a.i32_lt_u();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(3);
    a.i32_const(1);
    a.i32_shr_u();
    a.local_set(4); // gap = len >> 1

    a.block();
    a.loop_();
    a.local_get(4);
    a.i32_eqz();
    a.br_if(1);

    a.local_get(4);
    a.local_set(5); // i = gap
    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(3);
    a.i32_ge_u();
    a.br_if(1);

    a.local_get(2);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.local_set(7); // key = data[i]
    a.local_get(5);
    a.local_set(6); // j = i

    a.block();
    a.loop_();
    a.local_get(6);
    a.local_get(4);
    a.i32_lt_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(6);
    a.local_get(4);
    a.i32_sub();
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.local_set(8); // prev = data[j - gap]

    match kind {
        VecSortKind::U64 => {
            a.local_get(8);
            a.local_get(7);
            a.i64_gt_u();
        }
        VecSortKind::F64 => {
            a.local_get(8);
            a.f64_reinterpret_i64();
            a.local_get(7);
            a.f64_reinterpret_i64();
            a.f64_gt();
        }
        VecSortKind::Str => {
            a.local_get(8);
            a.local_get(7);
            a.call(str_gt_idx);
        }
    }
    a.i32_eqz();
    a.br_if(1);

    a.local_get(2);
    a.local_get(6);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(8);
    a.i64_store(0); // data[j] = prev
    a.local_get(6);
    a.local_get(4);
    a.i32_sub();
    a.local_set(6); // j -= gap
    a.br(0);
    a.end();
    a.end();

    a.local_get(2);
    a.local_get(6);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(7);
    a.i64_store(0); // data[j] = key

    a.local_get(5);
    a.i32_const(1);
    a.i32_add();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();

    a.local_get(4);
    a.i32_const(1);
    a.i32_shr_u();
    a.local_set(4);
    a.br(0);
    a.end();
    a.end();

    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I64,
    ])
}

/// `(map: i64) -> (vec: i64)`: project occupied Map/SMap slots (`field_offset`: 8=keys, 16=values).
fn emit_map_proj(bump_alloc_idx: u32, field_offset: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=map(i64)
    // locals: 1=mhdr, 2=entries, 3=cap, 4=vhdr, 5=vdata, 6=vcap, 7=i, 8=out_len, 9=ep (all i32)
    a.i64_const(16);
    a.call(bump_alloc_idx);
    a.local_set(4); // vhdr

    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.local_get(4);
    a.i64_extend_i32_u();
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // entries
    a.local_get(1);
    a.i32_load(4);
    a.local_tee(6); // vcap = len
    a.i32_const(4);
    a.i32_lt_u();
    a.if_void();
    a.i32_const(4);
    a.local_set(6);
    a.end();
    a.local_get(6);
    a.i64_extend_i32_u();
    a.i64_const(3);
    a.i64_shl();
    a.call(bump_alloc_idx);
    a.local_set(5); // vdata

    a.local_get(4);
    a.local_get(5);
    a.i32_store(0);
    a.local_get(4);
    a.local_get(6);
    a.i32_store(8);

    a.local_get(1);
    a.i32_load(8);
    a.local_set(3); // cap
    a.i32_const(0);
    a.local_set(7); // i
    a.i32_const(0);
    a.local_set(8); // out_len

    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(3);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(7);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.local_tee(9); // ep
    a.i64_load(0);
    a.i64_const(1);
    a.i64_eq();
    a.if_void();
    a.local_get(5);
    a.local_get(8);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(9);
    a.i64_load(field_offset);
    a.i64_store(0);
    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.end();
    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.local_get(4);
    a.local_get(8);
    a.i32_store(4);
    a.local_get(4);
    a.i64_extend_i32_u();
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(s: i64, delim: i64) -> (vec: i64)`: split string `s` by `delim` into `Vec<str>`.
fn emit_str_split(bump_alloc_idx: u32, str_alloc_idx: u32, vec_push_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s(i64), 1=delim(i64)
    // locals: 2=vhdr, 3=sp, 4=slen, 5=dp, 6=dlen, 7=cur, 8=hit, 9=k, 10=part_len,
    //         11=part_p, 12=matched (all i32); 13=vhdr64(i64), 14=part64(i64)
    a.i64_const(16);
    a.call(bump_alloc_idx);
    a.local_tee(2);
    a.i64_extend_i32_u();
    a.local_set(13);

    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.local_get(13);
    a.ret();
    a.end();

    a.local_get(3);
    a.i32_load(0);
    a.local_set(4); // slen

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(5);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.local_set(6);
    a.else_();
    a.local_get(5);
    a.i32_load(0);
    a.local_set(6); // dlen
    a.end();

    // Empty delimiter: split into 1-byte strings
    a.local_get(6);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.local_set(7);
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.i32_const(1);
    a.call(str_alloc_idx);
    a.local_tee(14);
    a.i32_wrap_i64();
    a.local_get(3);
    a.local_get(7);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(13);
    a.local_get(14);
    a.call(vec_push_idx);
    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();
    a.local_get(13);
    a.ret();
    a.end();

    // Non-empty delimiter loop
    a.i32_const(0);
    a.local_set(7); // cur = 0
    a.block();
    a.loop_();
    // Search hit in [cur ..= slen - dlen]
    a.i32_const(0);
    a.local_set(12); // matched = 0
    a.local_get(7);
    a.local_set(8); // hit = cur
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(6);
    a.i32_add();
    a.local_get(4);
    a.i32_gt_u();
    a.br_if(1);
    // Compare dlen bytes at sp+4+hit vs dp+4
    a.i32_const(0);
    a.local_set(9); // k = 0
    a.i32_const(1);
    a.local_set(12); // assume match
    a.block();
    a.loop_();
    a.local_get(9);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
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
    a.local_set(12);
    a.br(2);
    a.end();
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.br(0);
    a.end();
    a.end();
    a.local_get(12);
    a.br_if(1); // found hit!
    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.br(0);
    a.end();
    a.end();

    a.local_get(12);
    a.i32_eqz();
    a.if_void();
    a.local_get(4);
    a.local_set(8); // hit = slen
    a.end();

    a.local_get(8);
    a.local_get(7);
    a.i32_sub();
    a.local_tee(10); // part_len = hit - cur
    a.call(str_alloc_idx);
    a.local_tee(14);
    a.i32_wrap_i64();
    a.local_set(11); // part_p

    a.i32_const(0);
    a.local_set(9);
    a.block();
    a.loop_();
    a.local_get(9);
    a.local_get(10);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(11);
    a.local_get(9);
    a.i32_add();
    a.local_get(3);
    a.local_get(7);
    a.i32_add();
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.br(0);
    a.end();
    a.end();

    a.local_get(13);
    a.local_get(14);
    a.call(vec_push_idx);

    a.local_get(12);
    a.i32_eqz();
    a.br_if(1); // done
    a.local_get(8);
    a.local_get(6);
    a.i32_add();
    a.local_set(7); // cur = hit + dlen
    a.br(0);
    a.end();
    a.end();

    a.local_get(13);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
        VAL_I32, VAL_I64, VAL_I64,
    ])
}

/// `(vec: i64) -> ()`: reverse elements of linear-memory Vec in place.
fn emit_vec_reverse() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=vec(i64); locals: 1=hdr, 2=data, 3=i, 4=j (i32); 5=tmp(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(0);
    a.local_set(2);
    a.local_get(1);
    a.i32_load(4);
    a.local_tee(4);
    a.i32_const(2);
    a.i32_lt_u();
    a.if_void();
    a.ret();
    a.end();
    a.i32_const(0);
    a.local_set(3);
    a.local_get(4);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(4);
    a.block();
    a.loop_();
    a.local_get(3);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(3);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.local_set(5);
    a.local_get(2);
    a.local_get(3);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(2);
    a.local_get(4);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.i64_store(0);
    a.local_get(2);
    a.local_get(4);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(5);
    a.i64_store(0);
    a.local_get(3);
    a.i32_const(1);
    a.i32_add();
    a.local_set(3);
    a.local_get(4);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(4);
    a.br(0);
    a.end();
    a.end();
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64])
}

/// `(vec: i64, needle: i64) -> i64`: linear scan for u64 or bitcast f64.
fn emit_vec_contains(is_f64: bool, _unused: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec, 1=needle; locals: 2=hdr, 3=data, 4=len, 5=i
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();
    a.local_get(2);
    a.i32_load(0);
    a.local_set(3);
    a.local_get(2);
    a.i32_load(4);
    a.local_set(4);
    a.i32_const(0);
    a.local_set(5);
    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    if is_f64 {
        a.f64_reinterpret_i64();
        a.local_get(1);
        a.f64_reinterpret_i64();
        a.f64_eq();
    } else {
        a.local_get(1);
        a.i64_eq();
    }
    a.if_void();
    a.i64_const(1);
    a.ret();
    a.end();
    a.local_get(5);
    a.i32_const(1);
    a.i32_add();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();
    a.i64_const(0);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// `(vec: i64, needle: i64) -> i64`: linear scan for `Vec<str>`.
fn emit_vec_contains_str(str_eq_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec, 1=needle; locals: 2=hdr, 3=data, 4=len, 5=i
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();
    a.local_get(2);
    a.i32_load(0);
    a.local_set(3);
    a.local_get(2);
    a.i32_load(4);
    a.local_set(4);
    a.i32_const(0);
    a.local_set(5);
    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.local_get(1);
    a.call(str_eq_idx);
    a.if_void();
    a.i64_const(1);
    a.ret();
    a.end();
    a.local_get(5);
    a.i32_const(1);
    a.i32_add();
    a.local_set(5);
    a.br(0);
    a.end();
    a.end();
    a.i64_const(0);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// `(vec: i64, sep: i64) -> i64`: join `Vec<str>` with separator `sep`.
fn emit_str_join(str_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec, 1=sep
    // locals: 2=vhdr, 3=vdata, 4=vlen, 5=sp, 6=slen, 8=i, 9=elem_p, 10=elem_len, 11=out_p, 12=pos, 13=k (i32); 7=total, 14=out64 (i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_load(0);
    a.local_set(3); // vdata
    a.local_get(2);
    a.i32_load(4);
    a.local_tee(4); // vlen
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(5);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.local_set(6);
    a.else_();
    a.local_get(5);
    a.i32_load(0);
    a.local_set(6); // slen
    a.end();

    // Pass 1: total = sum(elem_len) + (vlen - 1) * slen
    a.local_get(4);
    a.i32_const(1);
    a.i32_sub();
    a.i64_extend_i32_u();
    a.local_get(6);
    a.i64_extend_i32_u();
    a.i64_mul();
    a.local_set(7); // total
    a.i32_const(0);
    a.local_set(8); // i = 0
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
    a.local_get(8);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.i32_wrap_i64();
    a.local_tee(9);
    a.if_void();
    a.local_get(7);
    a.local_get(9);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.i64_add();
    a.local_set(7);
    a.end();
    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.br(0);
    a.end();
    a.end();

    a.local_get(7);
    a.trap_unless_u32();
    a.local_get(7);
    a.i32_wrap_i64();
    a.call(str_alloc_idx);
    a.local_tee(14);
    a.i32_wrap_i64();
    a.local_set(11); // out_p
    a.i32_const(0);
    a.local_set(12); // pos = 0

    // Pass 2: copy elements + separators
    a.i32_const(0);
    a.local_set(8);
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(4);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(3);
    a.local_get(8);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.i32_wrap_i64();
    a.local_tee(9);
    a.if_void();
    a.local_get(9);
    a.i32_load(0);
    a.local_set(10); // elem_len
    a.i32_const(0);
    a.local_set(13); // k = 0
    a.block();
    a.loop_();
    a.local_get(13);
    a.local_get(10);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(11);
    a.local_get(12);
    a.i32_add();
    a.local_get(9);
    a.local_get(13);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(12);
    a.i32_const(1);
    a.i32_add();
    a.local_set(12);
    a.local_get(13);
    a.i32_const(1);
    a.i32_add();
    a.local_set(13);
    a.br(0);
    a.end();
    a.end();
    a.end();

    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_get(4);
    a.i32_lt_u();
    a.if_void();
    a.i32_const(0);
    a.local_set(13);
    a.block();
    a.loop_();
    a.local_get(13);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(11);
    a.local_get(12);
    a.i32_add();
    a.local_get(5);
    a.local_get(13);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_store8(4);
    a.local_get(12);
    a.i32_const(1);
    a.i32_add();
    a.local_set(12);
    a.local_get(13);
    a.i32_const(1);
    a.i32_add();
    a.local_set(13);
    a.br(0);
    a.end();
    a.end();
    a.end();

    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.br(0);
    a.end();
    a.end();

    a.local_get(14);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
        VAL_I32, VAL_I32, VAL_I64,
    ])
}

/// `(s: i64) -> i64`: ASCII lowercase or uppercase copy.
fn emit_str_to_case(str_alloc_idx: u32, to_upper: bool) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=s; locals: 1=sp, 2=len, 3=out_p, 4=i, 5=ch (i32); 6=out64(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(0);
    a.local_tee(2);
    a.call(str_alloc_idx);
    a.local_tee(6);
    a.i32_wrap_i64();
    a.local_set(3);
    a.i32_const(0);
    a.local_set(4);
    let (lo, hi, delta) = if to_upper {
        (97, 122, -32)
    } else {
        (65, 90, 32)
    };
    a.block();
    a.loop_();
    a.local_get(4);
    a.local_get(2);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(4);
    a.i32_add();
    a.i32_load8_u(4);
    a.local_tee(5);
    a.i32_const(lo);
    a.i32_ge_u();
    a.local_get(5);
    a.i32_const(hi);
    a.i32_le_u();
    a.i32_and();
    a.if_void();
    a.local_get(5);
    a.i32_const(delta);
    a.i32_add();
    a.local_set(5);
    a.end();
    a.local_get(3);
    a.local_get(4);
    a.i32_add();
    a.local_get(5);
    a.i32_store8(4);
    a.local_get(4);
    a.i32_const(1);
    a.i32_add();
    a.local_set(4);
    a.br(0);
    a.end();
    a.end();
    a.local_get(6);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64])
}

/// WASI preview1 (`args_sizes_get` = func 1): `() -> argc (i64)` using low scratch `0..8`.
fn emit_wasi_argc() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.i32_const(0);
    a.i32_const(4);
    a.call(1);
    a.drop_();
    a.i32_const(0);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.finish(&[])
}

/// WASI preview1 (`args_sizes_get` = func 1, `args_get` = func 2): `(idx: i64) -> str (i64)`.
fn emit_wasi_arg(bump_alloc_idx: u32, str_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=idx(i64)
    // locals: 1=argc(i32), 2=buf_sz(i32), 3=argv(i32), 4=buf(i32), 5=cstr(i32),
    //         6=len(i32), 7=out_p(i32), 8=i(i32), 9=out64(i64)
    a.i32_const(0);
    a.i32_const(4);
    a.call(1); // args_sizes_get(0, 4)
    a.drop_();
    a.i32_const(0);
    a.i32_load(0);
    a.local_set(1); // argc
    a.i32_const(4);
    a.i32_load(0);
    a.local_set(2); // buf_sz

    // If idx >= argc (unsigned), return empty string ""
    a.local_get(0);
    a.local_get(1);
    a.i64_extend_i32_u();
    a.i64_ge_u();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();

    // Allocate argv (argc * 4) and argv_buf (buf_sz)
    a.local_get(1);
    a.i64_extend_i32_u();
    a.i64_const(2);
    a.i64_shl();
    a.call(bump_alloc_idx);
    a.local_set(3);
    a.local_get(2);
    a.i64_extend_i32_u();
    a.call(bump_alloc_idx);
    a.local_set(4);

    a.local_get(3);
    a.local_get(4);
    a.call(2); // args_get(argv, buf)
    a.drop_();

    // cstr = i32.load(argv + (idx as i32) * 4)
    a.local_get(3);
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_const(2);
    a.i32_shl();
    a.i32_add();
    a.i32_load(0);
    a.local_set(5);

    // len = strlen(cstr)
    a.i32_const(0);
    a.local_set(6);
    a.block();
    a.loop_();
    a.local_get(5);
    a.local_get(6);
    a.i32_add();
    a.i32_load8_u(0);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(6);
    a.i32_const(1);
    a.i32_add();
    a.local_set(6);
    a.br(0);
    a.end();
    a.end();

    a.local_get(6);
    a.call(str_alloc_idx);
    a.local_tee(9);
    a.i32_wrap_i64();
    a.local_set(7);

    // Copy len bytes into Axiom string [len: i32, bytes..., 0]
    a.i32_const(0);
    a.local_set(8);
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(7);
    a.local_get(8);
    a.i32_add();
    a.local_get(5);
    a.local_get(8);
    a.i32_add();
    a.i32_load8_u(0);
    a.i32_store8(4);
    a.local_get(8);
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    a.br(0);
    a.end();
    a.end();

    a.local_get(9);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64,
    ])
}

/// WASI preview1 (`clock_time_get` = func 3): monotonic clock nanoseconds `() -> i64`.
fn emit_wasi_clock_ns() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.i32_const(1); // CLOCKID_MONOTONIC
    a.i64_const(0); // precision
    a.i32_const(0); // out ptr (0..8)
    a.call(3);
    a.drop_();
    a.i32_const(0);
    a.i64_load(0);
    a.finish(&[])
}

/// `(vec: i64, start: i64, end: i64) -> new_vec (i64)`: slices `[start..end)` into a fresh AxVec.
fn emit_vec_slice(bump_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec, 1=start, 2=end
    // locals: 3=vp(i32), 4=vlen(i32), 5=s(i32), 6=e(i32), 7=cnt(i32), 8=nv(i32), 9=ndata(i32), 10=sdata(i32), 11=i(i32)
    a.i64_const(16);
    a.call(bump_alloc_idx);
    a.local_set(8); // nv
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.local_get(8);
    a.i32_const(0);
    a.i32_store(0);
    a.local_get(8);
    a.i32_const(0);
    a.i32_store(4);
    a.local_get(8);
    a.i32_const(0);
    a.i32_store(8);
    a.local_get(8);
    a.i64_extend_i32_u();
    a.ret();
    a.end();

    a.local_get(3);
    a.i32_load(4);
    a.local_set(4); // vlen
    a.local_get(1);
    a.local_get(4);
    a.i64_extend_i32_u();
    a.i64_ge_u();
    a.local_get(1);
    a.local_get(2);
    a.i64_ge_u();
    a.i32_or();
    a.if_void();
    a.local_get(8);
    a.i32_const(0);
    a.i32_store(0);
    a.local_get(8);
    a.i32_const(0);
    a.i32_store(4);
    a.local_get(8);
    a.i32_const(0);
    a.i32_store(8);
    a.local_get(8);
    a.i64_extend_i32_u();
    a.ret();
    a.end();

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_set(5); // s
    a.local_get(2);
    a.local_get(4);
    a.i64_extend_i32_u();
    a.i64_gt_u();
    a.if_void();
    a.local_get(4);
    a.local_set(6);
    a.else_();
    a.local_get(2);
    a.i32_wrap_i64();
    a.local_set(6);
    a.end();

    a.local_get(6);
    a.local_get(5);
    a.i32_sub();
    a.local_tee(7); // cnt
    a.i64_extend_i32_u();
    a.i64_const(3);
    a.i64_shl();
    a.call(bump_alloc_idx);
    a.local_set(9); // ndata
    a.local_get(3);
    a.i32_load(0);
    a.local_set(10); // sdata

    a.i32_const(0);
    a.local_set(11);
    a.block();
    a.loop_();
    a.local_get(11);
    a.local_get(7);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(9);
    a.local_get(11);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(10);
    a.local_get(5);
    a.local_get(11);
    a.i32_add();
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.i64_load(0);
    a.i64_store(0);
    a.local_get(11);
    a.i32_const(1);
    a.i32_add();
    a.local_set(11);
    a.br(0);
    a.end();
    a.end();

    a.local_get(8);
    a.local_get(9);
    a.i32_store(0);
    a.local_get(8);
    a.local_get(7);
    a.i32_store(4);
    a.local_get(8);
    a.local_get(7);
    a.i32_store(8);
    a.local_get(8);
    a.i64_extend_i32_u();
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(map: i64) -> ()`: clears len and all entry states in a WASM linear-memory Map/SMap.
fn emit_map_clear() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=m; locals: 1=mp(i32), 2=entries(i32), 3=cap(i32), 4=i(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // entries
    a.local_get(1);
    a.i32_load(8);
    a.local_set(3); // cap
    a.local_get(1);
    a.i32_const(0);
    a.i32_store(4); // len = 0
    a.i32_const(0);
    a.local_set(4);
    a.block();
    a.loop_();
    a.local_get(4);
    a.local_get(3);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(2);
    a.local_get(4);
    a.i32_const(24);
    a.i32_mul();
    a.i32_add();
    a.i32_const(0);
    a.i32_store(0); // state = EMPTY (0)
    a.local_get(4);
    a.i32_const(1);
    a.i32_add();
    a.local_set(4);
    a.br(0);
    a.end();
    a.end();
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32])
}

/// WASI preview1 (`clock_time_get` = func 3): monotonic clock milliseconds `() -> i64`.
fn emit_wasi_clock_ms() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.i32_const(1);
    a.i64_const(0);
    a.i32_const(0);
    a.call(3);
    a.drop_();
    a.i32_const(0);
    a.i64_load(0);
    a.i64_const(1_000_000);
    a.i64_div_u();
    a.finish(&[])
}

/// WASI preview1 (`random_get` = func 4): 64-bit random integer `() -> i64`.
fn emit_wasi_rand_u64() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.i32_const(0); // buf = 0..8
    a.i32_const(8); // buf_len = 8
    a.call(4);
    a.drop_();
    a.i32_const(0);
    a.i64_load(0);
    a.finish(&[])
}

/// WASI preview1 (`environ_sizes_get` = func 5, `environ_get` = func 6): `(name: i64) -> str (i64)`.
fn emit_wasi_env(bump_alloc_idx: u32, str_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=name(i64)
    // locals: 1=kp(i32), 2=klen(i32), 3=cnt(i32), 4=buf_sz(i32), 5=ptrs(i32), 6=buf(i32),
    //         7=i(i32), 8=cstr(i32), 9=j(i32), 10=ok(i32), 11=vlen(i32), 12=out_p(i32), 13=out64(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // klen

    a.i32_const(0);
    a.i32_const(4);
    a.call(5); // environ_sizes_get(0, 4)
    a.drop_();
    a.i32_const(0);
    a.i32_load(0);
    a.local_tee(3); // cnt
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();
    a.i32_const(4);
    a.i32_load(0);
    a.local_set(4); // buf_sz

    a.local_get(3);
    a.i64_extend_i32_u();
    a.i64_const(2);
    a.i64_shl();
    a.call(bump_alloc_idx);
    a.local_set(5); // ptrs
    a.local_get(4);
    a.i64_extend_i32_u();
    a.call(bump_alloc_idx);
    a.local_set(6); // buf
    a.local_get(5);
    a.local_get(6);
    a.call(6); // environ_get(ptrs, buf)
    a.drop_();

    a.i32_const(0);
    a.local_set(7); // i = 0
    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(3);
    a.i32_ge_u();
    a.br_if(1);

    a.local_get(5);
    a.local_get(7);
    a.i32_const(2);
    a.i32_shl();
    a.i32_add();
    a.i32_load(0);
    a.local_set(8); // cstr

    a.i32_const(1);
    a.local_set(10); // ok = 1
    a.i32_const(0);
    a.local_set(9); // j = 0
    a.block();
    a.loop_();
    a.local_get(9);
    a.local_get(2);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(8);
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(0);
    a.local_get(1);
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(4);
    a.i32_ne();
    a.if_void();
    a.i32_const(0);
    a.local_set(10);
    a.br(2);
    a.end();
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.br(0);
    a.end();
    a.end();

    // Verify cstr[klen] == '=' (61)
    a.local_get(10);
    a.local_get(8);
    a.local_get(2);
    a.i32_add();
    a.i32_load8_u(0);
    a.i32_const(61);
    a.i32_eq();
    a.i32_and();
    a.if_void();
    // cstr += klen + 1
    a.local_get(8);
    a.local_get(2);
    a.i32_add();
    a.i32_const(1);
    a.i32_add();
    a.local_set(8);
    // vlen = strlen(cstr)
    a.i32_const(0);
    a.local_set(11);
    a.block();
    a.loop_();
    a.local_get(8);
    a.local_get(11);
    a.i32_add();
    a.i32_load8_u(0);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(11);
    a.i32_const(1);
    a.i32_add();
    a.local_set(11);
    a.br(0);
    a.end();
    a.end();
    a.local_get(11);
    a.call(str_alloc_idx);
    a.local_tee(13);
    a.i32_wrap_i64();
    a.local_set(12);
    a.i32_const(0);
    a.local_set(9);
    a.block();
    a.loop_();
    a.local_get(9);
    a.local_get(11);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(12);
    a.local_get(9);
    a.i32_add();
    a.local_get(8);
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(0);
    a.i32_store8(4);
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.br(0);
    a.end();
    a.end();
    a.local_get(13);
    a.ret();
    a.end();

    a.local_get(7);
    a.i32_const(1);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.i32_const(0);
    a.call(str_alloc_idx);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
        VAL_I32, VAL_I32, VAL_I64,
    ])
}

/// WASI preview1 (`proc_exit` = func 7): `(code: i64) -> ()`.
fn emit_wasi_exit() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.local_get(0);
    a.i32_wrap_i64();
    a.call(7);
    a.finish(&[])
}

/// WASI preview1 (`path_open`=8, `fd_read`=9, `fd_close`=10): read file from preopen fd 3 -> `str`.
fn emit_wasi_fs_read(
    bump_alloc_idx: u32,
    str_alloc_idx: u32,
    strbuf_with_cap_idx: u32,
    strbuf_reserve_idx: u32,
) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=path(i64)
    // locals: 1=pp(i32), 2=plen(i32), 3=fd(i32), 4=sb(i32), 5=chunk(i32), 6=nread(i32),
    //         7=cur_len(i32), 8=sb_data(i32), 9=i(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(0);
    a.local_set(2); // plen

    // path_open(dirfd=3, dirflags=0, path=pp+4, plen, oflags=0, rights_base=0x02(FD_READ), rights_inh=0, fdflags=0, out_fd_ptr=12)
    a.i32_const(3);
    a.i32_const(0);
    a.local_get(1);
    a.i32_const(4);
    a.i32_add();
    a.local_get(2);
    a.i32_const(0);
    a.i64_const(2); // RIGHT_FD_READ
    a.i64_const(0);
    a.i32_const(0);
    a.i32_const(12);
    a.call(8);
    a.if_void(); // errno != 0 -> ""
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();

    a.i32_const(12);
    a.i32_load(0);
    a.local_set(3); // fd

    a.i64_const(4096);
    a.call(strbuf_with_cap_idx);
    a.i32_wrap_i64();
    a.local_set(4); // sb (header: [data: i32, len: i32, cap: i32]; data is Axiom str [str_len, bytes..., 0])

    a.i64_const(4096);
    a.call(bump_alloc_idx);
    a.local_set(5); // chunk

    a.block();
    a.loop_();
    // iovec[0] at 0..8 = { chunk, 4096 }
    a.i32_const(0);
    a.local_get(5);
    a.i32_store(0);
    a.i32_const(4);
    a.i32_const(4096);
    a.i32_store(0);
    // fd_read(fd, 0, 1, 16)
    a.local_get(3);
    a.i32_const(0);
    a.i32_const(1);
    a.i32_const(16);
    a.call(9);
    a.br_if(1); // errno != 0 -> stop
    a.i32_const(16);
    a.i32_load(0);
    a.local_tee(6); // nread
    a.i32_eqz();
    a.br_if(1);

    // Reserve space in sb: cur_len + nread
    a.local_get(4);
    a.i32_load(4);
    a.local_set(7); // cur_len
    a.local_get(4);
    emit_strbuf_need(&mut a, 7, 6);
    a.call(strbuf_reserve_idx);
    a.local_get(4);
    a.i32_load(0);
    a.local_set(8); // sb_data ([str_len, bytes...])

    a.i32_const(0);
    a.local_set(9);
    a.block();
    a.loop_();
    a.local_get(9);
    a.local_get(6);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(8);
    a.local_get(7);
    a.i32_add();
    a.local_get(9);
    a.i32_add();
    a.local_get(5);
    a.local_get(9);
    a.i32_add();
    a.i32_load8_u(0);
    a.i32_store8(4);
    a.local_get(9);
    a.i32_const(1);
    a.i32_add();
    a.local_set(9);
    a.br(0);
    a.end();
    a.end();

    // Update len & NUL
    a.local_get(7);
    a.local_get(6);
    a.i32_add();
    a.local_set(7);
    a.local_get(4);
    a.local_get(7);
    a.i32_store(4);
    a.local_get(8);
    a.local_get(7);
    a.i32_store(0);
    a.local_get(8);
    a.local_get(7);
    a.i32_add();
    a.i32_const(0);
    a.i32_store8(4);
    a.br(0);
    a.end();
    a.end();

    a.local_get(3);
    a.call(10); // fd_close(fd)
    a.drop_();

    a.local_get(4);
    a.i32_load(0); // sb.data IS an Axiom str handle!
    a.i64_extend_i32_u();
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// WASI preview1 (`path_open`=8, `fd_write`=0, `fd_close`=10): write `content` to `path` under fd 3 -> `1/0`.
fn emit_wasi_fs_write() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=path(i64), 1=content(i64)
    // locals: 2=pp(i32), 3=plen(i32), 4=cp(i32), 5=clen(i32), 6=fd(i32), 7=off(i32), 8=nw(i32), 9=ok(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();
    a.local_get(2);
    a.i32_load(0);
    a.local_set(3); // plen

    a.local_get(1);
    a.i32_wrap_i64();
    a.local_tee(4);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.local_set(5);
    a.else_();
    a.local_get(4);
    a.i32_load(0);
    a.local_set(5);
    a.end();

    // path_open(dirfd=3, dirflags=0, path=pp+4, plen, oflags=9 (CREAT|TRUNC), rights_base=0x40(FD_WRITE), rights_inh=0, fdflags=0, out_fd_ptr=12)
    a.i32_const(3);
    a.i32_const(0);
    a.local_get(2);
    a.i32_const(4);
    a.i32_add();
    a.local_get(3);
    a.i32_const(9); // OFLAGS_CREAT(1) | OFLAGS_TRUNC(8)
    a.i64_const(64); // RIGHT_FD_WRITE (1 << 6)
    a.i64_const(0);
    a.i32_const(0);
    a.i32_const(12);
    a.call(8);
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();

    a.i32_const(12);
    a.i32_load(0);
    a.local_set(6); // fd
    a.i32_const(1);
    a.local_set(9); // ok = 1
    a.i32_const(0);
    a.local_set(7); // off = 0

    a.block();
    a.loop_();
    a.local_get(7);
    a.local_get(5);
    a.i32_ge_u();
    a.br_if(1);
    a.i32_const(0);
    a.local_get(4);
    a.i32_const(4);
    a.i32_add();
    a.local_get(7);
    a.i32_add();
    a.i32_store(0);
    a.i32_const(4);
    a.local_get(5);
    a.local_get(7);
    a.i32_sub();
    a.i32_store(0);
    a.local_get(6);
    a.i32_const(0);
    a.i32_const(1);
    a.i32_const(16);
    a.call(0); // fd_write
    a.if_void();
    a.i32_const(0);
    a.local_set(9);
    a.br(2);
    a.end();
    a.i32_const(16);
    a.i32_load(0);
    a.local_tee(8);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(7);
    a.local_get(8);
    a.i32_add();
    a.local_set(7);
    a.br(0);
    a.end();
    a.end();

    a.local_get(6);
    a.call(10); // fd_close
    a.drop_();

    a.local_get(9);
    a.i64_extend_i32_u();
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}
