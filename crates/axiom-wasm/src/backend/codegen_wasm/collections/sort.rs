//! `sort` of a vector. The sort is not stable, and NaNs or zeros with different bits are equal, so it
//! takes the same steps as `axiom_vec_sort_f64` in the C runtime to leave them in the same order.

use super::WasmAsm;
use crate::backend::codegen_wasm::{VAL_I32, VAL_I64};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::backend::codegen_wasm) enum SortKey {
    U64,
    I64,
    F64,
    Str,
}

/// How two elements compare; `Str` has the helper that says whether a text is greater.
#[derive(Clone, Copy)]
pub(super) enum Compare {
    U64,
    I64,
    F64,
    Str(u32),
}

/// A range with at most this many bytes between its first and its last element is not divided.
const SMALL_RANGE: i32 = 16 * 8;

/// `(vec: i64) -> ()`.
pub(super) fn emit_vec_sort(sort_range: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    // locals: 1=vec, 2=len, 3=data
    a.local_get(0);
    a.i32_wrap_i64();
    a.local_tee(1);
    a.i32_eqz();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(4);
    a.local_tee(2);
    a.i32_const(2);
    a.i32_lt_u();
    a.if_void();
    a.ret();
    a.end();
    a.local_get(1);
    a.i32_load(0);
    a.local_tee(3);
    a.local_get(3);
    a.local_get(2);
    a.i32_const(1);
    a.i32_sub();
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.call(sort_range);
    a.finish(&[VAL_I32, VAL_I32, VAL_I32])
}

fn load(a: &mut WasmAsm, place: u32) {
    a.local_get(place);
    a.i64_load(0);
}

/// Moves the address in local `place` by one element.
fn step(a: &mut WasmAsm, place: u32, forward: bool) {
    a.local_get(place);
    a.i32_const(8);
    if forward {
        a.i32_add();
    } else {
        a.i32_sub();
    }
    a.local_set(place);
}

/// Pushes whether the element in local `x` comes before the one in local `y`. A NaN comes after
/// every number.
fn before(a: &mut WasmAsm, compare: Compare, x: u32, y: u32) {
    match compare {
        Compare::U64 => {
            a.local_get(x);
            a.local_get(y);
            a.i64_lt_u();
        }
        Compare::I64 => {
            a.local_get(x);
            a.local_get(y);
            a.i64_lt_s();
        }
        Compare::F64 => {
            let number = |a: &mut WasmAsm, local: u32| {
                a.local_get(local);
                a.f64_reinterpret_i64();
            };
            number(a, x);
            number(a, x);
            a.f64_eq();
            number(a, x);
            number(a, y);
            a.f64_ge();
            a.i32_eqz();
            a.i32_and();
        }
        Compare::Str(str_gt) => {
            a.local_get(y);
            a.local_get(x);
            a.call(str_gt);
        }
    }
}

