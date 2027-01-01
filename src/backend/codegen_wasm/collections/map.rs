//! `Map` and `Map<str, _>` in linear memory. A map keeps its entries in the order of insertion, as
//! the interpreter does:
//!
//! - header: `[entries: i32, live: i32, capacity: i32, used: i32, index: i32]`
//! - entry: `[live: i32, hash: i32, key: i64, value: i64]`; the first `used` ones are in use, and a
//!   removed one stays until the next growth
//! - index: `2 * capacity` slots `i32` with open addressing: 0, or the number of an entry plus 1
//!
//! A map with `str` keys owns copies of them.

use super::{RtHelper, WasmAsm, memory};
use crate::backend::codegen_wasm::{VAL_I32, VAL_I64};

const HEADER_BYTES: i64 = 24;
const FIRST_CAPACITY: i64 = 16;
const ENTRY_BYTES: i32 = 24;

const LIVE: u32 = 0;
const HASH: u32 = 4;
pub(super) const KEY: u32 = 8;
pub(super) const VALUE: u32 = 16;

/// The keys of a map: numbers, or `str` with the helpers that read them.
#[derive(Clone, Copy)]
pub(super) enum Keys {
    Words,
    Text { hash: u32, eq: u32 },
}

/// Pushes the address of the entry with the number in local `i`.
fn entry_address(a: &mut WasmAsm, entries: u32, i: u32) {
    a.local_get(entries);
    a.local_get(i);
    a.i32_const(ENTRY_BYTES);
    a.i32_mul();
    a.i32_add();
}

/// Pushes the address of a slot of the index.
fn slot_address(a: &mut WasmAsm, index: u32, slot: u32) {
    a.local_get(index);
    a.local_get(slot);
    a.i32_const(2);
    a.i32_shl();
    a.i32_add();
}

fn add_one(a: &mut WasmAsm, local: u32) {
    a.local_get(local);
    a.i32_const(1);
    a.i32_add();
    a.local_set(local);
}

fn next_slot(a: &mut WasmAsm, slot: u32, mask: u32) {
    a.local_get(slot);
    a.i32_const(1);
    a.i32_add();
    a.local_get(mask);
    a.i32_and();
    a.local_set(slot);
}

fn push_hash(a: &mut WasmAsm, key: u32, keys: Keys) {
    a.local_get(key);
    match keys {
        Keys::Text { hash, .. } => a.call(hash),
        Keys::Words => {
            a.i64_const(0x9e37_79b9_7f4a_7c15u64 as i64);
            a.i64_mul();
            a.i64_const(32);
            a.i64_shr_u();
            a.i32_wrap_i64();
        }
    }
}

/// Pushes `2 * capacity - 1` for the header in local `map`.
fn push_mask(a: &mut WasmAsm, map: u32) {
    a.local_get(map);
    a.i32_load(8);
    a.i32_const(1);
    a.i32_shl();
    a.i32_const(1);
    a.i32_sub();
}

/// Writes local `number` into the first empty slot from local `slot` on.
fn insert_in_index(a: &mut WasmAsm, index: u32, slot: u32, mask: u32, number: u32) {
    a.block();
    a.loop_();
    slot_address(a, index, slot);
    a.i32_load(0);
    a.i32_eqz();
    a.br_if(1);
    next_slot(a, slot, mask);
    a.br(0);
    a.end();
    a.end();
    slot_address(a, index, slot);
    a.local_get(number);
    a.i32_store(0);
}

/// `() -> (map: i64)`
pub(super) fn emit_new(alloc: u32, alloc_zero: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 0=map
    a.i64_const(HEADER_BYTES);
    a.alloc(alloc_zero);
    a.local_tee(0);
    a.i64_const(FIRST_CAPACITY * ENTRY_BYTES as i64);
    a.alloc(alloc);
    a.i32_store(0);
    a.local_get(0);
    a.i32_const(FIRST_CAPACITY as i32);
    a.i32_store(8);
    a.local_get(0);
    a.i64_const(FIRST_CAPACITY * 8);
    a.alloc(alloc_zero);
    a.i32_store(16);
    a.local_get(0);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32])
}

