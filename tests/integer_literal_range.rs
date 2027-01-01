use crate::engines;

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
fn a_literal_beyond_u64_is_an_error_in_every_position() {
    let decimal = "18446744073709551616";
    for (text, literal) in [
        ("fn main() -> u64 { N }", decimal),
        ("fn main() -> u64 { N }", "18_446_744_073_709_551_621"),
        ("fn main() -> u64 { N }", "0x1_0000_0000_0000_0005"),
        (
            "fn main() -> u64 { N }",
            "0b10000000000000000000000000000000000000000000000000000000000000000",
        ),
        (
            "fn main() -> u64 { N }",
            "999999999999999999999999999999999999999999999",
        ),
        ("fn main() -> u64 { N - 1 }", decimal),
        ("fn main() -> u64 { comptime(N) }", decimal),
        ("fn main() -> i64 { -N }", decimal),
        ("fn main() -> i64 { let x: i64 = N; x }", decimal),
        (
            "fn main() -> u64 { let x = 5; match x { N => 1, _ => 2 } }",
            decimal,
        ),
        (
            "fn main() -> u64 { let x: i64 = 5; match x { -N => 1, _ => 2 } }",
            decimal,
        ),
        ("fn main() -> u64 { let v = [N]; v.len() }", decimal),
        ("fn main() -> u64 { let mut x = 1; x += N; x }", decimal),
        (
            "fn f(x: u64) -> u64 requires { x < N } { x } fn main() -> u64 { f(1) }",
            decimal,
        ),
        ("fn unused() -> u64 { N } fn main() -> u64 { 1 }", decimal),
    ] {
        let source = format!("module m\n{}", text.replace('N', literal));
        let error = axiom::parser::parse_module(&source).unwrap_err().message;
        assert!(
            error.contains(&format!("'{literal}' does not fit in u64")),
            "{source}\n{error}"
        );
    }
    for literal in [
        "18446744073709551615",
        "0xffff_ffff_ffff_ffff",
        "00018446744073709551615",
    ] {
        let source = format!(
            "module m\nfn main() -> u64 {{ if {literal} == U64.MAX {{ 1 }} else {{ 0 }} }}"
        );
        engines::agree(&source, 1);
    }
}

#[test]
fn i64_return_does_not_make_a_wide_if_shift_signed() {
    let program = |body: &str| {
        format!(
            "module m
             fn f() -> i64 ensures |r| {{ r == 1 }} {{ {body} }}
             fn main() -> i64 {{ f() }}"
        )
    };
    let shift = "(if false { 0 } else { 18446744073709551615 }) >> 63";
    engines::no_check(&program(shift), "SIGN_MISMATCH", "this place needs i64");
    engines::agree(&program(&format!("I64.from_bits({shift})")), 1);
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
            let mut body = operation.replace('X', &operand);
            // A wide literal makes the result a `u64`, except where it is only compared.
            if value == max && !operation.starts_with("if") {
                let source = format!(
                    "module m fn f(b: bool) -> i64 {{ {body} }} fn main() -> i64 {{ f(true) }}"
                );
                engines::no_check(&source, "SIGN_MISMATCH", "this place needs i64");
                body = format!("I64.from_bits({body})");
            }
            let name = format!("f{}", failures.len());
            source.push_str(&format!("fn {name}(b: bool) -> i64 {{ {body} }}\n"));
            failures.push(format!(
                "(if {name}({flag}) == {expected} {{ 0 }} else {{ 1 }})"
            ));
        }
    }
    source.push_str(&format!("fn main() -> u64 {{ {} }}", failures.join(" + ")));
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

#[test]
fn a_literal_in_a_byte_vector_is_at_most_255() {
    for (items, body, number, low) in [
        ("", "let v: Vec<u8> = [1, 300]; 0", "300", "44"),
        ("", "let v: Vec<u8> = [-1]; 0", "-1", "255"),
        ("", "let v: Vec<Vec<u8>> = [[256]]; 0", "256", "0"),
        (
            "",
            "let mut v = Vec<u8>.new(); v.push(0x100); 0",
            "256",
            "0",
        ),
        (
            "",
            "let mut v: Vec<u8> = [1]; v.set(0, 999); 0",
            "999",
            "231",
        ),
        ("", "let mut v: Vec<u8> = [1]; v[0] = 300; 0", "300", "44"),
        (
            "type Raw = Vec<u8>;",
            "let mut v: Raw = [1]; v[0] = 300; 0",
            "300",
            "44",
        ),
        (
            "struct P { a: Vec<u8> }",
            "let mut p = new P { a: [1] }; p.a.push(300); 0",
            "300",
            "44",
        ),
        ("fn f() -> Vec<u8> { [300] }", "f().len()", "300", "44"),
        ("fn f(v: Vec<u8>) -> u64 { 0 }", "f([300])", "300", "44"),
    ] {
        let source = format!("module m\n{items} fn main() -> u64 {{ {body} }}");
        let words = format!("integer literal {number} is out of range for u8");
        engines::no_check(&source, "TYPE_MISMATCH", &words);
        let report = engines::refused(&source, "TYPE_MISMATCH");
        assert!(
            report.contains(&format!("write {low} for its low 8 bits")),
            "{report}"
        );
    }
    // A computed value keeps its low 8 bits, and a compound assignment computes.
    engines::agree_all(
        "",
        "",
        &[
            (
                "let n = 300; let mut v: Vec<u8> = [0, 255, n, 299 + 1]; v.push(n); v[2] + v[3] + v[4]",
                132,
            ),
            ("let mut v: Vec<u8> = [1]; v[0] += 300; v[0]", 45),
            ("let v: Vec<u8> = [0, 255]; v[0] + v[1]", 255),
        ],
    );
}
