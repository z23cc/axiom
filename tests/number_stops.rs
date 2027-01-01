//! A shift by 64 or more, `I64.MIN / -1`, `-I64.MIN` and a number above 255 in a `Vec<u8>` stop the program
//! like an overflow. Nothing gives a wrong number silently.
use crate::engine_agreement::stops;
use crate::engines::{agree_all, no_check, traps};
use crate::support;

/// The engines know nothing about what these return.
const OPAQUE: &str = "
    fn w(n: u64) -> u64 { let v = [n]; v[0] }
    fn s(n: i64) -> i64 { let v = [n]; v[0] }";

fn overflows(items: &str, body: &str) {
    let source = format!("module m {OPAQUE} {items} fn main() -> u64 {{ {body} }}");
    stops(&source, "overflow", 101);
}

#[test]
fn a_shift_by_64_or_more_stops() {
    for body in [
        "1 << w(64)",
        "255 >> w(70)",
        "1 << w(U64.MAX)",
        "let mut a = 1; a <<= w(64); a",
        "let mut a = 9; a >>= w(64); a",
        "let a: i64 = s(-8) >> s(64); 1",
        "let a: i64 = s(1) << s(-1); 1",
        "let unused = 1 << w(64); 7",
    ] {
        overflows("", body);
    }
    agree_all(
        OPAQUE,
        "",
        &[
            ("(1 << w(63)) >> w(63)", 1),
            ("w(3) << w(63)", 1 << 63),
            ("w(5) >> w(0)", 5),
            ("if (s(-8) >> s(63)) == -1 { 1 } else { 0 }", 1),
            ("1 << (w(65) & 63)", 2),
            ("1 << (w(65) % 64)", 2),
            ("let v: Vec<u8> = [w(9)]; 1 << (v[0] & 7)", 2),
        ],
    );
}

/// A check that no turn changes moves in front of the loop. It still comes after what the
/// program did before the loop, and only if the loop has a turn.
#[test]
fn a_loop_with_a_fixed_wrong_shift_stops_in_its_first_turn() {
    let sum = "let v = [1, 2, 3, 4, 5, 6, 7, 8, 9]; let mut t = 0;
        for r in 0..2 { for i in 0..w(N) { t +%= v[i] << n; } } t";
    overflows("", &format!("let n = w(64); {}", sum.replace('N', "9")));
    let empty = format!("let n = w(64); {}", sum.replace('N', "0"));
    let right = format!("let n = w(3); {}", sum.replace('N', "9"));
    let until = "let n = w(64); let mut i = w(9); while !(i >= 9) { i += (1 << n); } i";
    agree_all(OPAQUE, "", &[(&empty, 0), (&right, 720), (until, 9)]);
}

/// The direct backends compile these functions inside their callers.
#[test]
fn a_function_that_returns_an_option_stops_only_where_it_shifts_or_divides() {
    let items = "
        fn wide(x: u64, n: u64) -> Option<u64> { Some(x << n) }
        fn shifted(x: u64, n: u64) -> Option<u64> { if n >= 64 { return None; } Some(x << n) }
        fn divided(a: i64, b: i64) -> Option<i64> {
            if a == I64.MIN && b == -1 { None } else { Some(a / b) }
        }";
    for body in [
        "wide(1, w(64)).unwrap_or(5)",
        "let unused = wide(1, w(64)); 7",
        "let n = w(64); let mut t = 0; for i in 0..w(9) { t +%= wide(i, n).unwrap_or(5); } t",
    ] {
        overflows(items, body);
    }
    agree_all(
        &format!("{OPAQUE} {items}"),
        "",
        &[
            ("shifted(1, w(64)).unwrap_or(5) + shifted(1, w(4)).unwrap_or(5)", 21),
            (
                "let n = w(64); let mut t = 0;
                 for i in 0..w(9) { t += shifted(i, n).unwrap_or(5) + shifted(i, n - 62).unwrap_or(5); } t",
                189,
            ),
            (
                "let a = s(I64.MIN); let b = s(-1); let mut t = 0;
                 for i in 0..w(9) { if divided(a, b).is_none() { t += 1; } if divided(-4, b).unwrap_or(0) == 4 { t += 1; } } t",
                18,
            ),
            (
                "let n = w(64); let mut t = 7; for i in 0..w(0) { t += wide(i, n).unwrap_or(5); } t",
                7,
            ),
        ],
    );
}

