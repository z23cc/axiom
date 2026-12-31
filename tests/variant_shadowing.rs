use crate::support;
use serde_json::Value;

fn check(body: &str, exit: i32) -> Value {
    let source = format!("module m\nfn f() -> u64 {{ {body} }}");
    let (out, _) = support::cli(&source, &["check", "--json"], exit);
    serde_json::from_str(&out).unwrap()
}

#[test]
fn payload_and_as_bindings_cannot_shadow_locals() {
    for body in [
        "let x = 3; match Some(4) { Some(x) if x == x => 1, _ => 0 }",
        "let x = 3; match Some(4) { Option<u64>.Some as x => x.value, _ => 0 }",
    ] {
        let report = check(body, 2);
        let diagnostics = report["tier0_diagnostics"].as_array().unwrap();
        assert_eq!(
            diagnostics
                .iter()
                .filter(|d| d["code"] == "PATTERN_SHADOW")
                .count(),
            1,
            "{body}\n{report}"
        );
    }
}

#[test]
fn fresh_payload_and_as_bindings_keep_outer_locals_visible() {
    for body in [
        "let x = 3; match Some(4) { Some(y) if y == x => 1, _ => 0 }",
        "let x = 3; match Some(4) { Option<u64>.Some as y => y.value, _ => x }",
    ] {
        let report = check(body, 0);
        assert_eq!(report["status"], "OK", "{body}\n{report}");
    }
}
