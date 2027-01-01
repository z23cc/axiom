//! WebAssembly 1.0 linear-memory runtime helper library for dynamic `Map`, `SMap`,
//! and rich `Str` operations (`contains`, `to_u64`, `trim`, `replace`, `eq_slice`, `slice_eq`).
//!
//! Helpers are registered lazily by `emit_wasm_body_from_full_ssa` and emitted as internal
//! (non-exported) WASM functions appended after user functions so call sites stay compact.

use super::print::{LIMBS_SLOT, LINE_SLOT};
use super::{
    IMPORT_CLOCK_NOW, IMPORT_CONSOLE_STR, VAL_F64, VAL_I32, VAL_I64, WasmMemPool, WasmSignature,
    type_index, write_i64_sleb, write_u32_leb,
};
use crate::ast::BinOp;
use sort::SortKey;
use std::collections::BTreeMap;

mod map;
pub(super) mod memory;
pub(super) mod sort;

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
    Alloc,
    AllocZero,
    Carve,
    Free,
    FreeLarge,
    CopyWords,
    ScopeEnter,
    ScopeExit,
    CallAlloc,
    StackGrow,
    FromHost,
    HostAlloc,
    HostStrAlloc,
    /// A call of the import with this index.
    RpcCall(u32),
    ClockNow,
    ConsoleStr,
    VecNew,
    VecZeroed,
    VecU8Zeroed,
    VecWithCap,
    VecU8WithCap,
    VecGrow,
    VecU8Grow,
    VecReserveWords,
    VecWidePush,
    VecWideAt,
    Retain,
    Last,
    VecDrop,
    StrBufDrop,
    VecPush,
    VecSort(SortKey),
    SortRange(SortKey),
    VecReverse,
    VecSlice,
    VecContains,
    VecContainsF64,
    VecContainsStr,
    VecSumSimd,
    VecSumF64Simd,
    PrintBegin,
    PrintEnd,
    WasiPrintEnd,
    WasiArgc,
    WasiArg,
    WasiClockNs,
    WasiClockMs,
    WasiRandU64,
    WasiEnv,
    WasiExit,
    WasiFsRead,
    /// A `Vec<str>` with the text, or an empty one for 0.
    FoundText,
    /// The text, or an empty one for 0.
    FoundOrEmpty,
    WasiFsWrite,
    StrAlloc,
    StrCopy,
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
    MapFind,
    MapGrow,
    MapSet,
    MapAt,
    MapRemove,
    MapClear,
    MapKeys,
    MapValues,
    MapDrop,
    SMapFind,
    SMapSet,
    SMapAt,
    SMapRemove,
    SMapClear,
    SMapKeys,
    SMapDrop,
}

