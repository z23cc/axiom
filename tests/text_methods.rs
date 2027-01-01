//! The methods of a text: `s.slice(a, b)` and the others that `opt::shorthand` replaces.

use crate::engines;
use crate::support;

const ITEMS: &str = r#"
struct Line { text: str, parts: Vec<str> }
type Name = str;
fn text() -> str { " Ab,cD " }
"#;

#[test]
fn every_method_gives_what_the_rules_say() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            (
                r#"let s = "abc"; s.byte_at(0) * 1000 + s.byte_at(2)"#,
                97_099,
            ),
            (r#""é".byte_at(0) * 1000 + "é".byte_at(1)"#, 195_169),
            (
                r#"let s = "abc"; s.byte_at_or(2, 7) * 1000 + s.byte_at_or(3, 7)"#,
                99_007,
            ),
            (
                r#""".byte_at_or(0, 5) + "a".byte_at_or(18446744073709551615, 6)"#,
                11,
            ),
            // The end is exclusive, and a range that is not there is not equal to anything.
            (
                r#"let s = "hello"; let mut n = 0;
                   if s.slice_eq(1, 3, "el") { n += 1; }
                   if s.slice_eq(0, 5, "hello") { n += 2; }
                   if s.slice_eq(5, 5, "") { n += 4; }
                   if s.slice_eq(1, 2, "el") { n += 100; }
                   if s.slice_eq(3, 1, "") { n += 100; }
                   if s.slice_eq(3, 6, "lo") { n += 100; }
                   if s.slice_eq(6, 6, "") { n += 100; }
                   if s.slice_eq(6, 5, "") { n += 100; }
                   if s.slice_eq(18446744073709551615, 0, "h") { n += 100; }
                   if s.slice_eq(0, 18446744073709551615, "hello") { n += 100; }
                   n"#,
                7,
            ),
            (
                r#"let s = "abcabd"; let mut n = 0;
                   if s.slices_eq(0, 2, 3, 5) { n += 1; }
                   if s.slices_eq(6, 6, 0, 0) { n += 2; }
                   if s.slices_eq(0, 3, 3, 6) { n += 100; }
                   if s.slices_eq(0, 2, 3, 4) { n += 100; }
                   if s.slices_eq(2, 1, 2, 1) { n += 100; }
                   if s.slices_eq(7, 7, 0, 0) { n += 100; }
                   n"#,
                3,
            ),
            (
                r#"let s = "hello"; let mut n = 0;
                   if s.slice(1, 3) == "el" { n += 1; }
                   if s.slice(3, 99) == "lo" { n += 2; }
                   if s.slice(3, 1) == "" { n += 4; }
                   if s.contains("ell") && !s.contains("x") { n += 8; }
                   if s.starts_with("he") && !s.starts_with("el") { n += 16; }
                   if s.ends_with("lo") && !s.ends_with("he") { n += 32; }
                   if s.replace("l", "L") == "heLLo" { n += 64; }
                   if s.count_byte(108) == 2 { n += 128; }
                   n"#,
                255,
            ),
            (
                r#"let s = " Ab "; let mut n = 0;
                   if s.trim_ascii() == "Ab" { n += 1; }
                   if s.to_ascii_lowercase() == " ab " { n += 2; }
                   if s.to_ascii_uppercase() == " AB " { n += 4; }
                   n"#,
                7,
            ),
            (
                r#"let parts = "a,b,c".split(","); parts.len() * 100 + parts.join("--").len()"#,
                307,
            ),
            (r#"let none: Vec<str> = []; none.join(",").len()"#, 0),
            (
                r#"match "a,b,c".find_byte(44, 2) { Some(at) => at, None => 99 }"#,
                3,
            ),
            (r#""abc".find_byte(44, 0).unwrap_or(99)"#, 99),
            (r#""abc".find_byte(97, 1).unwrap_or(99)"#, 99),
            (
                r#""abc".find_byte(97, 18446744073709551615).unwrap_or(99)"#,
                99,
            ),
            (r#""a~".find_byte(255, 0).unwrap_or(99)"#, 99),
            (
                r#""".split(",").len() * 10 + "".replace("a", "b").len()"#,
                10,
            ),
        ],
    );
}

#[test]
fn a_number_in_a_text_has_an_option() {
    let same = |new: &str| {
        format!(
            "fn same(s: str, at: u64, expected: u64, some: bool) -> u64 {{
                let found = {new};
                let there = match found {{ Some(_) => true, None => false }};
                let value = found.unwrap_or(0);
                if value == expected && there == some {{ 1 }} else {{ 0 }}
            }}"
        )
    };
    let whole = same("s.parse_u64()");
    engines::agree_all(
        &whole,
        "",
        &[
            (r#"same("42", 0, 42, true)"#, 1),
            (r#"same("0", 0, 0, true)"#, 1),
            (r#"same("000", 0, 0, true)"#, 1),
            (
                r#"same("18446744073709551615", 0, 18446744073709551615, true)"#,
                1,
            ),
            (r#"same("18446744073709551616", 0, 0, false)"#, 1),
            (r#"same("", 0, 0, false)"#, 1),
            (r#"same("x", 0, 0, false)"#, 1),
            (r#"same("-1", 0, 0, false)"#, 1),
            (r#"same(" ", 0, 0, false)"#, 1),
        ],
    );
    let at = same("s.parse_u64_at(at)");
    engines::agree_all(
        &at,
        "",
        &[
            (r#"same("a42,", 1, 42, true)"#, 1),
            (r#"same("a0,", 1, 0, true)"#, 1),
            (r#"same("a42", 0, 0, false)"#, 1),
            (r#"same("42", 2, 0, false)"#, 1),
            (r#"same("42", 18446744073709551615, 0, false)"#, 1),
        ],
    );
}

#[test]
fn every_expression_that_is_a_text_has_the_methods() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            (
                r#"let l = new Line { text: "a,b", parts: [] }; l.text.byte_at(1)"#,
                44,
            ),
            (
                r#"let l = new Line { text: "a", parts: ["x", "yz"] }; l.parts[1].byte_at(1)"#,
                122,
            ),
            (
                r#"let l = new Line { text: "a", parts: ["x", "yz"] }; l.parts.join("").len()"#,
                3,
            ),
            (r#"let v = ["ab", "cd"]; v[1].slice(1, 2).byte_at(0)"#, 100),
            (
                r#"let v = ["ab", "cd"]; v[0].find_byte(98, 0).unwrap_or(9)"#,
                1,
            ),
            (
                r#"text().trim_ascii().split(",").join("").to_ascii_lowercase().byte_at(3)"#,
                100,
            ),
            (
                r#"if "literal".slice(0, 3).ends_with("lit") { 1 } else { 0 }"#,
                1,
            ),
            (r#"("ab").byte_at(1)"#, 98),
            (r#"(if 1 < 2 { "yes" } else { "no" }).byte_at(0)"#, 121),
            (r#"let s: Name = "abc"; s.byte_at(1)"#, 98),
            (
                r#"let mut n = 0; for s in ["a", "b"] { n += s.byte_at(0); } n"#,
                195,
            ),
            (r#"[0, 1].map(|i| "bc".byte_at(i)).sum()"#, 197),
            (
                r#"let m = new Map {1: "one"}; m.get_or(1, "").byte_at(2)"#,
                101,
            ),
            (
                r#"let found: Option<str> = Some("xy"); match found { Some(s) => s.byte_at(1), None => 0 }"#,
                121,
            ),
            (r#"let (a, b) = ("pq", 1); a.byte_at(b)"#, 113),
        ],
    );
    // Wasm has no tables, tasks and f-strings with a number.
    engines::runs(
        r#"module m table Names { name: str }
           struct Line { text: str }
           impl Line {
               fn rest(mut self) -> u64 { self.text = self.text.slice(1, 99); self.text.byte_at(0) }
           }
           type Word = str where self.byte_at_or(0, 7) < 256;
           fn word(w: Word) -> u64 { w.len() }
           fn refined() -> u64 { word("Ab") }
           fn second<T>(x: T, s: str) -> u64 { s.byte_at(1) }
           fn task() -> u64 uses { Task } {
               let s = "task";
               let c = Channel.new();
               spawn { c.send(s.byte_at(1)); }
               c.recv()
           }
           fn main() -> u64 uses { Names, Task } {
               let k = Names.insert("row");
               if Names[k].name.byte_at(2) != 119 { return 1; }
               if Names[k].name.slice(1, 3) != "ow" { return 2; }
               let n = 42;
               if f"n={n}".byte_at(2) != 52 || f"n={n}".parse_u64_at(2).unwrap_or(0) != 42 { return 3; }
               let mut line = new Line { text: "abc" };
               if line.rest() != 98 || second(1, "xy") != 121 || refined() != 2 { return 4; }
               let s = "pq";
               let f = |at| s.byte_at(at);
               if f(1) != 113 || task() != 97 { return 5; }
               0
           }"#,
        engines::ALL,
        "0",
    );
}

#[test]
fn a_byte_behind_the_end_is_a_fault() {
    for at in ["3", "18446744073709551615"] {
        let source = format!(
            r#"module m fn at(i: u64) -> u64 {{ let s = "abc"; s.byte_at(i) }} fn main() -> u64 {{ at({at}) }}"#
        );
        for args in engines::ALL {
            let (out, err) = support::cli(&source, args, if args[0] == "run" { 1 } else { 102 });
            assert!(
                format!("{out}{err}").contains("out of bounds"),
                "{args:?}\n{out}\n{err}"
            );
        }
        engines::traps(&source);
    }
}

#[test]
fn a_read_of_bytes_that_are_not_there_gives_none() {
    const B: &str = r#"let b = Bytes.from_hex("610000000000000002");"#;
    let mut cases = vec![
        (format!("{B} b.find_byte(0, 0).unwrap_or(99)"), 1),
        (format!("{B} b.find_byte(2, 8).unwrap_or(99)"), 8),
        (format!("{B} b.find_byte(97, 1).unwrap_or(99)"), 99),
        (format!("{B} b.find_byte(97, 9).unwrap_or(99)"), 99),
        (
            format!("{B} b.find_byte(2, 18446744073709551615).unwrap_or(99)"),
            99,
        ),
    ];
    for (method, last, value) in [
        ("read_u16_le", 7, 0x200),
        ("read_u16_be", 7, 2),
        ("read_u32_le", 5, 0x0200_0000),
        ("read_u32_be", 5, 2),
        ("read_u64_le", 1, 0x0200_0000_0000_0000),
        ("read_u64_be", 1, 2),
    ] {
        let read = |at: u64| format!("{B} b.{method}({at}).unwrap_or(99)");
        // A zero that is there is not the same as no bytes.
        let zero = format!("let b = Bytes.zeroed(8); b.{method}(0).unwrap_or(99)");
        cases.extend([
            (read(last), value),
            (read(last + 1), 99),
            (read(u64::MAX), 99),
            (zero, 0),
        ]);
    }
    let cases: Vec<_> = cases.iter().map(|(body, n)| (&**body, *n)).collect();
    engines::agree_all("", "", &cases);
    // A method of the same name on a type of the program is another one.
    engines::agree(
        "module m struct Bytes { x: u64 }
         impl Bytes { fn find_byte(self, n: u64, k: u64) -> u64 { n + k + self.x } }
         fn main() -> u64 { let b = new Bytes { x: 1 }; b.find_byte(353, 0) }",
        354,
    );
}

#[test]
fn an_empty_text_to_look_for_and_a_number_that_is_no_byte_stop_the_program() {
    for (ok, wrong, call) in [
        (1, 0, "s.split(s.slice(0, n)).len()"),
        (1, 0, "s.replace(s.slice(0, n), \"x\").len()"),
        (255, 256, "s.find_byte(n, 0).unwrap_or(4)"),
        (255, 353, "if Str.find_byte(s, n, 0) < 0 { 4 } else { 0 }"),
        (0, 4294967296, "s.find_byte(n, 9).unwrap_or(4)"),
        (
            255,
            353,
            "let b = Bytes.from_str(s); b.find_byte(n, 0).unwrap_or(4)",
        ),
    ] {
        let program = |n: u64| {
            format!(
                "module m fn f(n: u64) -> u64 {{ let s = \"abc\"; {call} }}
                 fn main() -> u64 {{ if f({n}) > 1 {{ 1 }} else {{ 0 }} }}"
            )
        };
        engines::agree(&program(ok), 1);
        let source = program(wrong);
        for args in engines::ALL {
            let (out, err) = support::cli(&source, args, if args[0] == "run" { 1 } else { 102 });
            assert!(
                format!("{out}{err}").contains("assertion failed"),
                "{args:?} {call}\n{out}\n{err}"
            );
        }
        engines::traps(&source);
    }
}

#[test]
fn a_slice_counts_bytes_and_can_cut_a_character() {
    engines::agree_all(
        "",
        "",
        &[
            (
                r#""é".slice(0, 1).byte_at(0) * 1000 + "é".slice(1, 9).byte_at(0)"#,
                195169,
            ),
            (
                r#""abc".slice(2, 9).len() * 10 + "abc".slice(2, 1).len()"#,
                10,
            ),
        ],
    );
}

#[test]
fn a_receiver_runs_once_and_before_the_arguments() {
    engines::agree(
        r#"module m
           fn next(mut log: Vec<u64>, id: u64, s: str) -> str { log.push(id); s }
           fn at(mut log: Vec<u64>, id: u64) -> u64 { log.push(id); 1 }
           fn main() -> u64 {
               let mut log = [0];
               let byte = next(mut log, 1, "ab").byte_at(at(mut log, 2));
               let same = next(mut log, 3, "ab").slice_eq(at(mut log, 4), 2, "b");
               if byte != 98 || !same { return 0; }
               log[1] * 1000 + log[2] * 100 + log[3] * 10 + log[4]
           }"#,
        1234,
    );
}

#[test]
fn methods_with_these_names_on_other_types_stay() {
    engines::agree(
        r#"module m
           struct Reader { at: u64 }
           impl Reader {
               fn byte_at(self, i: u64) -> u64 { self.at + i }
               fn slice(self, a: u64) -> u64 { a * 2 }
           }
           fn main() -> u64 {
               let r = new Reader { at: 5 };
               let v = [1, 2, 3];
               let has = if v.contains(2) { 100 } else { 0 };
               r.byte_at(1) + r.slice(4) + has
           }"#,
        114,
    );
}

#[test]
fn a_call_that_is_not_right_is_refused() {
    for (body, code, words) in [
        (r#""abc".byte_at()"#, "ARG_COUNT_MISMATCH", "byte_at"),
        (
            r#"if "abc".slice_eq(0, "a") { 1 } else { 0 }"#,
            "ARG_COUNT_MISMATCH",
            "slice_eq",
        ),
        (r#""abc".byte_at("0")"#, "TYPE_MISMATCH", "byte_at"),
        (r#""abc".byte_att(0)"#, "UNKNOWN_METHOD", "byte_att"),
        (r#"[1, 2].join(",").len()"#, "UNKNOWN_METHOD", "join"),
        (r#""abc".split("").len()"#, "EMPTY_PATTERN", "`split`"),
        (
            r#""abc".replace("", "x").len()"#,
            "EMPTY_PATTERN",
            "`replace`",
        ),
        (
            r#""abc".find_byte(256, 0).unwrap_or(0)"#,
            "BYTE_RANGE",
            "found 256",
        ),
        (
            r#"if Str.find_byte("abc", 256, 0) < 0 { 1 } else { 0 }"#,
            "BYTE_RANGE",
            "found 256",
        ),
        (
            r#"let b = Bytes.from_str("abc"); b.find_byte(256, 0).unwrap_or(0)"#,
            "BYTE_RANGE",
            "found 256",
        ),
    ] {
        let source = format!("module m fn main() -> u64 {{ {body} }}");
        engines::no_check(&source, code, words);
    }
    // A method with another type than the one of the library.
    engines::no_check(
        r#"module m enum Option<T> { Some { v: T }, None }
           impl<T> Option<T> { fn is_some(self) -> u64 { 1 } }
           fn main() -> u64 { let n = "12".parse_u64(); 0 }"#,
        "HIDDEN_LIBRARY_ENUM",
        "this `Option` hides",
    );
}

/// The exit code of `axiom check` of `f` with its contract, and the report.
fn check(contract: &str, body: &str, exit: i32) -> String {
    let source = format!("module m\nfn f(s: str, i: u64) -> u64 {contract} {{ {body} }}\n");
    support::cli(&source, &["check"], exit).0
}

#[test]
fn a_proof_needs_the_index_before_the_end() {
    let proven = [
        (
            "requires { i < s.len() } ensures |r| { r < 256 }",
            "s.byte_at(i)",
        ),
        (
            "requires { i < s.len() } ensures |r| { r == s.byte_at(i) }",
            "s.byte_at(i)",
        ),
        (
            "ensures |r| { r <= 255 }",
            "if i < s.len() { s.byte_at(i) } else { 0 }",
        ),
        (
            "requires { i >= s.len() } ensures |r| { r == 7 }",
            "s.byte_at_or(i, 7)",
        ),
        (
            "requires { i < s.len() } ensures |r| { r == s.byte_at(i) }",
            "s.byte_at_or(i, 7)",
        ),
        (
            "ensures |r| { r < 256 }",
            "let mut n = 0; let mut k = 0; while k < s.len() invariant { n < 256 } { n = s.byte_at(k); k += 1; } n",
        ),
    ];
    for (contract, body) in proven {
        let out = check(contract, body, 0);
        assert!(out.contains("Proven (SMT_T1)"), "{contract} {body}\n{out}");
    }
    let failing = [
        ("ensures |r| { r < 256 }", "s.byte_at(i)"),
        (
            "requires { i <= s.len() } ensures |r| { r < 256 }",
            "s.byte_at(i)",
        ),
        ("ensures |r| { r < 256 }", "s.byte_at(0)"),
    ];
    for (contract, body) in failing {
        let out = check(contract, body, 2);
        assert!(
            out.contains("str bounds safety"),
            "{contract} {body}\n{out}"
        );
    }
}

#[test]
fn a_proof_needs_a_text_to_look_for_and_a_byte() {
    let program = |contract: &str, body: &str| {
        format!("module m\nfn f(s: str, t: str, i: u64) -> u64 {contract} {{ {body} }}\n")
    };
    for (requires, body) in [
        ("t.len() > 0", "s.split(t).len()"),
        ("t.len() > 0", "s.replace(t, s).len()"),
        ("i <= 255", "if Str.find_byte(s, i, 0) < 0 { 1 } else { 0 }"),
    ] {
        let blocks = |contract: &str| {
            let report = axiom::acp::analyze_source(&program(contract, body)).unwrap();
            assert!(!report.tier0.has_errors(), "{body} {:?}", report.tier0);
            report.tier1[0].status.blocks_codegen()
        };
        assert!(blocks("ensures |r| { true }"), "{body}");
        let contract = format!("requires {{ {requires} }} ensures |r| {{ true }}");
        assert!(!blocks(&contract), "{body}");
    }
}

#[test]
fn a_proof_does_not_know_which_byte_is_there() {
    for (contract, body) in [
        (
            "requires { i < s.len() } ensures |r| { r == 65 }",
            "s.byte_at(i)",
        ),
        (
            "requires { i < s.len() } ensures |r| { r < 255 }",
            "s.byte_at(i)",
        ),
        (
            "requires { i < s.len(), s.len() == 4 } ensures |r| { r == s.byte_at(0) }",
            "s.byte_at(i)",
        ),
        ("ensures |r| { r < 256 }", "s.byte_at_or(i, 300)"),
        (
            "ensures |r| { r == 1 }",
            r#"if s.slice_eq(0, 1, "a") { 1 } else { 0 }"#,
        ),
    ] {
        let source = format!("module m\nfn f(s: str, i: u64) -> u64 {contract} {{ {body} }}\n");
        let report = axiom::acp::analyze_source(&source).unwrap();
        assert!(
            !report.tier0.has_errors(),
            "{source}\n{:?}",
            report.tier0.diagnostics
        );
        assert!(report.tier1[0].status.blocks_codegen(), "{source}");
    }
}

#[test]
fn a_tainted_text_gives_a_tainted_text() {
    engines::no_check(
        r#"module m fn raw(s: str) -> str { s }
           fn f(s: Tainted<str>) -> str { raw(s.trim_ascii()) }"#,
        "INFO_FLOW_TAINTED_SINK",
        "Tainted<str>",
    );
}

#[test]
fn the_source_form_keeps_the_methods() {
    let source =
        "module m\n\nfn f(s: str) -> u64 {\n    s.byte_at_or(s.len(), \"a\".byte_at(0))\n}\n";
    let module = axiom::parser::parse_module(source).unwrap();
    let text = axiom::fmt::format_module(&module);
    assert!(
        text.contains("s.byte_at_or(s.len(), \"a\".byte_at(0))"),
        "{text}"
    );
}
