use crate::engines;
use crate::support;

use engines::{agree, agree_all, no_check};

#[test]
fn word_methods_preserve_elements() {
    for (ty, lo, hi) in [
        ("u64", "1", "U64.MAX"),
        ("i64", "I64.MIN", "I64.MAX"),
        ("bool", "false", "true"),
        ("Key<Row>", "a", "b"),
    ] {
        // A `bool` has no `== true`.
        let is = |x: &str, value: &str| match value {
            "true" => x.to_string(),
            "false" => format!("!{x}"),
            _ => format!("{x} == {value}"),
        };
        let (x_lo, x_hi) = (is("x", lo), is("x", hi));
        let popped = is(&format!("v.pop().unwrap_or({lo})"), hi);
        let (v12, v13, v0) = (is("v[12]", lo), is("v[13]", hi), is("v[0]", hi));
        let (w0, w1) = (is("w[0]", lo), is("w[1]", hi));
        let body = format!(
            "{{
            let mut v: Vec<{ty}> = [];
            v.reserve(25);
            if v.count() != 0 || v.any(|x| {x_lo}) || !v.all(|x| {x_hi}) {{ return 10; }}
            v.push({hi});
            if !({popped}) {{ return 11; }}
            for i in 0..12 {{ v.push({hi}); v.push({lo}); }}
            v[0] = {lo};
            if v.len() != 24 || v.bytes() != 192 || !v.contains({hi}) {{ return 12; }}
            v.sort();
            if !({v12} && {v13}) {{ return 13; }}
            let w = v.slice(12, 14);
            v.reverse();
            if !({v0} && {w0} && {w1}) {{ return 14; }}
            let copy: Vec<{ty}> = v.map(|x| x).collect();
            let kept: Vec<{ty}> = copy.filter(|x| {x_lo});
            if kept.len() != 13 || !kept.all(|x| {x_lo}) || !copy.any(|x| {x_hi}) {{ return 15; }}
            if !copy.fold(false, |acc, x| acc || {x_lo}) {{ return 16; }}
            v.clear();
            if v.len() != 0 || copy.len() != 24 {{ return 17; }}
            1
        }}"
        );
        if ty.starts_with("Key") {
            let test = format!(
                "module m table Row {{ x: u64 }} fn keys(a: Key<Row>, b: Key<Row>) -> u64 {body}"
            );
            let main = "fn main() -> u64 uses { Row } { let a = Row.insert(9); let b = Row.insert(2); keys(a, b) }";
            engines::runs(&format!("{test} {main}"), engines::ALL, "1");
            // Wasm has key parameters but no table inserts.
            engines::wasm(
                &test,
                "require('node:assert/strict').equal(exports.keys(0n, 1n), 1n);",
            );
        } else {
            agree(&format!("module m fn main() -> u64 {body}"), 1);
        }
    }
}

