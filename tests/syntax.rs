//! What the parser refuses, and where. A program that it takes has one meaning.
#[path = "support/engines.rs"]
mod engines;
mod support;
use axiom::parser::parse_module;
use engines::agree;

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
