//! The values of `map`, `filter`, `fold`, `sum` and `count` have the type that the range and the
//! closures give them, on every engine.
use crate::engines;
use crate::support;
use engines::{ENGINES, agree, no_check, refused, runs};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

/// In one program, checks that a function with each type and body returns the value.
fn all_give(cases: &[(&str, &str, &str)]) {
    all_give_with("", cases);
}

/// `all_give`, in a program that also has the functions `fns`.
fn all_give_with(fns: &str, cases: &[(&str, &str, &str)]) {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (ty, body, _))| format!("fn case_{nth}() -> {ty} {{ {body} }}\n"))
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, _, value))| {
            let call = format!("case_{nth}()");
            let holds = match &*value.to_string() {
                "true" => call,
                "false" => format!("!{call}"),
                value => format!("{call} == {value}"),
            };
            format!("if {holds} {{ ok += 1; }} else {{ return 1{nth}000; }}\n")
        })
        .collect();
    let main = format!("fn main() -> u64 {{ let mut ok = 0; {checks} ok }}");
    let source = format!("module m\n{fns}{bodies}{main}");
    let ok = cases.len().to_string();
    runs(&source, ENGINES, &ok);
    runs(&source, &[LLVM], &ok);
}

#[test]
fn a_filtered_sum_uses_each_elements_own_position() {
    let source = "module positions
        fn sum_at(v: Vec<u64>) -> u64 {
            let mut total = 0;
            let mut i = 0;
            let n = v.len();
            while i < n {
                let x = v[i];
                let next = i + 1;
                if x != 0 { total +%= next; }
                i = next;
            }
            total
        }
        fn main() -> u64 {
            let mut v: Vec<u64> = [];
            for i in 0..35 { v.push(i % 3); }
            sum_at(v)
        }";
    runs(source, ENGINES, "420");
    runs(source, &[LLVM], "420");
}

#[test]
fn a_pipeline_over_numbers_below_zero_is_signed() {
    all_give(&[
        ("i64", "(-2..7).map(|x| x * 2).sum()", "36"),
        ("i64", "(-9..0).filter(|x| x % 2 == 0).sum()", "-20"),
        ("i64", "(-3..0).sum()", "-6"),
        ("i64", "let v = (-2..3).collect(); v[0]", "-2"),
        ("i64", "let v = (-2..3).map(|x| x * 2); v[0]", "-4"),
        ("i64", "(3..-2).map(|x| x).sum()", "0"),
        ("u64", "(-2..3).count()", "5"),
        ("u64", "(-2..3).filter(|x| x < 0).count()", "2"),
        ("i64", "(-2..3).fold(0, |acc, x| acc * 10 + x)", "-20988"),
        ("i64", "let n: i64 = 4; (0..n).map(|x| x - 7).sum()", "-22"),
        (
            "i64",
            "(-4..-1).map(|x| x + 1).filter(|x| x < -1).map(|x| x * x).sum()",
            "13",
        ),
        // The range is not signed, but the closure is.
        (
            "i64",
            "let v = [1, 2, 3]; let k: i64 = -3; v.map(|x| I64.from_bits(x) * k).sum()",
            "-18",
        ),
        (
            "i64",
            "(1..4).map(|x| if x > 1 { -1 } else { 5 }).sum()",
            "3",
        ),
        (
            "i64",
            "(-2..3).map(|x| (x..3).map(|y| x * 10 + y).sum()).sum()",
            "-90",
        ),
        (
            "i64",
            "let mut s: i64 = 0; for y in (-2..3).filter(|x| x != 0) { s = s * 10 + y; } s",
            "-2088",
        ),
        (
            "i64",
            "let mut s: i64 = 0; for y in -2..3 { s = s * 10 + y; } s",
            "-20988",
        ),
        (
            "i64",
            "if (-2..3).sum() == 0 { (-3..0).sum() } else { I64.from_bits((0..3).map(|x| x * 1).sum()) }",
            "-6",
        ),
    ]);
    for (body, value) in [
        (
            "let v = [1, 2, 3]; let k: i64 = -3; v.map(|x| x * k).sum()",
            "`x`",
        ),
        (
            "if (-2..3).sum() == 0 { (-3..0).sum() } else { (0..3).map(|x| x * 1).sum() }",
            "`(0..3).map(|x| (x * 1)).sum()`",
        ),
    ] {
        let source = format!("module m\nfn f() -> i64 {{ {body} }}\nfn main() -> u64 {{ 0 }}");
        let words = format!("{value} has the type u64, and this place needs i64");
        no_check(&source, "SIGN_MISMATCH", &words);
    }
}

#[test]
fn a_pipeline_gives_fractions_and_bools() {
    all_give(&[
        ("f64", "(0..4).map(|x| 1.5).sum()", "6.0"),
        (
            "f64",
            "(-2..3).map(|x| if x < 0 { 0.5 } else { 2.0 }).fold(1.0, |a, x| a * x)",
            "2.0",
        ),
        ("f64", "let v = [1, 2]; v.fold(0.5, |a, x| a + 0.25)", "1.0"),
        ("bool", "(-2..3).fold(true, |a, x| a && x < 3)", "true"),
        (
            "bool",
            "(-2..3).map(|x| x > 1).fold(false, |a, x| a || x)",
            "true",
        ),
        ("u64", "(-2..3).map(|x| x > 0).filter(|x| x).count()", "2"),
    ]);
}

