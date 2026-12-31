use axiom::ast::{Item, TypeExpr};
use axiom::parser::parse_module;

#[test]
fn method_receivers_infer_their_type_and_reject_explicit_annotations() {
    let module = parse_module(
        "trait Draw { fn draw(self, x: u64); }
         impl Draw for Point { fn draw(self, x: u64) {} }",
    )
    .unwrap();
    let [Item::Trait(tr), Item::Impl(im)] = module.items.as_slice() else {
        panic!("expected trait and impl");
    };
    for (params, ty) in [
        (&tr.methods[0].params, "Self"),
        (&im.methods[0].params, "Point"),
    ] {
        assert_eq!(params[0].name, "self");
        assert_eq!(params[0].ty, TypeExpr::Named(ty.into()));
        assert_eq!(params[1].name, "x");
    }
    for source in [
        "trait Draw { fn draw(self: u64); }",
        "impl Draw for Point { fn draw(self: u64) {} }",
        "impl Point { fn draw(self: u64) {} }",
        "impl Point { fn draw(mut self: Point) {} }",
        "trait Draw { fn draw(take self: Self); }",
    ] {
        assert!(parse_module(source).is_err(), "accepted {source}");
    }
}

#[test]
fn refinement_names_cannot_shadow_primitive_types() {
    parse_module("type Bit = u64 where self < 2;").unwrap();
    for name in ["i64", "u64", "f64", "bool", "str", "unit"] {
        let source = format!("type {name} = u64 where self < 2;");
        let error = parse_module(&source).unwrap_err();
        assert_eq!(error.span.start, source.find(name).unwrap());
    }
}

#[test]
fn missing_module_names_cannot_consume_the_next_items_visibility() {
    for header in ["module", "pure module"] {
        for visibility in ["priv", "pub"] {
            let source = format!("{header}\n{visibility} fn f() {{}}");
            assert!(parse_module(&source).is_err(), "accepted {source}");
        }
    }
    let module = parse_module("module geometry\npriv fn f() {}\npub fn g() {}").unwrap();
    assert_eq!(module.name, "geometry");
    assert!(module.private_symbols.contains("f"));
    assert!(module.public_symbols.contains("g"));
}

#[test]
fn explicit_type_parameter_lists_must_declare_at_least_one_parameter() {
    for source in [
        "fn f<>() {}",
        "struct Point<> {}",
        "enum Color<> { Red }",
        "typestate Door<> { Open }",
        "impl<> Point {}",
    ] {
        assert!(parse_module(source).is_err(), "accepted {source}");
        parse_module(&source.replace("<>", "<T>")).unwrap();
        parse_module(&source.replace("<>", "")).unwrap();
    }
}