/// `(lo: i32, hi: i32) -> ()`: sorts from the element at the address `lo` to the one at `hi`. `own` is
/// the index of this function, which calls itself for the shorter part of the range.
pub(super) fn emit_sort_range(compare: Compare, own: u32) -> Vec<u8> {
    let mut a = WasmAsm::new();
    const LO: u32 = 0;
    const HI: u32 = 1;
    const MID: u32 = 2;
    const I: u32 = 3;
    const J: u32 = 4;
    const PIVOT: u32 = 5;
    const X: u32 = 6;
    const Y: u32 = 7;
    let is_before = |a: &mut WasmAsm, x: u32, y: u32| before(a, compare, x, y);
    // The elements at the two places are in `X` and `Y`.
    let swap = |a: &mut WasmAsm, first: u32, second: u32| {
        a.local_get(first);
        a.local_get(Y);
        a.i64_store(0);
        a.local_get(second);
        a.local_get(X);
        a.i64_store(0);
    };

    a.loop_();
    a.local_get(HI);
    a.local_get(LO);
    a.i32_le_u();
    a.if_void();
    a.ret();
    a.end();

    a.local_get(HI);
    a.local_get(LO);
    a.i32_sub();
    a.i32_const(SMALL_RANGE);
    a.i32_le_u();
    a.if_void();
    emit_insertion_sort(&mut a, is_before);
    a.ret();
    a.end();

    a.local_get(LO);
    a.local_get(HI);
    a.local_get(LO);
    a.i32_sub();
    a.i32_const(4);
    a.i32_shr_u();
    a.i32_const(3);
    a.i32_shl();
    a.i32_add();
    a.local_set(MID);
    for (first, second) in [(LO, MID), (LO, HI), (MID, HI)] {
        load(&mut a, first);
        a.local_set(X);
        load(&mut a, second);
        a.local_set(Y);
        is_before(&mut a, Y, X);
        a.if_void();
        swap(&mut a, first, second);
        a.end();
    }

    load(&mut a, MID);
    a.local_set(PIVOT);
    a.local_get(LO);
    a.local_set(I);
    a.local_get(HI);
    a.local_set(J);
    a.block();
    a.loop_();
    for (place, element, forward) in [(I, X, true), (J, Y, false)] {
        a.block();
        a.loop_();
        load(&mut a, place);
        a.local_set(element);
        if forward {
            is_before(&mut a, element, PIVOT);
        } else {
            is_before(&mut a, PIVOT, element);
        }
        a.i32_eqz();
        a.br_if(1);
        step(&mut a, place, forward);
        a.br(0);
        a.end();
        a.end();
    }
    a.local_get(I);
    a.local_get(J);
    a.i32_ge_u();
    a.br_if(1);
    swap(&mut a, I, J);
    step(&mut a, I, true);
    step(&mut a, J, false);
    a.br(0);
    a.end();
    a.end();

    a.local_get(J);
    a.local_get(LO);
    a.i32_sub();
    a.local_get(HI);
    a.local_get(J);
    a.i32_sub();
    a.i32_lt_u();
    a.if_void();
    a.local_get(LO);
    a.local_get(J);
    a.call(own);
    a.local_get(J);
    a.i32_const(8);
    a.i32_add();
    a.local_set(LO);
    a.else_();
    a.local_get(J);
    a.i32_const(8);
    a.i32_add();
    a.local_get(HI);
    a.call(own);
    a.local_get(J);
    a.local_set(HI);
    a.end();
    a.br(0);
    a.end();
    a.finish(&[VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I64, VAL_I64])
}

/// Uses the locals of `emit_sort_range`: the range is in 0 and 1, `i` in 3 and `j` in 4, where `j` is
/// the place after the element that is compared.
fn emit_insertion_sort(a: &mut WasmAsm, is_before: impl Fn(&mut WasmAsm, u32, u32)) {
    let (lo, hi, i, j, moved, other) = (0, 1, 3, 4, 5, 6);
    a.local_get(lo);
    a.local_set(i);
    a.block();
    a.loop_();
    step(a, i, true);
    a.local_get(i);
    a.local_get(hi);
    a.i32_gt_u();
    a.br_if(1);
    load(a, i);
    a.local_set(moved);
    a.local_get(i);
    a.local_set(j);
    a.block();
    a.loop_();
    a.local_get(j);
    a.local_get(lo);
    a.i32_le_u();
    a.br_if(1);
    a.local_get(j);
    a.i32_const(8);
    a.i32_sub();
    a.i64_load(0);
    a.local_set(other);
    is_before(a, moved, other);
    a.i32_eqz();
    a.br_if(1);
    a.local_get(j);
    a.local_get(other);
    a.i64_store(0);
    step(a, j, false);
    a.br(0);
    a.end();
    a.end();
    a.local_get(j);
    a.local_get(moved);
    a.i64_store(0);
    a.br(0);
    a.end();
    a.end();
}
