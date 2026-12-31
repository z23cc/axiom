use axiom::lexer::{TokenKind, tokenize};
use axiom::migrate::migrate_to_axiom;

fn overflowing_float() -> String {
    format!("{}.0", "9".repeat(309))
}

#[test]
fn lexer_rejects_floats_that_overflow_to_infinity() {
    assert!(tokenize(&overflowing_float()).is_err());
}

#[test]
fn lexer_rejects_misplaced_separators_and_invalid_radix_digits() {
    for src in ["1_.2", "0x_1", "1__0", "1.2_", "0b102", "0o78", "0x1G"] {
        assert!(tokenize(src).is_err(), "accepted {src}");
    }
}

#[test]
fn separators_between_digits_preserve_numeric_values() {
    for (src, expected) in [
        ("1_000", TokenKind::Int(1000)),
        ("1_2.2_5", TokenKind::Float(12.25_f64.to_bits())),
        ("0xF_F", TokenKind::Int(255)),
        ("0b1_0", TokenKind::Int(2)),
        ("0o7_0", TokenKind::Int(56)),
    ] {
        let tokens = tokenize(src).unwrap();
        assert_eq!(tokens.len(), 2, "{src}");
        assert_eq!(tokens[0].kind, expected, "{src}");
    }
}

#[test]
fn line_comments_reject_bare_cr_and_unicode_line_separators() {
    for sep in ['\r', '\u{2028}', '\u{2029}'] {
        let src = format!("// comment{sep}return 1\n");
        assert!(tokenize(&src).is_err(), "accepted {src:?}");
    }
}

#[test]
fn crlf_ends_a_line_comment_and_starts_the_next_line() {
    let tokens = tokenize("// comment\r\n42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Int(42));
    assert_eq!((tokens[0].span.line, tokens[0].span.col), (2, 1));
}

#[test]
fn migration_rejects_floats_that_overflow_to_infinity() {
    let n = overflowing_float();
    for (lang, src) in [
        ("python", format!("def f() -> float:\n    return {n}\n")),
        ("go", format!("func f() float64 {{ return {n} }}\n")),
        ("rust", format!("fn f() -> f64 {{ {n} }}\n")),
    ] {
        assert!(migrate_to_axiom(&src, lang).is_err(), "{lang}");
    }
}

#[test]
fn migration_accepts_a_separator_after_the_hex_prefix() {
    for (lang, src) in [
        ("python", "def f() -> int:\n    return 0x_1\n"),
        ("go", "func f() uint64 { return 0x_1 }\n"),
        ("rust", "fn f() -> u64 { 0x_1 }\n"),
    ] {
        let report = migrate_to_axiom(src, lang).unwrap();
        let tokens = tokenize(&report.axiom_source).unwrap();
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Int(1)), "{lang}");
    }
}

#[test]
fn migration_does_not_round_untyped_go_operands_before_comparing() {
    for expr in [
        "9007199254740993.0 == 9007199254740992.0",
        "-9007199254740993.0 < (-9007199254740992.0)",
        "0.1 + 0.2 == 0.3",
    ] {
        let src = format!("func f() bool {{ return {expr} }}");
        assert!(
            migrate_to_axiom(&src, "go")
                .unwrap_err()
                .contains("constant expression")
        );
    }
    for src in [
        "func f(x float64) bool { return x == 9007199254740993.0 }",
        "func f() bool { return float64(1.0) == 1.0 }",
    ] {
        assert!(migrate_to_axiom(src, "go").unwrap().fully_clean);
    }
}
