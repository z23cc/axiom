#[path = "support/engines.rs"]
mod engines;
mod support;

#[test]
fn i64_checks_literal_range_on_either_side_of_an_operator() {
    let header = "module m\nfn main() -> u64 { let n: i64 = -1;";
    for op in ["==", "!=", "<", "<=", ">", ">=", "+", "&", ">>", "+%"] {
        for (lhs, rhs) in [("U64.MAX", "n"), ("n", "U64.MAX")] {
            let source = format!("{header} let r = {lhs} {op} {rhs}; 0 }}");
            engines::no_check(&source, "TYPE_MISMATCH", "out of range for i64");
        }
    }
    let source = format!("{header} if I64.from_bits(U64.MAX) == n {{ 1 }} else {{ 0 }} }}");
    engines::agree(&source, 1);
}

#[test]
fn i64_return_does_not_make_a_wide_if_shift_signed() {
    engines::agree(
        "module m
         fn f() -> i64 ensures |r| { r == 1 } {
             (if false { 0 } else { 18446744073709551615 }) >> 63
         }
         fn main() -> i64 { f() }",
        1,
    );
}

#[test]
fn dynamic_if_preserves_operand_signedness_in_both_branch_orders() {
    let max = "18446744073709551615";
    let mut source = String::from("module m\n");
    let mut failures = Vec::new();
    for (value, operation, expected) in [
        (max, "X >> 63", "1"),
        (max, "if X > 0 { 1 } else { 0 }", "1"),
        (max, "X / 3", "6148914691236517205"),
        (max, "X % 4", "3"),
        (max, "7 % X", "7"),
        ("-8", "X >> 2", "-2"),
        ("let x: i64 = -1; x", "X >> 63", "-1"),
        ("I64.from_bits(U64.MAX)", "X >> 63", "-1"),
    ] {
        for (yes, no, flag) in [(value, "0", true), ("0", value, false)] {
            let operand = format!("(if b {{ {yes} }} else {{ {no} }})");
            let body = operation.replace('X', &operand);
            let name = format!("f{}", failures.len());
            source.push_str(&format!("fn {name}(b: bool) -> i64 {{ {body} }}\n"));
            failures.push(format!(
                "(if {name}({flag}) == {expected} {{ 0 }} else {{ 1 }})"
            ));
        }
    }
    source.push_str(&format!("fn main() -> i64 {{ {} }}", failures.join(" + ")));
    engines::agree(&source, 0);
}

#[test]
fn signed_operands_reject_wide_literals_on_either_side() {
    let max = "18446744073709551615";
    let wide = "(if b { 18446744073709551615 } else { 0 })";
    for (signed, unsigned) in [
        ("n", max),
        ("n", wide),
        ("(if b { -1 } else { 0 })", max),
        ("(if b { 0 } else { -1 })", max),
    ] {
        for op in ["+", "<", ">>"] {
            for (lhs, rhs) in [(signed, unsigned), (unsigned, signed)] {
                let source = format!(
                    "module m
                     fn f(b: bool, n: i64) -> i64 {{ let r = {lhs} {op} {rhs}; 0 }}
                     fn main() -> i64 {{ f(true, -1) }}"
                );
                engines::no_check(&source, "TYPE_MISMATCH", "out of range for i64");
            }
        }
    }
    for (yes, no) in [("-1", max), (max, "-1")] {
        let source = format!(
            "module m
             fn f(b: bool) -> i64 {{ let r = (if b {{ {yes} }} else {{ {no} }}) >> 63; 0 }}
             fn main() -> i64 {{ f(true) }}"
        );
        engines::no_check(&source, "TYPE_MISMATCH", "out of range for i64");
    }
}

#[test]
fn match_with_a_nested_if_preserves_signed_shift() {
    engines::agree(
        "module m
         enum E { A { v: u64 }, B }
         fn f(x: u64) -> i64 {
             let e = new E.A { v: x };
             ((match e {
                 E.A as a => if a.v == 0 { 0 } else { 1 },
                 E.B => -1,
             }) -% 1) >> 63
         }
         fn main() -> i64 { if f(0) == -1 { 1 } else { 0 } }",
        1,
    );
}

#[test]
fn shadowing_i64_keeps_subtraction_with_positive_if_literals_signed() {
    engines::agree(
        "module m
         fn f(x: u64) -> i64 {
             (if x == 9 {
                 let x: i64 = 1;
                 x -% (if x == 1 { 2 } else { 3 })
             } else { 0 }) >> 63
         }
         fn main() -> i64 { if f(9) == -1 { 1 } else { 0 } }",
        1,
    );
}
