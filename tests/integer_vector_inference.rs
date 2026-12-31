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
