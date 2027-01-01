//! The memory of a Wasm program.
//!
//! Every block has a header of 16 bytes before the address that the program sees:
//! `[next: i32, previous: i32, size: i32, state: i32]`. The size is a multiple of 16.
//!
//! A live block is on the list of one scope, so that the end of an `arena` or of a call from the
//! host can free what is still there. A container that grows takes the new block on the list of the
//! old one, because it can outlive the innermost scope.
//!
//! A free block of up to `SMALL` bytes goes to the list of its size class and is only used again for
//! that class. The larger ones are on one list in the order of their addresses, where neighbours
//! become one block and any request can take a part. So the memory that small blocks hold is at most
//! the sum over the classes of the most that each class needed at one time.
//!
//! Structs, enums and `mut` scalars are in the frame of their function, on a stack of chunks. A
//! chunk is a block of the root scope whose last 16 bytes begin with the address of the next chunk.
//! Chunks stay, so the stack holds at most about twice what its deepest call needed.

use super::WasmAsm;
use crate::backend::codegen_wasm::{VAL_I32, VAL_I64, WASM_DATA_BASE, write_u32_leb};

const SMALL: i32 = 65536;
const HEADER: i32 = 16;

const NEXT: u32 = 0;
const PREVIOUS: u32 = 4;
const SIZE: u32 = 8;
const STATE: u32 = 12;
const FREE: i32 = 0;
const LIVE_ZERO: i32 = 0x6c69_7630;
const LIVE_USED: i32 = LIVE_ZERO + 1;
/// A text that the host made or got as a result. Only such a block can the host free.
const LIVE_HOST: i32 = LIVE_ZERO + 2;
/// The bits that differ between the live states.
const LIVE_KINDS: i32 = 3;
/// The block of a container has this much more in its state for each owner after the first one.
const SHARE: i32 = LIVE_KINDS + 1;

/// 64 list heads for the size classes: four classes between two powers of two.
const SMALL_LISTS: i32 = 512;
/// The place of `next` in a header that comes before all large free blocks.
const LARGE_LIST: i32 = 768;
/// The scope of blocks that live as long as the instance.
const ROOT: i32 = 800;
/// The end of an empty chunk before the first one.
const NO_CHUNK: i32 = 816;
const CHUNK: i64 = 16384;

/// Where memory that was never used begins.
const HEAP_END: u32 = 0;
/// The innermost scope: the address after a header whose `next` begins the list of its blocks. The
/// word at this address is the scope around it.
const SCOPE: u32 = 1;
/// The end of the innermost frame, and of the chunk that it is in.
const STACK: u32 = 2;
const STACK_END: u32 = 3;
/// The values of `SCOPE`, `STACK` and `STACK_END` when the host got control.
const HOST: [(u32, u32); 3] = [(4, SCOPE), (5, STACK), (6, STACK_END)];
const HOST_SCOPE: u32 = HOST[0].0;

/// The first values of the globals.
pub(in crate::backend::codegen_wasm) fn globals(heap_base: u32) -> [i32; 7] {
    let (heap, stack) = (heap_base as i32, NO_CHUNK);
    [heap, ROOT, stack, stack, ROOT, stack, stack]
}

fn load(a: &mut WasmAsm, node: u32, field: u32) {
    a.local_get(node);
    a.i32_load(field);
}

fn store(a: &mut WasmAsm, node: u32, field: u32, value: u32) {
    a.local_get(node);
    a.local_get(value);
    a.i32_store(field);
}

fn store_const(a: &mut WasmAsm, node: u32, field: u32, value: i32) {
    a.local_get(node);
    a.i32_const(value);
    a.i32_store(field);
}

/// Pushes `node + 16 + bytes`.
fn end_of_block(a: &mut WasmAsm, node: u32, push_size: impl Fn(&mut WasmAsm)) {
    a.local_get(node);
    a.i32_const(HEADER);
    a.i32_add();
    push_size(a);
    a.i32_add();
}