/// `(map: i64, key: i64, hash: i32) -> (entry: i32)`: 0 if the map does not have the key.
pub(super) fn emit_find(keys: Keys) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 3=map, 4=entries, 5=index, 6=mask, 7=slot, 8=entry
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();
    a.local_get(3);
    a.i32_load(0);
    a.local_set(4);
    a.local_get(3);
    a.i32_load(16);
    a.local_set(5);
    push_mask(&mut a, 3);
    a.local_tee(6);
    a.local_get(2);
    a.i32_and();
    a.local_set(7);

    a.loop_();
    slot_address(&mut a, 5, 7);
    a.i32_load(0);
    a.local_tee(8);
    a.i32_eqz();
    a.if_void();
    a.i32_const(0);
    a.ret();
    a.end();
    a.local_get(8);
    a.i32_const(1);
    a.i32_sub();
    a.local_set(8);
    entry_address(&mut a, 4, 8);
    a.local_tee(8);
    a.i32_load(LIVE);
    a.if_void();
    a.local_get(8);
    a.i32_load(HASH);
    a.local_get(2);
    a.i32_eq();
    a.if_void();
    a.local_get(8);
    a.i64_load(KEY);
    a.local_get(1);
    match keys {
        Keys::Text { eq, .. } => a.call(eq),
        Keys::Words => a.i64_eq(),
    }
    a.if_void();
    a.local_get(8);
    a.ret();
    a.end();
    a.end();
    a.end();
    next_slot(&mut a, 7, 6);
    a.br(0);
    a.end();
    a.unreachable();
    a.finish(&[VAL_I32; 6])
}

/// `(map: i32) -> ()`: makes room for one more entry. Removed entries go away, and the capacity
/// doubles only if at least half of the entries are live.
pub(super) fn emit_grow(alloc: u32, alloc_zero: u32, free: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=capacity(i64), 2=new entries, 3=new index, 4=mask, 5=old entries, 6=i, 7=entry,
    //         8=number of the new entry, 9=new entry, 10=slot
    a.local_get(0);
    a.i32_load(8);
    a.i64_extend_i32_u();
    a.local_tee(1);
    a.local_get(0);
    a.i32_load(4);
    a.i64_extend_i32_u();
    a.i64_const(1);
    a.i64_shl();
    a.i64_gt_u();
    a.i32_eqz();
    a.if_void();
    a.local_get(1);
    a.i64_const(1);
    a.i64_shl();
    a.local_set(1);
    a.end();

    a.local_get(1);
    a.i64_const(ENTRY_BYTES as i64);
    a.i64_mul();
    a.local_get(0);
    a.call(alloc);
    a.local_set(2);
    a.local_get(1);
    a.i64_const(8);
    a.i64_mul();
    a.local_get(0);
    a.call(alloc_zero);
    a.local_set(3);
    a.local_get(0);
    a.i32_load(0);
    a.local_set(5);
    a.local_get(0);
    a.local_get(1);
    a.i32_wrap_i64();
    a.i32_store(8);
    push_mask(&mut a, 0);
    a.local_set(4);

    a.block();
    a.loop_();
    a.local_get(6);
    a.local_get(0);
    a.i32_load(12);
    a.i32_ge_u();
    a.br_if(1);
    entry_address(&mut a, 5, 6);
    a.local_tee(7);
    a.i32_load(LIVE);
    a.if_void();
    entry_address(&mut a, 2, 8);
    a.local_set(9);
    for offset in [LIVE, KEY, VALUE] {
        a.local_get(9);
        a.local_get(7);
        a.i64_load(offset);
        a.i64_store(offset);
    }
    a.local_get(7);
    a.i32_load(HASH);
    a.local_get(4);
    a.i32_and();
    a.local_set(10);
    add_one(&mut a, 8);
    insert_in_index(&mut a, 3, 10, 4, 8);
    a.end();
    add_one(&mut a, 6);
    a.br(0);
    a.end();
    a.end();

    a.local_get(5);
    a.call(free);
    a.local_get(0);
    a.i32_load(16);
    a.call(free);
    a.local_get(0);
    a.local_get(2);
    a.i32_store(0);
    a.local_get(0);
    a.local_get(8);
    a.i32_store(12);
    a.local_get(0);
    a.local_get(3);
    a.i32_store(16);
    a.finish(&[
        VAL_I64, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32,
    ])
}

