use crate::engines;

#[test]
fn negative_literals_select_i64_unless_the_vector_is_typed() {
    engines::agree_all(
        "",
        "",
        &[
            ("let v = [0, -1]; if v.get(1) < 0 { 1 } else { 0 }", 1),
            ("let v = [-8, 0]; if v[0] / 2 == -4 { 1 } else { 0 }", 1),
            (
                "let v = [0, -8, 1]; if v.get(1) / 2 == -4 { 1 } else { 0 }",
                1,
            ),
            (
                "let v: Vec<u64> = [0, -1]; if v.get(1) < 0 { 1 } else { 0 }",
                0,
            ),
            (
                "let v: Vec<i64> = [0, 1]; if v.get(0) - v.get(1) < 0 { 1 } else { 0 }",
                1,
            ),
            (
                "let v = [0, 9223372036854775808]; if v.get(1) > 0 { 1 } else { 0 }",
                1,
            ),
        ],
    );
}

#[test]
fn inferred_i64_checks_every_literal_including_earlier_elements() {
    for items in [
        "9223372036854775808, -1",
        "-1, 9223372036854775808",
        "0, -9223372036854775809",
    ] {
        let source = format!("module m fn main() -> u64 {{ let v = [{items}]; v.len() }}");
        engines::no_check(&source, "TYPE_MISMATCH", "out of range for i64");
    }
}

#[test]
fn mixed_integer_values_need_an_explicit_vector_type() {
    let header = "module m
fn neg() -> i64 { -8 }
fn word() -> u64 { 2 }
fn main() -> u64 { let n: i64 = neg(); let u: u64 = word();";
    for items in ["0, n", "u, n", "0, neg()", "word(), neg()", "0, -(1 + 1)"] {
        let source = format!("{header} let v = [{items}]; v.len() }}");
        engines::no_check(&source, "TYPE_MISMATCH", "explicit vector type");
    }
    // The first value chooses `i64`, and a written type does not convert the others.
    for (vector, value) in [
        ("let v = [n, u]", "u"),
        ("let v = [neg(), word()]", "word()"),
        ("let v: Vec<i64> = [0, n, u]", "u"),
    ] {
        let source = format!("{header} {vector}; v.len() }}");
        let words = format!("`{value}` has the type u64, and this place needs i64");
        engines::no_check(&source, "SIGN_MISMATCH", &words);
        let report = engines::refused(&source, "SIGN_MISMATCH");
        let advice = format!("write `I64.from_bits({value})`");
        assert!(report.contains(&advice), "{report}");
    }
    let source = format!(
        "{header} let v: Vec<i64> = [0, n, I64.from_bits(u)];
         if v[0] == 0 && v[1] / v[2] == -4 {{ 1 }} else {{ 0 }} }}"
    );
    engines::agree(&source, 1);
}

#[test]
fn first_negative_push_selects_i64_unless_the_empty_vector_is_typed() {
    for empty in ["[]", "Vec.new()"] {
        for (annotation, expected) in [("", 1), (": Vec<u64>", 0), (": Vec<i64>", 1)] {
            let source = format!(
                "module m fn main() -> u64 {{ let mut v{annotation} = {empty};
                 v.push(-1); if v[0] < 0 {{ 1 }} else {{ 0 }} }}"
            );
            engines::agree(&source, expected);
        }
    }
}

#[test]
fn signed_stores_need_a_type_when_the_empty_vector_defaults_to_u64() {
    for empty in ["Vec.new()", "[]"] {
        for body in [
            "for i in 0..3 { v.push(neg(7 + i)); }",
            "if true { v.push(neg(7)); }",
            "match neg(7) { let n => v.push(n) };",
            "let g = |x| v.push(x); g(neg(7));",
            "for i in 0..1 { v.push(i); } v.set(0, neg(7));",
            "for i in 0..1 { v.push(i); } v[0] = neg(7);",
        ] {
            let source = format!(
                "module m
                 fn neg(n: u64) -> i64 {{ let z: i64 = 0; z - I64.from_bits(n) }}
                 fn main() -> i64 {{ let mut v = {empty}; {body} v.get(0) / 2 }}"
            );
            let report = engines::refused(&source, "TYPE_MISMATCH");
            assert!(
                report.contains("a `Vec` holds u64, found i64"),
                "{source}\n{report}"
            );
            assert!(report.contains("let mut v: Vec<i64>"), "{source}\n{report}");
        }
    }
}

#[test]
fn a_move_or_branch_keeps_the_default_vector_element_type() {
    for binding in [
        "let v = Vec.new(); let mut w = take v;",
        "let mut w = if c { Vec.new() } else { [] };",
        "let mut w = match c { true => Vec.new(), false => [] };",
    ] {
        let source = format!(
            "module m fn f(c: bool) -> u64 {{ {binding} w.push(-7); w.len() }}
             fn main() -> u64 {{ f(true) }}"
        );
        let report = engines::refused(&source, "TYPE_MISMATCH");
        assert!(report.contains("let mut w: Vec<i64>"), "{source}\n{report}");
    }
}

const NEG: &str = "fn neg(n: u64) -> i64 { let z: i64 = 0; z - I64.from_bits(n) }
    table It { n: u64 }
    fn made() -> Vec<u64> { [1, 2] }
    fn put(mut v: Vec<u64>) { v.push(neg(7)); }";