/// Rounds local `size` (16 to `SMALL`) up to its size class and puts the address of the list of that
/// class into local `list`. `shift` is a scratch local.
fn size_class(a: &mut WasmAsm, size: u32, list: u32, shift: u32) {
    a.i32_const(29);
    a.local_get(size);
    a.i32_const(1);
    a.i32_sub();
    a.local_tee(size);
    a.i32_clz();
    a.i32_sub();
    a.local_set(shift);
    // class = 4 * (shift + 2) + the two bits after the first one; the quotient is 4 to 7
    a.local_get(size);
    a.local_get(shift);
    a.i32_shr_u();
    a.local_tee(size);
    a.local_get(shift);
    a.i32_const(2);
    a.i32_shl();
    a.i32_add();
    a.i32_const(4);
    a.i32_add();
    a.i32_const(2);
    a.i32_shl();
    a.i32_const(SMALL_LISTS);
    a.i32_add();
    a.local_set(list);
    a.local_get(size);
    a.i32_const(1);
    a.i32_add();
    a.local_get(shift);
    a.i32_shl();
    a.local_set(size);
}

/// `(size: i64, neighbour: i32) -> (block: i32)`: a block on the list of `neighbour`, which is a
/// block or a scope. Only a block in the state `LIVE_ZERO` holds zeros. A request that does not fit
/// traps.
pub(super) fn emit_alloc(carve: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 2=size, 3=list, 4=header, 5=scratch
    a.local_get(0);
    a.trap_unless_u32();
    a.local_get(0);
    a.local_get(0);
    a.i64_eqz();
    a.i64_extend_i32_u();
    a.i64_or();
    a.i64_const(15);
    a.i64_add();
    a.i64_const(-16);
    a.i64_and();
    a.local_tee(0);
    a.trap_unless_u32();
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(2);
    a.i32_const(SMALL);
    a.i32_le_u();
    a.if_void();
    size_class(&mut a, 2, 3, 5);
    a.local_get(3);
    a.i32_load(0);
    a.local_tee(4);
    a.if_void();
    load(&mut a, 4, STATE);
    a.if_void();
    a.unreachable();
    a.end();
    a.local_get(3);
    load(&mut a, 4, NEXT);
    a.i32_store(0);
    store_const(&mut a, 4, STATE, LIVE_USED);
    a.end();
    a.end();
    a.local_get(4);
    a.i32_eqz();
    a.if_void();
    a.local_get(2);
    a.call(carve);
    a.local_set(4);
    a.end();

    a.local_get(1);
    a.i32_const(HEADER);
    a.i32_sub();
    a.local_set(1);
    load(&mut a, 1, NEXT);
    a.local_set(5);
    store(&mut a, 4, NEXT, 5);
    store(&mut a, 4, PREVIOUS, 1);
    store(&mut a, 1, NEXT, 4);
    a.local_get(5);
    a.if_void();
    store(&mut a, 5, PREVIOUS, 4);
    a.end();
    a.local_get(4);
    a.i32_const(HEADER);
    a.i32_add();
    a.finish(&[VAL_I32; 4])
}

