#[path = "support/engines.rs"]
mod engines;
mod support;

use engines::{agree_all, refused, runs, ALL};

#[test]
fn map_snapshots_keep_the_element_type_and_insertion_order() {
    agree_all(
        "type Signed = i64; struct Holder { m: Map<u64, i64> }",
        "",
        &[
            (
                "let mut m = Map<i64, i64>.new(); m.set(-14, -10);
                 let k = m.keys(); let v = m.values();
                 if k[0] / 2 == -7 && v[0] / 2 == -5 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut m = Map<i64, i64>.new(); m.set(-14, -10);
                 if m.keys().get(0) / 2 == -7 && m.values().get(0) / 2 == -5 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut m = Map<i64, i64>.new(); m.set(-14, -10); let mut n = 0;
                 for x in m.values() { if x / 2 == -5 { n += 1; } }
                 for (k, x) in m { if k / 2 == -7 && x / 2 == -5 { n += 2; } } n",
                3,
            ),
            (
                r#"let mut m = Map<str, Signed>.new(); m.set("abc", -14);
                 let k = m.keys(); let v = m.values();
                 if k[0] == "abc" && v[0] / 2 == -7 { 1 } else { 0 }"#,
                1,
            ),
            (
                r#"let mut m = Map.new_str(); m.set("abc", 1);
                 let keys = m.keys(); keys[0].len()"#,
                3,
            ),
            (
                r#"let mut m = Map.with_capacity_str(3); m.set("abc", 1);
                 let keys = m.keys(); keys[0].len()"#,
                3,
            ),
            (
                "let mut h = new Holder { m: Map<u64, i64>.new() }; h.m.set(1, -14);
                 let v = h.m.values(); if v[0] / 2 == -7 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut m = Map<bool, bool>.new(); m.set(true, false); m.set(false, true);
                 let k = m.keys(); let v = m.values();
                 if k[0] && !k[1] && !v[0] && v[1] { 1 } else { 0 }",
                1,
            ),
            (
                "let mut m = Map<u64, i64>.new(); m.set(1, -14);
                 let v: Vec<i64> = m.values(); if v[0] / 2 == -7 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut m = Map<u64, u8>.new(); m.set(2, 200); m.set(1, 7);
                 let v = m.values(); v.get(1)",
                7,
            ),
            (
                "let mut m = Map<u64, f32>.new(); m.set(2, 1.5); m.set(1, 2.5);
                 let v = m.values(); if v[1] == 2.5 { 1 } else { 0 }",
                1,
            ),
        ],
    );
}

#[test]
fn signed_snapshots_sort_and_reduce_in_signed_order() {
    for (ty, insert, read) in [
        ("u64, i64", "m.set(1, 3); m.set(2, -7);", "values"),
        ("i64, u64", "m.set(3, 1); m.set(-7, 2);", "keys"),
    ] {
        let source = format!(
            "module m fn main() -> u64 {{
            let mut m = Map<{ty}>.new(); {insert}
            let mut v = m.{read}(); v.sort();
            let z: i64 = 0;
            if v[0] == -7 && m.{read}().fold(z, |a, x| a + x) == -4
                && m.{read}().filter(|x| x < 0).count() == 1
                && m.{read}().map(|x| x).sum() == -4 {{ 1 }} else {{ 0 }}
        }}"
        );
        engines::agree(&source, 1);
    }
}

#[test]
fn word_snapshots_cannot_be_passed_as_packed_vectors() {
    for ty in ["u8", "f32"] {
        let source = format!(
            "module m
             fn packed(v: Vec<{ty}>) -> u64 {{ v.len() }}
             fn main() -> u64 {{ let m = Map<u64, {ty}>.new(); packed(m.values()) }}"
        );
        let report = refused(&source, "TYPE_MISMATCH");
        assert!(report.contains(&format!("expects Vec<{ty}>")), "{report}");
    }
}

#[test]
fn the_interpreter_iterates_over_struct_values() {
    let source = "module m
struct P { a: u64, b: u64 }
fn main() -> u64 {
    let mut m = Map<u64, P>.new(); m.set(1, new P { a: 3, b: 4 });
    let mut s = 0;
    for x in m.values() { s += x.a + x.b; }
    for (k, x) in m { s += k * x.b; }
    s
}";
    runs(source, &ALL[..1], "11");
}

#[test]
fn snapshots_keep_rows_after_clear_and_release_them_on_drop() {
    let items = "module m
fn turn() -> u64 {
    let mut m = Map<u64, Vec<u64>>.new();
    m.set(1, [5, 6]); m.set(2, [8, 9]);
    let rows = m.values(); m.clear();
    let a = rows[0]; let b = rows[1];
    a[1] * 10 + b[0]
}";
    let main = "fn main() -> u64 uses { Mem } {
    let before = Mem.live_allocs(); let mut sum = 0;
    for i in 0..3 { sum += turn(); }
    if Mem.live_allocs() == before { sum } else { 0 }
}";
    runs(&format!("{items}\n{main}"), ALL, "204");
    // Wasm has no allocation counter.
    engines::wasm_gives(&format!("{items}\nfn main() -> u64 {{ turn() }}"), 68);
}

#[test]
fn a_snapshot_row_cannot_be_returned_as_a_number() {
    let source = "module m fn main() -> u64 {
        let mut m = Map<u64, Vec<u64>>.new(); m.set(1, [5, 6]);
        let v = m.values(); v[0]
    }";
    refused(source, "RETURN_TYPE_MISMATCH");
}

#[test]
fn a_snapshot_cannot_share_a_value_with_custom_drop() {
    let source = "module m
        struct R { n: u64 }
        impl Drop for R { fn drop(self) {} }
        fn main() -> u64 {
            let mut m = Map<u64, R>.new(); m.set(1, new R { n: 7 });
            m.values().len()
        }";
    refused(source, "DROP_IN_VEC");
}

#[test]
fn narrow_snapshots_have_a_writable_type() {
    engines::agree(
        "module m
         fn main() -> u64 {
             let mut a = Map<u8, u16>.new();
             a.set(255, 65535);
             let k: Vec<u64> = a.keys();
             let v: Vec<u16> = a.values();
             let mut b = Map<u32, i32>.new();
             b.set(4294967295, -14);
             let keys: Vec<u32> = b.keys();
             let mut values: Vec<i32> = b.values();
             values.push(-7);
             let mut c = Map<u64, u8>.new();
             c.set(1, 200);
             let bytes: Vec<u64> = c.values();
             let mut d = Map<u64, f32>.new();
             d.set(1, 1.5);
             let floats: Vec<f64> = d.values();
             if k[0] == 255 && v[0] == 65535 && keys[0] == 4294967295
                 && values[0] / 2 == values[1] && bytes[0] == 200 && floats[0] == 1.5 {
                 1
             } else { 0 }
         }",
        1,
    );
}

#[test]
fn narrow_snapshot_writes_check_the_original_range() {
    for (ty, wide, too_big) in [
        ("i32", "i64", "2147483648"),
        ("u16", "u64", "65536"),
        ("u32", "u64", "4294967296"),
    ] {
        let source = format!(
            "module m fn main() -> u64 {{
            let m = Map<u64, {ty}>.new();
            let mut v: Vec<{ty}> = m.values();
            v.push({too_big}); v.len()
        }}"
        );
        let (out, _) = support::cli(&source, &["check"], 2);
        assert!(out.contains(&format!("refinement_violated({ty})")), "{out}");
        refused(
            &source.replace(&format!("Vec<{ty}>"), &format!("Vec<{wide}>")),
            "ELEMENT_CONDITION_MISMATCH",
        );
    }
}
