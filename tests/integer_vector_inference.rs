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
fn nested_integer_vectors_with_mixed_signs_need_an_explicit_type() {
    for rows in ["[[0], [0, -1]]", "[[0], [0, -1 + 0]]"] {
        let source = format!("module m fn main() -> u64 {{ let v = {rows}; v.len() }}");
        engines::no_check(&source, "TYPE_MISMATCH", "");

        for (ty, expected) in [("i64", 1), ("u64", 0)] {
            let source = format!(
                "module m fn main() -> u64 {{ let v: Vec<Vec<{ty}>> = {rows};
                 if v.get(1).get(1) < 0 {{ 1 }} else {{ 0 }} }}"
            );
            // Wasm does not support nested vectors.
            engines::runs(&source, engines::ALL, &expected.to_string());
        }
    }
}