/// `(size: i32) -> (header: i32)`: takes a part of the first large free block that is big enough, or
/// else memory that was never used. Only this moves the end of the heap.
pub(super) fn emit_carve() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=previous, 2=header, 3=size of the free block, 4=rest, 5=end(i64), 6=memory(i64)
    a.i32_const(LARGE_LIST);
    a.local_set(1);
    a.loop_();
    load(&mut a, 1, NEXT);
    a.local_tee(2);
    a.if_void();
    load(&mut a, 2, SIZE);
    a.local_tee(3);
    a.local_get(0);
    a.i32_lt_u();
    a.if_void();
    a.local_get(2);
    a.local_set(1);
    a.br(2);
    a.end();
    load(&mut a, 2, NEXT);
    a.local_set(4);
    a.local_get(3);
    a.local_get(0);
    a.i32_ne();
    a.if_void();
    end_of_block(&mut a, 2, |a| a.local_get(0));
    a.local_set(4);
    a.local_get(4);
    load(&mut a, 2, NEXT);
    a.i32_store(NEXT);
    a.local_get(4);
    a.local_get(3);
    a.local_get(0);
    a.i32_sub();
    a.i32_const(HEADER);
    a.i32_sub();
    a.i32_store(SIZE);
    store_const(&mut a, 4, STATE, FREE);
    a.end();
    store(&mut a, 1, NEXT, 4);
    store(&mut a, 2, SIZE, 0);
    store_const(&mut a, 2, STATE, LIVE_USED);
    a.local_get(2);
    a.ret();
    a.end();
    a.end();

    a.global_get(HEAP_END);
    a.local_tee(2);
    a.i64_extend_i32_u();
    a.local_get(0);
    a.i64_extend_i32_u();
    a.i64_add();
    a.i64_const(HEADER.into());
    a.i64_add();
    a.local_tee(5);
    a.trap_unless_u32();
    a.local_get(5);
    a.memory_size();
    a.i64_extend_i32_u();
    a.i64_const(16);
    a.i64_shl();
    a.local_tee(6);
    a.i64_gt_u();
    a.if_void();
    a.local_get(5);
    a.local_get(6);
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
    a.local_get(5);
    a.i32_wrap_i64();
    a.global_set(HEAP_END);
    store(&mut a, 2, SIZE, 0);
    store_const(&mut a, 2, STATE, LIVE_ZERO);
    a.local_get(2);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I64])
}

/// `(size: i64, neighbour: i32) -> (block: i32)`: like `emit_alloc`, but the block holds zeros.
pub(super) fn emit_alloc_zero(alloc: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 2=header, 3=place, 4=end
    a.local_get(0);
    a.local_get(1);
    a.call(alloc);
    a.local_tee(3);
    a.i32_const(HEADER);
    a.i32_sub();
    a.local_tee(2);
    a.i32_load(STATE);
    a.i32_const(LIVE_USED);
    a.i32_eq();
    a.if_void();
    a.local_get(3);
    load(&mut a, 2, SIZE);
    a.i32_add();
    a.local_set(4);
    a.loop_();
    for offset in [0, 8] {
        a.local_get(3);
        a.i64_const(0);
        a.i64_store(offset);
    }
    a.local_get(3);
    a.i32_const(16);
    a.i32_add();
    a.local_tee(3);
    a.local_get(4);
    a.i32_ne();
    a.br_if(0);
    a.end();
    a.end();
    a.local_get(2);
    a.i32_const(HEADER);
    a.i32_add();
    a.finish(&[VAL_I32; 3])
}

/// `(block: i32) -> ()`: nothing for 0. A block that is not live traps.
pub(super) fn emit_free(free_large: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=next, 2=previous, 3=size, 4=list, 5=scratch
    a.local_get(0);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(0);
    a.i32_const(HEADER);
    a.i32_sub();
    a.local_tee(0);
    a.i32_load(STATE);
    a.i32_const(!LIVE_KINDS);
    a.i32_and();
    a.i32_const(LIVE_ZERO);
    a.i32_ne();
    a.if_void();
    a.unreachable();
    a.end();
    store_const(&mut a, 0, STATE, FREE);
    load(&mut a, 0, NEXT);
    a.local_set(1);
    load(&mut a, 0, PREVIOUS);
    a.local_tee(2);
    a.local_get(1);
    a.i32_store(NEXT);
    a.local_get(1);
    a.if_void();
    store(&mut a, 1, PREVIOUS, 2);
    a.end();

    load(&mut a, 0, SIZE);
    a.local_tee(3);
    a.i32_const(SMALL);
    a.i32_gt_u();
    a.if_void();
    a.local_get(0);
    a.call(free_large);
    a.ret();
    a.end();
    size_class(&mut a, 3, 4, 5);
    a.local_get(0);
    a.local_get(4);
    a.i32_load(0);
    a.i32_store(NEXT);
    store(&mut a, 4, 0, 0);
    a.finish(&[VAL_I32; 5])
}