#[test]
fn a_closure_does_not_change_the_variables_around_a_pipeline() {
    all_give(&[
        (
            "i64",
            "let x: i64 = 100; let s = (-2..3).map(|x| x * x).sum(); s * 1000 + x",
            "10100",
        ),
        (
            "i64",
            "let mut acc: i64 = 7; let s = (-2..3).fold(0, |acc, x| acc + x * x);
             acc += 1; s * 1000 + acc",
            "10008",
        ),
        (
            "i64",
            "let k: i64 = 2; (-2..3).map(|x| x * k).filter(|k| k > 0).map(|x| x + k).sum()",
            "10",
        ),
    ]);
}

#[test]
fn a_pipeline_calls_a_closure_in_a_variable() {
    all_give(&[
        (
            "i64",
            "let k: i64 = -3; let f = |x| I64.from_bits(x) * k; (1..4).map(f).sum()",
            "-18",
        ),
        (
            "i64",
            "let k: i64 = -3; let f = |x| I64.from_bits(x) * k; let g = |x| x > 1; let v = [1, 2, 3];
             v.filter(g).map(f).sum()",
            "-15",
        ),
        ("f64", "let half = |x| 0.5; (0..4).map(half).sum()", "2.0"),
    ]);
}

#[test]
fn a_search_compares_signed_numbers() {
    all_give(&[
        ("bool", "(-2..3).any(|x| x == -1)", "true"),
        ("bool", "(-2..3).any(|x| x == 3)", "false"),
        ("bool", "(-5..0).all(|x| x < 0)", "true"),
        ("bool", "(-5..1).all(|x| x < 0)", "false"),
        (
            "bool",
            "let k: i64 = -2; let v = [1, 2]; v.map(|x| I64.from_bits(x) * k).any(|x| x == -4)",
            "true",
        ),
        ("bool", "(0..3).map(|x| x > 1).any(|x| x)", "true"),
    ]);
}

#[test]
fn find_gives_the_element_in_its_own_type_or_none() {
    let fns = "fn big(x: u64) -> bool { x > 4 }
         struct P { a: u64, b: str }
         struct Bag<T> { items: Vec<T> }
         impl<T> Bag<T> {
             fn pick(self, f: fn(T) -> bool) -> Option<T> { self.items.find(|x| f(x)) }
         }
         struct Own { x: u64 }
         impl Own { fn find(self, n: u64) -> u64 { self.x + n } }
";
    all_give_with(
        fns,
        &[
            ("i64", "(-5..5).find(|x| x * x == 9).unwrap_or(1)", "-3"),
            // -1 is an element here, not a sign that there is none.
            ("i64", "(-5..5).find(|x| x * x == 1).unwrap_or(7)", "-1"),
            ("bool", "(-5..5).find(|x| x * x == 7).is_none()", "true"),
            (
                "u64",
                "(3..8).map(|x| x * x).find(|x| x > 20).unwrap_or(0)",
                "25",
            ),
            // The steps end with the element, before one of them divides by zero.
            (
                "u64",
                "(0..5).map(|x| 10 / (3 - x)).find(|x| x > 4).unwrap_or(0)",
                "5",
            ),
            (
                "bool",
                "[4, 7].filter(big).find(|x| x > 7).is_none()",
                "true",
            ),
            ("u64", "(1..9).find(big).unwrap_or(0)", "5"),
            (
                "u64",
                "let k = 2; let f = |x| x > k; [1, 2, 3].find(f).unwrap_or(0)",
                "3",
            ),
            (
                "u64",
                "(0..4).find(|i| (0..i).find(|j| j == 1).is_some()).unwrap_or(0)",
                "2",
            ),
            (
                "f64",
                "(0..4).map(|x| 0.5).find(|x| x > 0.1).unwrap_or(0.0)",
                "0.5",
            ),
            (
                "str",
                "[\"a\", \"bb\"].find(|s| s.len() == 2).unwrap_or(\"\")",
                "\"bb\"",
            ),
            (
                "str",
                "let ps = [new P { a: 1, b: \"x\" }, new P { a: 2, b: \"y\" }];
                 match ps.find(|p| p.a == 2) { Some(p) => p.b, None => \"\" }",
                "\"y\"",
            ),
            (
                "u64",
                "let b = new Bag<u64> { items: [3, 4] }; b.pick(|x| x > 3).unwrap_or(0)",
                "4",
            ),
            ("u64", "let o = new Own { x: 3 }; o.find(4)", "7"),
        ],
    );
    for (body, code, message) in [
        (
            "if (0..3).find(|x| x == 1) == 1 { 1 } else { 0 }",
            "TYPE_MISMATCH",
            "Option<u64>",
        ),
        (
            "(0..3).find(|x| x + 1).unwrap_or(0)",
            "TYPE_MISMATCH",
            "returns bool",
        ),
        (
            "[[1]].find(|x| true).unwrap_or([]).len()",
            "OPTION_OF_OWNED",
            "`find`",
        ),
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        let out = refused(&source, code);
        assert!(out.contains(message), "{source}\n{out}");
    }
}

#[test]
fn a_pipeline_calls_a_function() {
    let fns = "fn neg(x: i64) -> i64 { 0 - x }
         fn half(x: u64) -> f64 { 0.5 }
         fn even(x: u64) -> bool { x % 2 == 0 }
         fn small(x: i64) -> bool { x - 10 < -5 }
         fn add(a: i64, b: i64) -> i64 { a + b }
         fn double(x: u64) -> u64 { x * 2 }
         fn over(from: i64, f: fn(i64) -> i64) -> i64 { (from..3).map(f).sum() }
         fn at(x: i64, f: fn(i64) -> i64) -> i64 { f(x) }
         ";
    all_give_with(
        fns,
        &[
            ("i64", "(-4..1).map(neg).sum()", "10"),
            ("i64", "(-4..1).fold(1, add)", "-9"),
            ("f64", "let v = [1, 2]; v.map(half).sum()", "1.0"),
            (
                "u64",
                "let v: Vec<i64> = [3, 6]; v.filter(small).count()",
                "1",
            ),
            (
                "u64",
                "let v = [3, 6]; v.filter(|x| small(I64.from_bits(x))).count()",
                "1",
            ),
            ("u64", "(0..5).filter(even).map(double).sum()", "12"),
            ("i64", "over(-4, |x| x * 2)", "-14"),
            ("i64", "over(-4, neg)", "7"),
            // The parameter of this closure is an `i64`.
            ("i64", "at(-4, |x| (x..3).sum())", "-7"),
        ],
    );
    let wrong = "module m
         fn len(s: str) -> u64 { s.len() }
         fn main() -> u64 { [1, 2].map(len).sum() }";
    refused(wrong, "TYPE_MISMATCH");
    let unsigned =
        format!("module m\n{fns}\nfn main() -> u64 {{ let v = [3, 6]; v.filter(small).count() }}");
    let module = axiom::parser::parse_module(&unsigned).unwrap();
    let found = axiom::check::check_module(&module).diagnostics;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, "SIGN_MISMATCH");
    assert_eq!(
        found[0].message,
        "this value has the type u64, and this place needs i64"
    );
    let advice = "write `I64.from_bits(value)` in a closure";
    assert!(found[0].suggestions[0].starts_with(advice), "{found:?}");
    // The argument has no place in the program, so no text can be replaced.
    assert!(found[0].quick_fix.is_none(), "{found:?}");
}

