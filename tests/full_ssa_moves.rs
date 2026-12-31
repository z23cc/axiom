#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::support;

use axiom::ssa::{SsaOp, lower_and_optimize_module};

const SORT: &str = r#"module moves
fn sort(mut v: Vec<u64>, lo: u64, hi: u64) {
    if lo + 1 < hi {
        let last = hi - 1;
        let pivot = v.get(last);
        let mut i = lo;
        let mut j = lo;
        let mut a = pivot;
        let mut b = pivot +% 1;
        while j < last {
            let x = v.get(j);
            if x < pivot {
                let y = v.get(i);
                v.set(i, x);
                v.set(j, y);
                i = i + 1;
            }
            let saved = a;
            a = b;
            b = saved;
            j = j +% 1;
        }
        let tmp = v.get(i);
        v.set(i, pivot);
        v.set(last, tmp);
        assert(a == pivot +% ((last - lo) & 1));
        sort(mut v, lo, i);
        sort(mut v, i + 1, hi);
    }
}
"#;

const JIT: &[&str] = &["run", "--jit"];
const FAST: &[&str] = &["build", "--fast", "-o", "./app", "--run"];

#[test]
fn recursive_partition_exercises_unchecked_access_and_parallel_phi_moves() {
    let mut module = axiom::parser::parse_module(SORT).unwrap();
    axiom::mono::specialize_module(&mut module);
    let ssa = lower_and_optimize_module(&module);
    let f = ssa.functions.iter().find(|f| f.name == "sort").unwrap();
    f.verify_ssa().unwrap();
    assert!(f.is_full_ssa);
    let (mut read, mut write) = (false, false);
    for inst in f.blocks.iter().flat_map(|bb| &bb.insts) {
        match inst.op {
            SsaOp::VecGet { unchecked, .. } => read |= unchecked,
            SsaOp::VecSet { unchecked, .. } => write |= unchecked,
            _ => {}
        }
    }
    assert!(read && write, "{}", f.dump());
    // A and B must read each other's old value on the same incoming edge.
    let swap = f.blocks.iter().any(|bb| {
        bb.phis.iter().any(|a| {
            a.incoming.iter().any(|&(edge, src)| {
                src != a.id
                    && bb
                        .phis
                        .iter()
                        .any(|b| b.id == src && b.incoming.contains(&(edge, a.id)))
            })
        })
    });
    assert!(swap, "{}", f.dump());
}

#[test]
fn partition_preserves_the_prefix_and_sorts_through_the_last_element() {
    let source = format!("{SORT}
        fn main() -> u64 {{
            let mut v: Vec<u64> = [99, 98, U64.MAX, 0, 9223372036854775808, 7, 7, 0, 1, U64.MAX, 7];
            sort(mut v, 11, 11);
            sort(mut v, 10, 11);
            sort(mut v, 2, 11);
            let expected: Vec<u64> = [99, 98, 0, 0, 1, 7, 7, 7, 9223372036854775808, U64.MAX, U64.MAX];
            for i in 0..11 {{ if v.get(i) != expected.get(i) {{ return i + 1; }} }}
            0
        }}");
    for (args, marker) in [(JIT, "JIT"), (FAST, "Built Direct")] {
        let (out, err) = support::cli(&source, args, 0);
        assert!(
            out.contains(marker) && out.trim_end().ends_with(" 0"),
            "{args:?}: {out} {err}"
        );
    }
}

#[test]
fn partition_keeps_unproven_bounds_and_checked_addition() {
    for (sort, range, fault, status) in [
        (
            SORT.to_owned(),
            "1, 5",
            "Vec index 4 out of bounds (len=4)",
            102,
        ),
        (
            SORT.replace("v.set(last, tmp)", "v.set(hi, tmp)"),
            "1, 4",
            "Vec set index 4 out of bounds (len=4)",
            102,
        ),
        (SORT.to_owned(), "U64.MAX, 4", "arithmetic overflow", 101),
    ] {
        let source = format!(
            "{sort}
            fn main() -> u64 {{
                let mut v: Vec<u64> = [9, 3, 2, 1];
                sort(mut v, {range});
                v.get(1)
            }}"
        );
        for (args, exit) in [(JIT, 1), (FAST, status)] {
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains(fault),
                "{range} {args:?}: {out} {err}"
            );
        }
    }
}

// The bounds failure call must not change the register cache seen by the
// successful store. Keep the surrounding code to reproduce register pressure.
fn check_live_after_set(source: &str, expected: u64) {
    for (args, marker) in [(JIT, "JIT"), (FAST, "Built Direct")] {
        let (out, err) = support::cli(source, args, 0);
        assert!(
            out.contains(marker) && out.trim_end().ends_with(&format!(" {expected}")),
            "{args:?} expected {expected}, got {out} {err}"
        );
    }
}

#[test]
fn checked_field_store_preserves_live_operands_with_cached_vector_base() {
    let source = r#"module repro
struct Bx { q: Vec<u64>, z: u64 }
fn fresh(k: u64) -> Vec<u64> { let mut q: Vec<u64> = Vec.with_capacity(2); q.push(k); q.push(k); q }
fn work(mut v: Vec<u64>, n: u64) -> u64 {
    let mut b: Bx = new Bx { q: fresh(n), z: n };
    let i: u64 = (n *% 7 +% 1) % 2;
    let x: u64 = n *% 13 +% 5;
    b.q.set(i, x);
    if x *% 1000 +% i > 7000 { return 77; }
    if n > 1 {
        let p: u64 = v.get(n - 1);
        let mut j: u64 = 0;
        while j < n - 1 {
            v.set(j, p);
            j = j + 1;
        }
        return 1 +% work(mut v, n / 2);
    }
    5
}
fn main() -> u64 {
    let mut v: Vec<u64> = Vec.with_capacity(16);
    let mut i: u64 = 0;
    while i < 16 { v.push(i); i = i + 1; }
    work(mut v, 16)
}
"#;
    check_live_after_set(source, 77);
}

#[test]
fn checked_store_preserves_live_operands_across_recursive_calls() {
    let source = r#"fn work(mut v: Vec<u64>, mut u: Vec<u64>, n: u64, d: u64, p0: u64, p1: u64) -> u64 {
    let mut acc: u64 = 7;
    let t1: u64 = (p1 *% 13 +% 47) % 16;
    acc = acc *% 31 +% p0;
    let t2: u64 = t1 *% 87 +% p1;
    v.set(t1, p0);
    let t4: u64 = p0 *% 76 +% t2;
    if n > 1 {
        let t7: u64 = u.get(n - 1);
        let mut t5: u64 = 0;
        let mut t10: u64 = t4;
        let mut t11: u64 = t4;
        while t5 < n - 1 {
            t5 = t5 + 1;
        }
        acc = acc *% 17 +% t10;
        acc = acc *% 17 +% t11;
        if d > 0 { acc = acc *% 3 +% work(mut v, mut u, n - 1, d - 1, p1, p0); }
    }
    acc +% v.len()
}
fn main() -> u64 {
    let mut v: Vec<u64> = Vec.with_capacity(16);
    let mut u: Vec<u64> = Vec.with_capacity(16);
    let mut i: u64 = 0;
    while i < 16 { v.push((i * 7 + 71) % 23); u.push((i * 5 + 3) % 19); i = i + 1; }
    let blocker: Vec<u64> = Vec.with_capacity(64);
    let z: u64 = work(mut v, mut u, 16, 3, 63, 582);
    let mut h: u64 = z; let mut k: u64 = 0;
    h +% blocker.len()
}
"#;
    check_live_after_set(source, 5_313_104);
}