/// `(header: i32) -> ()`: puts a block on the list of large free blocks.
pub(super) fn emit_free_large() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=previous, 2=next
    let grow = |a: &mut WasmAsm, node: u32, by: u32| {
        a.local_get(node);
        end_of_block(a, node, |a| load(a, node, SIZE));
        load(a, by, SIZE);
        a.i32_add();
        a.local_get(node);
        a.i32_sub();
        a.i32_store(SIZE);
    };
    a.i32_const(LARGE_LIST);
    a.local_set(1);
    a.block();
    a.loop_();
    load(&mut a, 1, NEXT);
    a.local_tee(2);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(2);
    a.local_get(0);
    a.i32_gt_u();
    a.br_if(1);
    a.local_get(2);
    a.local_set(1);
    a.br(0);
    a.end();
    a.end();

    a.local_get(2);
    end_of_block(&mut a, 0, |a| load(a, 0, SIZE));
    a.i32_eq();
    a.if_void();
    grow(&mut a, 0, 2);
    load(&mut a, 2, NEXT);
    a.local_set(2);
    a.end();
    store(&mut a, 0, NEXT, 2);

    end_of_block(&mut a, 1, |a| load(a, 1, SIZE));
    a.local_get(0);
    a.i32_eq();
    a.if_void();
    grow(&mut a, 1, 0);
    store(&mut a, 1, NEXT, 2);
    a.else_();
    store(&mut a, 1, NEXT, 0);
    a.end();
    a.finish(&[VAL_I32, VAL_I32])
}

/// `() -> ()`: the blocks from here on belong to a new scope.
pub(super) fn emit_scope_enter(alloc: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 0=scope
    a.i64_const(32);
    a.push_scope();
    a.call(alloc);
    a.local_tee(0);
    a.i32_const(0);
    a.i32_store(NEXT);
    a.local_get(0);
    a.i32_const(HEADER);
    a.i32_add();
    a.local_tee(0);
    a.push_scope();
    a.i32_store(0);
    a.local_get(0);
    a.global_set(SCOPE);
    a.finish(&[VAL_I32])
}

/// `() -> ()`: frees the blocks of the innermost scope, however many owners they have, and goes back
/// to the one around it.
pub(super) fn emit_scope_exit(free: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 0=block that holds the scope, 1=header
    a.push_scope();
    a.i32_const(HEADER);
    a.i32_sub();
    a.local_set(0);
    a.block();
    a.loop_();
    load(&mut a, 0, NEXT);
    a.local_tee(1);
    a.i32_eqz();
    a.br_if(1);
    store_const(&mut a, 1, STATE, LIVE_USED);
    a.local_get(1);
    a.i32_const(HEADER);
    a.i32_add();
    a.call(free);
    a.br(0);
    a.end();
    a.end();
    a.push_scope();
    a.i32_load(0);
    a.global_set(SCOPE);
    a.local_get(0);
    a.call(free);
    a.finish(&[VAL_I32, VAL_I32])
}

/// `(size: i64) -> (block: i32)`: a block that lives until the call from the host ends. A container
/// around the innermost scope can hold it.
pub(super) fn emit_call_alloc(alloc: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=scope, 2=scope around it
    a.push_scope();
    a.local_tee(1);
    a.local_set(2);
    a.block();
    a.loop_();
    a.local_get(2);
    a.global_get(HOST_SCOPE);
    a.i32_eq();
    a.br_if(1);
    a.local_get(2);
    a.local_tee(1);
    a.i32_load(0);
    a.local_set(2);
    a.br(0);
    a.end();
    a.end();
    a.local_get(0);
    a.local_get(1);
    a.call(alloc);
    a.finish(&[VAL_I32, VAL_I32])
}