#[test]
fn a_vector_keeps_the_numbers_of_a_pipeline() {
    // Each call frees what it made.
    let source = "module m
         fn go() -> u64 {
             let k: i64 = -2;
             let w = (-2..3).map(|x| if x < 0 { 7 } else { 1 });
             let v = (-2..3).filter(|x| x > 0).map(|x| 5).collect();
             if [1, 2, 3].map(|x| I64.from_bits(x) * k).sum() == -12 { w.wrapping_sum() * 10 + v.len() } else { 0 }
         }
         fn main() -> u64 uses { Mem } {
             let before = Mem.live_allocs();
             let mut s = 0; for i in 0..100 { s += go(); }
             (Mem.live_allocs() - before) * 1000000 + s
         }";
    runs(source, ENGINES, "17200");
    runs(source, &[LLVM], "17200");
    // A step can give nothing.
    let source = "module m
         fn note(x: u64) { let seen = x; }
         fn main() -> u64 {
             let v = [5, 6, 7];
             v.map(|x| note(x));
             v.map(|x| note(x)).count()
         }";
    runs(source, ENGINES, "3");
    runs(source, &[LLVM], "3");
}

/// Native code has no `Range.new`.
#[test]
fn a_range_in_a_variable_can_be_cut_and_searched() {
    for (body, value) in [
        ("r.slice(1, 4).len()", "3"),
        ("r.slice(1, 4).wrapping_sum()", "12"),
        ("r.slice(1, 4).slice(1, 3)[0]", "4"),
        ("if r.contains(2) && !r.contains(7) { 1 } else { 0 }", "1"),
    ] {
        let source = format!("module m\nfn main() -> u64 {{ let r = (2..7); {body} }}");
        runs(&source, &[&["run"]], value);
    }
}

#[test]
fn a_contract_can_have_a_signed_pipeline() {
    let program = |n: &str| {
        format!(
            "module m
             fn f(n: i64) -> i64
                 requires {{ (-2..3).map(|x| x + n).sum() == 5 * n && (n..8).count() == 1 }}
                 ensures |r| {{ r == (-3..0).map(|x| x * n).sum() }}
             {{ -6 * n }}
             fn main() -> i64 {{ f({n}) }}"
        )
    };
    runs(&program("7"), &[&["run"]], "-42");
    let (_, err) = cli(&program("6"), &["run"], 1);
    assert!(err.contains("requires violated"), "{err}");
}

