use axiom::ast::Item;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};

#[test]
fn scalar_specialization_matches_general_ast_including_spans() {
    let source = r#"module scalar
fn allowed(x: u64) -> bool { x == 0 || (x < 10 && 12 / x >= 2) }
fn score(x: u64) -> u64 {
    let mut result: u64 = 0;
    if allowed(x) {
        let x = x + 1;
        result = x;
    } else {
        return 99;
    }
    match x { 0 => result, 2 => result + x, _ => result * 2 }
}
"#;
    // Appending a non-function item forces general specialization without shifting any spans.
    let mut general = parse_module(&format!(
        r#"{source}test "unrelated" {{ assert_eq(1, 1); }}"#
    ))
    .unwrap();
    let mut scalar = parse_module(source).unwrap();
    specialize_module(&mut general);
    specialize_module(&mut scalar);
    assert!(matches!(general.items.pop(), Some(Item::Test(_))));
    assert_eq!(scalar.items, general.items);

    let mut interpreter = Interpreter::new(&scalar, 1);
    for (x, expected) in [(0, 1), (2, 5), (4, 10), (8, 99), (10, 99)] {
        assert_eq!(
            interpreter.call_fn("score", &mut [Value::U64(x)]).unwrap(),
            Value::U64(expected),
            "score({x})"
        );
    }
}

#[test]
fn comptime_in_a_branch_call_argument_still_folds() {
    let mut module = parse_module(
        "module nested
        fn increment(x: u64) -> u64 { x + 1 }
        fn choose(enabled: bool) -> u64 {
            if enabled { increment(comptime(6 * 7)) } else { 0 }
        }",
    )
    .unwrap();
    let stats = specialize_module(&mut module);
    assert_eq!(stats.comptime_exprs_folded, 1);
    assert!(!axiom::fmt::format_module(&module).contains("comptime("));
    assert_eq!(
        Interpreter::new(&module, 1)
            .call_fn("choose", &mut [Value::Bool(true)])
            .unwrap(),
        Value::U64(43)
    );
}

#[test]
fn comptime_folds_in_fields_methods_closures_and_loops() {
    let mut module = parse_module(
        "module places
        struct P { x: u64 }
        enum O { A { x: u64 }, B }
        fn twice(n: u64) -> u64 { n * 2 }
        impl P { fn go(self) -> u64 { self.x + comptime(twice(1)) } }
        fn all() -> u64 {
            let p = new P { x: comptime(twice(5)) };
            let o = new O.A { x: comptime(twice(50)) };
            let f = |k| k + comptime(twice(500));
            let mut s = 0;
            for x in [1] { s += x * comptime(twice(5000)); }
            p.go() + match o { O.A as a => a.x, O.B => 0 } + f(0) + s
        }",
    )
    .unwrap();
    specialize_module(&mut module);
    let folded = axiom::fmt::format_module(&module);
    assert!(!folded.contains("comptime("), "{folded}");
    assert_eq!(
        Interpreter::new(&module, 1)
            .call_fn("all", &mut [])
            .unwrap(),
        Value::U64(11112)
    );
}
