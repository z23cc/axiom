use axiom::{check::check_module, parser::parse_module};

#[test]
fn impl_methods_cannot_shadow_builtins_or_variants() {
    for (name, items) in [
        (
            "len",
            "impl Vec<u64>{fn len(self)->u64{9}}fn main()->u64{[1].len()}",
        ),
        ("has", "impl Map<u64,u64>{fn has(self,k:u64)->bool{true}}"),
        ("A", "enum E{A,B} impl E{fn A()->E{E.B}}"),
        ("sum", "impl<T> Vec<T>{fn sum(self)->u64{9}}"),
    ] {
        let module = parse_module(&format!("module m\n{items}")).unwrap();
        let result = check_module(&module);
        assert!(
            result.diagnostics.iter().any(|d| {
                d.severity == "ERROR"
                    && d.code == "DUPLICATE_METHOD"
                    && d.message.contains(&format!("'{name}'"))
            }),
            "{items}\n{:?}",
            result.diagnostics
        );
    }
}

#[test]
fn a_builtin_module_reports_its_reserved_name_once() {
    let module = parse_module("module m\nimpl Vec<u64>{fn new()->u64{9}}").unwrap();
    let result = check_module(&module);
    let errors: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|d| d.severity == "ERROR")
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "RESERVED_SYMBOL");
    assert_eq!(errors[0].symbol, "Vec");
    assert!(errors[0].message.contains("Vec.new"));
}

#[test]
fn unrelated_impl_methods_remain_legal() {
    let module = parse_module(
        "module m
         impl Vec<u64> { fn count_items(self) -> u64 { self.len() } }
         impl Map<u64,u64> { fn has_zero(self) -> bool { self.has(0) } }
         enum E { A, B }
         impl E { fn len(self) -> u64 { 9 } }
         fn main() -> u64 { let e = E.A; e.len() }",
    )
    .unwrap();
    let result = check_module(&module);
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
}