/// `(size: i32) -> (frame: i32)`: goes on to the next chunk and makes one that is big enough if
/// there is none.
pub(super) fn emit_stack_grow(alloc: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=chunk, 2=bytes(i64)
    let push_end = |a: &mut WasmAsm| {
        a.local_get(1);
        a.local_get(1);
        a.i32_const(HEADER);
        a.i32_sub();
        a.i32_load(SIZE);
        a.i32_add();
        a.i32_const(HEADER);
        a.i32_sub();
    };
    a.block();
    a.global_get(STACK_END);
    a.i32_load(0);
    a.local_tee(1);
    a.if_void();
    push_end(&mut a);
    a.local_get(1);
    a.i32_sub();
    a.local_get(0);
    a.i32_ge_u();
    a.br_if(1);
    a.end();
    a.local_get(0);
    a.i64_extend_i32_u();
    a.i64_const(HEADER.into());
    a.i64_add();
    a.local_tee(2);
    a.i64_const(CHUNK);
    a.local_get(2);
    a.i64_const(CHUNK);
    a.i64_gt_u();
    a.select();
    a.i32_const(ROOT);
    a.call(alloc);
    a.local_set(1);
    push_end(&mut a);
    a.global_get(STACK_END);
    a.i32_load(0);
    a.i32_store(0);
    a.global_get(STACK_END);
    a.local_get(1);
    a.i32_store(0);
    a.end();
    push_end(&mut a);
    a.global_set(STACK_END);
    a.local_get(1);
    a.finish(&[VAL_I32, VAL_I64])
}

/// The locals of a function with a frame: its address, and what the caller had in `STACK` and
/// `STACK_END`.
#[derive(Clone, Copy)]
pub(in crate::backend::codegen_wasm) struct FrameLocals {
    pub(in crate::backend::codegen_wasm) address: u32,
    pub(in crate::backend::codegen_wasm) stack: u32,
    pub(in crate::backend::codegen_wasm) stack_end: u32,
}

impl FrameLocals {
    pub(in crate::backend::codegen_wasm) fn enter(&self, size: u32, grow: u32, out: &mut Vec<u8>) {
        let mut a = WasmAsm::new();
        a.global_get(STACK);
        a.local_tee(self.stack);
        a.local_set(self.address);
        a.global_get(STACK_END);
        a.local_tee(self.stack_end);
        a.local_get(self.stack);
        a.i32_sub();
        a.i32_const(size as i32);
        a.i32_lt_u();
        a.if_void();
        a.i32_const(size as i32);
        a.call(grow);
        a.local_set(self.address);
        a.end();
        a.local_get(self.address);
        a.i32_const(size as i32);
        a.i32_add();
        a.global_set(STACK);
        out.append(&mut a.buf);
    }

    /// What is in the frame stays intact until the next call.
    pub(in crate::backend::codegen_wasm) fn leave(&self, out: &mut Vec<u8>) {
        let mut a = WasmAsm::new();
        a.local_get(self.stack);
        a.global_set(STACK);
        a.local_get(self.stack_end);
        a.global_set(STACK_END);
        out.append(&mut a.buf);
    }
}

/// `() -> ()`: leaves the scopes and frames that a call which trapped has left open. The host calls
/// this first, whether it calls the program or returns to it.
pub(super) fn emit_from_host(scope_exit: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.block();
    a.loop_();
    a.push_scope();
    a.global_get(HOST_SCOPE);
    a.i32_eq();
    a.br_if(1);
    a.push_scope();
    a.i32_const(ROOT);
    a.i32_eq();
    a.br_if(1);
    a.call(scope_exit);
    a.br(0);
    a.end();
    a.end();
    for (saved, global) in HOST {
        a.global_get(saved);
        a.global_set(global);
    }
    a.finish(&[])
}