#[test]
fn a_pipeline_with_the_wrong_types_is_refused() {
    let messages = [
        ("[1, 2].map(|x| 1.5).len()", "holds u64"),
        ("(0.5..4.5).count()", "bounds of a range"),
        (
            "let mut n = 0; for i in 0.5..4.5 { n += 1; } n",
            "bounds of a range",
        ),
        ("[1, 2].filter(|x| x + 1).sum()", "returns bool"),
        ("(0..3).map(|x| x > 1).sum()", "`sum` adds numbers"),
        ("(0..3).map(|x| f\"{x}\").count()", "returns str"),
        ("(0..3).fold(0, |a, x| 1.5)", "returns f64"),
        ("(0..3).fold(\"\", |a, x| a)", "starts with str"),
        ("(0..3).map(|x, y| x).sum()", "1 parameter"),
        ("let k = 2; (0..3).map(k).sum()", "1 parameter"),
        (
            "let f = |x| x + 1; if (-2..3).map(f).sum() == 5 { 1 } else { 0 }",
            "takes u64, but this step gives it i64",
        ),
        ("if (0..3).any(|x| x + 1) { 1 } else { 0 }", "returns bool"),
    ];
    for (body, message) in messages {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        let out = refused(&source, "TYPE_MISMATCH");
        assert!(out.contains(message), "{source}\n{out}");
    }
    refused(
        "module m\nfn main() -> u64 { (-2..3).map(|x| x * x).sum() }",
        "RETURN_TYPE_MISMATCH",
    );
}

#[test]
fn a_pipeline_sums_whole_rounds_and_tails() {
    let body = "let mut v = Vec.with_capacity(n);
        for i in 0..n { v.push(i * 5 + 2); }
        v.filter(|x| x % 2 == 0).map(|x| x *% 3 +% 1)
         .fold(18446744073709551611, |a, y| a +% y)";
    let mut cases = Vec::new();
    for n in [0, 1, 7, 8, 15, 16, 17, 23, 24, 31, 257] {
        let sum = (0..n)
            .map(|i| i * 5 + 2)
            .filter(|x| x % 2 == 0)
            .fold(u64::MAX - 4, |a, x| a.wrapping_add(x * 3 + 1));
        cases.push((format!("let n = {n}; {body}"), sum.to_string()));
        cases.push((format!("sum({n})"), sum.to_string()));
    }
    let checks: Vec<_> = cases
        .iter()
        .map(|(body, value)| ("u64", body.as_str(), value.as_str()))
        .collect();
    all_give_with(&format!("fn sum(n: u64) -> u64 {{ {body} }}\n"), &checks);
}

// Even indices give i, odd indices give 2^63 + i.
const VALUES: &str = "let mut v = Vec.with_capacity(19);
    for i in 0..19 { v.push(i *% 9223372036854775809); }";

#[test]
fn a_pipeline_compares_unsigned_elements() {
    let cases = [
        ("x == 8", "32"),
        ("x != 8", "9223372036854776322"),
        ("x < 8", "47"),
        ("x <= 8", "72"),
        ("x > 8", "9223372036854776282"),
        ("x >= 8", "9223372036854776307"),
        ("8 < x", "9223372036854776282"),
        ("(x & 7) == 3", "51"),
        ("x == 7", "7"),
        ("x != 7", "9223372036854776347"),
    ];
    let bodies = cases.map(|(test, _)| {
        format!("{VALUES} v.filter(|x| {test}).map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)")
    });
    let checks: Vec<_> = bodies
        .iter()
        .zip(cases)
        .map(|(body, (_, value))| ("u64", body.as_str(), value))
        .collect();
    all_give(&checks);
}

#[test]
fn a_pipeline_wraps_each_map_and_counts_kept_elements() {
    let map = "map(|x| x *% 18446744073709551613 +% 18446744073709551609 -% 11)";
    let fold = "fold(7, |a, y| a +% y)";
    all_give(&[
        (
            "u64",
            &format!("{VALUES} v.{map}.{fold}"),
            "9223372036854774960",
        ),
        (
            "u64",
            &format!("{VALUES} v.filter(|x| x > 8).{map}.{fold}"),
            "9223372036854775110",
        ),
        (
            "u64",
            &format!("{VALUES} v.filter(|x| x > 8).map(|x| 1).{fold}"),
            "21",
        ),
    ]);
}

#[test]
fn a_pipeline_checks_only_the_kept_elements() {
    for chain in [
        "filter(|x| x > 8).map(|x| x * 3 + 1).fold(7, |a, y| a +% y)",
        "filter(|x| x > 8).map(|x| x *% 3 +% 1).fold(7, |a, y| a + y)",
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {VALUES} v.{chain} }}");
        for args in ENGINES {
            let (out, err) = cli(&source, args, 1);
            assert!(
                format!("{out}{err}").contains("overflow"),
                "{args:?} {chain}: {out} {err}"
            );
        }
    }
    all_give(&[(
        "u64",
        &format!("{VALUES} v.filter(|x| x < 19).map(|x| x * 3 + 1).fold(7, |a, y| a +% y)"),
        "287",
    )]);
}