#[test]
fn a_loop_that_never_runs_does_not_stop() {
    agree_all(
        OPAQUE,
        "",
        &[
            (
                "let n = w(64); let mut t = 7; for i in 0..w(0) { t += 1 << n; } t",
                7,
            ),
            (
                "let a = s(I64.MIN); let b = s(-1); let mut t = 7;
                 for i in 0..w(0) { if a / b > 0 { t += 1; } } t",
                7,
            ),
            (
                "let n = w(64); let mut t = 7; for i in 0..w(9) { if i > 20 { t += 1 << n; } } t",
                7,
            ),
        ],
    );
}

#[test]
fn the_smallest_i64_divided_by_minus_1_stops() {
    for body in [
        "let a = s(I64.MIN) / s(-1); 1",
        "let a = s(I64.MIN) % s(-1); 1",
        "let a = s(I64.MIN) / -1; 1",
        "let a = s(I64.MIN) % -1; 1",
        "let a: i64 = I64.MIN; let b: i64 = -1; if a / b == 0 { 1 } else { 2 }",
        "let v: Vec<i64> = [1, 2, 3, 4, 5, 6, 7, I64.MIN]; let d = s(-1); let mut t: i64 = 0;
         for i in 0..v.len() { t ^= v[i] / d; } if t == 0 { 1 } else { 2 }",
    ] {
        overflows("", body);
    }
    // The divisor is checked for zero first.
    let zero = format!(
        "module m {OPAQUE} fn main() -> u64 {{ if s(I64.MIN) / s(0) == 0 {{ 1 }} else {{ 2 }} }}"
    );
    traps(&zero);
    runs_to_fault(&zero, "div");
    agree_all(
        OPAQUE,
        "",
        &[
            ("if s(I64.MIN + 1) / s(-1) == I64.MAX { 1 } else { 0 }", 1),
            ("if s(I64.MIN) / s(1) == I64.MIN { 1 } else { 0 }", 1),
            ("if s(I64.MIN) % s(-3) == -2 { 1 } else { 0 }", 1),
            ("if s(I64.MIN) / -2 == (1 << 62) { 1 } else { 0 }", 1),
        ],
    );
}

#[test]
fn the_negative_of_the_smallest_i64_stops() {
    let items = "
        fn negative(x: i64) -> i64 { -x }
        fn size(x: i64) -> i64 { if x < 0 { -x } else { x } }";
    for body in [
        "let a = -s(I64.MIN); 1",
        "let x: i64 = I64.MIN; if -x < 0 { 1 } else { 2 }",
        "let x = I64.from_bits(9223372036854775808); if -x < 0 { 1 } else { 2 }",
        "if negative(I64.MIN) < 0 { 1 } else { 2 }",
        "if size(s(I64.MIN)) < 0 { 1 } else { 2 }",
        "if -(-s(I64.MIN)) < 0 { 1 } else { 2 }",
        "if s(1) < 0 || -s(I64.MIN) < 0 { 1 } else { 2 }",
        "let mut v: Vec<i64> = [1, 2, 3, 4, 5, 6, 7, I64.MIN, 9];
         for i in 0..v.len() { v[i] = -v[i]; } v.len()",
        "let v: Vec<i64> = [1, 2, 3, 4, 5, 6, 7, I64.MIN, 9]; let mut t: i64 = 0;
         for i in 0..v.len() { t +%= -v[i]; } if t == 0 { 1 } else { 2 }",
    ] {
        overflows(items, body);
    }
    agree_all(
        &format!("{OPAQUE} {items} fn half(x: f64) -> f64 {{ -x / 2.0 }}"),
        "",
        &[
            ("if -s(I64.MAX) == I64.MIN + 1 { 1 } else { 0 }", 1),
            ("if -s(I64.MIN + 1) == I64.MAX { 1 } else { 0 }", 1),
            ("if 0 -% s(I64.MIN) == I64.MIN { 1 } else { 0 }", 1),
            ("if s(1) > 0 || -s(I64.MIN) < 0 { 1 } else { 0 }", 1),
            ("if size(s(-5)) + size(s(6)) == 11 { 1 } else { 0 }", 1),
            (
                "let m = s(I64.MIN); let mut t: i64 = 3; for i in 0..w(0) { t += -m; } if t == 3 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut v: Vec<i64> = [1, 2, 3, 4, 5, 6, 7, 8, 9]; for i in 0..v.len() { v[i] = -v[i]; }
                 let mut t: i64 = 0; for i in 0..v.len() { t += -v[i]; } if t == 45 { 1 } else { 0 }",
                1,
            ),
            ("if half(3.0) == -1.5 { 1 } else { 0 }", 1),
        ],
    );
}

