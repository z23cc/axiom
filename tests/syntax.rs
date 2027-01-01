//! What the parser refuses, and where. A program that it takes has one meaning.
use crate::engines;
use crate::support;
use axiom::ast::{BinOp, Expr, Item, Tier};
use axiom::parser::{parse_expr_str, parse_module};
use engines::{ENGINES, agree, runs};
use support::cli;

/// `source` has an error at `§`. The message can name the place of `¶`.
fn refused(source: &str, message: &str) {
    let clean = source.replace(['§', '¶'], "");
    let place = |mark| {
        let (before, _) = source.split_once(mark).unwrap();
        let before = before.replace(['§', '¶'], "");
        let last = before.rsplit('\n').next().unwrap();
        (before.matches('\n').count() + 1, last.chars().count() + 1)
    };
    let error = parse_module(&clean).expect_err(&clean);
    let found = (error.span.line, error.span.col);
    assert_eq!(found, place('§'), "{clean}\n{error:?}");
    let message = match source.contains('¶') {
        true => format!("{message} at {}:{}", place('¶').0, place('¶').1),
        false => message.into(),
    };
    assert!(error.message.contains(&message), "{clean}\n{error:?}");
}

#[test]
fn a_string_has_only_the_escapes_that_have_a_meaning() {
    for (escape, name) in [
        ("x41", "x"),
        ("0", "0"),
        ("u{1F600}", "u"),
        ("'", "'"),
        ("a", "a"),
        ("{", "{"),
        ("é", "é"),
        ("😀", "😀"),
    ] {
        for before in ["\"", "\"é\\n", "f\"é{1}"] {
            refused(
                &format!("module m\nfn main() -> u64 {{ Str.len({before}§\\{escape} b\") }}"),
                &format!("unknown escape `\\{name}` in a string: use \\n, \\t, \\r, \\\" or \\\\"),
            );
        }
    }
    refused(
        "module m\nfn main() -> u64 { Str.len(§\"ab\\",
        "unterminated string",
    );
    let bytes = [10, 9, 13, 34, 92, 39];
    let checks = |(i, byte)| format!("if Str.byte_at(s, {i}) != {byte} {{ return {i}; }}");
    let checks: String = bytes.iter().enumerate().map(checks).collect();
    let text = "\\n\\t\\r\\\"\\\\'/* é */";
    agree(
        &format!("module m\nfn main() -> u64 {{ let s = \"{text}\"; {checks} Str.len(s) }}"),
        14,
    );
}

#[test]
fn a_comment_has_an_end() {
    for source in [
        "module m\nfn main() -> u64 { 1 }\n  §/* no end\ntest \"t\" { assert(1 == 2); }\n",
        "module m\nfn main() -> u64 { 1 } §/*",
        "module m\nfn main() -> u64 { 1 } §/*/",
        "module m\nfn main() -> u64 { 1 } /* é */ §/* é *",
        "module m\nfn main() -> u64 { 1 } §/* \" // é",
    ] {
        refused(source, "unterminated block comment");
    }
    // What comes after a comment keeps its place.
    for comment in [
        "/* é */",
        "/** é **/",
        "/***/",
        "/**/",
        "/* é\n é\n\n é** */",
        "/* a\n*/",
        "// é /*\n",
    ] {
        refused(
            &format!("module m {comment} fn main() -> u64 {{ 1 }} {comment} §let"),
            "expected top-level item",
        );
    }
    refused(
        "module m\nfn main() -> u64 { 1 // é😀§",
        "expected ';' or '}'",
    );
}