impl RtHelper {
    fn signature(self, rpc: &BTreeMap<u32, WasmSignature>) -> WasmSignature {
        match self {
            RtHelper::Alloc | RtHelper::AllocZero => (vec![VAL_I64, VAL_I32], vec![VAL_I32]),
            RtHelper::Carve | RtHelper::HostAlloc | RtHelper::StackGrow => {
                (vec![VAL_I32], vec![VAL_I32])
            }
            RtHelper::CallAlloc => (vec![VAL_I64], vec![VAL_I32]),
            RtHelper::Free | RtHelper::FreeLarge | RtHelper::VecGrow | RtHelper::VecU8Grow => {
                (vec![VAL_I32], vec![])
            }
            RtHelper::CopyWords => (vec![VAL_I32, VAL_I32, VAL_I32], vec![]),
            RtHelper::ScopeEnter | RtHelper::ScopeExit | RtHelper::FromHost => (vec![], vec![]),
            RtHelper::RpcCall(import) => rpc[&import].clone(),
            RtHelper::ClockNow | RtHelper::VecNew => (vec![], vec![VAL_I64]),
            RtHelper::ConsoleStr => (vec![VAL_I32, VAL_I32], vec![]),
            RtHelper::Retain
            | RtHelper::VecDrop
            | RtHelper::StrBufDrop
            | RtHelper::MapDrop
            | RtHelper::SMapDrop
            | RtHelper::SMapClear => (vec![VAL_I64], vec![]),
            RtHelper::VecZeroed
            | RtHelper::VecU8Zeroed
            | RtHelper::VecWithCap
            | RtHelper::VecU8WithCap => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::VecPush => (vec![VAL_I64, VAL_I64], vec![]),
            RtHelper::VecSort(_) | RtHelper::VecReverse | RtHelper::MapClear => {
                (vec![VAL_I64], vec![])
            }
            RtHelper::SortRange(_) => (vec![VAL_I32, VAL_I32], vec![]),
            RtHelper::VecReserveWords => (vec![VAL_I32, VAL_I64], vec![]),
            RtHelper::VecWidePush => (vec![VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::VecWideAt | RtHelper::VecSlice => {
                (vec![VAL_I64, VAL_I64, VAL_I64], vec![VAL_I64])
            }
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
            RtHelper::VecSumSimd | RtHelper::Last => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::VecSumF64Simd => (vec![VAL_I64], vec![VAL_F64]),
            RtHelper::PrintEnd | RtHelper::WasiPrintEnd => (vec![VAL_I64], vec![]),
            RtHelper::PrintBegin
            | RtHelper::WasiArgc
            | RtHelper::WasiClockNs
            | RtHelper::WasiClockMs
            | RtHelper::WasiRandU64 => (vec![], vec![VAL_I64]),
            RtHelper::WasiArg
            | RtHelper::WasiEnv
            | RtHelper::WasiFsRead
            | RtHelper::FoundText
            | RtHelper::FoundOrEmpty => (vec![VAL_I64], vec![VAL_I64]),
            RtHelper::WasiExit => (vec![VAL_I64], vec![]),
            RtHelper::WasiFsWrite => (vec![VAL_I64, VAL_I64], vec![VAL_I64]),
            RtHelper::StrAlloc | RtHelper::HostStrAlloc => (vec![VAL_I32], vec![VAL_I64]),
            RtHelper::StrCopy => (vec![VAL_I64, VAL_I32], vec![VAL_I64]),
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
            RtHelper::MapFind | RtHelper::SMapFind => {
                (vec![VAL_I64, VAL_I64, VAL_I32], vec![VAL_I32])
            }
            RtHelper::MapGrow => (vec![VAL_I32], vec![]),
            RtHelper::MapKeys | RtHelper::SMapKeys | RtHelper::MapValues => {
                (vec![VAL_I64], vec![VAL_I64])
            }
            RtHelper::MapSet | RtHelper::SMapSet => (vec![VAL_I64, VAL_I64, VAL_I64], vec![]),
            RtHelper::MapAt | RtHelper::SMapAt | RtHelper::SMapRemove => {
                (vec![VAL_I64, VAL_I64], vec![VAL_I64])
            }
            RtHelper::MapRemove => (vec![VAL_I64, VAL_I64], vec![VAL_I32]),
        }
    }

    /// The helpers that the body of this one calls.
    fn calls(self) -> &'static [RtHelper] {
        use RtHelper::*;
        match self {
            Alloc => &[Carve],
            AllocZero | ScopeEnter | CallAlloc | StackGrow => &[Alloc],
            StrAlloc | StrTrim => &[Alloc],
            StrReplace => &[Alloc, StrCopy],
            VecZeroed | VecU8Zeroed => &[AllocZero],
            VecNew | VecWithCap | VecU8WithCap | StrBufWithCap => &[Alloc],
            VecSlice => &[VecWithCap, CopyWords],
            Free => &[FreeLarge],
            ScopeExit | VecDrop | StrBufDrop | MapDrop | SMapDrop | SMapClear => &[Free],
            FromHost => &[ScopeExit],
            HostAlloc => &[FromHost, Alloc],
            HostStrAlloc => &[FromHost, StrAlloc],
            StrCopy => &[Alloc, CopyWords],
            VecWidePush => &[VecReserveWords],
            VecGrow | VecU8Grow | VecReserveWords | StrBufReserve => &[Alloc, CopyWords, Free],
            VecPush => &[VecGrow],
            VecSort(SortKey::U64) => &[SortRange(SortKey::U64)],
            VecSort(SortKey::I64) => &[SortRange(SortKey::I64)],
            VecSort(SortKey::F64) => &[SortRange(SortKey::F64)],
            VecSort(SortKey::Str) => &[SortRange(SortKey::Str)],
            SortRange(SortKey::Str) => &[StrGtI32],
            VecContainsStr => &[StrEqI32],
            StrJoin | StrToLower | StrToUpper => &[StrAlloc],
            StrSplit => &[VecNew, StrAlloc, VecPush],
            FoundText => &[VecNew, VecPush],
            FoundOrEmpty => &[StrAlloc],
            StrBufNew => &[StrBufWithCap],
            StrBufPushByte | StrBufPushStr | StrBufPushSlice => &[StrBufReserve],
            StrBufPushU64 => &[StrBufReserve, StrBufPushByte],
            PrintBegin => &[StrBufNew, VecNew],
            PrintEnd => &[ConsoleStr],
            WasiPrintEnd => &[StrBufPushByte],
            WasiArg | WasiEnv => &[Alloc, StrAlloc, Free],
            WasiFsRead => &[Alloc, StrBufWithCap, StrBufReserve, Free],
            MapNew => &[Alloc, AllocZero],
            MapGrow => &[Alloc, AllocZero, Free],
            MapSet => &[MapFind, MapGrow],
            MapAt | MapRemove => &[MapFind],
            MapKeys | MapValues => &[VecWithCap],
            SMapFind => &[StrHashI32, StrEqI32],
            SMapSet => &[SMapFind, MapGrow, StrCopy],
            SMapAt => &[SMapFind],
            SMapRemove => &[SMapFind, Free],
            SMapKeys => &[VecWithCap, StrCopy],
            _ => &[],
        }
    }
}

pub(super) struct WasmRtHelpers {
    base_fn_idx: u32,
    /// The signature of each import that calls an endpoint, by its index.
    rpc: BTreeMap<u32, WasmSignature>,
    indices: BTreeMap<RtHelper, u32>,
    order: Vec<RtHelper>,
}

impl WasmRtHelpers {
    pub(super) fn uses_env(&self) -> bool {
        self.indices.contains_key(&RtHelper::ClockNow)
            || self.indices.contains_key(&RtHelper::ConsoleStr)
    }

