//! `0 - 7` is -7 where the program needs an `i64`, and a fault where it does not.
use crate::engines;
use crate::support;
use axiom::smt::{VerifyStatus, verify_module};
use engines::{ALL, agree, no_check, runs};
use support::workspace;

const ITEMS: &str = "struct W { a: i64 }
    struct Two<T> { a: T, b: T }
    enum E { V { a: i64 }, N }
    type Small = i64 where self < 100;
    table Row { a: i64, b: u64 }
    fn id(x: i64) -> i64 { x }
    fn same<T>(a: T, b: T) -> T { a }
    fn seven() -> i64 { 0 - 7 }
    fn early(c: bool) -> i64 { if c { return 0 - 7; } 1 }";

fn program(body: &str) -> String {
    format!(
        "module signed\n{ITEMS}\nfn f() -> i64 {{ {body} }}\nfn main() -> u64 {{ if f() == -7 {{ 1 }} else {{ 0 }} }}"
    )
}

#[test]
fn a_calculation_of_literals_has_the_type_of_its_place() {
    for body in [
        "let x: i64 = 0 - 7; x",
        "let x: Small = 0 - 7; x",
        "let mut x: i64 = 1; x = 0 - 7; x",
        "let mut x: i64 = 1; x += 2 - 10; x",
        "0 - 7",
        "seven()",
        "early(true)",
        "id(0 - 7)",
        "let w = new W { a: 0 - 7 }; w.a",
        "let e = new E.V { a: 0 - 7 }; match e { E.V as x => x.a, E.N => 0 }",
        "let t = new Two<i64> { a: 0 - 7, b: 1 }; t.a",
        "let x: i64 = if seven() < 0 { 0 - 7 } else { 1 }; x",
        "let x: i64 = match seven() { 1 => 2, _ => 0 - 7 }; x",
        // A whole calculation, and one with a step below zero.
        "let x: i64 = (2 - 9) * 3 + 14; x",
        "let x: i64 = 1 + 2 - 10; x",
        "let x: i64 = -(9 - 2); x",
        "let x: i64 = (0 - 15) / 2; x",
    ] {
        agree(&program(body), 1);
    }
}

#[test]
fn a_built_in_method_gives_its_argument_the_type_of_the_element() {
    for body in [
        "let mut m = Map<u64, i64>.new(); m[1] = 0 - 7; m.get_or(1, 0)",
        "let mut m = Map<u64, i64>.new(); m[1] = 0 - 7; m.get_or(1, 0)",
        "let m = Map<u64, i64>.new(); m.get_or(1, 0 - 7)",
        "let mut m = Map<i64, i64>.new(); m[0 - 3] = 0 - 7; m.get_or(0 - 3, 0)",
        "let mut m = Map<i64, i64>.new(); m[0 - 3] = 0 - 7; m.get_or(0 - 3, 0)",
        "let mut m = Map<i64, i64>.new(); m[-3] = -7; if m.has(0 - 3) { m.get_or(-3, 0) } else { 0 }",
        "let mut v: Vec<i64> = []; v.push(0 - 7); v[0]",
        "let mut v: Vec<i64> = [1]; v[0] = 0 - 7; v[0]",
        "let mut v: Vec<i64> = [1]; v[0] = 0 - 7; v[0]",
        "let v: Vec<i64> = [0 - 7]; v[0]",
        "let v = [0 - 7, seven()]; v[0]",
        "let v: Vec<i64> = [-7]; if v.contains(0 - 7) { v[0] } else { 0 }",
        "let v: Vec<i64> = [1, 2]; v.fold(0 - 10, |a, x| a + x)",
        "I64.from_bits(U64.from_bits(0 - 7))",
    ] {
        agree(&program(body), 1);
    }
    let row = "module signed\ntable Row { a: i64, b: u64 }
        fn main() -> i64 uses { Row } { let k = Row.insert(0 - 7, 1); Row[k].a }";
    runs(row, ALL, "-7");
    let sent = "module signed
        fn main() -> i64 uses { Task } {
            let c = Channel<i64>.new(); c.send(0 - 7); c.recv()
        }";
    runs(sent, ALL, "-7");
}

#[test]
fn an_i64_operand_makes_the_literals_next_to_it_signed() {
    for body in [
        "let x = seven(); if x == 0 - 7 { x } else { 0 }",
        "let x = seven(); if 0 - 7 == x { x } else { 0 }",
        "let x = seven(); if x < 0 - 6 { x } else { 0 }",
        "let y = seven() + (0 - 7); y + 7",
        "let y = (0 - 7) + seven(); y + 7",
        "let y = same(0 - 7, seven()); y",
        "let y = if seven() < 0 { 0 - 7 } else { seven() }; y",
        "let mut n: i64 = 0; for i in 0 - 7..seven() + 8 { n += i; } n + 21",
    ] {
        agree(&program(body), 1);
    }
}

/// The type of a variable, or of a place that is not an `i64`, does not change.
#[test]
fn an_unsigned_calculation_below_zero_still_faults() {
    for body in [
        "let y = 0 - 7; 1",
        "let y: u64 = 0 - 7; 1",
        "let k: u64 = 7; let y: i64 = I64.from_bits(0 - k); y",
        "let mut v: Vec<u64> = [1]; v.push(0 - 7); 1",
        "let mut m = Map<u64, i64>.new(); m[0 - 7] = 1; 1",
    ] {
        let (out, err) = workspace(&program(body), &[], &["run"], 1);
        assert!(
            format!("{out}{err}").contains("underflow"),
            "{body}\n{out}{err}"
        );
    }
    let source = program("let k: u64 = 7; let y: i64 = 0 - k; y");
    no_check(
        &source,
        "SIGN_MISMATCH",
        "`(0 - k)` has the type u64, and this place needs i64",
    );
}

#[test]
fn the_prover_has_the_signed_value() {
    for (result, status) in [
        ("-7", VerifyStatus::Proven),
        ("7", VerifyStatus::ProofFailed),
    ] {
        let source = format!(
            "module signed
             fn f(x: i64) -> i64 requires {{ x == 1 }} ensures |r| {{ r == {result} }} {{
                 let y: i64 = 0 - 7; x * y
             }}"
        );
        let module = axiom::parser::parse_module(&source).unwrap();
        let found = verify_module(&module);
        assert_eq!(found[0].status, status, "{source}\n{found:?}");
    }
}