/// Each step of a calculation that only has literals is an `i64` where the program needs one.
#[test]
fn a_calculation_of_literals_outside_of_i64_is_refused() {
    const ABOVE: &str = "9223372036854775808";
    const BELOW: &str = "-9223372036854775809";
    for (value, outside) in [
        ("9223372036854775807 + 1", ABOVE),
        ("9223372036854775807 + 1 - 1", ABOVE),
        ("9223372036854775808 - 1", ABOVE),
        ("18446744073709551615 / 3", "18446744073709551615"),
        ("(1 << 62) * 2", ABOVE),
        ("1 + (9223372036854775807 + 1)", ABOVE),
        ("-9223372036854775808 - 1", BELOW),
        ("0 - 9223372036854775807 - 2", BELOW),
        ("-9223372036854775808 / -1", ABOVE),
        ("-9223372036854775808 % -1", ABOVE),
        ("-(-9223372036854775808)", ABOVE),
        ("-(9223372036854775807 + 1)", ABOVE),
        ("-I64.MIN", ABOVE),
        ("I64.MAX + 1", ABOVE),
        ("comptime(9223372036854775807 + 1)", ABOVE),
    ] {
        let words = format!("integer literal {outside} is out of range for i64");
        for body in [
            format!("let x: i64 = {value}; x"),
            format!("let mut x = y; x = {value}; x"),
            format!("f({value})"),
            format!("let v: Vec<i64> = [{value}]; v[0]"),
            format!("if y > 0 {{ {value} }} else {{ 0 }}"),
            format!("y +% ({value})"),
            format!("({value}) +% y"),
        ] {
            let source = format!("module m fn f(y: i64) -> i64 {{ {body} }}");
            no_check(&source, "TYPE_MISMATCH", &words);
            let report = axiom::check::check_module(&axiom::parser::parse_module(&source).unwrap());
            let found = report
                .diagnostics
                .iter()
                .filter(|d| d.message.contains(&words));
            assert_eq!(found.count(), 1, "{source}: {report:?}");
        }
    }
    let test = |value: &str, expected: &str| {
        format!(
            "let x: i64 = {value}; if x == s({expected}) && s({expected}) == {value} {{ 1 }} else {{ 0 }}"
        )
    };
    let cases = [
        ("-9223372036854775808", "I64.MIN"),
        ("-(9223372036854775808)", "I64.MIN"),
        ("-1 - 9223372036854775807", "I64.MIN"),
        // These drop bits, and nothing else.
        ("(1 << 63)", "I64.MIN"),
        ("(3 << 63)", "I64.MIN"),
        ("(9223372036854775807 +% 1)", "I64.MIN"),
        // Each step is signed.
        ("((5 -% 9) / 2)", "-2"),
        ("((1 << 63) >> 1)", "-4611686018427387904"),
        ("(1 - ((1 << 63) >> 1))", "4611686018427387905"),
        ("comptime((5 -% 9) / 2)", "-2"),
    ]
    .map(|(value, expected)| (test(value, expected), 1));
    let cases = cases.each_ref().map(|(body, n)| (body.as_str(), *n));
    agree_all(OPAQUE, "", &cases);
    // Without a place for an `i64` it is a `u64`.
    agree_all(
        "",
        "",
        &[
            ("9223372036854775807 + 1", 1 << 63),
            ("(1 << 63) >> 1", 1 << 62),
            ("18446744073709551615 / 3", u64::MAX / 3),
        ],
    );
}