/// `(map: i64, key: i64, value: i64) -> ()`: a new key goes to the end, a known one keeps its place.
/// `copy` makes the text of a key that the map owns.
pub(super) fn emit_set(find: u32, grow: u32, copy: Option<u32>, keys: Keys) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 3=map, 4=hash, 5=entry, 6=number, 7=slot, 8=mask, 9=index
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(3);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(0);
    a.local_get(1);
    push_hash(&mut a, 1, keys);
    a.local_tee(4);
    a.call(find);
    a.local_tee(5);
    a.if_void();
    a.local_get(5);
    a.local_get(2);
    a.i64_store(VALUE);
    a.ret();
    a.end();

    a.local_get(3);
    a.i32_load(12);
    a.local_get(3);
    a.i32_load(8);
    a.i32_eq();
    a.if_void();
    a.local_get(3);
    a.call(grow);
    a.end();

    a.local_get(3);
    a.i32_load(0);
    a.local_set(5);
    a.local_get(3);
    a.i32_load(12);
    a.local_set(6);
    entry_address(&mut a, 5, 6);
    a.local_tee(5);
    a.i32_const(1);
    a.i32_store(LIVE);
    a.local_get(5);
    a.local_get(4);
    a.i32_store(HASH);
    a.local_get(5);
    a.local_get(1);
    if let Some(copy) = copy {
        a.local_get(3);
        a.call(copy);
    }
    a.i64_store(KEY);
    a.local_get(5);
    a.local_get(2);
    a.i64_store(VALUE);

    add_one(&mut a, 6);
    a.local_get(3);
    a.local_get(6);
    a.i32_store(12);
    a.local_get(3);
    a.local_get(3);
    a.i32_load(4);
    a.i32_const(1);
    a.i32_add();
    a.i32_store(4);

    a.local_get(3);
    a.i32_load(16);
    a.local_set(9);
    push_mask(&mut a, 3);
    a.local_tee(8);
    a.local_get(4);
    a.i32_and();
    a.local_set(7);
    insert_in_index(&mut a, 9, 7, 8, 6);
    a.finish(&[VAL_I32; 7])
}

/// `at` or `remove`: `(map: i64, key: i64) -> (result)`, the address of the value or whether the map
/// had the key. The result is 0 if it did not. `free` is for the text of a key that goes away.
pub(super) fn emit_lookup(helper: RtHelper, find: u32, free: Option<u32>, keys: Keys) -> Vec<u8> {
    let mut a = WasmAsm::new();
    let wide = helper != RtHelper::MapRemove;
    // locals: 2=entry, 3=map
    a.local_get(0);
    a.local_get(1);
    push_hash(&mut a, 1, keys);
    a.call(find);
    a.local_tee(2);
    match helper {
        RtHelper::MapAt | RtHelper::SMapAt => {
            a.i32_eqz();
            a.if_void();
            a.i64_const(0);
            a.ret();
            a.end();
            a.local_get(2);
            a.i32_const(VALUE as i32);
            a.i32_add();
            a.i64_extend_i32_u();
            return a.finish(&[VAL_I32]);
        }
        RtHelper::MapRemove | RtHelper::SMapRemove => {
            a.if_void();
            a.local_get(2);
            a.i32_const(0);
            a.i32_store(LIVE);
            a.local_get(0);
            a.i32_wrap_i64();
            a.local_tee(3);
            a.local_get(3);
            a.i32_load(4);
            a.i32_const(1);
            a.i32_sub();
            a.i32_store(4);
            if let Some(free) = free {
                free_key(&mut a, 2, free);
            }
            a.end();
            a.local_get(2);
        }
        _ => {}
    }
    a.i32_eqz();
    a.i32_eqz();
    if wide {
        a.i64_extend_i32_u();
    }
    a.finish(&[VAL_I32, VAL_I32])
}

