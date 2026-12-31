use axiom::check::check_module;
use axiom::parser::parse_module;

#[test]
fn guarded_alternatives_reject_different_binding_paths() {
    for expr in [
        "match (1, 2) { (let x, 2) | (1, let x) if x == 2 => 1, _ => 0 }",
        "match (0, (1, 2)) { (_, (let x, 2)) | (_, (1, let x)) if x == 2 => 1, _ => 0 }",
        "match (0, (1, 2)) { (_, (let x, 2) | (1, let x)) if x == 2 => 1, _ => 0 }",
    ] {
        let module = parse_module(&format!("module m\nfn f() -> u64 {{ {expr} }}")).unwrap();
        let check = check_module(&module);
        assert!(
            check.diagnostics.iter().any(|d| {
                d.severity == "ERROR"
                    && d.code == "PATTERN_BINDING"
                    && d.suggestions
                        .iter()
                        .any(|s| s.contains("write one arm for each alternative"))
            }),
            "{expr}\n{:?}",
            check.diagnostics
        );
    }
}

#[test]
fn valid_or_patterns_still_type_check() {
    let module = parse_module(
        "module m
         fn same() -> u64 { match (1, 2) { (1, let x) | (3, let x) if x == 2 => 1, _ => 0 } }
         fn nested() -> u64 { match (0, (1, 2)) { (_, (1, let x) | (3, let x)) if x == 2 => 1, _ => 0 } }
         fn unbound(b: bool) -> u64 { match (1, 2) { (_, 2) | (1, _) if b => 1, _ => 0 } }
         fn unguarded() -> u64 { match (1, 2) { (let x, 2) | (1, let x) => x, _ => 0 } }",
    )
    .unwrap();
    let check = check_module(&module);
    assert!(
        !check.diagnostics.iter().any(|d| d.severity == "ERROR"),
        "{:?}",
        check.diagnostics
    );
}
