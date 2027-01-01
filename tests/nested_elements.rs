//! `place[key]` where `place` is more than a variable.

use crate::engines;
use crate::support;

const ITEMS: &str = "
struct Inner { parts: Vec<u64> }
struct Line { parts: Vec<u64>, inner: Inner, counts: Map<u64, u64>, rows: Vec<Vec<u64>>,
    signs: Vec<i64>, names: Vec<str> }
fn line() -> Line {
    new Line { parts: [1, 2], inner: new Inner { parts: [3, 4] }, counts: new Map { 1: 7 },
        rows: [[5, 6]], signs: [-1, 2], names: [\"ab\", \"cd\"] }
}
fn two() -> Vec<u64> { [1, 2] }
fn step(mut n: u64) -> u64 { n += 1; n }
";

#[test]
fn an_element_of_any_place_can_be_read_and_written() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            ("let l = line(); l.parts[1] * 10 + l.inner.parts[1]", 24),
            (
                "let l = line(); l.counts.get_or(1, 0) * 10 + l.rows[0][1]",
                76,
            ),
            ("let l = line(); l.parts[0] * 10 + two()[1]", 12),
            (
                "let l = line(); l.names[1].byte_at(0) + l.parts[l.parts[0]]",
                101,
            ),
            ("let l = line(); if l.signs[0] < 0 { 1 } else { 0 }", 1),
            (
                "let mut l = line(); l.parts[1] = 5; l.parts[0] = l.parts[1] + 1; l.parts[0]",
                6,
            ),
            (
                "let mut l = line(); l.inner.parts[1] = 9; l.inner.parts[1] += 1; l.inner.parts[1]",
                10,
            ),
            (
                "let mut l = line(); l.counts[1] = 3; l.counts[1] = l.counts.get_or(1, 0) * 5; l.counts.get_or(1, 0)",
                15,
            ),
            (
                "let mut l = line(); l.rows[0][1] -= 2; l.rows[0][0] <<= 3; l.rows[0][0] + l.rows[0][1]",
                44,
            ),
            (
                "let mut l = line(); l.signs[1] -= 5; if l.signs[1] == -3 { 1 } else { 0 }",
                1,
            ),
            (
                "let mut l = line(); l.names[0] = \"xyz\"; l.names[0].len()",
                3,
            ),
            (
                "let mut v = [[1, 2], [3, 4]]; v[1][0] = 9; v[1][0] ^= 1; v[1][0] * 10 + v[0][0]",
                81,
            ),
            // The key and the value run once, in this order, before the old element is read.
            (
                "let mut n = 0; let mut l = line(); l.parts[step(mut n)] += step(mut n) * 10; l.parts[1] * 10 + n",
                222,
            ),
            (
                "let mut n = 0; let mut l = line(); l.parts[n] += step(mut n); l.parts[0] * 10 + l.parts[1]",
                22,
            ),
            (
                "let mut n = 0; let mut l = line(); l.inner.parts[step(mut n)] = step(mut n); l.inner.parts[1] * 10 + n",
                22,
            ),
        ],
    );
    // Compiled programs have no vector in a table, and no field with a vector of structs.
    engines::runs(
        "module m table T { v: Vec<u64> } struct P { x: u64 } struct L { points: Vec<P> }
         fn main() -> u64 uses { T } {
             let k = T.insert([1, 2]); T[k].v[1] = 8; T[k].v[1] += 1;
             let mut l = new L { points: [new P { x: 1 }] }; l.points[0] = new P { x: 4 };
             T[k].v[1] * 100 + T[k].v[0] * 10 + l.points[0].x
         }",
        &[&["run"]],
        "914",
    );
}

#[test]
fn a_key_behind_the_end_is_a_fault() {
    for body in [
        "let l = line(); l.parts[7]",
        "let mut l = line(); l.parts[7] = 1; 0",
        "let mut l = line(); l.rows[0][7] += 1; 0",
    ] {
        let source = format!("module m {ITEMS} fn main() -> u64 {{ {body} }}");
        for args in engines::ALL {
            let (out, err) = support::cli(&source, args, if args[0] == "run" { 1 } else { 102 });
            assert!(
                format!("{out}{err}").contains("out of bounds"),
                "{out}\n{err}"
            );
        }
        engines::traps(&source);
    }
}

#[test]
fn a_fixed_array_in_a_field_stays() {
    engines::agree(
        "module m struct S { a: [u64; 3], v: Vec<u64> }
         fn main() -> u64 {
             let mut s = new S { a: [1, 2, 3], v: [4, 5] };
             s.a[1] = 7; s.a[2] += 1; s.v[1] = 6; s.v[0] += s.a[2];
             s.a[1] * 1000 + s.a[2] * 100 + s.v[0] * 10 + s.v[1]
         }",
        7486,
    );
}

