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