fn runs_to_fault(source: &str, fault: &str) {
    for args in crate::engines::ENGINES {
        let (out, err) = support::cli(source, args, 1);
        assert!(
            format!("{out}{err}").contains(fault),
            "{args:?}: {out}{err}"
        );
    }
}

#[test]
fn a_number_above_255_in_a_list_of_bytes_stops() {
    for body in [
        "let mut v: Vec<u8> = []; v.push(w(256)); v[0]",
        "let mut v: Vec<u8> = []; v.push(299 + 1); v[0]",
        "let mut v: Vec<u8> = [1]; v[0] = w(300); v[0]",
        "let mut v: Vec<u8> = [200]; v[0] += w(56); v[0]",
        "let v: Vec<u8> = [1, w(256)]; v[0]",
        "bytes(w(256))[0]",
        "let mut v: Vec<u8> = []; for i in 0..w(300) { v.push(i); } v.len()",
        // The place of a literal gives it its type.
        "let mut v: Vec<Vec<u8>> = []; v.push([w(300)]); v.len()",
        "let mut m = Map<u64, Vec<u8>>.new(); m[1] = [w(300)]; 1",
        "let v: Vec<u8> = match w(0) { 0 => [w(300)], _ => [1] }; v[0]",
        "let b = new B { b: [w(300)] }; b.b.len()",
        "let mut v = empty(); v.push(w(300)); v[0]",
        // The value is checked before the place.
        "let mut v: Vec<u8> = [1]; v[w(9)] = w(300); v[0]",
    ] {
        overflows(
            "struct B { b: Vec<u8> }
             fn bytes(n: u64) -> Vec<u8> { [n] }
             fn empty() -> Vec<u8> { [] }",
            body,
        );
    }
    agree_all(
        OPAQUE,
        "",
        &[
            (
                "let mut v: Vec<u8> = [w(255)]; v.push(w(300) & 255); v[0] + v[1]",
                299,
            ),
            ("let mut v: Vec<u8> = [200]; v[0] += w(55); v[0]", 255),
            (
                "let a: Vec<u8> = [w(7)]; let mut b: Vec<u8> = []; b.push(a[0]); b[0] = a[0]; b[0]",
                7,
            ),
            (
                "let mut v: Vec<u8> = []; for i in 0..w(300) { v.push(i % 256); } v[299]",
                43,
            ),
        ],
    );
}

