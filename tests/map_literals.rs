use axiom::check::{check_module, CheckResult};
use axiom::parser::parse_module;

fn check(source: &str) -> CheckResult {
    check_module(&parse_module(source).unwrap())
}

#[test]
fn explicit_map_types_constrain_keys_values_and_return_types() {
    for (ty, body) in [
        ("str,bool", r#"new Map<u64,u64>{"k":true}"#),
        ("u64,u64", r#"new Map<u64,u64>{"k":1}"#),
        ("u64,u64", "new Map<u64,u64>{1:true}"),
        ("str,bool", "new Map<u64,u64>{1:2}"),
        ("str,bool", "new Map<u64,u64>{}"),
        ("u64,bool", "new Map<u64,u64>{}"),
    ] {
        let source = format!("module maps\nfn f() -> Map<{ty}> {{ {body} }}");
        assert!(check(&source).has_errors(), "accepted {source}");
    }
}

#[test]
fn explicit_and_inferred_map_literals_keep_their_types() {
    for (ty, body) in [
        ("u64,u64", "new Map<u64,u64>{1:2}"),
        ("u64,u64", "new Map<u64,u64>{}"),
        ("str,bool", r#"new Map<str,bool>{"k":true}"#),
        ("str,bool", r#"new Map{"k":true}"#),
        ("u64,f64", "new Map { 1: -1.5 }"),
        ("u64,i64", "new Map { 1: -1 }"),
    ] {
        let source = format!("module maps\nfn f() -> Map<{ty}> {{ {body} }}");
        let result = check(&source);
        assert!(!result.has_errors(), "{source}: {:?}", result.diagnostics);
    }
}
