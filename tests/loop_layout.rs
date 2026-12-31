#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::support;

const JIT: &[&str] = &["run", "--jit"];
const FAST: &[&str] = &["build", "--fast", "-o", "./app", "--run"];

fn runs(source: &str, expected: u64) {
    for (args, marker) in [(JIT, "JIT"), (FAST, "Built Direct")] {
        let (out, err) = support::cli(source, args, 0);
        assert!(
            out.contains(marker) && out.trim_end().ends_with(&format!(" {expected}")),
            "{args:?} expected {expected}: {out} {err}"
        );
    }
}

#[test]
fn partition_keeps_both_sides_of_the_branch_and_the_exit_index() {
    runs(
        "module partition
         fn split(mut v: Vec<u64>, lo: u64, hi: u64) -> u64 {
             let pivot = v.get(hi - 1);
             let mut i = lo;
             let mut j = lo;
             while j < hi - 1 {
                 let x = v.get(j);
                 if x < pivot {
                     let y = v.get(i);
                     v.set(i, x);
                     v.set(j, y);
                     i += 1;
                 }
                 j += 1;
             }
             let last = v.get(i);
             v.set(i, pivot);
             v.set(hi - 1, last);
             i
         }
         fn main() -> u64 {
             let mut v = [91, 92, 8, 2, 11, 4, 1, 7, U64.MAX, 0, 7, 99];
             let cut = split(mut v, 2, 11);
             let expected = [91, 92, 2, 4, 1, 0, 7, 7, U64.MAX, 8, 11, 99];
             for k in 0..12 { assert(v.get(k) == expected.get(k)); }
             cut
         }",
        6,
    );
}

#[test]
fn rotated_loop_swaps_once_per_trip_and_never_on_empty_ranges() {
    runs(
        "module alternating
         fn paint(mut v: Vec<u64>, lo: u64, hi: u64) -> u64 {
             let mut i = lo;
             let mut a = 3;
             let mut b = 8;
             while i < hi {
                 v.set(i, a);
                 let saved = a;
                 a = b;
                 b = saved;
                 i += 1;
             }
             a * 10 + b
         }
         fn main() -> u64 {
             let mut v = [11, 22, 33, 44, 55, 66, 77];
             let empty = paint(mut v, 7, 7);
             let reversed = paint(mut v, U64.MAX, 2);
             let one = paint(mut v, 1, 2);
             let two = paint(mut v, 2, 4);
             let three = paint(mut v, 4, 7);
             assert(empty == 38 && reversed == 38 && one == 83 && two == 38);
             let expected = [11, 3, 3, 8, 3, 8, 3];
             for k in 0..7 { assert(v.get(k) == expected.get(k)); }
             three
         }",
        83,
    );
}

#[test]
fn inner_break_and_normal_exit_both_resume_the_outer_loop() {
    runs(
        "module nested
         fn suffixes(mut v: Vec<u64>, start: u64, end: u64) -> u64 {
             let mut i = start;
             while i < end {
                 let mut j = i;
                 let mut digits = 0;
                 while j < end {
                     let x = v.get(j);
                     if x == 0 { break; }
                     digits = digits * 10 + x;
                     j += 1;
                 }
                 v.set(i, digits);
                 i += 1;
             }
             i
         }
         fn main() -> u64 {
             let mut v = [99, 0, 2, 3, 0, 4, 5];
             let stop = suffixes(mut v, 1, 7);
             let expected = [99, 0, 23, 3, 0, 45, 5];
             for k in 0..7 { assert(v.get(k) == expected.get(k)); }
             stop
         }",
        7,
    );
}

#[test]
fn loop_header_rechecks_fallible_operations_after_the_backedge() {
    for (last, fault, status) in [
        ("U64.MAX", "arithmetic overflow", 101),
        ("2", "Vec index 3 out of bounds (len=3)", 102),
    ] {
        let source = format!(
            "module header
            fn scan(mut v: Vec<u64>, start: u64) -> u64 {{
                let mut i = start;
                while v.get(i) + 1 < 6 {{
                    v.set(i, 9);
                    i += 1;
                }}
                i
            }}
            fn main() -> u64 {{
                let mut v = [99, 1, {last}];
                scan(mut v, 1)
            }}"
        );
        for (args, exit) in [(JIT, 1), (FAST, status)] {
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains(fault),
                "{args:?} expected {fault}: {out} {err}"
            );
        }
    }
}