    pub(super) fn new(base_fn_idx: u32, rpc: BTreeMap<u32, WasmSignature>) -> Self {
        Self {
            base_fn_idx,
            rpc,
            indices: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    pub(super) fn require(&mut self, helper: RtHelper, mem_pool: &mut WasmMemPool) -> u32 {
        if let Some(&idx) = self.indices.get(&helper) {
            return idx;
        }
        // Register dependencies first (strictly acyclic DAG).
        for &needed in helper.calls() {
            self.require(needed, mem_pool);
        }
        mem_pool.uses_heap |= helper == RtHelper::Carve;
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
        Some(self.without_needs(helper))
    }

    /// The function that calls the import `clock_now`.
    pub(super) fn clock_now(&mut self) -> u32 {
        self.without_needs(RtHelper::ClockNow)
    }

    fn without_needs(&mut self, helper: RtHelper) -> u32 {
        let known = self.indices.get(&helper).copied();
        known.unwrap_or_else(|| self.register(helper))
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

    /// Emit all required helper signatures + code bodies into the module tables. A program with a
    /// heap must have `FromHost`, because every call to the host uses it.
    pub(super) fn emit_into(
        &self,
        types: &mut Vec<WasmSignature>,
        fn_type_indices: &mut Vec<u32>,
        code_bodies: &mut Vec<Vec<u8>>,
    ) {
        for &h in &self.order {
            fn_type_indices.push(type_index(types, h.signature(&self.rpc)));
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
            RtHelper::Alloc => memory::emit_alloc(self.idx(RtHelper::Carve)),
            RtHelper::AllocZero => memory::emit_alloc_zero(self.idx(RtHelper::Alloc)),
            RtHelper::Carve => memory::emit_carve(),
            RtHelper::Free => memory::emit_free(self.idx(RtHelper::FreeLarge)),
            RtHelper::FreeLarge => memory::emit_free_large(),
            RtHelper::CopyWords => memory::emit_copy_words(),
            RtHelper::ScopeEnter => memory::emit_scope_enter(self.idx(RtHelper::Alloc)),
            RtHelper::ScopeExit => memory::emit_scope_exit(self.idx(RtHelper::Free)),
            RtHelper::CallAlloc => memory::emit_call_alloc(self.idx(RtHelper::Alloc)),
            RtHelper::StackGrow => memory::emit_stack_grow(self.idx(RtHelper::Alloc)),
            RtHelper::FromHost => memory::emit_from_host(self.idx(RtHelper::ScopeExit)),
            RtHelper::HostAlloc => {
                emit_host_alloc(self.idx(RtHelper::FromHost), self.idx(RtHelper::Alloc))
            }
            RtHelper::HostStrAlloc => {
                emit_host_str_alloc(self.idx(RtHelper::FromHost), self.idx(RtHelper::StrAlloc))
            }
            RtHelper::RpcCall(import) => self.host_call(import, helper),
            RtHelper::ClockNow => self.host_call(IMPORT_CLOCK_NOW, helper),
            RtHelper::ConsoleStr => self.host_call(IMPORT_CONSOLE_STR, helper),
            RtHelper::VecNew => emit_vec_new(self.idx(RtHelper::Alloc)),
            RtHelper::VecWithCap => emit_vec_with_cap(self.idx(RtHelper::Alloc), false, false),
            RtHelper::VecZeroed => emit_vec_with_cap(self.idx(RtHelper::AllocZero), false, true),
            RtHelper::VecU8WithCap => emit_vec_with_cap(self.idx(RtHelper::Alloc), true, false),
            RtHelper::VecU8Zeroed => emit_vec_with_cap(self.idx(RtHelper::AllocZero), true, true),
            RtHelper::VecGrow | RtHelper::VecU8Grow => emit_vec_grow(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::CopyWords),
                self.idx(RtHelper::Free),
                helper == RtHelper::VecU8Grow,
            ),
            RtHelper::VecReserveWords => emit_vec_reserve_words(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::CopyWords),
                self.idx(RtHelper::Free),
            ),
            RtHelper::VecWideAt => emit_vec_wide_at(),
            RtHelper::VecWidePush => emit_vec_wide_push(self.idx(RtHelper::VecReserveWords)),
            RtHelper::Retain => memory::emit_retain(),
            RtHelper::Last => memory::emit_last(),
            RtHelper::VecDrop => memory::emit_drop(self.idx(RtHelper::Free), VEC_DATA),
            RtHelper::StrBufDrop => memory::emit_drop(self.idx(RtHelper::Free), 0),
            RtHelper::VecPush => emit_vec_push(self.idx(RtHelper::VecGrow)),
            RtHelper::VecSort(key) => sort::emit_vec_sort(self.idx(RtHelper::SortRange(key))),
            RtHelper::SortRange(key) => {
                let compare = match key {
                    SortKey::U64 => sort::Compare::U64,
                    SortKey::I64 => sort::Compare::I64,
                    SortKey::F64 => sort::Compare::F64,
                    SortKey::Str => sort::Compare::Str(self.idx(RtHelper::StrGtI32)),
                };
                sort::emit_sort_range(compare, self.idx(helper))
            }
            RtHelper::VecReverse => emit_vec_reverse(),
            RtHelper::VecSlice => emit_vec_slice(
                self.idx(RtHelper::VecWithCap),
                self.idx(RtHelper::CopyWords),
            ),
            RtHelper::VecContains => emit_vec_contains(false, 0),
            RtHelper::VecContainsF64 => emit_vec_contains(true, 0),
            RtHelper::VecContainsStr => emit_vec_contains_str(self.idx(RtHelper::StrEqI32)),
            RtHelper::VecSumSimd => emit_vec_sum_simd(),
            RtHelper::VecSumF64Simd => emit_vec_sum_f64_simd(),
            RtHelper::PrintBegin => {
                emit_print_begin(self.idx(RtHelper::StrBufNew), self.idx(RtHelper::VecNew))
            }
            RtHelper::PrintEnd => emit_print_end(self.idx(RtHelper::ConsoleStr)),
            RtHelper::WasiPrintEnd => emit_wasi_print_end(self.idx(RtHelper::StrBufPushByte)),
            RtHelper::WasiArgc => emit_wasi_argc(),
            RtHelper::WasiArg => emit_wasi_arg(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::StrAlloc),
                self.idx(RtHelper::Free),
            ),
            RtHelper::WasiClockNs => emit_wasi_clock_ns(),
            RtHelper::WasiClockMs => emit_wasi_clock_ms(),
            RtHelper::WasiRandU64 => emit_wasi_rand_u64(),
            RtHelper::WasiEnv => emit_wasi_env(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::StrAlloc),
                self.idx(RtHelper::Free),
            ),
            RtHelper::FoundText => {
                emit_found_text(self.idx(RtHelper::VecNew), self.idx(RtHelper::VecPush))
            }
            RtHelper::FoundOrEmpty => emit_found_or_empty(self.idx(RtHelper::StrAlloc)),
            RtHelper::WasiExit => emit_wasi_exit(),
            RtHelper::WasiFsRead => emit_wasi_fs_read(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::StrBufWithCap),
                self.idx(RtHelper::StrBufReserve),
                self.idx(RtHelper::Free),
            ),
            RtHelper::WasiFsWrite => emit_wasi_fs_write(),
            RtHelper::StrAlloc => emit_str_alloc(self.idx(RtHelper::Alloc)),
            RtHelper::StrPtr => emit_str_ptr(),
            RtHelper::StrByteLen => emit_str_byte_len(),
            RtHelper::StrEqI32 => emit_str_eq_i32(),
            RtHelper::StrGtI32 => emit_str_gt_i32(),
            RtHelper::StrHashI32 => emit_str_hash_i32(),
            RtHelper::StrContains => emit_str_contains(),
            RtHelper::StrToU64 => emit_str_to_u64(),
            RtHelper::StrTrim => emit_str_trim(self.idx(RtHelper::Alloc)),
            RtHelper::StrReplace => {
                emit_str_replace(self.idx(RtHelper::Alloc), self.idx(RtHelper::StrCopy))
            }
            RtHelper::StrSplit => emit_str_split(
                self.idx(RtHelper::VecNew),
                self.idx(RtHelper::StrAlloc),
                self.idx(RtHelper::VecPush),
            ),
            RtHelper::StrJoin => emit_str_join(self.idx(RtHelper::StrAlloc)),
            RtHelper::StrToLower => emit_str_to_case(self.idx(RtHelper::StrAlloc), false),
            RtHelper::StrToUpper => emit_str_to_case(self.idx(RtHelper::StrAlloc), true),
            RtHelper::StrEqSlice => emit_str_eq_slice(),
            RtHelper::StrSliceEq => emit_str_slice_eq(),
            RtHelper::StrBufNew => emit_strbuf_new(self.idx(RtHelper::StrBufWithCap)),
            RtHelper::StrBufWithCap => emit_strbuf_with_cap(self.idx(RtHelper::Alloc)),
            RtHelper::StrBufReserve => emit_strbuf_reserve(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::CopyWords),
                self.idx(RtHelper::Free),
            ),
            RtHelper::StrBufPushByte => emit_strbuf_push_byte(self.idx(RtHelper::StrBufReserve)),
            RtHelper::StrBufPushStr => emit_strbuf_push_str(self.idx(RtHelper::StrBufReserve)),
            RtHelper::StrBufPushSlice => emit_strbuf_push_slice(self.idx(RtHelper::StrBufReserve)),
            RtHelper::StrBufPushU64 => emit_strbuf_push_u64(
                self.idx(RtHelper::StrBufReserve),
                self.idx(RtHelper::StrBufPushByte),
            ),
            RtHelper::StrCopy => {
                emit_str_copy(self.idx(RtHelper::Alloc), self.idx(RtHelper::CopyWords))
            }
            RtHelper::MapNew => {
                map::emit_new(self.idx(RtHelper::Alloc), self.idx(RtHelper::AllocZero))
            }
            RtHelper::MapFind => map::emit_find(map::Keys::Words),
            RtHelper::SMapFind => map::emit_find(self.text_keys()),
            RtHelper::MapGrow => map::emit_grow(
                self.idx(RtHelper::Alloc),
                self.idx(RtHelper::AllocZero),
                self.idx(RtHelper::Free),
            ),
            RtHelper::MapSet => map::emit_set(
                self.idx(RtHelper::MapFind),
                self.idx(RtHelper::MapGrow),
                None,
                map::Keys::Words,
            ),
            RtHelper::SMapSet => map::emit_set(
                self.idx(RtHelper::SMapFind),
                self.idx(RtHelper::MapGrow),
                Some(self.idx(RtHelper::StrCopy)),
                self.text_keys(),
            ),
            RtHelper::MapAt | RtHelper::MapRemove => {
                let find = self.idx(RtHelper::MapFind);
                map::emit_lookup(helper, find, None, map::Keys::Words)
            }
            RtHelper::SMapAt => {
                let find = self.idx(RtHelper::SMapFind);
                map::emit_lookup(helper, find, None, self.text_keys())
            }
            RtHelper::SMapRemove => {
                let find = self.idx(RtHelper::SMapFind);
                let free = Some(self.idx(RtHelper::Free));
                map::emit_lookup(helper, find, free, self.text_keys())
            }
            RtHelper::MapClear => map::emit_clear(None),
            RtHelper::SMapClear => map::emit_clear(Some(self.idx(RtHelper::Free))),
            RtHelper::MapDrop => map::emit_drop(self.idx(RtHelper::Free), false),
            RtHelper::SMapDrop => map::emit_drop(self.idx(RtHelper::Free), true),
            RtHelper::MapKeys => map::emit_project(self.idx(RtHelper::VecWithCap), map::KEY, None),
            RtHelper::SMapKeys => map::emit_project(
                self.idx(RtHelper::VecWithCap),
                map::KEY,
                Some(self.idx(RtHelper::StrCopy)),
            ),
            RtHelper::MapValues => {
                map::emit_project(self.idx(RtHelper::VecWithCap), map::VALUE, None)
            }
        }
    }

    fn host_call(&self, import: u32, helper: RtHelper) -> Vec<u8> {
        let from_host = self.indices.get(&RtHelper::FromHost).copied();
        memory::emit_host_call(import, &helper.signature(&self.rpc).0, from_host)
    }

    fn text_keys(&self) -> map::Keys {
        map::Keys::Text {
            hash: self.idx(RtHelper::StrHashI32),
            eq: self.idx(RtHelper::StrEqI32),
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
    fn i32_clz(&mut self) {
        self.buf.push(0x67);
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
    fn f64_ge(&mut self) {
        self.buf.push(0x66);
    }
    fn f64_eq(&mut self) {
        self.buf.push(0x61);
    }

    /// Push `1` iff the byte in `b_local` is whitespace as in C `isspace`: a space or 9 to 13.
    fn emit_is_ascii_ws(&mut self, b_local: u32) {
        self.local_get(b_local);
        self.i32_const(32);
        self.i32_eq();
        self.local_get(b_local);
        self.i32_const(9);
        self.i32_sub();
        self.i32_const(5);
        self.i32_lt_u();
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

/// `(size: i32) -> (ptr: i32)`: the allocator as JavaScript calls it.
fn emit_host_alloc(from_host_idx: u32, alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.call(from_host_idx);
    a.local_get(0);
    a.i64_extend_i32_u();
    a.alloc(alloc_idx);
    a.finish(&[])
}

/// `(len: i32) -> (str: i64)`: `emit_str_alloc` as JavaScript calls it.
fn emit_host_str_alloc(from_host_idx: u32, str_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=str
    a.call(from_host_idx);
    a.local_get(0);
    a.call(str_alloc_idx);
    a.local_set(1);
    memory::give_to_host(&mut a, 1);
    a.local_get(1);
    a.finish(&[VAL_I64])
}

/// Pushes nothing and puts the address of the header of a new empty vector into local `vec`.
fn emit_vec_header(a: &mut WasmAsm, vec: u32, alloc_idx: u32) {
    a.i64_const(16);
    a.alloc(alloc_idx);
    a.local_set(vec);
    for offset in [0, 8] {
        a.local_get(vec);
        a.i64_const(0);
        a.i64_store(offset);
    }
}

/// `() -> (vec: i64)`
fn emit_vec_new(alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    emit_vec_header(&mut a, 0, alloc_idx);
    a.local_get(0);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32])
}

/// The data of every vector begins this many bytes after its block, whether it holds words or bytes:
/// a vector that is made for words can get its elements as bytes. The length of a `str` fits before
/// it.
const VEC_DATA: i32 = 8;

/// Pushes the size of the block for the capacity in local `capacity`. A vector of bytes can become a
/// `str` that begins 4 bytes after the block. So it has room for the NUL, and for 4 bytes more that
/// a copy of the `str` in words can read.
fn push_vec_block_size(a: &mut WasmAsm, capacity: u32, packed: bool) {
    a.local_get(capacity);
    a.i64_const(if packed { 0 } else { 3 });
    a.i64_shl();
    a.i64_const(i64::from(VEC_DATA) + if packed { 5 } else { 0 });
    a.i64_add();
}

/// `(vec: i32) -> ()`: doubles the capacity.
fn emit_vec_grow(alloc_idx: u32, copy_idx: u32, free_idx: u32, packed: bool) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=capacity(i64), 2=new block, 3=old block
    a.local_get(0);
    a.i32_load(8);
    a.i64_extend_i32_u();
    a.i64_const(1);
    a.i64_shl();
    a.local_tee(1);
    a.i64_eqz();
    a.if_void();
    a.i64_const(8);
    a.local_set(1);
    a.end();
    resize_vec(&mut a, alloc_idx, copy_idx, free_idx, packed);
    a.finish(&[VAL_I64, VAL_I32, VAL_I32])
}

/// `(vec: i32, capacity: i64) -> ()` in words.
fn emit_vec_reserve_words(alloc_idx: u32, copy_idx: u32, free_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // Check before multiplying by 8. Alloc checks the resulting byte size.
    a.local_get(1);
    a.trap_unless_u32();
    a.local_get(1);
    a.local_get(0);
    a.i32_load(8);
    a.i64_extend_i32_u();
    a.i64_gt_u();
    a.if_void();
    resize_vec(&mut a, alloc_idx, copy_idx, free_idx, false);
    a.end();
    a.finish(&[VAL_I32, VAL_I32])
}

/// Locals 0=header, 1=new capacity in words or bytes, 2=new block, 3=old block.
fn resize_vec(a: &mut WasmAsm, alloc_idx: u32, copy_idx: u32, free_idx: u32, packed: bool) {
    push_vec_block_size(a, 1, packed);
    a.local_get(0);
    a.call(alloc_idx);
    a.local_set(2);
    a.local_get(0);
    a.i32_load(0);
    a.local_tee(3);
    a.if_void();
    a.local_get(3);
    a.i32_const(VEC_DATA);
    a.i32_sub();
    a.local_tee(3);
    a.local_get(2);
    a.local_get(0);
    a.i32_load(4);
    a.i32_const(if packed { 0 } else { 3 });
    a.i32_shl();
    a.i32_const(VEC_DATA);
    a.i32_add();
    a.call(copy_idx);
    a.local_get(3);
    a.call(free_idx);
    a.end();
    a.local_get(0);
    a.local_get(2);
    a.i32_const(VEC_DATA);
    a.i32_add();
    a.i32_store(0);
    a.local_get(0);
    a.local_get(1);
    a.i32_wrap_i64();
    a.i32_store(8);
}

/// Pushes the address of word `offset` in the vector at `header`.
fn vec_word_address(a: &mut WasmAsm, header: u32, offset: u32) {
    a.local_get(header);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.local_get(offset);
    a.i64_const(3);
    a.i64_shl();
    a.i64_add();
}

/// `(vec, index, words) -> address`. Check in elements before multiplying: an
/// out-of-range u64 index could otherwise wrap back into the vector.
fn emit_vec_wide_at() -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.local_get(1);
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_load(4);
    a.i64_extend_i32_u();
    a.local_get(2);
    a.i64_div_u();
    a.i64_ge_u();
    a.if_void();
    a.unreachable();
    a.end();
    a.local_get(1);
    a.local_get(2);
    a.i64_mul();
    a.local_set(1);
    vec_word_address(&mut a, 3, 1);
    a.finish(&[VAL_I32])
}

