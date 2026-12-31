use axiom::parser::{parse_block_str, parse_expr_str};

#[test]
fn lone_closing_brace_points_to_the_original_source() {
    for (src, line, col, byte) in [
        ("\n  f\"é\\n}\"", 2, 8, 9),
        (r#"f"{1}}""#, 1, 6, 5),
        (r#"f"{f\"é}\"}""#, 1, 8, 8),
    ] {
        let e = parse_expr_str(src).unwrap_err();
        assert!(e.message.contains("}}"), "{src}: {e:?}");
        let s = e.span;
        assert_eq!(
            (s.line, s.col, s.start, s.end),
            (line, col, byte, byte + 1),
            "{src}"
        );
    }
    for src in [
        r#""}""#,
        r#"f"}}""#,
        r#"f"{{{1}}}""#,
        r#"f"{\"}\"}""#,
        r#"f"{f\"}}\"}""#,
    ] {
        parse_expr_str(src).unwrap();
    }
}

#[test]
fn statement_leading_if_and_match_require_an_explicit_choice_before_question() {
    for value in ["if ok { a } else { b }", "match x { _ => a }", "if ok {}"] {
        let src = format!("{{ {value}? }}");
        let e = parse_block_str(&src).unwrap_err();
        assert_eq!(&src[e.span.start..e.span.end], "?", "{src}");
        assert!(
            e.message.contains("parentheses") && e.message.contains(';'),
            "{e:?}"
        );
        if value != "if ok {}" {
            parse_block_str(&format!("{{ ({value})? }}")).unwrap();
        }
        let block = parse_block_str(&format!("{{ {value}; ? }}")).unwrap();
        parse_block_str(&axiom::fmt::format_block(&block, 0)).unwrap();
    }
}
