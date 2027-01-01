//! A named element borrows while its owner and the slot are both stable.
use crate::engines;
use crate::support;

fn read_retains(source: &str) -> bool {
    let (ssa, _) = support::cli(source, &["build", "--emit-ssa"], 0);
    let body = ssa
        .split_once("fn @read(")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    body.contains("_retain")
}

#[test]
fn index_get_and_iteration_borrow_until_the_last_use() {
    let source = "module a
        fn read(v: Vec<Vec<u64>>) -> u64 {
            let mut t = 0;
            for i in 0..v.len() {
                let r = v[i];
                let q = v.get(i);
                t += r.len() + q[0];
            }
            for r in v { t += r.len(); }
            t
        }
        fn main() -> u64 { let v = [[7, 8], [9]]; read(v) }";
    assert!(!read_retains(source));
    engines::agree(source, 22);

    let source = "module a
        fn read(mut v: Vec<Vec<u64>>) -> u64 {
            let x = v[0]; let n = x.len(); v.set(0, [1]); n
        }
        fn main() -> u64 { let mut v = [[7, 8, 9]]; read(mut v) }";
    assert!(!read_retains(source));
    engines::agree(source, 3);
}

#[test]
fn a_later_iteration_can_still_need_the_original_row() {
    let source = "module a
        fn read(mut v: Vec<Vec<u64>>) -> u64 {
            let x = v[0];
            let mut n = 0;
            for i in 0..3 { n += x.len(); v[0] = [2]; }
            n
        }
        fn main() -> u64 { let mut v = [[7, 8, 9]]; read(mut v) }";
    assert!(read_retains(source));
    engines::agree(source, 9);
}

#[test]
fn a_table_can_hold_another_handle_to_the_same_rows() {
    let source = "module a
        table T { rows: Vec<Vec<u64>> }
        fn change(k: Key<T>) uses { T } { T[k].rows.set(0, [1]); }
        fn read(v: Vec<Vec<u64>>, k: Key<T>) -> u64 uses { T } {
            let x = v[0]; change(k); x.len()
        }
        fn main() -> u64 uses { T } {
            let v = [[7, 8, 9]]; let k = T.insert(v); read(T[k].rows, k)
        }";
    assert!(read_retains(source));
    // Only the interpreter supports a container in a table column.
    engines::runs(source, &[&["run"]], "3");
}

#[test]
fn a_reader_can_outlive_a_slot_an_iteration_or_a_temporary() {
    for body in [
        "let v = rows(); let mut a = take v; let x = a.get(0); a.set(0, [1]); x.len()",
        "let mut v = rows(); let x = v[0]; replace(mut v); x.len()",
        "let mut v = rows(); let x = v[0]; v = [[2]]; x.len()",
        "let x = rows().get(0); x.len()",
        "let mut v = rows(); let mut saved = Vec.new();
         for x in v { saved = x.clone(); } v.set(0, [1]); saved.len()",
        "let mut v = rows(); let x = v.get(0); let mut saved = Vec.new();
         if x.len() > 1 { saved = x.clone(); } v.set(0, [1]); saved.len()",
        "let mut v = rows(); let x = v[0]; let size = |i| x.len() + i; v.set(0, [1]); size(0)",
    ] {
        let source = format!(
            "module a
            fn rows() -> Vec<Vec<u64>> {{ [[7, 8, 9]] }}
            fn replace(mut v: Vec<Vec<u64>>) {{ v.set(0, [1]); }}
            fn main() -> u64 {{ {body} }}"
        );
        engines::agree(&source, 3);
    }
}
