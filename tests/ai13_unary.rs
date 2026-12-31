use axiom::fmt::{format_module, format_source, same_program};
use axiom::parser::parse_module;

fn source(expr: &str) -> String {
    format!("module m\nfn f(a: i64, x: i64) -> i64 {{ {expr} }}\n")
}

#[test]
fn bitwise_operators_require_grouped_negation_on_either_side() {
    for op in ["&", "|", "^", "<<", ">>"] {
        for expr in [format!("-x {op} 1"), format!("a {op} -x")] {
            let err = parse_module(&source(&expr)).expect_err(&expr);
            assert!(err.message.contains("parentheses"), "{expr}: {err:?}");
        }
    }
}

#[test]
fn grouped_negation_and_negative_literals_survive_formatting() {
    for expr in [
        "(-x) >> 1",
        "a & (-x)",
        "-(x >> 1)",
        "-(a & x)",
        "-8 >> 1",
        "a & -1",
        "-x + a",
        "a * -x",
    ] {
        let src = source(expr);
        let parsed = parse_module(&src).unwrap_or_else(|err| panic!("{expr}: {err:?}"));
        for text in [format_module(&parsed), format_source(&src).unwrap()] {
            let again = parse_module(&text).unwrap_or_else(|err| panic!("{text}: {err:?}"));
            assert!(same_program(&parsed, &again), "{expr} became {text}");
        }
    }
}
