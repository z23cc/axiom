#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod support;

use axiom::ssa::{lower_and_optimize_module, SsaOp};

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
            let mut v: Vec<u64> = [99, 98, u64.MAX, 0, 9223372036854775808, 7, 7, 0, 1, u64.MAX, 7];
            sort(mut v, 11, 11);
            sort(mut v, 10, 11);
            sort(mut v, 2, 11);
            let expected: Vec<u64> = [99, 98, 0, 0, 1, 7, 7, 7, 9223372036854775808, u64.MAX, u64.MAX];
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
        (SORT.to_owned(), "u64.MAX, 4", "arithmetic overflow", 101),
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
