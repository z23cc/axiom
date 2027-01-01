use crate::support;

use axiom::ai::semantic::protocol::Sessions;
use axiom::autofix::auto_fix_source;
use serde_json::{Value, json};

fn diagnostic(source: &str, exit: i32, code: &str) -> Value {
    let (out, _) = support::cli(source, &["check", "--json"], exit);
    let report: Value = serde_json::from_str(&out).unwrap();
    report["tier0_diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == code)
        .unwrap_or_else(|| panic!("missing {code} in {report}"))
        .clone()
}

fn apply_fix(source: &str, exit: i32, code: &str) -> String {
    let diag = diagnostic(source, exit, code);
    let fix = &diag["quick_fix"];
    assert_eq!(fix["machine_applicable"], true, "{diag}");
    let span = &fix["span"];
    let start = span["start"].as_u64().unwrap() as usize;
    let end = span["end"].as_u64().unwrap() as usize;
    let prefix = &source[..start];
    let line = prefix.matches('\n').count() + 1;
    let col = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    assert_eq!(span["line"], line, "{diag}");
    assert_eq!(span["col"], col, "{diag}");
    let mut fixed = source.to_owned();
    fixed.replace_range(start..end, fix["replacement"].as_str().unwrap());
    support::cli(&fixed, &["check", "--json"], 0);
    fixed
}

#[test]
fn missing_new_inserts_at_the_constructor_after_utf8_text() {
    let source =
        "module app\nstruct Point { x: u64 }\n// 坐标\nfn main() -> u64 { Point { x: 7 }.x }\n";
    assert_eq!(
        apply_fix(source, 1, "PARSE_ERROR"),
        source.replace("Point { x: 7 }", "new Point { x: 7 }")
    );
}

#[test]
fn mixed_arithmetic_groups_the_product() {
    let source = "module app\nfn main() -> u64 { 1 +% 2 * 3 }\n";
    assert_eq!(
        apply_fix(source, 1, "PARSE_ERROR"),
        source.replace("2 * 3", "(2 * 3)")
    );
}

#[test]
fn string_keys_fix_the_constructor_and_preserve_the_map_type() {
    let source = "module app\nfn main() -> u64 { let m: Map<str, u64> = Map.new(); m.len() }\n";
    let fixed = apply_fix(source, 2, "UNSUPPORTED_MAP_KEY");
    assert!(
        ["StrMap.new()", "Map<str, u64>.new()"]
            .iter()
            .any(|ctor| fixed == source.replace("Map.new()", ctor)),
        "{fixed}"
    );

    let unsupported = source
        .replace("Map.new()", "Map<str, u64>.new()")
        .replace("Map<str, u64>", "Map<f64, u64>");
    let diag = diagnostic(&unsupported, 2, "UNSUPPORTED_MAP_KEY");
    assert!(diag["quick_fix"].is_null(), "{diag}");
}

#[test]
fn map_constructor_fix_preserves_nested_value_type_after_utf8_text() {
    let source = "module app
// 按名称分组
fn main() -> u64 { let m: Map<str, Vec<u64>> = Map.new(); m.len() }
";
    assert_eq!(
        apply_fix(source, 2, "UNSUPPORTED_MAP_KEY"),
        source.replace("Map.new()", "Map<str, Vec<u64>>.new()")
    );
    let report = auto_fix_source(source).unwrap();
    assert!(report.refused.is_empty(), "{:?}", report.refused);
    assert_eq!(
        report.fixed_source,
        source.replace("Map.new()", "Map<str,Vec<u64>>.new()")
    );
}

#[test]
fn map_fix_replaces_the_entire_explicit_receiver_and_preserves_call_arguments() {
    for (receiver, call) in [
        ("Map<u64,u64>", "new()"),
        ("Map<u64,u64>", "with_capacity(8)"),
        ("Map< u64,\n u64 >", "with_capacity(1 + 2)"),
    ] {
        let source = format!(
            "module app\nfn main() -> u64 {{ let m: Map<str,u64> = {receiver}.{call}; m.len() }}\n"
        );
        assert_eq!(
            apply_fix(&source, 2, "UNSUPPORTED_MAP_KEY"),
            source.replace(receiver, "Map<str, u64>")
        );
    }
}

#[test]
fn missing_mut_marks_only_the_call_argument() {
    let source = "module app\nfn reset(mut n: u64) { n = 0; }\nfn main() -> u64 { let mut x = 1; reset(x); x }\n";
    assert_eq!(
        apply_fix(source, 2, "MVS_MISSING_MUT"),
        source.replace("reset(x)", "reset(mut x)")
    );
}

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

#[test]
fn session_body_repair_and_formatting_are_opt_in() {
    let source = "module app\nfn value() -> u64 { 0 }\n";
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let patch = |code: &str| json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"value","code":code});
    let read = json!({"op":"read","session":"a"});
    let raw = "{\nlet x=7;\nx\n}";
    ok(&mut cli, patch(raw));
    let draft = ok(&mut cli, read.clone());
    assert_eq!(draft["source"], source.replace("{ 0 }", raw));

    let mut edit = patch("{\nlet x=1 +% 2 * 3;\nx\n}");
    let rejected = cli.handle(&edit);
    assert_eq!(rejected["error"]["code"], "rejected", "{rejected}");
    assert_eq!(ok(&mut cli, read.clone()), draft);

    edit["normalize"] = json!(true);
    ok(&mut cli, edit);
    let expected = source.replace("{ 0 }", "{\n    let x = 1 +% (2 * 3);\n    x\n}");
    assert_eq!(ok(&mut cli, read)["source"], expected);
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["source"], expected);
}