/// `(vec, words) -> address`. The SSA Store fills the whole slot at this address.
fn emit_vec_wide_push(reserve: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 2=header, 3=old length, 4=new length, 5=capacity (all counts in words)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_load(4);
    a.i64_extend_i32_u();
    a.local_tee(3);
    a.local_get(1);
    a.i64_add();
    a.local_tee(4);
    a.local_get(2);
    a.i32_load(8);
    a.i64_extend_i32_u();
    a.local_tee(5);
    a.i64_gt_u();
    a.if_void();
    a.local_get(5);
    a.i64_const(1);
    a.i64_shl();
    a.local_tee(5);
    a.i64_eqz();
    a.if_void();
    a.i64_const(16);
    a.local_set(5);
    a.end();
    a.local_get(2);
    a.local_get(4);
    a.local_get(5);
    a.local_get(4);
    a.local_get(5);
    a.i64_gt_u();
    a.select();
    a.call(reserve);
    a.end();
    a.local_get(2);
    a.local_get(4);
    a.i32_wrap_i64();
    a.i32_store(4);
    vec_word_address(&mut a, 2, 3);
    a.finish(&[VAL_I32, VAL_I64, VAL_I64, VAL_I64])
}

/// `(capacity: i64) -> (vec: i64)`: header `[data: i32, len: i32, cap: i32, pad: i32]`.
fn emit_vec_with_cap(alloc_idx: u32, packed: bool, zeroed: bool) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=capacity; locals: 1=hdr(i32)
    a.local_get(0);
    a.trap_unless_u32();
    emit_vec_header(&mut a, 1, alloc_idx);
    a.local_get(0);
    a.i64_eqz();
    a.i32_eqz();
    a.if_void();
    a.local_get(1);
    push_vec_block_size(&mut a, 0, packed);
    a.alloc(alloc_idx);
    a.i32_const(VEC_DATA);
    a.i32_add();
    a.i32_store(0);
    a.local_get(1);
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_store(8);
    if zeroed {
        a.local_get(1);
        a.local_get(0);
        a.i32_wrap_i64();
        a.i32_store(4);
    }
    a.end();
    a.local_get(1);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32])
}