/// Frees the text of the key of the entry at the address in local `entry`.
fn free_key(a: &mut WasmAsm, entry: u32, free: u32) {
    a.local_get(entry);
    a.i64_load(KEY);
    a.i32_wrap_i64();
    a.call(free);
}

/// Frees the keys of the live entries of the header in local `map`. `i` holds 0.
fn free_keys(a: &mut WasmAsm, map: u32, i: u32, entries: u32, entry: u32, free: u32) {
    a.local_get(map);
    a.i32_load(0);
    a.local_set(entries);
    a.block();
    a.loop_();
    a.local_get(i);
    a.local_get(map);
    a.i32_load(12);
    a.i32_ge_u();
    a.br_if(1);
    entry_address(a, entries, i);
    a.local_tee(entry);
    a.i32_load(LIVE);
    a.if_void();
    free_key(a, entry, free);
    a.end();
    add_one(a, i);
    a.br(0);
    a.end();
    a.end();
}

/// `(map: i64) -> ()`
pub(super) fn emit_drop(free: u32, has_text_keys: bool) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=map, 2=i, 3=entries, 4=entry
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    memory::end_share(&mut a, 1);
    if has_text_keys {
        free_keys(&mut a, 1, 2, 3, 4, free);
    }
    for field in [0, 16] {
        a.local_get(1);
        a.i32_load(field);
        a.call(free);
    }
    a.local_get(1);
    a.call(free);
    a.finish(&[VAL_I32; 4])
}

/// `(map: i64) -> ()`: `free` is for the texts of the keys.
pub(super) fn emit_clear(free: Option<u32>) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=map, 2=index, 3=slot, 4=slots, 5=i, 6=entries, 7=entry
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    if let Some(free) = free {
        free_keys(&mut a, 1, 5, 6, 7, free);
    }
    a.local_get(1);
    a.i32_const(0);
    a.i32_store(4);
    a.local_get(1);
    a.i32_const(0);
    a.i32_store(12);
    a.local_get(1);
    a.i32_load(16);
    a.local_set(2);
    a.local_get(1);
    a.i32_load(8);
    a.i32_const(1);
    a.i32_shl();
    a.local_set(4);
    a.loop_();
    slot_address(&mut a, 2, 3);
    a.i32_const(0);
    a.i32_store(0);
    add_one(&mut a, 3);
    a.local_get(3);
    a.local_get(4);
    a.i32_lt_u();
    a.br_if(0);
    a.end();
    a.finish(&[VAL_I32; 7])
}

/// `(map: i64) -> (vec: i64)`: the word at `field` of every live entry, in order. `copy` makes a new
/// text of each word.
pub(super) fn emit_project(vec_with_cap: u32, field: u32, copy: Option<u32>) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=map, 2=vec, 3=data, 4=entry, 5=end of the used entries
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i64_const(0);
    a.call(vec_with_cap);
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(4);
    a.i64_extend_i32_u();
    a.call(vec_with_cap);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.local_get(1);
    a.i32_load(4);
    a.i32_store(4);
    a.local_get(2);
    a.i32_load(0);
    a.local_set(3);
    a.local_get(1);
    a.i32_load(0);
    a.local_tee(4);
    a.local_get(1);
    a.i32_load(12);
    a.i32_const(ENTRY_BYTES);
    a.i32_mul();
    a.i32_add();
    a.local_set(5);

    a.block();
    a.loop_();
    a.local_get(4);
    a.local_get(5);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(4);
    a.i32_load(LIVE);
    a.if_void();
    a.local_get(3);
    a.local_get(4);
    a.i64_load(field);
    if let Some(copy) = copy {
        a.push_scope();
        a.call(copy);
    }
    a.i64_store(0);
    a.local_get(3);
    a.i32_const(8);
    a.i32_add();
    a.local_set(3);
    a.end();
    a.local_get(4);
    a.i32_const(ENTRY_BYTES);
    a.i32_add();
    a.local_set(4);
    a.br(0);
    a.end();
    a.end();
    a.local_get(2);
    a.i64_extend_i32_u();
    a.finish(&[VAL_I32; 5])
}