#[test]
fn signed_loops_and_tails_keep_the_sign() {
    agree_all("type Delta = i64; type Small = Delta;
        fn total(v: Vec<Small>) -> i64 { v.filter(|x| x < 0).map(|x| x).sum() }
        fn check(v: Vec<i64>) -> u64 {
            let half = v.map(|x| x / 2).sum();
            let shifted = v.map(|x| x >> 1).sum();
            let real = v.map(|x| x * 1.0).sum();
            let low = v.fold(0, |a, x| if x < a { x } else { a });
            if half == -41 && shifted == -62 && real == -83.0 && low == -7
                && v.filter(|x| x < 0).count() == 21 { 1 } else { 0 }
        }", "", &[
        ("let mut v: Vec<i64> = []; for i in 0..20 { v.push(-7); v.push(3); } v.push(-3); check(v)",1),
        ("let mut v: Vec<Small> = []; v.push(-7); v.push(3); v.sort();
          if v.slice(0, 1)[0] == -7 && total(v) == -7 && v.wrapping_sum() == -4 { 1 } else { 0 }",1),
        ("let v: Vec<i64> = [I64.MAX, 1]; if v.wrapping_sum() == I64.MIN { 1 } else { 0 }",1),
        ("let v = [-7, 3]; let flags: Vec<bool> = v.map(|x| x < 0);
          if flags[0] && !flags[1] && v.find(|x| x < 0) == -7 && v.find(|x| x == 0) == -1 { 1 } else { 0 }",1),
        ("let mut v: Vec<bool> = []; if v.pop().is_none() { 1 } else { 0 }",1),
        ("let mut v: Vec<i64> = []; if v.pop().is_none() && v.wrapping_sum() == 0 { 1 } else { 0 }",1),
        ("let v = [2, 3]; if v.find(|x| x == 3) == 3 && v.wrapping_sum() == 5 { 1 } else { 0 }",1),
    ]);
}

#[test]
fn non_numeric_words_do_not_have_integer_operations() {
    for ty in ["bool", "Key<Row>"] {
        for (call, code, reason) in [
            ("find(|x| true)", "TYPE_MISMATCH", "Use `any` or `filter`"),
            ("wrapping_sum()", "UNKNOWN_METHOD", "wrapping_sum"),
            ("map(|x| x).sum()", "TYPE_MISMATCH", "adds numbers"),
        ] {
            no_check(
                &format!("module m table Row {{ n: u64 }} fn f(v: Vec<{ty}>) {{ v.{call}; }}"),
                code,
                reason,
            );
        }
    }
}

#[test]
fn signed_vector_reads_compile_with_empty_branches_and_narrow_elements() {
    for (source, result) in [
        (
            "module m
             fn f(c: bool) -> Vec<i32> { if c { [7, 2] } else { [] } }
             fn main() -> i64 { let v = f(true); v[0] / 2 }",
            "3",
        ),
        (
            "module m
             fn f(c: bool) -> i64 { let v: Vec<i32> = [-7, 2]; v[0] / 2 }
             fn main() -> i64 { f(true) }",
            "-3",
        ),
    ] {
        engines::runs(source, engines::ALL, result);
        assert_eq!(engines::wasm_main(source), result);
    }
}

#[test]
fn no_unsigned_proof_for_negative_values() {
    for expr in [
        "v.wrapping_sum() > 0",
        "v.pop().unwrap_or(1) < 0",
        "v.filter(|x| x < 0).count() == 0",
        "v.map(|x| x).sum() > 0",
        "v[0] == 3",
    ] {
        let program = format!(
            "module m fn f() -> bool ensures |r| {{ r }} {{
            let mut v = [-7, 3]; v.sort();
            {expr}
        }}"
        );
        let module = axiom::parser::parse_module(&program).unwrap();
        assert!(!axiom::check::check_module(&module).has_errors());
        let reports = axiom::smt::verify_module(&module);
        assert_ne!(
            reports[0].status,
            axiom::smt::VerifyStatus::Proven,
            "{program}"
        );
    }
}

#[test]
fn signed_sums_check_each_addition() {
    for values in ["I64.MAX, 1, -1", "I64.MIN, -1, 1"] {
        let source = format!(
            "module m fn main() -> i64 {{
            let v: Vec<i64> = [{values}]; v.map(|x| x).sum()
        }}"
        );
        for args in engines::ALL {
            let exit = if args[0] == "build" { 101 } else { 1 };
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains("overflow"),
                "{args:?}: {out}{err}"
            );
        }
        engines::traps(&source);
    }
}

#[test]
fn filter_and_collect_keep_a_refinement() {
    let source = "module m
        type Small = i64 where self < 20;
        fn keep(v: Vec<Small>) -> Vec<Small> { v.filter(|x| x < 0).collect() }
        fn main() -> u64 {
            let mut v: Vec<Small> = []; v.push(-7); v.push(3); v.sort();
            let w: Vec<Small> = keep(v);
            if w.len() == 1 && w[0] == -7 { 1 } else { 0 }
        }";
    let module = axiom::parser::parse_module(source).unwrap();
    let check = axiom::check::check_module(&module);
    assert!(!check.has_errors(), "{check:?}");
    engines::runs(source, &[&["run"]], "1");
    engines::wasm_gives(source, 1);
}