#[test]
fn a_literal_checks_each_byte_before_the_next_one() {
    let source = format!(
        "module m {OPAQUE}
         fn late(n: u64) -> u64 uses {{ Console }} {{ Console.print(\"late\"); n }}
         fn main() -> u64 uses {{ Console }} {{
             let v: Vec<u8> = [late(1), w(256), late(2)]; v[0]
         }}"
    );
    for args in crate::engines::ALL {
        let exit = if args[0] == "run" { 1 } else { 101 };
        let (out, err) = support::cli(&source, args, exit);
        assert_eq!(out.matches("late").count(), 1, "{args:?}: {out}{err}");
    }
}

/// The body of a loop can stop in two ways. The turn that comes first decides, also where the
/// loop takes several turns at once.
#[test]
fn a_loop_stops_at_the_first_wrong_turn() {
    for (shift_at, short, fault) in [(40, 30, "index 30"), (30, 40, "overflow")] {
        let source = format!(
            "module m {OPAQUE}
             fn main() -> u64 {{
                 let mut a: Vec<u64> = []; let mut b: Vec<u64> = [];
                 for i in 0..w(64) {{
                     a.push(if i == {shift_at} {{ 64 }} else {{ i }});
                     if i < {short} {{ b.push(i); }}
                 }}
                 let mut t = 0;
                 for i in 0..a.len() {{ t ^= (b[i] << a[i]); }}
                 t
             }}"
        );
        traps(&source);
        runs_to_fault(&source, fault);
    }
    // What the turns before it wrote is there.
    let source = format!(
        "module m {OPAQUE}
         fn main() -> u64 uses {{ Console }} {{
             for i in 60..w(70) {{ Console.print(f\"{{1 << i}}\"); }} 0
         }}"
    );
    for args in crate::engines::ALL {
        let exit = if args[0] == "run" { 1 } else { 101 };
        let (out, err) = support::cli(&source, args, exit);
        assert!(out.contains("9223372036854775808"), "{args:?}: {out}{err}");
        assert_eq!(
            out.matches("115292150460684697").count(),
            1,
            "{args:?}: {out}{err}"
        );
    }
}

#[test]
fn a_constant_shift_is_checked_before_it_runs() {
    for (body, count) in [
        ("n << 64", 64),
        ("n >> 200", 200),
        ("n << (32 + 32)", 64),
        ("n << (1 << 6)", 64),
        ("n >> (1 | 64)", 65),
        ("let mut a = n; a <<= 64; a", 64),
    ] {
        let source = format!("module m fn f(n: u64) -> u64 {{ {body} }}");
        let words = format!("a shift by {count} is out of range: the count must be 0 to 63");
        no_check(&source, "SHIFT_RANGE", &words);
    }
    let source = "module m fn f(n: i64) -> i64 { n << -1 }";
    no_check(source, "SHIFT_RANGE", "a shift by -1 is out of range");
    let source = "module m fn f(n: u64) -> u64 { n << U64.MAX }";
    no_check(
        source,
        "SHIFT_RANGE",
        "a shift by 18446744073709551615 is out of range",
    );
}

#[test]
fn a_u64_has_no_negative() {
    for body in [
        "let b = -a; 1",
        "let b: i64 = -a; 1",
        "if -(a + 1) < 0 { 1 } else { 0 }",
        "let v = [a]; if -v[0] < 0 { 1 } else { 0 }",
    ] {
        let source = format!("module m fn f(a: u64) -> u64 {{ {body} }}");
        no_check(
            &source,
            "SIGN_MISMATCH",
            "has the type u64, and this place needs i64",
        );
    }
    agree_all(
        OPAQUE,
        "",
        &[
            ("let b = -5; if b < 0 { 1 } else { 0 }", 1),
            (
                "let a = w(5); let b = -I64.from_bits(a); if b == -5 { 1 } else { 0 }",
                1,
            ),
            ("if -s(5) == -5 { 1 } else { 0 }", 1),
        ],
    );
}

#[test]
fn a_list_takes_no_number_of_the_other_sign() {
    for (list, value) in [("Vec<u64>", "i"), ("Vec<i64>", "u"), ("Vec<u8>", "i")] {
        for body in [
            format!("let mut v: {list} = []; v.push({value});"),
            format!("let mut v: {list} = [1]; v[0] = {value};"),
            format!("let v: {list} = [1, {value}];"),
        ] {
            let source = format!("module m fn f(u: u64, i: i64) {{ {body} }}");
            no_check(&source, "SIGN_MISMATCH", "has the type");
        }
    }
    agree_all(
        OPAQUE,
        "",
        &[
            (
                "let mut v: Vec<u64> = []; v.push(U64.from_bits(s(-1))); v[0]",
                u64::MAX,
            ),
            (
                "let mut v: Vec<i64> = []; v.push(I64.from_bits(w(5))); if v[0] == 5 { 1 } else { 0 }",
                1,
            ),
        ],
    );
}

#[test]
fn a_search_compares_numbers_of_one_sign() {
    for body in [
        "let v: Vec<u64> = [1]; v.contains(i)",
        "let v = [u]; v.contains(i)",
        "let v: Vec<u64> = [1]; v.contains(-1)",
        "let v: Vec<i64> = [1]; v.contains(u)",
        "let v: Vec<u64> = [1]; v.any(|x| x == i)",
        "let v: Vec<u64> = [1]; v.find(|x| x == i) >= 0",
        "let m = Map<i64, u64>.new(); m.has(u)",
    ] {
        let source = format!("module m fn f(u: u64, i: i64) -> bool {{ {body} }}");
        no_check(&source, "SIGN_MISMATCH", "has the type");
    }
    agree_all(
        OPAQUE,
        "",
        &[
            (
                "let v: Vec<i64> = [s(-1), 2]; if v.contains(-1) && v.contains(2) && !v.contains(1) { 1 } else { 0 }",
                1,
            ),
            (
                "let v = [w(1), U64.MAX]; if v.contains(U64.from_bits(s(-1))) { 1 } else { 0 }",
                1,
            ),
        ],
    );
}