#[test]
fn a_field_of_self_and_of_an_imported_type_has_elements() {
    engines::agree(
        "module m struct B<T> { p: Vec<T> }
         impl<T> B<T> { fn put(mut self, i: u64, x: T) -> T { self.p[i] = x; self.p[i] } }
         impl B<u64> { fn add(mut self, i: u64) -> u64 { self.p[i] += 3; self.p[i] } }
         fn main() -> u64 { let mut b = new B<u64> { p: [1] }; b.put(0, 6) * 10 + b.add(0) }",
        69,
    );
    engines::agree_in(
        "module m import lib;
         fn main() -> u64 { let mut l = make(); l.p[1] = 8; l.p[1] += 1; l.p[1] * 10 + make().p[0] }",
        &[(
            "lib.ax",
            "module lib pub struct L { pub p: Vec<u64> } pub fn make() -> L { new L { p: [1, 2] } }",
        )],
        91,
    );
}

#[test]
fn a_target_that_is_not_right_is_refused() {
    for body in [
        "f()[0] = 1;",
        "l.a.v[f()] += 1;",
        "v[0][f()] *= 2;",
        "l.a.v[0] += f();",
    ] {
        let body = format!("{{ {body} }}");
        assert!(
            axiom::parser::parse_block_str(&body).is_err(),
            "accepted {body}"
        );
    }
    for (body, words) in [
        ("let l = line(); l.inner[0]", "found Inner"),
        ("let l = line(); l.names[0][0]", "found str"),
    ] {
        let source = format!("module m {ITEMS} fn main() -> u64 {{ {body} }}");
        engines::no_check(&source, "NOT_INDEXABLE", words);
    }
    // A method of the program is not what `[]` means.
    engines::no_check(
        "module m struct In { v: u64 } impl In { fn get(self, i: u64) -> u64 { i } }
         struct S { a: In } fn f(s: S) -> u64 { s.a[0] }",
        "NOT_INDEXABLE",
        "found In",
    );
}

#[test]
fn a_proof_follows_an_element_of_a_field() {
    let status = |contract: &str, body: &str| {
        let source = format!(
            "module m struct S {{ v: Vec<u64> }}
             fn f(mut s: S, i: u64) -> u64 {contract} {{ {body} }}"
        );
        let report = axiom::acp::analyze_source(&source).unwrap();
        assert!(
            !report.tier0.has_errors(),
            "{source}\n{:?}",
            report.tier0.diagnostics
        );
        report.tier1[0].status.as_str()
    };
    for (contract, body) in [
        (
            "requires { i < s.v.len() } ensures |r| { r == 5 }",
            "s.v[i] = 5; s.v[i]",
        ),
        (
            "requires { i < s.v.len(), s.v[i] < 9 } ensures |r| { r < 10 }",
            "s.v[i] += 1; s.v[i]",
        ),
    ] {
        assert_eq!(status(contract, body), "PROVEN", "{contract} {body}");
    }
    for (contract, body) in [
        (
            "requires { i < s.v.len() } ensures |r| { r == 6 }",
            "s.v[i] = 5; s.v[i]",
        ),
        (
            "requires { i <= s.v.len() } ensures |r| { r == 5 }",
            "s.v[i] = 5; s.v[i]",
        ),
        (
            "requires { i < s.v.len() } ensures |r| { r < 10 }",
            "s.v[i] += 1; s.v[i]",
        ),
    ] {
        assert_ne!(status(contract, body), "PROVEN", "{contract} {body}");
    }
}

#[test]
fn a_wrong_contract_about_a_deeper_element_is_not_proven() {
    for (params, body) in [
        ("mut v: Vec<Vec<u64>>", "v[0][1] = 5; v[0][1]"),
        (
            "mut v: Vec<Vec<u64>>",
            "v[0][1] = 5; v[0][1] += 1; v[0][1] + 1",
        ),
        ("mut s: S", "s.m[1] = 5; s.m[1]"),
        ("mut s: S", "s.m[1] = 5; s.m[2] = 6; s.m[1]"),
        ("mut s: S", "s.m[1] = 5; s.m[1] += 2; s.m[1]"),
    ] {
        let source = format!(
            "module m struct S {{ m: Map<u64, u64> }}
             fn f({params}) -> u64 ensures |r| {{ r == 6 }} {{ {body} }}"
        );
        let report = axiom::acp::analyze_source(&source).unwrap();
        assert!(
            !report.tier0.has_errors(),
            "{source}\n{:?}",
            report.tier0.diagnostics
        );
        assert_ne!(report.tier1[0].status.as_str(), "PROVEN", "{source}");
    }
}

#[test]
fn the_source_form_keeps_the_brackets() {
    let source = "module m\n\nfn f(mut l: L) -> u64 {\n    l.v[1] = 2;\n    l.a.v[1] = 3;\n    l.v[0] + l.a.v[1]\n}\n";
    let text = axiom::fmt::format_module(&axiom::parser::parse_module(source).unwrap());
    for part in ["l.v[1] = 2;", "l.a.v[1] = 3;", "l.v[0] + l.a.v[1]"] {
        assert!(text.contains(part), "{text}");
    }
}