/// Calls the import `func`, whose `params` are on no stack yet. The host can call the program again
/// from there, and what that call leaves goes away when the host returns, also if an exception of
/// the host ended it. If an exception ends the caller here too, its memory is lost: the next call of
/// the host looks the same as one from inside the import. `from_host` is `None` if the program has
/// no heap.
pub(super) fn emit_host_call(func: u32, params: &[u8], from_host: Option<u32>) -> Vec<u8> {
    let mut a = WasmAsm::new();
    let before = params.len() as u32;
    let here = before + HOST.len() as u32;
    if from_host.is_some() {
        for (at, (saved, global)) in (0..).zip(HOST) {
            a.global_get(saved);
            a.local_set(before + at);
            a.global_get(global);
            a.local_tee(here + at);
            a.global_set(saved);
        }
    }
    for param in 0..before {
        a.local_get(param);
    }
    a.call(func);
    let Some(from_host) = from_host else {
        return a.finish(&[]);
    };
    let set_host = |a: &mut WasmAsm, first_local: u32| {
        for (local, (saved, _)) in (first_local..).zip(HOST) {
            a.local_get(local);
            a.global_set(saved);
        }
    };
    set_host(&mut a, here);
    a.call(from_host);
    set_host(&mut a, before);
    a.finish(&[VAL_I32; 6])
}

/// The body of an export: `func` in a scope of its own. `copy` is there if it returns a `str`: the
/// helper that copies the text to the scope around it, and the first address of the heap. A text
/// before that is part of the module.
pub(in crate::backend::codegen_wasm) fn emit_export(
    params: u32,
    func: u32,
    copy: Option<(u32, u32)>,
    [from_host, scope_enter, scope_exit]: [u32; 3],
) -> Vec<u8> {
    let mut a = WasmAsm::new();
    a.call(from_host);
    a.call(scope_enter);
    for param in 0..params {
        a.local_get(param);
    }
    a.call(func);
    let Some((copy, heap)) = copy else {
        a.call(scope_exit);
        return a.finish(&[]);
    };
    a.local_tee(params);
    a.i64_const(heap.into());
    a.i64_ge_u();
    a.if_void();
    a.local_get(params);
    a.push_scope();
    a.i32_load(0);
    a.call(copy);
    a.local_set(params);
    give_to_host(&mut a, params);
    a.end();
    a.call(scope_exit);
    a.local_get(params);
    a.finish(&[VAL_I64])
}

/// Lets the host free the text in local `str`, which is a block of its own.
pub(super) fn give_to_host(a: &mut WasmAsm, str: u32) {
    a.local_get(str);
    a.i32_wrap_i64();
    a.i32_const(HEADER);
    a.i32_sub();
    a.i32_const(LIVE_HOST);
    a.i32_store(STATE);
}

/// `(str: i64) -> ()`: the host frees a text that it made or got as a result. `heap` is the first
/// address of the heap. There is nothing to free for a text that is part of the module and for 0,
/// the empty text. Any other value that is not the address of such a text traps.
pub(in crate::backend::codegen_wasm) fn emit_host_str_free(
    heap: u32,
    from_host: u32,
    free: u32,
) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=address, 2=header
    a.call(from_host);
    a.local_get(0);
    a.i64_eqz();
    a.local_get(0);
    a.i64_const(WASM_DATA_BASE.into());
    a.i64_ge_u();
    a.local_get(0);
    a.i64_const(heap.into());
    a.i64_lt_u();
    a.i32_and();
    a.i32_or();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(0);
    a.trap_unless_u32();
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_const(HEADER);
    a.i32_sub();
    a.local_set(2);

    let trap_if = |a: &mut WasmAsm| {
        a.if_void();
        a.unreachable();
        a.end();
    };
    a.local_get(2);
    a.i32_const(heap as i32);
    a.i32_lt_u();
    a.local_get(1);
    a.global_get(HEAP_END);
    a.i32_ge_u();
    a.i32_or();
    a.local_get(2);
    a.i32_const(heap as i32);
    a.i32_sub();
    a.i32_const(HEADER - 1);
    a.i32_and();
    a.i32_or();
    trap_if(&mut a);
    load(&mut a, 2, STATE);
    a.i32_const(LIVE_HOST);
    a.i32_ne();
    trap_if(&mut a);
    load(&mut a, 2, PREVIOUS);
    a.i32_load(NEXT);
    a.local_get(2);
    a.i32_ne();
    trap_if(&mut a);
    a.local_get(1);
    a.call(free);
    a.finish(&[VAL_I32, VAL_I32])
}

