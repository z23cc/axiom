//! A `match` arm can be a block with statements, and a `match` ends its statement like an `if`.
use crate::engines;
use axiom::acp::analyze_source;
use axiom::fmt::{format_module, format_source, same_program};
use axiom::parser::parse_module;
use axiom::smt::VerifyStatus;
use engines::{agree, agree_all, no_check};

const ITEMS: &str = r#"
struct Named { name: str, n: u64 }
fn pick(n: Option<u64>) -> u64 {
    match n {
        Some(x) => {
            let y = x + 1;
            y * 2
        }
        None => 7,
    }
}
fn early(n: Option<u64>) -> u64 {
    let v = match n { Some(x) => { x } None => { return 99; } };
    v + 1
}
fn turns(v: Vec<u64>) -> u64 {
    let mut total = 0;
    for x in v {
        match x {
            0 => { continue; }
            5 => { break; },
            let w => { let d = w * 2; total += d; }
        }
    }
    total
}
fn owned(k: u64) -> Vec<u64> {
    match k {
        0 => { let mut a: Vec<u64> = []; a.push(4); a }
        1 => { let mut b: Vec<u64> = [1, 2]; b.push(3); b }
        _ => [9],
    }
}
fn named(k: u64) -> Named {
    match k {
        0 => { let s = "zero"; new Named { name: s, n: 0 } }
        _ => { let s = "more"; new Named { name: s, n: k } }
    }
}
fn moved(take a: Vec<u64>, k: u64) -> u64 {
    match k {
        0 => { let b = take a; b.len() }
        _ => { let m = k + 1; m }
    }
}
fn last(n: Option<u64>) -> u64 {
    let mut seen = 0;
    match n { Some(x) => { seen = x; } None => {} }
    seen
}
fn nested(a: Option<u64>, b: Option<u64>) -> u64 {
    match a {
        Some(x) => { let y = x; match b { Some(z) => { let s = y + z; s } None => { y } } }
        None => { 0 }
    }
}"#;

#[test]
fn an_arm_runs_its_statements_and_gives_its_value() {
    agree_all(
        ITEMS,
        "",
        &[
            ("pick(Some(4)) * 100 + pick(None)", 1007),
            ("early(Some(4)) * 100 + early(None)", 599),
            ("turns([1, 0, 3, 5, 9])", 8),
            (
                "owned(0).len() * 100 + (owned(1)[2] * 10 + owned(2)[0])",
                139,
            ),
            ("named(0).name.len() * 100 + named(31).n", 431),
            ("moved(take [1, 2], 0) * 10 + moved(take [1, 2], 5)", 26),
            ("last(Some(3)) * 10 + last(None)", 30),
            ("nested(Some(3), Some(4)) * 10 + nested(Some(3), None)", 73),
        ],
    );
}

/// Each arm has its own variables.
#[test]
fn the_names_of_an_arm_end_with_it() {
    agree(
        "module m fn main() -> u64 {
            let x = 5;
            let y = match x { 5 => { let x = 7; x + 1 } _ => { let x = 9; x } };
            x * 10 + y
        }",
        58,
    );
    no_check(
        "module m fn main() -> u64 { match 1 { 1 => { let a = 2; } _ => {} } a }",
        "UNKNOWN_VAR",
        "a",
    );
}

#[test]
fn a_move_in_one_arm_is_a_move_after_the_match() {
    no_check(
        "module m fn f(take a: Vec<u64>, k: u64) -> u64 {
            match k { 0 => { let b = take a; } _ => {} }
            a.len()
        }",
        "AFFINE_USE_AFTER_MOVE",
        "a",
    );
}

/// A proof must not miss what an arm assigns.
#[test]
fn an_arm_that_assigns_proves_nothing_false() {
    let changed = "match n { Some(x) => { seen = x; } None => {} }";
    for body in [
        format!("let mut seen: u64 = 0; {changed} seen"),
        format!(
            "let mut seen: u64 = 0; let mut i: u64 = 0;
             while i < 3 invariant {{ i <= 3 }} decreases {{ 3 - i }} {{ {changed} i += 1; }}
             seen"
        ),
        "match n { Some(x) => { let y = x; y } None => { 0 } }".into(),
    ] {
        let source =
            format!("module m fn f(n: Option<u64>) -> u64 ensures |r| {{ r == 0 }} {{ {body} }}");
        let report = analyze_source(&source).unwrap();
        assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
        let f = report.tier1.iter().find(|f| f.fn_name == "f").unwrap();
        assert_ne!(f.status, VerifyStatus::Proven, "{source}");
    }
}

#[test]
fn formatting_and_printing_keep_the_blocks() {
    let source = format!("module m\n{ITEMS}\nfn main() -> u64 {{ pick(Some(1)) }}");
    let module = parse_module(&source).unwrap();
    let printed = format_module(&module);
    assert!(!printed.contains("if true"), "{printed}");
    assert!(same_program(&parse_module(&printed).unwrap(), &module));
    let formatted = format_source(&source).unwrap();
    assert!(formatted.contains("        Some(x) => {\n            let y = x + 1;\n            y * 2\n        }\n        None => 7,\n    }\n}\n"), "{formatted}");
}

/// `_` runs the value or counts the turns without a name.
#[test]
fn an_underscore_needs_no_name() {
    let source = "module m
fn add(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }
fn main() -> u64 {
    let mut v: Vec<u64> = [];
    let _ = add(mut v);
    for _ in 0..3 { for _ in 0..2 { let _ = add(mut v); } }
    for _ in [5, 6] { v.push(0); }
    v.len()
}";
    agree(source, 9);
    let module = parse_module(source).unwrap();
    let printed = format_module(&module);
    assert!(same_program(&parse_module(&printed).unwrap(), &module));
}