#[test]
fn the_sum_of_a_pipeline_can_overflow() {
    for sum in [
        "v.map(|x| x).sum()",
        "v.filter(|x| x > 0).sum()",
        "(0..3).map(|x| x + 9223372036854775807).sum()",
    ] {
        let source =
            format!("module m\nfn main() -> u64 {{ let v = [18446744073709551615, 2]; {sum} }}");
        for args in ENGINES {
            let (out, err) = cli(&source, args, 1);
            assert!(
                format!("{out}{err}").contains("overflow"),
                "{args:?} {sum}: {out} {err}"
            );
        }
    }
    all_give(&[(
        "u64",
        "let v = [18446744073709551615, 2]; v.wrapping_sum()",
        "1",
    )]);
}

#[test]
fn lane_sum_wraps_with_invariants_across_rounds_and_tails() {
    let sum = "fn sum(len: u64, k: u64, b: u64, mask: u64) -> u64 {
        let mut v = Vec.with_capacity(len);
        for i in 0..len { v.push(i *% 9223372036854775809); }
        let n = v.len();
        let mut acc = 18446744073709551611;
        for i in 0..n {
            let x = v[i];
            acc +%= ((x & mask) *% k +% b);
        }
        acc +% n +% k
    }";
    let high = 1u64 << 63;
    let mut cases = Vec::new();
    let mut case = |n, k, b, mask: u64| {
        let acc = (0u64..n).fold(u64::MAX - 4, |a, i| {
            let x = i.wrapping_mul(high + 1);
            a.wrapping_add((x & mask).wrapping_mul(k).wrapping_add(b))
        });
        let value = acc.wrapping_add(n).wrapping_add(k);
        cases.push((format!("sum({n}, {k}, {b}, {mask})"), value.to_string()));
    };
    for n in [
        0, 1, 3, 4, 7, 8, 15, 16, 17, 19, 20, 23, 24, 25, 31, 32, 33, 257,
    ] {
        case(n, u64::MAX - 2, 17, high | 21);
    }
    for v in [0, 1, high, u64::MAX] {
        case(19, v, 7, u64::MAX);
        case(19, 3, v, high | 21);
        case(19, 3, 7, v);
    }
    let checks: Vec<_> = cases
        .iter()
        .map(|(body, value)| ("u64", body.as_str(), value.as_str()))
        .collect();
    all_give_with(sum, &checks);
}

#[test]
fn lane_sum_shifts_masks_and_flips_across_rounds_and_tails() {
    let sum = "fn sum(len: u64, mask: u64, flip: u64, k: u64, b: u64) -> u64 {
        let mut v = Vec.with_capacity(len);
        for i in 0..len { v.push(i *% 11400714819323198485); }
        let n = v.len();
        let mut acc = 7;
        for i in 0..n {
            let x = v[i];
            acc +%= ((((x >> 7) & mask) ^ flip) *% k +% b);
        }
        acc
    }";
    let high = 1u64 << 63;
    let (mask, flip, k, b) = (0x8155_5555_5555_5555u64, high | 21, u64::MAX - 2, high | 17);
    let mut cases = Vec::new();
    for n in [
        0, 1, 3, 4, 5, 7, 8, 12, 13, 15, 16, 17, 19, 20, 23, 24, 25, 31, 32, 33, 257,
    ] {
        let value = (0u64..n).fold(7u64, |a, i| {
            let x = i.wrapping_mul(11400714819323198485);
            let lane = ((x >> 7) & mask) ^ flip;
            a.wrapping_add(lane.wrapping_mul(k).wrapping_add(b))
        });
        cases.push((
            format!("sum({n}, {mask}, {flip}, {k}, {b})"),
            value.to_string(),
        ));
    }
    let checks: Vec<_> = cases
        .iter()
        .map(|(body, value)| ("u64", body.as_str(), value.as_str()))
        .collect();
    all_give_with(sum, &checks);
}

#[test]
fn lane_sum_shifts_a_signed_lane() {
    let sum = "fn sum(k: i64, b: i64) -> i64 {
        let mut v: Vec<i64> = Vec.with_capacity(19);
        for i in 0..19 { v.push(I64.from_bits(i -% 7)); }
        let n = v.len();
        let mut acc = -3;
        for i in 0..n {
            let x = v[i];
            acc +%= (((x ^ k) >> 3) *% b);
        }
        acc
    }";
    // Seven lanes are below zero. With eight, the error of an unsigned shift by 3 would wrap to zero.
    let value = (-7i64..12).fold(-3i64, |a, x| a.wrapping_add(((x ^ 5) >> 3).wrapping_mul(3)));
    all_give_with(sum, &[("i64", "sum(5, 3)", &value.to_string())]);
}