/// `(len: i32) -> (str_handle: i64)` allocates `[len: u32][len bytes][0]` in linear memory.
fn emit_str_alloc(alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=len; locals: 1=dst
    a.local_get(0);
    a.i64_extend_i32_u();
    a.i64_const(5);
    a.i64_add();
    a.alloc(alloc_idx);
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

/// `(s: i64, neighbour: i32) -> (copy: i64)`: the copy lives as long as the scope of `neighbour`.
fn emit_str_copy(alloc_idx: u32, copy_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 2=source, 3=copy
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_load(0);
    a.i64_extend_i32_u();
    a.i64_const(5);
    a.i64_add();
    a.local_get(1);
    a.call(alloc_idx);
    a.local_set(3);
    a.local_get(2);
    a.local_get(3);
    a.local_get(2);
    a.i32_load(0);
    a.i32_const(5);
    a.i32_add();
    a.call(copy_idx);
    a.local_get(3);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32, VAL_I32])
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
fn emit_str_trim(alloc_idx: u32) -> Vec<u8> {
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
    a.alloc(alloc_idx);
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

/// `(s: i64, from: i64, to: i64) -> (replaced: i64)`: always a new text, because `s` can be the
/// borrowed text of a `StrBuf`.
fn emit_str_replace(alloc_idx: u32, str_copy_idx: u32) -> Vec<u8> {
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
    a.push_scope();
    a.call(str_copy_idx);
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
    a.push_scope();
    a.call(str_copy_idx);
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
    a.alloc(alloc_idx);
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

/// WebAssembly SIMD128 (`v128`) 2-lane `i64x2.add` reduction for `Vec.wrapping_sum` (`(vec: i64) -> i64`).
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

/// `() -> i64`: the empty `StrBuf` that every `Console.print` writes its line in.
fn emit_print_begin(strbuf_new_idx: u32, vec_new_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 0=line(i64), 1=scope
    a.i32_const(LINE_SLOT);
    a.i64_load(0);
    a.local_tee(0);
    a.i64_eqz();
    a.if_void();
    a.open_root_scope(1);
    a.i32_const(LINE_SLOT);
    a.call(strbuf_new_idx);
    a.local_tee(0);
    a.i64_store(0);
    a.i32_const(LIMBS_SLOT);
    a.call(vec_new_idx);
    a.i64_store(0);
    a.back_to_scope(1);
    a.end();

    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_const(0);
    a.i32_store(4);
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_load(0);
    a.i32_const(0);
    a.i32_store(0);
    a.local_get(0);
    a.finish(&[VAL_I64, VAL_I32])
}

/// `(line: i64)`: gives the line to the host, which ends it.
fn emit_print_end(console_str_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=data(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_load(0);
    a.local_tee(1);
    a.i32_const(4);
    a.i32_add();
    a.local_get(1);
    a.i32_load(0);
    a.call(console_str_idx);
    a.finish(&[VAL_I32])
}

/// `(line: i64)`: writes the line and `\n` to stdout. `fd_write` (func 0) may take only a part.
fn emit_wasi_print_end(push_byte_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=data(i32), 2=written(i32)
    a.local_get(0);
    a.i64_const(10);
    a.call(push_byte_idx);
    a.local_get(0);
    a.i32_wrap_i64();
    a.i32_load(0);
    a.local_set(1);
    // iovec at 0..8: { address, length }; the number of written bytes goes to 8.
    a.i32_const(0);
    a.local_get(1);
    a.i32_const(4);
    a.i32_add();
    a.i32_store(0);
    a.i32_const(0);
    a.local_get(1);
    a.i32_load(0);
    a.i32_store(4);

    a.loop_();
    a.i32_const(1);
    a.i32_const(0);
    a.i32_const(1);
    a.i32_const(8);
    a.call(0);
    a.if_void();
    a.ret();
    a.end();
    a.i32_const(0);
    a.i32_load(8);
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    a.i32_const(0);
    a.i32_const(0);
    a.i32_load(0);
    a.local_get(2);
    a.i32_add();
    a.i32_store(0);
    a.i32_const(0);
    a.i32_const(0);
    a.i32_load(4);
    a.local_get(2);
    a.i32_sub();
    a.i32_store(4);
    a.i32_const(0);
    a.i32_load(4);
    a.br_if(0);
    a.end();
    a.finish(&[VAL_I32, VAL_I32])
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
/// `data` has the layout of a `str`: `[len_i32 (0), bytes... (4..4+len), NUL]`.
fn emit_strbuf_with_cap(alloc_idx: u32) -> Vec<u8> {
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
    a.alloc(alloc_idx);
    a.local_set(2);
    a.local_get(1);
    a.i64_extend_i32_u();
    a.i64_const(8);
    a.i64_add();
    a.alloc(alloc_idx);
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
fn emit_strbuf_reserve(alloc_idx: u32, copy_idx: u32, free_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=sb, 1=need(i64)
    // locals: 2=cap(i64), 3=ncap(i64), 4=ndata, 5=odata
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
    a.local_get(0);
    a.call(alloc_idx);
    a.local_set(4); // ndata
    a.local_get(0);
    a.i32_load(0);
    a.local_tee(5); // odata
    a.local_get(4);
    a.local_get(0);
    a.i32_load(4);
    a.i32_const(5); // the length before the text and the NUL after it
    a.i32_add();
    a.call(copy_idx);
    a.local_get(5);
    a.call(free_idx);

    a.local_get(0);
    a.local_get(4);
    a.i32_store(0);
    a.local_get(0);
    a.local_get(3);
    a.i32_wrap_i64();
    a.i32_store(8);
    a.finish(&[VAL_I64, VAL_I64, VAL_I32, VAL_I32])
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
fn emit_vec_push(grow_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec(i64), 1=val(i64)
    // locals: 2=hdr(i32), 3=data(i32), 4=len(i32)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(2);
    a.i32_load(4);
    a.local_tee(4); // len
    a.local_get(2);
    a.i32_load(8);
    a.i32_eq();
    a.if_void();
    a.local_get(2);
    a.call(grow_idx);
    a.end();

    a.local_get(2);
    a.i32_load(0);
    a.local_tee(3); // data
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
    a.finish(&[VAL_I32, VAL_I32, VAL_I32])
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

/// `(s: i64, delim: i64) -> (vec: i64)`: split string `s` by `delim` into `Vec<str>`.
fn emit_str_split(vec_new_idx: u32, str_alloc_idx: u32, vec_push_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=s(i64), 1=delim(i64)
    // locals: 2=vhdr, 3=sp, 4=slen, 5=dp, 6=dlen, 7=cur, 8=hit, 9=k, 10=part_len,
    //         11=part_p, 12=matched (all i32); 13=vhdr64(i64), 14=part64(i64)
    a.call(vec_new_idx);
    a.local_tee(13);
    a.i32_wrap_i64();
    a.local_set(2);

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
fn emit_wasi_arg(alloc_idx: u32, str_alloc_idx: u32, free_idx: u32) -> Vec<u8> {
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
    a.alloc(alloc_idx);
    a.local_set(3);
    a.local_get(2);
    a.i64_extend_i32_u();
    a.alloc(alloc_idx);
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

    for block in [3, 4] {
        a.local_get(block);
        a.call(free_idx);
    }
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
fn emit_vec_slice(with_cap_idx: u32, copy_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // params: 0=vec, 1=start, 2=end
    // locals: 3=source, 4=its length, 5=start, 6=end, then count, 7=new(i64)
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_load(4);
    a.local_set(4);
    for (param, local) in [(1, 5), (2, 6)] {
        emit_clamp_index(param, 4, &mut a.buf);
        a.local_set(local);
    }
    a.local_get(6);
    a.local_get(5);
    a.i32_sub();
    a.i32_const(0);
    a.local_get(6);
    a.local_get(5);
    a.i32_gt_u();
    a.select();
    a.local_tee(6);
    a.i64_extend_i32_u();
    a.call(with_cap_idx);
    a.local_set(7);
    a.local_get(3);
    a.i32_load(0);
    a.local_get(5);
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_get(7);
    a.i32_wrap_i64();
    a.i32_load(0);
    a.local_get(6);
    a.i32_const(3);
    a.i32_shl();
    a.call(copy_idx);
    a.local_get(7);
    a.i32_wrap_i64();
    a.local_get(6);
    a.i32_store(4);
    a.local_get(7);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64])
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
fn emit_wasi_env(alloc_idx: u32, str_alloc_idx: u32, free_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    let free_blocks = |a: &mut WasmAsm| {
        for block in [5, 6] {
            a.local_get(block);
            a.call(free_idx);
        }
    };
    // param: 0=name(i64)
    // locals: 1=kp(i32), 2=klen(i32), 3=cnt(i32), 4=buf_sz(i32), 5=ptrs(i32), 6=buf(i32),
    //         7=i(i32), 8=cstr(i32), 9=j(i32), 10=ok(i32), 11=vlen(i32), 12=out_p(i32), 13=out64(i64)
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
    a.i64_const(0);
    a.ret();
    a.end();
    a.i32_const(4);
    a.i32_load(0);
    a.local_set(4); // buf_sz

    a.local_get(3);
    a.i64_extend_i32_u();
    a.i64_const(2);
    a.i64_shl();
    a.alloc(alloc_idx);
    a.local_set(5); // ptrs
    a.local_get(4);
    a.i64_extend_i32_u();
    a.alloc(alloc_idx);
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
    free_blocks(&mut a);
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

    free_blocks(&mut a);
    a.i64_const(0);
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

fn emit_found_text(vec_new_idx: u32, vec_push_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.call(vec_new_idx);
    a.local_set(1);
    a.local_get(0);
    a.i64_eqz();
    a.i32_eqz();
    a.if_void();
    a.local_get(1);
    a.local_get(0);
    a.call(vec_push_idx);
    a.end();
    a.local_get(1);
    a.finish(&[VAL_I64])
}

fn emit_found_or_empty(str_alloc_idx: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.local_get(0);
    a.i64_eqz();
    a.if_void();
    a.i32_const(0);
    a.call(str_alloc_idx);
    a.ret();
    a.end();
    a.local_get(0);
    a.finish(&[])
}

/// WASI preview1 (`path_open`=8, `fd_read`=9, `fd_close`=10): read file from preopen fd 3 -> `str`, or 0.
fn emit_wasi_fs_read(
    alloc_idx: u32,
    strbuf_with_cap_idx: u32,
    strbuf_reserve_idx: u32,
    free_idx: u32,
) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // param: 0=path(i64)
    // locals: 1=pp(i32), 2=plen(i32), 3=fd(i32), 4=sb(i32), 5=chunk(i32), 6=nread(i32),
    //         7=cur_len(i32), 8=sb_data(i32), 9=i(i32), 10=errno(i32)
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
    a.if_void(); // errno != 0 -> 0
    a.i64_const(0);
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
    a.alloc(alloc_idx);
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
    a.local_tee(10); // errno
    a.br_if(1);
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

    a.local_get(5);
    a.call(free_idx);
    a.local_get(10);
    a.if_void();
    a.local_get(4);
    a.i32_load(0);
    a.call(free_idx);
    a.local_get(4);
    a.call(free_idx);
    a.i64_const(0);
    a.ret();
    a.end();
    a.local_get(4);
    a.i32_load(0); // the data of the buffer is the result, so only the header goes
    a.i64_extend_i32_u();
    a.local_get(4);
    a.call(free_idx);
    a.finish(&[
        VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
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
