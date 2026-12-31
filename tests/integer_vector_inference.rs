#[path = "support/engines.rs"]
mod engines;
mod support;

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
    for items in [
        "0, n",
        "u, n",
        "n, u",
        "0, neg()",
        "word(), neg()",
        "neg(), word()",
        "0, -(1 + 1)",
    ] {
        let source = format!("{header} let v = [{items}]; v.len() }}");
        engines::no_check(&source, "TYPE_MISMATCH", "explicit vector type");
    }
    let source = format!(
        "{header} let v: Vec<i64> = [0, n, u];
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
                 fn neg(n: u64) -> i64 {{ let z: i64 = 0; z - n }}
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
fn an_alias_or_branch_keeps_the_default_vector_element_type() {
    for binding in [
        "let v = Vec.new(); let mut w = v;",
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

#[test]
fn an_alias_and_a_typed_branch_accept_unsigned_pushes() {
    let source = "module m
        fn f(c: bool) -> u64 {
            let v = Vec.new(); let mut w = v; w.push(7);
            let mut x = if c { Vec<u64>.new() } else { Vec<u64>.new() };
            x.push(3); w[0] * 10 + x[0]
        }
        fn main() -> u64 { f(true) + f(false) }";
    engines::agree(source, 146);
}

#[test]
fn a_direct_push_or_annotation_keeps_the_chosen_integer_type() {
    engines::agree_all(
        "fn neg(n: u64) -> i64 { let z: i64 = 0; z - n }",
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
                "let mut v = Vec.new(); v.push(0); v.set(0, neg(7));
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