/// Adds `change` to the state of the block of the container in local `container`.
fn change_state(a: &mut WasmAsm, container: u32, change: i32) {
    for _ in 0..2 {
        a.local_get(container);
        a.i32_const(HEADER);
        a.i32_sub();
    }
    a.i32_load(STATE);
    a.i32_const(change);
    a.i32_add();
    a.i32_store(STATE);
}

/// `(container: i64) -> ()`: one more owner.
pub(super) fn emit_retain() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=container
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.if_void();
    change_state(&mut a, 1, SHARE);
    a.end();
    a.finish(&[VAL_I32])
}

/// Pushes whether the container in local `container` has more than one owner.
fn push_shared(a: &mut WasmAsm, container: u32) {
    a.local_get(container);
    a.i32_const(HEADER);
    a.i32_sub();
    a.i32_load(STATE);
    a.i32_const(LIVE_ZERO + LIVE_KINDS);
    a.i32_gt_u();
}

/// Returns from the helper if the container in local `container` has another owner, which keeps it.
pub(super) fn end_share(a: &mut WasmAsm, container: u32) {
    push_shared(a, container);
    a.if_void();
    change_state(a, container, -SHARE);
    a.ret();
    a.end();
}

/// `(container: i64) -> (last: i64)`: one owner less, unless it is the last one.
pub(super) fn emit_last() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=container
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.i64_const(0);
    a.ret();
    a.end();
    push_shared(&mut a, 1);
    a.if_void();
    change_state(&mut a, 1, -SHARE);
    a.i64_const(0);
    a.ret();
    a.end();
    a.i64_const(1);
    a.finish(&[VAL_I32])
}

/// `(container: i64) -> ()` for a `Vec` or a `StrBuf`: `[data: i32, ..]`, where the block of the data
/// begins `before_data` bytes earlier.
pub(super) fn emit_drop(free: u32, before_data: i32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=container, 2=data
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    end_share(&mut a, 1);
    load(&mut a, 1, 0);
    a.local_tee(2);
    a.if_void();
    a.local_get(2);
    a.i32_const(before_data);
    a.i32_sub();
    a.call(free);
    a.end();
    a.local_get(1);
    a.call(free);
    a.finish(&[VAL_I32, VAL_I32])
}

/// `(from: i32, to: i32, bytes: i32) -> ()` in words of 8 bytes, so it can copy up to 7 bytes more.
/// Both blocks need room for them. A block has it if the copy begins where the block does, because
/// its size is a multiple of 16.
pub(super) fn emit_copy_words() -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 3=end of the source
    a.local_get(0);
    a.local_get(2);
    a.i32_add();
    a.local_set(3);
    a.block();
    a.loop_();
    a.local_get(0);
    a.local_get(3);
    a.i32_ge_u();
    a.br_if(1);
    a.local_get(1);
    a.local_get(0);
    a.i64_load(0);
    a.i64_store(0);
    for place in [0, 1] {
        a.local_get(place);
        a.i32_const(8);
        a.i32_add();
        a.local_set(place);
    }
    a.br(0);
    a.end();
    a.end();
    a.finish(&[VAL_I32])
}

/// Pushes the innermost scope, as the neighbour of a new block.
pub(in crate::backend::codegen_wasm) fn push_scope(out: &mut Vec<u8>) {
    out.push(0x23); // global.get
    write_u32_leb(out, SCOPE);
}

impl WasmAsm {
    pub(super) fn push_scope(&mut self) {
        push_scope(&mut self.buf);
    }

    /// New blocks live as long as the instance until `back_to_scope`. Local `scope` keeps the scope.
    pub(super) fn open_root_scope(&mut self, scope: u32) {
        self.push_scope();
        self.local_set(scope);
        self.i32_const(ROOT);
        self.global_set(SCOPE);
    }

    pub(super) fn back_to_scope(&mut self, scope: u32) {
        self.local_get(scope);
        self.global_set(SCOPE);
    }

    /// Pops the size (`i64`) and pushes a new block of the innermost scope.
    pub(super) fn alloc(&mut self, alloc: u32) {
        self.push_scope();
        self.call(alloc);
    }
}
