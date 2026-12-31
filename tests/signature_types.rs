mod support;

fn rejects_unknown_type(items: &str) {
    let source = format!("module signatures\n{items}\nfn main() -> u64 {{ 0 }}");
    let (out, err) = support::cli(&source, &["check"], 2);
    let report = format!("{out}{err}");
    assert!(
        report.contains("[UNKNOWN_TYPE]") && report.contains("NoSuchRecord"),
        "{source}\n{report}"
    );
}

#[test]
fn check_rejects_unknown_parameter_of_uncalled_function() {
    rejects_unknown_type("fn f(x: NoSuchRecord) -> u64 { 1 }");
}

#[test]
fn check_rejects_unknown_return_type_of_uncalled_function() {
    rejects_unknown_type("fn f() -> NoSuchRecord { 1 }");
}

#[test]
fn check_rejects_unknown_nested_type_argument() {
    rejects_unknown_type(
        "struct Box<T> { value: T }
         fn f(x: Vec<Box<NoSuchRecord>>) -> u64 { 1 }",
    );
}

#[test]
fn check_accepts_declared_generic_signature_types() {
    support::cli(
        "module signatures
         struct Box<T> { value: T }
         fn identity<T>(x: Vec<Box<T>>) -> Vec<Box<T>> { x }
         fn main() -> u64 { 0 }",
        &["check"],
        0,
    );
}

#[test]
fn check_accepts_imported_standard_library_types() {
    support::cli(
        "module signatures
         import std_collections;
         fn size(s: U64Set) -> u64 { s.len() }
         fn main() -> u64 { 0 }",
        &["check"],
        0,
    );
}

#[test]
fn check_resolves_types_inside_callbacks_before_specialization() {
    rejects_unknown_type("fn f<T>(cb: fn(T) -> Option<NoSuchRecord>) -> u64 { 1 }");
    support::cli(
        "module signatures
         fn f<T>(cb: fn(T) -> Option<u8>) -> u64 { 1 }
         fn main() -> u64 { 0 }",
        &["check"],
        0,
    );
}

#[test]
fn pending_imports_do_not_hide_unknown_types_in_merged_workspaces() {
    let (out, err) = support::workspace(
        "module signatures
         import records;
         fn f(x: Vec<NoSuchRecord>) -> u64 { 1 }
         fn main() -> u64 { 0 }",
        &[(
            "records.ax",
            "module records\npub struct Record { id: u64 }",
        )],
        &["check"],
        2,
    );
    let report = format!("{out}{err}");
    assert!(
        report.contains("[UNKNOWN_TYPE]") && report.contains("NoSuchRecord"),
        "{report}"
    );
}

#[test]
fn pending_imports_of_standard_modules_are_resolved_in_single_files() {
    let report = axiom::acp::analyze_source(
        "module signatures
         import std_collections as collections;
         fn known(x: collections::U64Set) -> u64 { 1 }
         fn missing(x: NoSuchRecord) -> u64 { 1 }",
    )
    .unwrap();
    let errors = report.tier0.diagnostics;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "UNKNOWN_TYPE");
    assert!(errors[0].message.contains("NoSuchRecord"));
}