/// It does not matter whether the vector has elements already.
#[test]
fn a_vector_without_a_written_type_takes_no_signed_value() {
    for (vector, store) in [
        ("Vec.zeroed(3)", "v.set(0, neg(7))"),
        ("Vec.zeroed(0)", "v.push(neg(7))"),
        ("Vec.with_capacity(3)", "v.push(neg(7))"),
        ("Vec.with_capacity(3)", "v.push(a)"),
        ("Vec.new(); v.push(1)", "v.set(0, neg(7))"),
        ("Vec.new(); v.push(true)", "v.push(neg(7))"),
        ("[1, 2]", "v.set(0, neg(7))"),
        ("[1, 2]", "v.push(neg(7))"),
        ("[1, 2]", "v[0] = neg(7)"),
        ("[1, 2]", "v.push(a)"),
        ("(0..3).collect()", "v.set(0, neg(7))"),
        ("if a < 0 { [1] } else { made() }", "v.push(neg(7))"),
        (
            "match Some([1]) { Some(p) => p, None => made() }",
            "v.push(neg(7))",
        ),
        ("both.slice(0, 1)", "v.push(neg(7))"),
        ("rows[0]", "v.push(neg(7))"),
    ] {
        let source = format!(
            "module m {NEG}
             fn main() -> i64 {{ let a: i32 = -7; let both = [1, 2]; let rows = [[1, 2], [3]];
             let mut v = {vector}; {store}; v.get(0) / 2 }}"
        );
        engines::no_check(&source, "TYPE_MISMATCH", "a `Vec` holds u64, found i");
    }
}

/// Only a sign gets lost in a `u64`.
#[test]
fn a_vector_without_a_written_type_takes_the_other_words() {
    engines::agree_all(
        "",
        "",
        &[
            ("let mut v = [1]; v.push(true); v.len()", 2),
            (
                "let mut v = Vec.new(); for i in 0..3 { v.push(i == 1); } v.len()",
                3,
            ),
            (
                "let a: u8 = 7; let mut v = Vec.with_capacity(3); for i in 0..3 { v.push(a); }
                 v[0] + v[2]",
                14,
            ),
            ("let a: u32 = 7; let mut v = [1]; v.set(0, a); v[0]", 7),
        ],
    );
    // Wasm has no tables.
    let keys = "module m
        table It { n: u64 }
        fn main() -> u64 uses { It } {
            let mut v = Vec.new(); for i in 0..3 { v.push(It.insert(i)); }
            let mut w = Vec.zeroed(2); w.set(1, It.insert(5));
            It[v[2]].n * 10 + It[w[1]].n
        }";
    engines::runs(keys, engines::ALL, "25");
}

#[test]
fn a_written_u64_keeps_the_bits_of_a_signed_value() {
    let half = -7i64 as u64 / 2;
    let turns = [
        "let mut v: Vec<u64> = [1, 2]; v.push(neg(7)); v.get(2) / 2",
        "let mut v: Vec<u64> = Vec.zeroed(3); v.set(2, neg(7)); v.get(2) / 2",
        "let mut v = Vec<u64>.new(); v.push(neg(7)); v.get(0) / 2",
        "let mut v = Vec<u64>.zeroed(2); v.set(0, neg(7)); v[0] / 2",
        "let mut v = Vec<u64>.with_capacity(2); v.push(neg(7)); v[0] / 2",
        "let mut v = made().map(|x| x + 1).collect(); v.set(0, neg(7)); v[0] / 2",
        "let mut m = Map<u64,u64>.new(); m.set(1,2); let mut v = m.keys(); v.push(neg(7)); v[1] / 2",
        "let mut v = made(); v.push(neg(7)); v.get(2) / 2",
        "let mut v = [1, 2]; put(mut v); v.get(2) / 2",
    ];
    engines::agree_all(NEG, "", &turns.map(|turn| (turn, half)));
}

#[test]
fn a_moved_vector_and_a_typed_branch_accept_unsigned_pushes() {
    let source = "module m
        fn f(c: bool) -> u64 {
            let v = Vec.new(); let mut w = take v; w.push(7);
            let mut x = if c { Vec<u64>.new() } else { Vec<u64>.new() };
            x.push(3); w[0] * 10 + x[0]
        }
        fn main() -> u64 { f(true) + f(false) }";
    engines::agree(source, 146);
}

#[test]
fn a_direct_push_or_annotation_keeps_the_chosen_integer_type() {
    engines::agree_all(
        "fn neg(n: u64) -> i64 { let z: i64 = 0; z - I64.from_bits(n) }",
        "",
        &[
            (
                "let mut v: Vec<i64> = Vec.new(); for i in 0..3 { v.push(neg(7 + i)); }
                 if v.get(0) / 2 == -3 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut v: Vec<u64> = []; for i in 0..3 { v.push(neg(7 + i)); }
                 if v[0] > 0 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut v = []; for i in 0..3 { v.push(7 + i); } v.get(0) / 2",
                3,
            ),
        ],
    );
}

#[test]
fn nested_integer_vectors_with_mixed_signs_need_an_explicit_type() {
    for rows in ["[[0], [0, -1]]", "[[0], [0, -1 + 0]]"] {
        let source = format!("module m fn main() -> u64 {{ let v = {rows}; v.len() }}");
        engines::no_check(&source, "TYPE_MISMATCH", "");

        for (ty, expected) in [("i64", 1), ("u64", 0)] {
            let source = format!(
                "module m fn main() -> u64 {{ let v: Vec<Vec<{ty}>> = {rows};
                 if v.get(1).get(1) < 0 {{ 1 }} else {{ 0 }} }}"
            );
            engines::agree(&source, expected);
        }
    }
}

#[test]
fn unknown_generic_values_cannot_enter_default_word_vectors() {
    for arg in ["-7", "[1,2]"] {
        let source = format!(
            "module m fn fill<T>(x: T) -> u64 {{ let mut v = Vec.new(); for i in 0..3 {{ v.push(x); }} v.pop() }} fn main() -> u64 {{ fill({arg}) }}"
        );
        engines::no_check(&source, "TYPE_MISMATCH", "holds u64, found T");
    }
}
