use axiom::fmt::{format_module, same_program};
use axiom::parser::parse_module;

#[test]
fn a_tail_in_any_if_branch_makes_a_following_minus_ambiguous() {
    for head in [
        "if true {7} else {2;}",
        "if true {7;} else {2}",
        "if true {7} else if false {4;} else {2;}",
        "if true {7;} else if false {4} else {2;}",
        "if true {7;} else if false {4;} else {2}",
        "if true {7;} else if false {4}",
    ] {
        let src = format!("module m\nfn f() -> i64 {{ {head} -3 }}");
        let err = parse_module(&src).expect_err(&src);
        assert_eq!(&src[err.span.start..err.span.end], "-", "{src}");
        assert!(
            err.message
                .contains("put the `if` in parentheses, or a `;` after it"),
            "{src}\n{err:?}"
        );
    }
}

#[test]
fn unambiguous_if_boundaries_survive_printing() {
    for body in [
        "if true {7;} else {2;} -3",
        "if true {7;} else if false {4;} else {2;} -3",
        "if true {7} else {2;}; -3",
        "if true {7;} else if false {4} else {2;}; -3",
        "(if true {7} else {2;}) -3",
        "(if true {7} else {2;})",
    ] {
        let src = format!("module m\nfn f() -> i64 {{ {body} }}");
        let tree = parse_module(&src).expect(&src);
        let printed = format_module(&tree);
        let reparsed = parse_module(&printed).expect(&printed);
        assert!(same_program(&tree, &reparsed), "{src}\n{printed}");
    }
}