#[test]
fn only_braces_in_code_delimit_an_interpolation() {
    use axiom::ast::FormatPart;

    for (source, expected) in [
        (r#"f"{\"}\"}""#, "}"),
        (r#"f"{\"{\"}""#, "{"),
        (r#"f"{\"\\\"}\"}""#, "\"}"),
        (r#"f"{\"\\\\\"}""#, "\\"),
    ] {
        let Expr::FormatStr { parts, .. } = parse_expr_str(source).unwrap() else {
            panic!("{source}");
        };
        assert!(matches!(
            parts.as_slice(),
            [FormatPart::Expr(Expr::StrLit(text, _))] if text == expected
        ));
    }
    for source in [
        r#"f"{1 // }
 + 2}""#,
        r#"f"{1 /* } \" // */ + 2}""#,
        r#"f"{1 /* { */ + 2}""#,
    ] {
        let Expr::FormatStr { parts, .. } = parse_expr_str(source).unwrap() else {
            panic!("{source}");
        };
        assert!(matches!(
            parts.as_slice(),
            [FormatPart::Expr(Expr::Binary { op: BinOp::Add, .. })]
        ));
    }
}

#[test]
fn an_error_in_a_hole_points_to_the_failing_token() {
    for (hole, message) in [
        ("1 + §", "unexpected token Eof"),
        ("1 §2", "unexpected trailing token Int(2)"),
        ("(1§", "expected ')'"),
        ("1 §€ 2", "unexpected character '€'"),
        ("Str.len(\\\"a§\\\\qb\\\")", "unknown escape `\\q`"),
        ("f\\\"{1 + §}\\\"", "unexpected token Eof"),
        (r#"1 §/* }"#, "unterminated block comment"),
        (r#"§\"}"#, "unterminated string literal"),
    ] {
        refused(
            &format!(
                "module m\nfn main() -> u64 {{\n let a = f\"é {{1}}\";\n Str.len(f\"é\\n {{1}} {{{hole}}}\") }}"
            ),
            message,
        );
    }
}

#[test]
fn a_character_that_starts_no_token_is_an_error() {
    for (source, character) in [
        ("module m\nfn main() -> u64 { §é }", 'é'),
        ("module m\nfn main() -> u64 { \"é😀\"; §€ }", '€'),
        ("module m\n§😀 fn main() -> u64 { 1 }", '😀'),
        ("module m\nfn main() -> u64 { §'a' }", '\''),
    ] {
        refused(source, &format!("unexpected character '{character}'"));
    }
}

#[test]
fn the_names_of_one_list_differ() {
    let body = |body: &str| {
        format!(
            "enum S {{ A {{ x: u64 }}, B {{ x: u64 }} }}
             fn main() -> u64 {{ let s = new S.A {{ x: 1 }}; {body} }}"
        )
    };
    let pattern = |pattern: &str| body(&format!("match (s, s) {{ {pattern} => 1, (_, _) => 2 }}"));
    let handle = |arms: &str| {
        format!(
            "effect L {{ fn n(x: u64, y: u64) -> u64; }}
             fn w() -> u64 uses {{ L }} {{ L.n(1, 2) }}
             fn main() -> u64 {{ handle w() with L {{ {arms} }} }}"
        )
    };
    for (items, what) in [
        (
            "fn f(¶a: u64, §a: str) -> u64 { 1 }".into(),
            "parameter 'a'",
        ),
        (
            "fn f(¶a: u64, b: u64, mut §a: u64) -> u64 { 1 }".into(),
            "parameter 'a'",
        ),
        (
            "extern fn f(¶a: u64, §a: u64) -> u64;".into(),
            "parameter 'a'",
        ),
        (
            "effect L { fn n(¶a: u64, §a: u64) -> u64; }".into(),
            "parameter 'a'",
        ),
        (
            "trait T { fn f(self, ¶a: u64, §a: u64) -> u64; }".into(),
            "parameter 'a'",
        ),
        (
            "struct P { a: u64 }\nimpl P { fn f(¶self, mut §self) -> u64 { 1 } }".into(),
            "parameter 'self'",
        ),
        (
            "struct P { a: u64 }\nimpl P { fn f(self, ¶a: u64,\n §a: u64) -> u64 { 1 } }".into(),
            "parameter 'a'",
        ),
        (
            "trait T { fn ¶f(self) -> u64; fn §f(self, a: u64) -> u64; }".into(),
            "method 'f'",
        ),
        (
            "effect L { fn ¶n() -> u64; fn §n(a: u64) -> u64; }".into(),
            "operation 'n'",
        ),
        ("struct P { ¶x: u64, priv §x: str }".into(), "field 'x'"),
        ("table T { ¶x: u64, §x: u64 }".into(), "field 'x'"),
        ("enum S { A { ¶x: u64, §x: str } }".into(), "field 'x'"),
        ("enum S { ¶A, B, §A { x: u64 } }".into(), "variant 'A'"),
        ("typestate S { ¶A, §A }".into(), "variant 'A'"),
        ("fn f<¶T, §T>(a: T) -> T { a }".into(), "type parameter 'T'"),
        (
            "trait Q { fn q(self) -> u64; }\nfn f<¶T: Q, U, §T>(a: T) -> T { a }".into(),
            "type parameter 'T'",
        ),
        ("struct P<¶T, §T> { a: T }".into(), "type parameter 'T'"),
        ("enum S<¶T, §T> { A { x: T } }".into(), "type parameter 'T'"),
        (
            "struct P<T> { a: T }\nimpl<¶T, §T> P<T> { fn f(self) -> u64 { 1 } }".into(),
            "type parameter 'T'",
        ),
        (
            body("let (¶a, _, mut §a) = (1, 2, 3); a"),
            "tuple binding 'a'",
        ),
        (
            body("let m = Map.new(); for (¶k, §k) in m { } 1"),
            "loop variable 'k'",
        ),
        (
            body("for (¶k, §k) in [1].enumerate() { } 1"),
            "loop variable 'k'",
        ),
        (body("let f = |¶x, y, §x| x; 1"), "closure parameter 'x'"),
        (pattern("(¶let a, §let a)"), "pattern binding 'a'"),
        (pattern("(¶let a, §(let b, let a))"), "pattern binding 'a'"),
        (pattern("(_, (¶let a, §let a))"), "pattern binding 'a'"),
        (pattern("(¶S.A as p, §S.B as p)"), "pattern binding 'p'"),
        (pattern("(¶Some(p), §Ok(p))"), "pattern binding 'p'"),
        (
            pattern("(¶S.A as p | S.B as p, §let p)"),
            "pattern binding 'p'",
        ),
        (
            handle("¶n(x, y) => 10, §n(x, y) => 20"),
            "handler of the operation 'n'",
        ),
        (handle("n(¶x, §x) => 10"), "handler parameter 'x'"),
    ] {
        refused(
            &format!("module m\n{items}"),
            &format!("a second {what}: the first one is"),
        );
    }
}

#[test]
fn an_equal_name_somewhere_else_is_legal() {
    // Both alternatives bind the same name.
    parse_module(
        "module m\nfn f(s: S) -> u64 { match (s, 1) { (S.A as p | S.B as p, let q) => q } }",
    )
    .unwrap();
    agree(
        "module m
         enum S { A { x: u64 }, B { x: u64 }, C }
         struct P { a: u64 }
         impl P { fn a(self, b: u64) -> u64 { self.a + b } fn b(self, b: u64) -> u64 { b } }
         fn shadows(a: u64) -> u64 {
             let a = a + 1; let a = a * 2;
             let f = |a| a + 1;
             for a in 0..1 { let a = 9; }
             f(a) * 10 + a
         }
         fn wild() -> u64 {
             let (_, _, c) = (1, 2, 3);
             let mut s = 0;
             for (_, _) in [4, 5].enumerate() { s = s + 1; }
             match (c, s) { (_, 9) => 0, (_, _) => c * 10 + s }
         }
         fn either(s: S) -> u64 { match s { S.A | S.B => 1, S.C => 2 } }
         fn main() -> u64 {
             let p = new P { a: 1 };
             if shadows(1) != 54 { return 1; }
             if wild() != 32 { return 2; }
             if either(new S.A { x: 1 }) * 100 + either(new S.B { x: 1 }) * 10 + either(S.C) != 112 { return 3; }
             if p.a(2) * 10 + p.b(4) != 34 { return 4; }
             42
         }",
        42,
    );
}

#[test]
fn the_alternatives_of_a_pattern_bind_the_same_names() {
    for (pattern, second, first) in [
        ("1 | §let p", "'p'", "nothing"),
        ("let p | §1", "nothing", "'p'"),
        ("let p | §let q", "'q'", "'p'"),
        ("1 | 2 | §let p", "'p'", "nothing"),
        ("(1 | §let p, let p)", "'p'", "nothing"),
        ("(1, (2, let p | §_))", "nothing", "'p'"),
        ("(let p, let q) | §(let p, 1)", "'p'", "'p', 'q'"),
        ("S.A as q | §S.B as p", "'p'", "'q'"),
        ("(S.A as q | §S.B as p, let p)", "'p'", "'q'"),
        ("S.A as p | §S.B", "nothing", "'p'"),
        ("S.C | §S.A as p", "'p'", "nothing"),
        ("Some(p) | §None", "nothing", "'p'"),
    ] {
        refused(
            &format!("module m\nfn f(s: S) -> u64 {{ match s {{ {pattern} => 1, _ => 0 }} }}"),
            &format!(
                "this alternative binds {second}, and the first one binds {first}: all have to bind the same names"
            ),
        );
    }
    for pattern in [
        "(let p, let q) | (let q, let p)",
        "(S.A as p | S.B as p, None)",
        "Ok(p) | Err(p)",
    ] {
        let source = format!("module m\nfn f(s: S) -> u64 {{ match s {{ {pattern} => 1 }} }}");
        parse_module(&source).unwrap();
    }
    let source = "module m
        enum S { A { x: u64 }, B { x: u64 }, C }
        fn f(s: S) -> u64 { match s { S.A as p | S.B as p => p.x, S.C => 2 } }
        fn main() -> u64 { f(S.C) }";
    cli(source, &["check"], 0);
}

#[test]
fn a_pattern_can_have_none_more_than_once() {
    agree(
        "module m
         enum S { A { x: u64 }, B { x: u64 }, C }
         fn two(a: Option<u64>, b: Option<u64>) -> u64 { match (a, b) { (None, None) => 42, _ => 7 } }
         fn three(a: Option<u64>, b: Option<u64>, n: u64) -> u64 {
             match (a, (b, n)) { (None, (None, let x)) => x, _ => 7 }
         }
         fn wild(s: S) -> u64 { match s { S.A | S.B => 1, S.C => 2 } }
         fn main() -> u64 {
             if two(Some(1), None) + two(None, Some(1)) + two(Some(1), Some(1)) != 21 { return 1; }
             if three(None, Some(1), 5) + three(Some(1), None, 5) != 14 { return 2; }
             if three(None, None, 5) != 5 { return 3; }
             if wild(new S.A { x: 1 }) * 100 + wild(new S.B { x: 1 }) * 10 + wild(S.C) != 112 { return 4; }
             two(None, None)
         }",
        42,
    );
}

/// `N {}` could be a struct.
#[test]
fn the_bound_of_a_loop_ends_before_the_body() {
    agree(
        "module m
         fn f(N: u64) -> u64 uses { Task } {
             let mut s = 40;
             par_for i in 0..N {}
             par_for i in N..N {}
             for i in 0..N {}
             for i in 0..N { s = s + 1; }
             s
         }
         fn main() -> u64 uses { Task } { f(2) }",
        42,
    );
}

#[test]
fn a_path_with_colons_is_no_pattern() {
    for (arms, path, variant) in [
        ("§S::B => 1, _ => 2", "S::B", "S.B"),
        ("S.A => 1, §S::B if true => 1, _ => 2", "S::B", "S.B"),
        ("S.A | §S::B => 1, _ => 2", "S::B", "S.B"),
        ("§S::B(x) => 1, _ => 2", "S::B", "S.B"),
        ("(§S::B, _) => 1, _ => 2", "S::B", "S.B"),
        ("§m::S::B => 1, _ => 2", "m::S::B", "m::S.B"),
    ] {
        refused(
            &format!(
                "module m\nenum S {{ A, B, C }}\nfn f(s: S) -> u64 {{ match s {{ {arms} }} }}"
            ),
            &format!("'{path}' is not a pattern: write `{variant}` for a variant"),
        );
    }
    runs(
        "module m\nenum S { A, B, C }
         fn f(s: S) -> u64 { match s { S.A => 1, m::S.B => 2, S.C => 3 } }
         fn main() -> u64 { f(S.A) * 100 + f(S.B) * 10 + f(S.C) }",
        ENGINES,
        "123",
    );
}

#[test]
fn an_operator_cannot_follow_the_value_of_an_if_or_match() {
    let function = |code: &str| format!("module m\nfn f(c: bool, n: i64) -> i64 {{ {code} }}");
    for first in [
        "if c { 5 } else { 6 }",
        "if c { 5 } else if n < 3 { 6 } else { 7 }",
        "if c { if n < 3 { 4 } else { 5 } } else { 6 }",
        "if c { 5 } else { return 1; }",
        "if c { return 1; } else { 6 }",
        "n = 2; if c { g() } else { h() }",
        "while c { if c { 5 } else { 6 } NEXT }",
        "match n { 0 => 5, _ => 6 }",
        "n = 2; match c { true => g(), _ => h() }",
        "if c { match n { 0 => 5, _ => 6 } NEXT }",
    ] {
        let last = first.rfind("match").max(first.rfind("if c")).unwrap();
        let what = first[last..].split(' ').next().unwrap();
        let with = |next| match first.contains("NEXT") {
            true => first.replace("NEXT", &format!("§{next}")),
            false => format!("{first}\n §{next}"),
        };
        for next in ["- 1", "-n", "(1)", "(n, n)", "[1]", "|x| x", "|| true"] {
            refused(
                &function(&with(next)),
                &format!(
                    "this could go on with the value of the `{what}` before it, or start a new expression: put the `{what}` in parentheses, or a `;` after it"
                ),
            );
        }
    }
    let unsigned = [
        // The `if` is an operand.
        ("(if c { 5 } else { 6 }) - 1", 4, 5),
        ("(if c { 5 } else if n < 3 { 6 } else { 7 }) - 1", 4, 6),
        ("let x = if c { 5 } else { 6 } - 1; x", 4, 5),
        ("match n { 3 => if c { 5 } else { 6 } - 1, _ => 0 }", 4, 5),
        ("match n { 3 => 5, _ => 6 } + 1", 6, 6),
        ("(match c { true => 5, _ => 6 }) - 1", 4, 5),
        ("let x = match c { true => 5, _ => 6 } - 1; x", 4, 5),
        // The `if` has no value.
        ("if c { v.push(1) } [1, 2].len()", 2, 2),
    ];
    let signed = [
        // The value is dropped.
        (
            "match c { true => 5, _ => 6 }; -n + match c { true => 1, _ => 2 } - 1",
            -3,
            -2,
        ),
        ("match c { true => g(), _ => 6 }; (n)", 3, 3),
        ("if c { g() } else { g() }; -n", -3, -3),
        ("if c { 5 } else if n < 3 { 6 } else { 7 }; (n)", 3, 3),
        // The `if` has no value.
        ("if c { n = 1; }; n", 1, 3),
        ("if c { n = 1; } else { n = 2; }; -n", -1, -2),
        ("if c { n = 1; } -n", -1, -3),
        ("if c { n = 1; } else { n = 2; } -n", -1, -2),
        ("if c { 5 } else { n = 1; }; -n", -3, -1),
        ("if c { n = 1; } else { 5 }; (n)", 1, 3),
        ("if c { return 8; } -n", 8, -3),
        ("if c { v.push(1) } -n", -3, -3),
        ("if c { v.push(1) } (n + I64.from_bits(v.len()))", 4, 3),
        ("if c { g() } else if n < 3 { g() }; -n", -3, -3),
        ("if c { 5 } else { 6 } g()", 7, 7),
    ];
    let cases = (unsigned.map(|case| ("u64", case)).into_iter())
        .chain(signed.map(|case| ("i64", case)))
        .collect::<Vec<_>>();
    let functions: String = (cases.iter().enumerate())
        .map(|(i, (ty, (code, _, _)))| {
            format!("fn f{i}(c: bool, k: i64) -> {ty} {{ let mut n = k; let mut v = Vec<u64>.new(); {code} }}\n")
        })
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(i, (_, (_, yes, no)))| {
            format!("if f{i}(true, 3) != {yes} || f{i}(false, 3) != {no} {{ return {i}; }}\n")
        })
        .collect();
    agree(
        &format!("module m\nfn g() -> i64 {{ 7 }}\n{functions}fn main() -> u64 {{ {checks} 42 }}"),
        42,
    );
}

#[test]
fn an_item_takes_only_the_modifiers_that_it_supports() {
    for (item, kind, refuses) in [
        (
            "struct P { a: u64 }",
            "a struct",
            "@server @gpu @memo @fast_math durable reactive",
        ),
        ("enum S { A }", "an enum", "@client @memo durable reactive"),
        (
            "typestate S { A }",
            "a typestate",
            "@edge @memo durable reactive",
        ),
        ("table T { a: u64 }", "a table", "@memo @fast_math reactive"),
        (
            "effect L { fn n() -> u64; }",
            "an effect",
            "@server @memo durable reactive",
        ),
        (
            "extern fn f() -> u64;",
            "an extern fn",
            "@server @memo durable reactive",
        ),
        ("type A = u64;", "a type", "@server @memo durable reactive"),
        (
            "trait T { fn f(self) -> u64; }",
            "a trait",
            "@server @memo durable reactive",
        ),
        (
            "impl P { fn f(self) -> u64 { 1 } }",
            "an impl",
            "priv pub @client @memo durable reactive",
        ),
        (
            "test \"t\" { assert(1 == 1); }",
            "a test",
            "priv pub @server @memo durable reactive",
        ),
        ("fn f() -> u64 { 1 }", "a function", "durable"),
    ] {
        parse_module(&format!("module m\n{item}")).unwrap();
        for modifier in refuses.split(' ') {
            refused(
                &format!("module m\n§{modifier} {item}"),
                &format!("{kind} cannot be `{modifier}`"),
            );
        }
    }
    refused(
        "module m\npub @server §@memo durable table T { a: u64 }",
        "a table cannot be `@memo`",
    );
    for modifier in ["pub", "priv", "pub priv"] {
        refused(
            &format!("module m\ntrait T {{ fn f(self) -> u64;\n §{modifier} fn g(self) -> u64; }}"),
            "expected 'fn', found Ident(\"p",
        );
    }
    for (modifiers, message) in [
        (
            "@server §@client",
            "`@client` after `@server`: an item has only one tier",
        ),
        (
            "@gpu @memo §@gpu",
            "`@gpu` after `@gpu`: an item has only one tier",
        ),
        (
            "@memo §@memo",
            "`@memo` after `@memo`: an item has only one memo",
        ),
        (
            "reactive §reactive",
            "`reactive` after `reactive`: an item has only one reactive",
        ),
    ] {
        refused(
            &format!("module m\n{modifiers} fn f() -> u64 {{ 1 }}"),
            message,
        );
    }
}

#[test]
fn an_item_has_every_modifier_that_it_takes() {
    for (modifiers, expected) in [
        ("", (Tier::Shared, false, false, false)),
        ("@server @memo", (Tier::Server, true, false, false)),
        ("@memo @fast_math @edge", (Tier::Edge, true, true, false)),
        ("priv @client reactive", (Tier::Client, false, false, true)),
        ("pub @gpu @fast_math", (Tier::Gpu, false, true, false)),
    ] {
        let source = format!("module m\n{modifiers} fn f(x: u64) -> u64 {{ x }}");
        let Item::Fn(f) = parse_module(&source).unwrap().items.remove(0) else {
            panic!("{source}")
        };
        assert_eq!(
            (f.tier, f.memo, f.fast_math, f.reactive),
            expected,
            "{source}"
        );
    }
    let table = "module m\npub @server durable table T { a: u64 }";
    let Item::Table(t) = parse_module(table).unwrap().items.remove(0) else {
        panic!("{table}")
    };
    assert!(t.durable && t.tier == Tier::Server);
}

#[test]
fn a_binary_operator_groups_by_its_level_and_then_to_the_left() {
    let levels: [&[&str]; 9] = [
        &["||"],
        &["&&"],
        &["|"],
        &["^"],
        &["&"],
        &["==", "!=", "<", "<=", ">", ">="],
        &["<<", ">>"],
        &["+", "-", "+%", "-%"],
        &["*", "*%", "/", "%"],
    ];
    let of = |source: &str| match parse_expr_str(source).unwrap() {
        Expr::Binary { op, lhs, rhs, .. } => (op, *lhs, *rhs),
        other => panic!("{source}: {other:?}"),
    };
    let is_pair = |expr: &Expr, op: BinOp| matches!(expr, Expr::Binary { op: o, .. } if *o == op);
    for (i, first) in levels.iter().enumerate() {
        for (j, second) in levels.iter().enumerate() {
            for (first, second) in first
                .iter()
                .flat_map(|a| second.iter().map(move |b| (a, b)))
            {
                let source = format!("a {first} b {second} c");
                let (first, second) = (
                    of(&format!("a {first} b")).0,
                    of(&format!("a {second} b")).0,
                );
                let bitwise = |k| matches!(k, 2..=4 | 6);
                let wrapping = |op| matches!(op, BinOp::WrapAdd | BinOp::WrapSub | BinOp::WrapMul);
                if (i >= 7 && j >= 7 && wrapping(first) != wrapping(second))
                    || (i < 2 && j < 2 && i != j)
                    || (i == 5 && j == 5)
                    || (i >= 2 && j >= 2 && first != second && (bitwise(i) || bitwise(j)))
                {
                    let err = parse_expr_str(&source).unwrap_err();
                    assert!(err.message.contains("parentheses"), "{source}: {err:?}");
                    assert_eq!(
                        err.span.col as usize,
                        source.rfind(second.as_str()).unwrap() + 1
                    );
                    of(&format!("(a {} b) {} c", first.as_str(), second.as_str()));
                    of(&format!("a {} (b {} c)", first.as_str(), second.as_str()));
                    continue;
                }
                let (op, lhs, rhs) = of(&source);
                let right = op == first && is_pair(&rhs, second) && matches!(lhs, Expr::Var(..));
                let left = op == second && is_pair(&lhs, first) && matches!(rhs, Expr::Var(..));
                assert_eq!((left, right), (j <= i, j > i), "{source}");
            }
        }
    }
}

#[test]
fn a_binary_operator_has_the_value_of_its_level() {
    // The comment is the value of the other grouping.
    let cases = [
        ("yes(true || (false && false))", 1),
        ("yes((true || false) && false)", 0),
        ("yes((false && no() == 1) || true)", 1), // 0
        ("1 | (1 ^ 1)", 1),                       // 0
        ("1 ^ (1 & 0)", 1),                       // 0
        ("yes(1 < (1 << 1))", 1),
        ("yes((3 > 2) == true)", 1),
        ("1 << (1 + 1)", 4),    // 3
        ("2 + 3 * 4", 14),      // 20
        ("10 - 3 - 2", 5),      // 9
        ("10 - 3 + 2", 9),      // 5
        ("(10 - 4) +% 1", 7),   // 5
        ("100 / 10 / 5", 2),    // 50
        ("20 % 7 % 5", 1),      // 0
        ("12 / 2 * 3", 18),     // 2
        ("(7 / 2) *% 2", 6),    // 1
        ("64 >> 2 >> 1", 8),    // 32
        ("1 << 2 << 1", 8),     // 16
        ("(16 >> 1) << 2", 32), // 4
    ];
    let checks: String = (cases.iter().enumerate())
        .map(|(i, (code, value))| format!("if ({code}) != {value} {{ return {i}; }}\n"))
        .collect();
    let negative = "let n: i64 = 5; if -n + 2 != -3 || -n * 2 + 1 != -9 { return 98; }";
    runs(
        &format!(
            "module m
             fn yes(b: bool) -> u64 {{ if b {{ 1 }} else {{ 0 }} }}
             fn no() -> u64 {{ 0 }}
             fn main() -> u64 {{ {checks} {negative} 42 }}"
        ),
        ENGINES,
        "42",
    );
}

/// After a capital name and `<` the parser first tries type arguments, where `>>` ends two lists.
#[test]
fn a_shift_after_a_comparison_stays_a_shift() {
    let cases = [
        ("let N = a; if N < (b >> 1) { 1 } else { 2 }", 1),
        ("let N = a; if N < (b >> 2) { 1 } else { 2 }", 2),
        ("let N = a; if N < (b >> 1) { b >> 1 } else { 2 }", 4),
        (
            "let N = a; let x = N < (b >> 1) && N < (c >> 5); if x { 1 } else { 2 }",
            2,
        ),
        ("if a < (b >> 1) { 1 } else { 2 }", 1),
        ("if a < (b >> 2) { 1 } else { 2 }", 2),
        (
            "let x = a < (b >> 1); if x && a < (b >> a) { 1 } else { 2 }",
            2,
        ),
        ("if a < (b >> 1) && b < (c >> 2) { 1 } else { 2 }", 1),
        (
            "let w = new W<W<u64>> { v: new W<u64> { v: a } }; if w.v.v < (b >> 1) { b >> 2 } else { 9 }",
            2,
        ),
        (
            "let w = new W<Vec<u64>> { v: [a, b] }; if w.v.len() < (b >> 1) { w.v.get(1) >> 1 } else { 9 }",
            4,
        ),
        (
            "if a < (b >> 1) { let w = new W<Vec<u64>> { v: [a] }; same(w.v.get(0)) } else { 9 }",
            3,
        ),
        ("b >> 1 >> 1", 2),
    ];
    let functions: String = (cases.iter().enumerate())
        .map(|(i, (code, _))| format!("fn f{i}(a: u64, b: u64, c: u64) -> u64 {{ {code} }}\n"))
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(i, (_, value))| format!("if f{i}(3, 8, 64) != {value} {{ return {i}; }}\n"))
        .collect();
    // Only the interpreter has a vector of vectors.
    let vectors = "module m
        fn main() -> u64 { let v = Vec<Vec<u64>>.new(); let b = 8; if v.len() < (b >> 3) { b >> 2 } else { 9 } }";
    runs(vectors, &ENGINES[..1], "2");
    agree(
        &format!(
            "module m\nstruct W<T> {{ v: T }}\nfn same<T>(x: T) -> T {{ x }}
             {functions}fn main() -> u64 {{ {checks} 42 }}"
        ),
        42,
    );
}

#[test]
fn interpolation_errors_point_into_the_original_source() {
    for marked in [
        r#"f"文\n{1 + §}""#,
        r#"f"{{x}} {1} {§#}""#,
        r#"f"{f\"inner {1 + §}\"}""#,
        r#"f"first
second {1 + §)}""#,
        r#"f"abc §{1""#,
        r#"f"文\n{Str.len(\"\\\"}\") + §}""#,
        r#"f"{1 /* } 文 */ + §)}""#,
        r#"f"{1 // }
 + §}""#,
        r#"f"§{1 // }""#,
    ] {
        let source = marked.replace('§', "");
        let start = marked.find('§').unwrap();
        let span = parse_expr_str(&source).unwrap_err().span;
        let before = &source[..start];
        assert_eq!((span.start, span.end), (start, start + 1), "{marked}");
        assert_eq!(span.line, before.lines().count(), "{marked}");
        assert_eq!(
            span.col,
            before.rsplit('\n').next().unwrap().chars().count() + 1,
            "{marked}"
        );
    }
}

#[test]
fn explicit_constructors_keep_their_braces_in_control_headers() {
    let src = "module m
struct Empty {}
struct Box<T> { item: T }
enum Tag { Hit { x: u64 }, miss }
fn new() -> u64 { 7 }
fn select(new: u64, t: Tag) -> u64 {
    match t { Tag.Hit as v => new, Tag.miss => 0 }
}
fn main() -> u64 {
    let x = new();
    let item = new Box<u64> { item: x };
    let flag = false;
    if item == new Box<u64> { item: x } || flag {
        let t = new Tag.Hit { x };
        let k = match new Empty {} { _ => 6 };
        let n = new Box<Box<u64>> { item }.item.item;
        if new Tag.miss {} == t { 0 } else { select(n, t) * k }
    } else { 0 }
}";
    let tree = parse_module(src).unwrap();
    let formatted = axiom::fmt::format_source(src).unwrap();
    assert_eq!(formatted, axiom::fmt::format_source(&formatted).unwrap());
    let printed = axiom::fmt::format_module(&tree);
    for text in [&formatted, &printed] {
        assert!(
            axiom::fmt::same_program(&tree, &parse_module(text).unwrap()),
            "{text}"
        );
    }
    agree(&formatted, 42);
}

#[test]
fn grouping_cannot_replace_the_constructor_prefix() {
    for (explicit, grouped) in [
        ("new Empty {}", "(Empty {})"),
        ("new Point { x }", "(Point { x })"),
        ("new Tag.Hit { x }", "(Tag.Hit { x })"),
        (
            "new lib::Pair<Vec<u64>> { x }",
            "(lib::Pair<Vec<u64>> { x })",
        ),
        ("new Map<u64,u64> { 1: x }", "(Map<u64,u64> { 1: x })"),
    ] {
        parse_expr_str(explicit).unwrap();
        let error = parse_expr_str(grouped).unwrap_err();
        assert!(
            error.message.contains("require 'new'"),
            "{grouped}: {error:?}"
        );
    }
}

// These pairs were produced from the same five edit prompts. Keep the
// semantic oracle independent of the spelling chosen by a generator.
#[test]
fn constructor_edits_preserve_meaning_and_results() {
    let edits = [
        (
            "if p == (Point { x }) || flag { 1 } else { 0 }",
            "if p == new Point { x } || flag { 1 } else { 0 }",
            [1, 0, 1],
        ),
        (
            "match (Empty {}) { _ => 9 }",
            "match new Empty {} { _ => 9 }",
            [9, 9, 9],
        ),
        (
            "if (Tag.Hit { x }) == t || flag { x } else { 0 }",
            "if new Tag.Hit { x } == t || flag { x } else { 0 }",
            [7, 0, 7],
        ),
        (
            "match (Box<u64> { item }).item { 0 => 1, _ => 2 }",
            "match new Box<u64> { item }.item { 0 => 1, _ => 2 }",
            [1, 2, 2],
        ),
        (
            "if (Empty {}) == (Empty {}) { 1 } else { 0 }",
            "if new Empty {} == new Empty {} { 1 } else { 0 }",
            [1, 1, 1],
        ),
    ];
    let inputs = [
        "new Point { x: 7 }, 7, false, new Tag.Hit { x: 7 }, 0",
        "new Point { x: 8 }, 7, false, Tag.Miss, 1",
        "new Point { x: 8 }, 7, true, Tag.Miss, 2",
    ];
    let mut program = String::from(
        "module m
struct Point { x: u64 }
struct Empty {}
enum Tag { Hit { x: u64 }, Miss }
struct Box<T> { item: T }
",
    );
    let mut checks = String::new();
    for (i, (old, new, expected)) in edits.iter().enumerate() {
        let function = |body: &str| {
            format!(
                "fn f{i}(p: Point, x: u64, flag: bool, t: Tag, item: u64) -> u64 {{ {body} }}\n"
            )
        };
        let parse = |body| parse_module(&format!("module m\n{}", function(body)));
        assert!(
            parse(old).unwrap_err().message.contains("require 'new'"),
            "{old}"
        );
        parse(new).unwrap();
        program += &function(new);
        for (args, answer) in inputs.iter().zip(expected) {
            checks += &format!("if f{i}({args}) != {answer} {{ return {i}; }}\n");
        }
    }
    program += &format!("fn main() -> u64 {{ {checks} 42 }}");
    agree(&program, 42);
}

#[test]
fn explicit_constructors_resolve_module_aliases_and_nested_fields() {
    let lib = "module shapes
pub struct Box<T> { item: T }
pub enum Token { hit { value: u64 }, miss }";
    let main = "module main
import shapes as S;
fn main() -> u64 {
    let value = 42;
    let item = new S::Token.hit { value };
    match new S::Box<S::Token> { item }.item {
        S::Token.hit as t => t.value,
        S::Token.miss => 0,
    }
}";
    engines::agree_in(main, &[("shapes.ax", lib)], 42);
}

#[test]
fn state_annotations_and_variant_paths_are_distinct() {
    let src = "module m
enum Door { Open, Shut }
fn score(d: Door<Open>) -> u64 {
    match d { Door.Open => 42, _ => 0 }
}
fn main() -> u64 { score(Door.Open) }";
    let tree = parse_module(src).unwrap();
    let printed = axiom::fmt::format_module(&tree);
    assert!(printed.contains("d: Door<Open>"), "{printed}");
    assert!(printed.contains("Door.Open =>"), "{printed}");
    agree(&printed, 42);
}

#[test]
fn ambiguous_spellings_are_rejected_at_the_source() {
    for (expr, hint) in [
        ("a == b +% c §* d", "wrapping"),
        ("x + y < a * b §-% c", "wrapping"),
        ("a && b == c && d §|| e", "parentheses"),
        ("a || f(b && c) §&& d", "parentheses"),
        ("false == false §== true", "&&"),
        ("0 <= i + 2 * n §< end", "chained comparisons"),
        ("(a < b §< c)", "chained comparisons"),
        ("a & b §| c", "parentheses"),
        ("v >> n §<< k", "parentheses"),
        ("flags & mask §== 0", "parentheses"),
        ("a + b §<< 1", "parentheses"),
        ("N < b §>> 1", "parentheses"),
        ("(a + b §<< 1)", "parentheses"),
        ("§u64.MAX", "U64.MAX"),
        ("§i64.MIN", "I64.MIN"),
        ("match d { Door<Open> §=> 1 }", ".Variant"),
        ("match d { Door<Vec<u64>> §=> 1 }", ".Variant"),
        ("match d { lib::Door<Open> §as d => 1 }", ".Variant"),
    ] {
        refused(&format!("module m\nfn f() -> u64 {{ {expr} }}"), hint);
    }
    for expr in [
        "a +% b == c + d && a * b < c *% d",
        "(flags & mask) == 0 && a + b < c",
        "a + (b << 1)",
        "(a + b) << 1",
        "I64.MIN",
        "U64.MAX",
    ] {
        parse_expr_str(expr).unwrap();
    }
}

#[test]
fn explicit_comparisons_and_bit_groups_survive_printing() {
    let source = "module m
fn main() -> u64 {
    let all_equal = false == false && false == true;
    let grouped = (false == false) == true;
    if grouped && !all_equal && (U64.MAX +% 1) + 1 == 1 { ((16 >> 1) << 2) | (3 & 1) } else { 0 }
}";
    let parsed = parse_module(source).unwrap();
    let text = axiom::fmt::format_module(&parsed);
    assert!(
        axiom::fmt::same_program(&parsed, &parse_module(&text).unwrap()),
        "{text}"
    );
    agree(&text, 33);
}

#[test]
fn adjacent_variants_and_arms_need_commas() {
    for (item, entries) in [
        ("enum Door { Open §Shut }", "variants"),
        ("typestate D { On { n: u64 }\n§Off }", "variants"),
        ("fn f() { match 1 { 0 => 3 §1 => 4 } }", "match arms"),
        ("fn f() { match 1 { 0 => 3 -1 §=> 4 } }", "match arms"),
        (
            "fn f() { match 1 { 0 => if true { 3 } else { 2 }\n§_ => 4 } }",
            "match arms",
        ),
        (
            "fn f() { handle g() with E { a() => 1 §b() => 2 } }",
            "handler arms",
        ),
    ] {
        refused(
            &format!("module m\n{item}"),
            &format!("',' between {entries}"),
        );
    }
    let src = "module m
enum Door { Open, Shut, }
typestate D { On { n: u64 }, Off }
fn f() { handle g() with E { a() => 1, b() => 2, } }
fn h(n: i64) -> u64 { match n { 0 => 3, -1 => 4, _ => 5 } }";
    let tree = parse_module(src).unwrap();
    let printed = axiom::fmt::format_module(&tree);
    assert!(axiom::fmt::same_program(
        &tree,
        &parse_module(&printed).unwrap()
    ));
}

#[test]
fn signatures_have_explicit_ends_and_handlers_always_name_their_parameters() {
    for (item, hint) in [
        (
            "trait T { fn f(self) §fn g(self); }",
            "';' after trait method",
        ),
        (
            "effect E { fn read() -> u64 §}",
            "';' after effect operation",
        ),
        (
            "extern fn f() = native §fn g() {}",
            "';' after extern function",
        ),
        ("fn f() { handle g() with E { read §=> 1 } }", "use '()'"),
    ] {
        refused(&format!("module m\n{item}"), hint);
    }
    let src = "module m
effect E { fn read() -> u64; }
fn main() -> u64 { handle E.read() with E { read() => 42 } }";
    let tree = parse_module(src).unwrap();
    let printed = axiom::fmt::format_module(&tree);
    assert!(axiom::fmt::same_program(
        &tree,
        &parse_module(&printed).unwrap()
    ));
    agree(&printed, 42);
}

#[test]
fn aliases_have_an_explicit_end() {
    refused("module m\ntype A = u64\n§fn f() {}", "after type alias");
    refused(
        "module m\ntype A = u64 where self < 10 §type B = A;",
        "after type alias",
    );
    parse_module("module m\ntype A = u64; type B = A where self < 10;").unwrap();
}

#[test]
fn a_decreases_measure_is_one_braced_expression() {
    for expr in ["§1", "{ 1§, }", "{ 1§, 2 }"] {
        refused(
            &format!("module m\nfn f() decreases {expr} {{}}"),
            "decreases",
        );
        refused(
            &format!("module m\nfn f() {{ while true decreases {expr} {{}} }}"),
            "decreases",
        );
    }
    parse_module("module m\nfn f(n: u64) decreases { n } { while false decreases { n } {} }")
        .unwrap();
}

#[test]
fn nested_closures_need_separate_pipes() {
    refused("module m\nfn f() { |x§||y| x }", "nested closure");
    refused("module m\nfn f() { | §| 1 }", "without a space");
    for expr in ["|x| |y| x", "|| true", "|x| x || false", "|x| || x"] {
        parse_expr_str(expr).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
    }
}

#[test]
fn a_state_tag_cannot_be_read_as_a_builtin_type() {
    for kind in ["typestate", "enum"] {
        for (tag, ty) in [
            ("Vec", "Vec<u64>"),
            ("Map", "Map<u64,u64>"),
            ("Channel", "Channel<u64>"),
            ("u64", "u64"),
        ] {
            refused(
                &format!("module m\n{kind} S {{ §{tag} }} fn f()->S<{ty}> {{ new S.{tag} {{}} }}"),
                "built-in type",
            );
            parse_module(&format!("module m\n{kind} S {{ Ready }} struct Box<T> {{ x:T }} fn f(x:Box<{ty}>)->S<Ready> {{ new S.Ready {{}} }}")).unwrap();
        }
    }
}

#[test]
fn an_escape_cannot_turn_commented_text_into_interpolation_code() {
    refused(
        r#"module m
fn f() -> str { f"{1 // note§\n + 2
}" }"#,
        "physical newline",
    );
    parse_expr_str(r#"f"{1 /* note\n */ + 2}""#).unwrap();
    parse_expr_str(r#"f"{\"// note\\n\"}""#).unwrap();
}

#[test]
fn negative_reassignment_is_distinct_from_subtraction() {
    for statement in ["x§=-1;", "x §=- 1;", "x §=-n;", "s.x §=-1;", "v[0] §=-n;"] {
        refused(
            &format!("module m fn f() {{ {statement} }}"),
            "ambiguous `=-`",
        );
    }
    parse_module("module m fn f() { let mut x=-1; x = -1; x -= 1; x = -(x + 1); }").unwrap();
}
