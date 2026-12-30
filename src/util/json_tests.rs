use crate::json::{get_str, parse};

#[test]
fn keys_are_scoped_to_their_containing_object() {
    let source = r#"{"items":[{"name":"inner"}],"name":"outer"}"#;
    let root = parse(source).unwrap();
    assert_eq!(get_str(source, "name").as_deref(), Some("outer"));
    assert_eq!(get_str(r#"{"child":{"name":"inner"}}"#, "name"), None);
    let items = root.get("items").unwrap().as_array().unwrap();
    assert_eq!(items[0].get("name").unwrap().as_str(), Some("inner"));
}

#[test]
fn duplicate_keys_are_rejected_after_decoding_escapes() {
    for source in [
        r#"{"name":"first","name":"second"}"#,
        r#"{"nested":{"name":1,"\u006eame":2}}"#,
    ] {
        assert!(parse(source).is_none(), "{source}");
        assert!(get_str(source, "name").is_none(), "{source}");
    }
}

#[test]
fn numeric_tokens_require_json_syntax_and_a_complete_value() {
    for source in [
        "+1", "01", "-01", ".5", "1.", "1e", "1E+", "NaN", "1 2", "1x",
    ] {
        assert!(parse(source).is_none(), "{source}");
    }
    assert!(parse("-0.5E+2").is_some());
    assert_eq!(
        parse("18446744073709551615").unwrap().as_u64(),
        Some(u64::MAX)
    );
    assert_eq!(parse("18446744073709551616").unwrap().as_u64(), None);
}

#[test]
fn unicode_escapes_decode_pairs_and_reject_isolated_surrogates() {
    let value = parse(r#""中文\u0020\uD83D\uDE80""#).unwrap();
    assert_eq!(value.as_str(), Some("中文 🚀"));
    for source in [
        r#""\uD83D""#,
        r#""\uDE80""#,
        r#""\uD83D\u0041""#,
        r#""\u12X4""#,
    ] {
        assert!(parse(source).is_none(), "{source}");
    }
}

#[test]
fn long_utf8_runs_survive_escaped_separators() {
    let span = "aé编🚀".repeat(512);
    let source = format!(r#""{span}\n{span}\"{span}\\{span}\u0021{span}""#);
    let expected = format!("{span}\n{span}\"{span}\\{span}!{span}");
    assert_eq!(parse(&source).unwrap().as_str(), Some(expected.as_str()));
}

#[test]
fn strings_reject_raw_controls_and_malformed_tails_after_utf8() {
    for control in '\0'..='\x1f' {
        let source = format!(r#""é中🚀{control}end""#);
        assert!(parse(&source).is_none(), "{source:?}");
    }
    for source in [
        r#""é中🚀"#,
        r#""é中🚀\"#,
        r#""é中🚀\u12"#,
        r#""é中🚀\n尾\q""#,
        r#""é中🚀\字""#,
    ] {
        assert!(parse(source).is_none(), "{source:?}");
    }
}

#[test]
fn nesting_limit_applies_across_arrays_and_objects() {
    let at_limit = format!("{}0{}", r#"{"x":["#.repeat(64), "]}".repeat(64));
    assert!(parse(&at_limit).is_some());
    assert!(parse(&format!("[{at_limit}]")).is_none());
}
