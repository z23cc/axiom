use crate::support;

#[test]
fn type_names_are_rejected_at_the_declaration() {
    for (item, name) in [
        (
            "struct P<u64>{x:u64}\nfn main()->u64{new P<bool>{x:7}.x}",
            "u64",
        ),
        ("struct bool { x: u64 }", "bool"),
        ("enum Vec { Empty }", "Vec"),
        ("type Map = u64;", "Map"),
        ("fn id<str>(x: str) -> str { x }", "str"),
        ("enum E<Vec> { Empty }", "Vec"),
        ("struct Pair<T, T> { x: T }", "T"),
        ("fn id<T, T>(x: T) -> T { x }", "T"),
    ] {
        let source = format!("module m\n{item}");
        let (out, _) = support::cli(&source, &["check", "--json"], 1);
        let report: serde_json::Value = serde_json::from_str(&out).unwrap();
        let error = &report["tier0_diagnostics"][0];
        assert_eq!(error["code"], "PARSE_ERROR", "{source}\n{report}");
        assert_eq!(error["line"], 2, "{source}\n{report}");
        assert!(
            error["message"].as_str().unwrap().contains(name),
            "{source}\n{report}"
        );
    }
}

#[test]
fn independent_generics_can_reuse_a_parameter_and_take_builtin_types() {
    support::cli(
        "module m
         struct P<T> { x: T }
         fn id<T>(x: T) -> T { x }
         fn main() -> u64 { id(new P<u64> { x: 7 }.x) }",
        &["check"],
        0,
    );
}

#[test]
fn built_in_type_names_are_rejected_at_the_binding() {
    use axiom::parser::parse_module;

    for item in [
        "struct NAME { x: u64 }",
        "enum NAME { Ready }",
        "typestate NAME { Ready }",
        "table NAME { id: Key<NAME>, x: u64 }",
        "trait NAME { fn get(self) -> u64; }",
        "type NAME = u64;",
        "fn id<NAME>(x: NAME) -> NAME { x }",
        "impl<NAME> P<NAME> {}",
        "struct P<NAME> { x: NAME }",
        "enum E<NAME> { Ready { x: NAME } }",
        "typestate S<NAME> { Ready { x: NAME } }",
    ] {
        let col = item.find("NAME").unwrap() + 1;
        let source = format!("module m\n{item}");
        parse_module(&source.replace("NAME", "Example")).expect(item);
        for name in [
            "i64", "u64", "f64", "bool", "str", "unit", "Vec", "Map", "Channel", "Key", "Tainted",
            "Secret",
        ] {
            let input = source.replace("NAME", name);
            let error = parse_module(&input).expect_err(&input);
            assert_eq!(
                (error.span.line, error.span.col),
                (2, col),
                "{input}\n{error:?}"
            );
            assert!(
                error.message.contains("built-in type") && error.message.contains(name),
                "{input}\n{error:?}"
            );
        }
    }
}