#[test]
fn lane_sum_preserves_spilled_invariants() {
    let sum = "fn sum(len: u64, k: u64, b: u64, mask: u64, p: u64, q: u64, r: u64, s: u64) -> u64 {
        let a = p ^ q;
        let c = q ^ r;
        let d = r ^ s;
        let mut acc = a +% c +% d +% p +% q +% r +% s;
        let mut v = Vec.with_capacity(len);
        for i in 0..len { v.push(i *% 9223372036854775809); }
        let n = v.len();
        for i in 0..n {
            let x = v[i];
            acc +%= (((x & mask) ^ b) *% k +% 11);
        }
        acc +% n +% k +% b +% mask
    }";
    let (n, k, b, mask) = (25u64, u64::MAX - 2, 11, 13);
    let (p, q, r, s) = (3u64, 5, 7, 9);
    let start = (p ^ q) + (q ^ r) + (r ^ s) + p + q + r + s;
    let acc = (0..n).fold(start, |a, i| {
        let x = i.wrapping_mul(9223372036854775809);
        a.wrapping_add(((x & mask) ^ b).wrapping_mul(k).wrapping_add(11))
    });
    let value = acc
        .wrapping_add(n)
        .wrapping_add(k)
        .wrapping_add(b)
        .wrapping_add(mask);
    all_give_with(
        sum,
        &[(
            "u64",
            &format!("sum({n}, {k}, {b}, {mask}, {p}, {q}, {r}, {s})"),
            &value.to_string(),
        )],
    );
}

#[test]
fn lane_sum_accepts_signed_coefficients() {
    let sum = "fn sum(k: i64, b: i64) -> i64 {
        let mut v: Vec<i64> = Vec.with_capacity(19);
        for i in 0..19 { v.push(I64.from_bits(i)); }
        v.map(|x| x *% k +% b).fold(-7, |a, y| a +% y)
    }";
    let value = (0i64..19).fold(-7i64, |a, x| {
        a.wrapping_add(x.wrapping_mul(-3).wrapping_add(1))
    });
    all_give_with(sum, &[("i64", "sum(-3, 1)", &value.to_string())]);
}

#[test]
fn lane_sum_checks_each_unproven_map_for_overflow() {
    // The only overflowing element is in the first round or in the scalar tail.
    for (bad, map, k, b) in [
        (5, "x * k + b", 2, 1),
        (18, "x * k + b", 1, 1),
        (5, "(x ^ k) * b", 1, 2),
        (18, "(x ^ k) * b", 1, 2),
    ] {
        let source = format!(
            "module m
            fn sum(k: u64, b: u64) -> u64 {{
                let mut v = Vec.with_capacity(19);
                for i in 0..19 {{
                    v.push(if i == {bad} {{ 18446744073709551615 }} else {{ i }});
                }}
                v.map(|x| {map}).fold(0, |a, y| a +% y)
            }}
            fn main() -> u64 {{ sum({k}, {b}) }}"
        );
        let engines = ENGINES.iter().map(|args| (*args, 1));
        for (args, exit) in engines.chain([(LLVM, 101)]) {
            let (out, err) = cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains("overflow"),
                "{args:?} {source}: {out} {err}"
            );
        }
    }
}

/// Checks that `main` with each body returns the value.
fn each_gives(items: &str, cases: &[(&str, u64)]) {
    for (body, value) in cases {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {body} }}");
        agree(&source, *value);
    }
}

#[test]
fn a_pipeline_can_start_with_a_field_an_element_or_a_call() {
    each_gives(
        "struct H { v: Vec<u64> }
         fn six() -> Vec<u64> { let mut v: Vec<u64> = []; v.push(6); v }",
        &[
            (
                "let h = new H { v: [1, 2, 3] }; h.v.fold(0, |a, x| a + x * 2)",
                12,
            ),
            (
                "let mut m = Map<u64, Vec<u64>>.new(); m[0] = [1, 2, 3];
                 m[0].map(|x| x * 2).sum()",
                12,
            ),
            ("let w = six().map(|x| x * 2); w[0]", 12),
        ],
    );
}

/// The step stops with a division by zero for the 3, so the pipeline must not get there.
#[test]
fn each_value_runs_through_all_steps_before_the_next_one_starts() {
    each_gives(
        "fn part(x: u64) -> u64 { 6 / (3 - x) }",
        &[
            (
                "let v = [1, 2, 3]; let mut n = 0;
                 for x in v.map(|x| part(x)) { n = n * 10 + x; if x == 6 { break; } }
                 n",
                36,
            ),
            (
                "let mut n = 0;
                 for x in (1..4).filter(|x| part(x) > 3).map(|x| x * 2) { n = x; break; }
                 n",
                4,
            ),
            (
                "let v = [1, 2, 3];
                 if v.map(|x| part(x)).filter(|x| x > 3).any(|x| x == 6) { 1 } else { 0 }",
                1,
            ),
            (
                "if (1..4).map(|x| part(x)).all(|x| x > 3) { 1 } else { 0 }",
                0,
            ),
        ],
    );
}

/// A pipeline gives the elements that the vector had before it.
#[test]
fn a_pipeline_does_not_see_what_the_loop_changes() {
    each_gives(
        "struct H { v: Vec<u64> }",
        &[
            (
                "let mut v = [10, 20, 30]; let mut s = 0;
                 for x in v.map(|x| x + 1) { v[1] = 999; v[2] = 999; s += x; }
                 s",
                63,
            ),
            (
                "let mut v = [10, 20, 30]; let mut s = 0;
                 for x in v.filter(|x| x > 10) { v[1] = 999; v[2] = 999; s += x; }
                 s",
                50,
            ),
            (
                "let mut v = [10, 20, 30]; let mut w = take v; let mut s = 0;
                 for x in w.map(|x| x + 1) { w[1] = 999; w[2] = 999; s += x; }
                 s",
                63,
            ),
            (
                "let mut h = new H { v: [10, 20, 30] }; let mut s = 0;
                 for x in h.v.map(|x| x + 1) { h.v[1] = 999; h.v[2] = 999; s += x; }
                 s",
                63,
            ),
        ],
    );
}

