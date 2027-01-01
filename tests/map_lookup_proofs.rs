//! What a proof knows about `m.get_or(key, default)`.

fn status(params: &str, contract: &str, body: &str) -> String {
    let source = format!("module m\nfn f({params}) -> u64 {contract} {{ {body} }}\n");
    let report = axiom::acp::analyze_source(&source).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{source}\n{:?}",
        report.tier0.diagnostics
    );
    report.tier1[0].status.as_str().to_string()
}

const U64: &str = "mut m: Map<u64, u64>, k: u64, j: u64";

#[test]
fn a_lookup_with_a_default_agrees_with_every_change_of_the_map() {
    for (contract, body) in [
        ("ensures |r| { r == 7 }", "m.set(k, 7); m.get_or(k, 9)"),
        (
            "requires { !m.has(k) } ensures |r| { r == 9 }",
            "m.get_or(k, 9)",
        ),
        (
            "requires { m.has(k) } ensures |r| { r == m[k] }",
            "m.get_or(k, 9)",
        ),
        ("ensures |r| { !m.has(k) || r == m[k] }", "m.get_or(k, 0)"),
        (
            "ensures |r| { r == 9 }",
            "m.set(k, 7); m.remove(k); m.get_or(k, 9)",
        ),
        (
            "ensures |r| { r == 9 }",
            "m.set(k, 7); m.clear(); m.get_or(k, 9)",
        ),
        (
            "ensures |r| { r == 9 }",
            "let n = new Map<u64, u64> {}; n.get_or(k, 9)",
        ),
        (
            "requires { k != j, !m.has(k) } ensures |r| { r == 9 }",
            "m.set(j, 7); m.get_or(k, 9)",
        ),
        (
            "ensures |r| { r == 1 }",
            "if m.has(k) { return 1; } m.get_or(k, 1)",
        ),
        (
            "ensures |r| { r == 3 }",
            "let mut i = 0; while i < 5 invariant { m.get_or(k, 3) == 3 } { m.set(k, 3); i += 1; } m.get_or(k, 3)",
        ),
    ] {
        // The invariant of the loop needs to hold before it.
        let contract = if body.contains("while") {
            format!("requires {{ !m.has(k) }} {contract}")
        } else {
            contract.to_string()
        };
        assert_eq!(status(U64, &contract, body), "PROVEN", "{contract} {body}");
    }
}

#[test]
fn a_wrong_contract_about_a_default_is_not_proven() {
    for (contract, body) in [
        ("ensures |r| { r == 9 }", "m.set(k, 7); m.get_or(k, 9)"),
        ("ensures |r| { r == 9 }", "m.get_or(k, 9)"),
        (
            "requires { m.has(k) } ensures |r| { r == 9 }",
            "m.get_or(k, 9)",
        ),
        ("ensures |r| { r == m[k] }", "m.get_or(k, 9)"),
        ("ensures |r| { r == m[k] }", "m.get_or(k, 0)"),
        (
            "ensures |r| { r == 7 }",
            "m.set(k, 7); m.remove(k); m.get_or(k, 9)",
        ),
        (
            "ensures |r| { r == 7 }",
            "m.set(k, 7); m.clear(); m.get_or(k, 9)",
        ),
        // The two keys can be the same.
        (
            "requires { !m.has(k) } ensures |r| { r == 9 }",
            "m.set(j, 7); m.get_or(k, 9)",
        ),
        (
            "requires { m.has(k) } ensures |r| { r == 0 }",
            "m.remove(j); m.get_or(k, 0)",
        ),
        // A lookup does not store the default.
        ("ensures |r| { r == 9 }", "m.get_or(k, 9); m.get_or(k, 8)"),
        // The loop can change the entry.
        (
            "requires { !m.has(k) } ensures |r| { r == 9 }",
            "let mut i = 0; while i < 5 invariant { i <= 5 } { m.set(k, 3); i += 1; } m.get_or(k, 9)",
        ),
    ] {
        assert_ne!(status(U64, contract, body), "PROVEN", "{contract} {body}");
    }
}

#[test]
fn a_lookup_with_a_default_follows_other_types() {
    for (params, body) in [
        (
            "mut m: Map<str, u64>, k: str",
            "m.set(k, 7); m.get_or(k, 9)",
        ),
        (
            "mut m: Map<u64, i64>, k: u64",
            "m.set(k, -7); if m.get_or(k, 9) == -7 && m.get_or(k, -1) < 0 { 7 } else { 0 }",
        ),
        (
            "m: Map<u64, i64>, k: u64",
            "if m.has(k) { 7 } else if m.get_or(k, -1) < 0 { 7 } else { 0 }",
        ),
        (
            "m: Map<u64, str>, k: u64",
            "if m.has(k) { 7 } else if m.get_or(k, \"a\") == \"a\" { 7 } else { 0 }",
        ),
        (
            "m: Map<u64, bool>, k: u64",
            "if m.has(k) { 7 } else if m.get_or(k, true) { 7 } else { 0 }",
        ),
    ] {
        let wrong = body.replace("get_or(k, \"a\") == \"a\"", "get_or(k, \"a\") == \"b\"");
        let wrong = wrong
            .replace("< 0", "> 0")
            .replace("get_or(k, true)", "get_or(k, false)");
        let holds = "ensures |r| { r == 7 }";
        assert_eq!(status(params, holds, body), "PROVEN", "{params} {body}");
        if wrong != body {
            assert_ne!(status(params, holds, &wrong), "PROVEN", "{params} {wrong}");
        }
    }
}
