//! What a proof needs for a shift, for a signed division and for a byte in a list.
use crate::option_read_proofs::{not_proven, proven};

/// `f` is proven with the condition `holds`, and not with `wrong`.
fn needs(params: &str, holds: &str, wrong: &str, ret: &str, body: &str) {
    let f = |condition: &str| {
        format!("fn f({params}) -> {ret} requires {{ {condition} }} {{ {body} }}")
    };
    proven(&f(holds));
    not_proven(&f(wrong));
}

#[test]
fn a_shift_needs_a_count_below_64() {
    for body in ["x << n", "x >> n", "let mut y = x; y <<= n; y"] {
        needs("x: u64, n: u64", "n < 64", "n <= 64", "u64", body);
    }
    let (params, ret) = ("x: i64, n: i64", "i64");
    needs(params, "n >= 0 && n < 64", "n < 64", ret, "x >> n");
    // A contract stops, too.
    let claim = |n: &str| {
        format!(
            "fn f(x: u64, n: u64) -> u64 requires {{ n < {n} }} ensures |r| {{ r == (x << n) }} {{ let m = n & 63; x << m }}"
        )
    };
    proven(&claim("64"));
    not_proven(&claim("65"));
}

#[test]
fn a_signed_division_needs_a_result_that_fits() {
    let params = "a: i64, b: i64";
    for body in ["a / b", "a % b"] {
        needs(params, "b > 0", "b != 0", "i64", body);
        needs(
            params,
            "b != 0 && a > I64.MIN",
            "b < 0 && a < 0",
            "i64",
            body,
        );
    }
    needs("a: i64", "a > I64.MIN", "a < 0", "i64", "a / -1");
    proven("fn f(a: i64) -> i64 ensures |r| { r <= 0 || a < 0 } { a / -2 }");
}

#[test]
fn a_negation_needs_a_number_above_the_smallest_one() {
    for body in ["-x", "if x < 0 { -x } else { x }", "let y = x; -(-y)"] {
        needs("x: i64", "x != I64.MIN", "x <= 0", "i64", body);
    }
    proven(
        "fn f(x: i64) -> i64 ensures |r| { r >= 0 || x > 0 } { if x < 0 && x > I64.MIN { -x } else { 0 } }",
    );
    not_proven("fn f(x: i64) -> i64 ensures |r| { r <= 0 } { if x > -5 { -x } else { 0 } }");
    proven("fn f() -> i64 ensures |r| { r == I64.MIN } { -9223372036854775808 }");
    // A contract stops, too.
    let claim = |low: &str| {
        format!(
            "fn f(x: i64) -> i64 requires {{ x {low} I64.MIN }} ensures |r| {{ r == -x }} {{ 0 -% x }}"
        )
    };
    proven(&claim(">"));
    not_proven(&claim(">="));
}

#[test]
fn a_calculation_of_literals_has_the_value_of_a_run() {
    for (value, right, wrong) in [
        ("(5 -% 9) / 2", "-2", "9223372036854775806"),
        (
            "(1 << 63) >> 1",
            "-4611686018427387904",
            "4611686018427387904",
        ),
    ] {
        let f = |r: &str| format!("fn f() -> i64 ensures |r| {{ r == {r} }} {{ {value} }}");
        proven(&f(right));
        not_proven(&f(wrong));
    }
}

#[test]
fn a_list_of_bytes_needs_bytes() {
    for body in [
        "let mut v: Vec<u8> = []; v.push(x); v[0]",
        "let mut v: Vec<u8> = [1]; v[0] = x; v[0]",
        "let v: Vec<u8> = [1, x]; v[1]",
        "let v: Vec<u8> = if x > 9 { [x] } else { [1] }; v[0]",
    ] {
        needs("x: u64", "x <= 255", "x <= 256", "u64", body);
    }
    let add = "let mut v: Vec<u8> = [200]; v[0] += x; v[0]";
    needs("x: u64", "x <= 55", "x <= 56", "u64", add);
    needs("x: u64", "x <= 255", "x <= 256", "Vec<u8>", "[x]");
}

#[test]
fn a_list_of_bytes_keeps_the_number_itself() {
    let f = |value: &str| {
        format!(
            "fn f(x: u64) -> u64 ensures |r| {{ r == x % 256 }} {{ let mut v: Vec<u8> = []; v.push({value}); v[0] }}"
        )
    };
    proven(&f("x & 255"));
    proven(&f("x % 256"));
    not_proven(&f("x"));
    proven(
        "fn f(v: Vec<u8>, i: u64) -> u64 requires { i < v.len() } { let w: Vec<u8> = [v[i]]; w[0] }",
    );
}

/// The interpreter calculates a measure, which then needs a value. Only the size of an integer has
/// no limit there.
#[test]
fn a_measure_needs_a_value() {
    let of_loop = |condition: &str, measure: &str| {
        format!(
            "fn g(k: u64) -> u64 requires {{ k > 0 }} ensures |r| {{ r <= 10 }} {{ 10 / k }}
             fn h(k: u64) -> u64 {{ 10 / k }}
             fn f(n: u64, v: Vec<u64>, x: i64) -> u64 requires {{ {condition} }} {{
                 let mut i = 0;
                 while i < 5 invariant {{ i <= 5 }} decreases {{ {measure} }} {{ i += 1; }}
                 i
             }}"
        )
    };
    for (right, wrong, part) in [
        ("n < 64", "n <= 64", "((1 << n) & 0)"),
        ("n < 64", "n <= 64", "((1 >> n) & 0)"),
        ("n > 0", "n >= 0", "(3 / n) * 0"),
        ("n > 0", "n >= 0", "(3 % n) * 0"),
        ("v.len() > n", "v.len() >= n", "v[n] * 0"),
        // An operand that is not a part of the calculation is a machine word.
        ("n > 0 && v.len() > n", "v.len() > n", "v[n - 1] * 0"),
        ("n > 0", "n >= 0", "g(n) * 0"),
        ("n > 0", "n >= 0", "h(n) * 0"),
        ("n > 0", "n >= 0", "(if 6 / n > 2 { 1 } else { 1 }) * 0"),
    ] {
        let measure = format!("(5 - i) + {part}");
        proven(&of_loop(right, &measure));
        not_proven(&of_loop(wrong, &measure));
    }
    for measure in [
        "0 - i + 5",
        "(5 - i) * U64.MAX * 2",
        "I64.from_bits(5 - i) + (-x + x)",
        "5 - i + (n - n - 1) + 1",
    ] {
        proven(&of_loop("true", measure));
    }
    let of_calls = |condition: &str| {
        format!(
            "fn f(n: u64, k: u64) -> u64 requires {{ {condition} }} decreases {{ n + 1 / k * 0 }} {{
                 if n == 0 {{ 0 }} else {{ f(n - 1, k) }}
             }}"
        )
    };
    proven(&of_calls("k > 0"));
    not_proven(&of_calls("k >= 0"));
}