/// Each value gets the variable as it was before the pipeline.
#[test]
fn a_step_reads_a_captured_variable_as_it_was_before_the_pipeline() {
    // 11 + 12 + 13, then 2 + 3, and `n` is 10.
    each_gives(
        "",
        &[(
            "let n = 10; let v = [1, 2, 3];
             let s = v.map(|x| n + x).sum();
             let f = |k| v.filter(|x| x > k).map(|x| x * k).sum();
             s * 1000 + f(1) * 10 + n",
            36060,
        )],
    );
    // The body of the loop and the first value of the fold change the same variable.
    each_gives(
        "",
        &[
            (
                "let mut c = 1; let mut s = 0;
                 for y in (0..3).map(|x| c + x) {
                     c += 50; s = s * 100 + y;
                 }
                 s * 1000 + c",
                10203151,
            ),
            (
                "let mut c = 1;
                 let s = (0..3).map(|x| c + x)
                     .fold(if true { c = 10; 0 } else { 1 }, |s, x| s + x);
                 s * 100 + c",
                610,
            ),
        ],
    );
    // The same with a field
    each_gives(
        "struct P { a: u64, b: u64 }",
        &[(
            "let mut p = new P { a: 1, b: 2 }; let mut s = 0;
             for y in (0..3).map(|x| p.a + x) { p.a += 50; s = s * 100 + y; }
             s * 1000 + p.a",
            10203151,
        )],
    );
}

/// The body of the loop runs between the values, but what it changes does not reach the steps.
#[test]
fn a_step_takes_its_variables_from_before_the_loop() {
    each_gives(
        "struct P { a: u64, b: u64 }
         impl P { fn add(mut self) -> u64 { self.a += 10; self.a } }",
        &[
            (
                "let mut n = 0; let mut best = 0; let v = [3, 1, 4, 1, 5];
                 for y in v.filter(|x| x > best) { best = y; n = n * 10 + y; }
                 n",
                31415,
            ),
            (
                "let mut k = 0; let mut n = 0; let v = [1, 2, 3, 4];
                 for y in v.map(|x| x + k) { k += 10; n = n * 100 + y; }
                 n",
                1020304,
            ),
            (
                "let mut k = 0; let mut n = 0; let v = [1, 2, 3, 4];
                 for y in v.map(|x| if x > 0 { return x + k; } else { 0 }) {
                     k += 10; n = n * 100 + y;
                 }
                 n",
                1020304,
            ),
            (
                "let mut i = 10; let mut n = 0;
                 for y in (0..3).map(|x| x + i) { i += 1; n = n * 100 + y; }
                 n",
                101112,
            ),
            // Two steps: 1 is not more than `j`, and `k` stays 0.
            (
                "let mut k = 0; let mut j = 1; let mut n = 0;
                 for y in (1..4).map(|x| x + k).filter(|x| x > j) {
                     k = 50; j = 90; n = n * 100 + y;
                 }
                 n",
                203,
            ),
            (
                "let mut p = new P { a: 1, b: 2 }; let mut n = 0;
                 for y in (0..3).map(|x| x + p.a) { p.a += 10; n = n * 100 + y; }
                 n",
                10203,
            ),
            (
                "let mut p = new P { a: 1, b: 2 }; let mut n = 0;
                 for y in (0..3).map(|x| x + p.a) { p.add(); n = n * 100 + y; }
                 n * 100 + p.a",
                1020331,
            ),
            // The variable gets another vector and another text.
            (
                "let mut w = [10]; let mut t = \"ab\"; let mut n = 0;
                 for y in (0..3).map(|x| x + w[0] + t.len()) {
                     w = [70]; t = \"abcdef\"; n = n * 100 + y;
                 }
                 n * 1000 + w[0] * 10 + t.len()",
                121314706,
            ),
            // -1, 0, 1 and 2
            (
                "let mut k: i64 = 0; let mut n: i64 = 0;
                 for y in (-1..3).map(|x| x + k) { k += 10; n = n * 100 + y; }
                 if n == -999898 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut k = 0.0; let mut n = 0.0;
                 for y in (0..3).map(|x| 1.0 + k) { k += 10.0; n += y; }
                 if n == 3.0 { 1 } else { 0 }",
                1,
            ),
        ],
    );
}

