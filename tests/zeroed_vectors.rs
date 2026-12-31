#[path = "support/engines.rs"]
mod engines;
mod support;

#[test]
fn zeroed_vectors_have_writable_elements_and_can_grow() {
    engines::agree_all(
        r#"fn words(n: u64) -> u64 {
            let mut v = Vec.zeroed(n);
            if v.len() != n { return 0; }
            for i in 0..n { if v[i] != 0 { return 0; } }
            v[n - 1] = 300;
            v.push(511);
            if v.len() != n + 1 || v[n - 1] != 300 || v[0] != 0 { return 0; }
            v[n]
        }

        fn bytes(n: u64) -> u64 {
            let mut v = Vec<u8>.zeroed(n);
            if v.len() != n { return 0; }
            for i in 0..n { if v[i] != 0 { return 0; } }
            v.set(n - 1, 300);
            v.push(511);
            if v.len() != n + 1 || v[n - 1] != 44 || v[0] != 0 { return 0; }
            v[n]
        }"#,
        "",
        &[
            ("words(3)", 511),
            ("bytes(9)", 255),
            (
                "let mut v = Vec.zeroed(0);
                 if v.len() != 0 { return 0; }
                 v.push(300); if v.len() != 1 { return 0; } v[0]",
                300,
            ),
            (
                "let mut v = Vec<u8>.zeroed(0);
                 if v.len() != 0 { return 0; }
                 v.push(300); if v.len() != 1 { return 0; } v[0]",
                44,
            ),
        ],
    );
}

#[test]
fn zeroed_checks_the_explicit_vector_element_type() {
    let source =
        |ty: &str| format!("module m\nfn main() -> u64 {{ let v = Vec<{ty}>.zeroed(3); v.len() }}");
    for ty in ["f32", "f64", "i64", "bool", "str"] {
        engines::no_check(&source(ty), "UNKNOWN_METHOD", "zeroed");
    }
    let module = axiom::parser::parse_module(&source("u64")).unwrap();
    let report = axiom::check::check_module(&module);
    assert!(!report.has_errors(), "{:?}", report.diagnostics);
}

#[test]
fn zeroed_bytes_are_independent_and_grow_from_empty() {
    engines::agree_all(
        "",
        "",
        &[(
            "let mut empty = Bytes.zeroed(0);
             if empty.len() != 0 { return 0; }
             empty.push(42);
             let mut a = Bytes.zeroed(9);
             let b = Bytes.zeroed(9);
             if a.len() != 9 || b.len() != 9 { return 0; }
             a.set(8, 7);
             for i in 0..9 { if b.get(i) != 0 { return 0; } }
             a.get(8) + empty.get(0)",
            49,
        )],
    );
}