/// The source and the steps before `fold` have their values before the start value is made, and
/// the closure of `fold` takes its variables after it.
#[test]
fn the_first_value_of_a_fold_does_not_change_what_comes_before_it() {
    each_gives(
        "struct P { a: u64, b: u64 }
         fn add(mut c: u64) -> u64 { c += 10; 0 }",
        &[
            // 2 + 3 + 4
            (
                "let mut c = 1; let v = [1, 2, 3];
                 v.map(|x| x + c).fold(add(mut c), |s, x| s + x)",
                9,
            ),
            // 0 + 1 + 2
            ("let mut c = 3; (0..c).fold(add(mut c), |s, x| s + x)", 3),
            // 1 + 2 + 3 and 100 for each value
            (
                "let mut c = 0; let v = [1, 2, 3];
                 v.map(|x| x + c).fold(if c == 0 { c = 100; 0 } else { 5 }, |s, x| s + x + c)",
                306,
            ),
            (
                "let mut lo = 1; let mut hi = 4;
                 (lo..hi).fold(if lo == 1 { lo = 0; hi = 10; 0 } else { 5 }, |s, x| s * 10 + x)",
                123,
            ),
            (
                "let mut v = [1, 2, 3];
                 let r = v.fold(if true { v = [7]; 0 } else { 1 }, |s, x| s + x);
                 r * 100 + v.len()",
                601,
            ),
            // 4 + 5
            (
                "let mut p = new P { a: 3, b: 0 }; let v = [1, 2];
                 v.map(|x| x + p.a).fold(if true { p.a = 50; 0 } else { 1 }, |s, x| s + x)",
                9,
            ),
        ],
    );
}

/// `?` leaves the function before the loop starts.
#[test]
fn the_source_of_a_pipeline_can_have_a_question_mark() {
    each_gives(
        "fn two(n: u64) -> Option<Vec<u64>> {
             if n == 0 { return None; }
             Some([n, n + 1])
         }
         fn some(n: u64) -> Option<u64> { if n == 0 { return None; } Some(n) }
         fn vector(n: u64) -> Option<u64> {
             let mut k = 1; let mut s = 0;
             for y in two(n)?.map(|x| x + k) { k += 10; s = s * 100 + y; }
             Some(s)
         }
         fn range(n: u64) -> Option<u64> {
             let mut k = 1; let mut s = 0;
             for y in (0..some(n)?).map(|x| x + k) { k = 9; s = s * 10 + y; }
             Some(s)
         }
         fn folded(n: u64) -> Option<u64> {
             let mut k = 1;
             Some(two(n)?.map(|x| x + k).fold(if true { k = 9; 0 } else { 1 }, |s, x| s * 10 + x))
         }",
        &[
            ("vector(3).unwrap_or(7) * 10 + vector(0).unwrap_or(7)", 4057),
            ("range(3).unwrap_or(7) * 10 + range(0).unwrap_or(7)", 1237),
            ("folded(3).unwrap_or(7) * 10 + folded(0).unwrap_or(7)", 457),
        ],
    );
}

#[test]
fn a_program_can_have_the_names_that_a_pipeline_had_before() {
    // 12 * 5 + 7, 13 * 5 + 7 and 14 * 5 + 7 are 216, and 9 + 8 + 4 + 0 + 1 is 22.
    each_gives(
        "",
        &[(
            "let __pipeline_1_0 = 5; let __pipeline_1_1 = 7; let __pipeline_1_start = 9;
             let __pipeline_1_end = 8; let __pipeline_1_source = 4; let mut t = 0;
             for y in (0..3).map(|x| x + __pipeline_1_0 + __pipeline_1_1) {
                 t = t + y * __pipeline_1_0 + __pipeline_1_1;
             }
             t + (0..t % 5 + 1).fold(
                 __pipeline_1_start + __pipeline_1_end + __pipeline_1_source, |a, x| a + x)",
            238,
        )],
    );
}

#[test]
fn return_in_a_step_ends_only_the_step() {
    // 1 + 2 + 100 + 100, then 7 and 1, and 1 + 3 + 4 without the 2.
    each_gives(
        "",
        &[(
            "let v = [1, 2, 3, 4];
             let s = v.map(|x| if x > 2 { return 100; } else { x }).sum();
             let f = |x| if x > 2 { return 7; } else { x };
             let t = v.fold(0, |a, x| if x == 2 { return a; } else { a + x });
             s * 10000 + f(5) * 100 + f(1) * 10 + t",
            2030718,
        )],
    );
}

#[test]
fn a_pipeline_makes_its_source_before_its_first_value() {
    each_gives(
        "fn log(mut c: u64, n: u64) -> u64 { c = c * 10 + n; n }
         fn pair(mut c: u64, n: u64) -> Vec<u64> { c = c * 10 + n; [n, n + 1] }",
        &[
            // 2 + 1 + 2, then 4 + 3 + 4 + 5, and the calls in the order 1 2 3 6 4 5.
            (
                "let mut c = 0;
                 let a = pair(mut c, 1).fold(log(mut c, 2), |s, x| s + x);
                 let b = (log(mut c, 3)..log(mut c, 6)).fold(log(mut c, 4), |s, x| s + x);
                 let d = pair(mut c, 5).map(|x| x + 1).any(|x| x == 7);
                 (a * 100 + b) * 10000000 + c * 10 + (if d { 1 } else { 0 })",
                5161236451,
            ),
            // `count` runs both ends of the range one time. A range that ends below its start has 0.
            (
                "let mut c = 0; let a = (log(mut c, 2)..log(mut c, 7)).count();
                 let b = (7..2).count(); let n: i64 = -3; let d = (n..4).count();
                 a * 1000000 + b * 100000 + d * 1000 + c",
                5007027,
            ),
        ],
    );
}
