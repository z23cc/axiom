use super::*;

mod function_types;

#[test]
fn a_fixed_array_of_any_element_type_survives_printing() {
    for elem in [
        "T",
        "P",
        "u64",
        "Vec<u64>",
        "Map<str, u64>",
        "Boxed<T>",
        "(u64, T)",
        "[T; 3]",
    ] {
        let source = format!(
            "module arrays
             struct P {{ v: u64 }}
             struct Boxed<T> {{ v: T }}
             fn pick<T>(a: [{elem}; 2], i: u64) -> {elem} {{ let b: [{elem}; 2] = a; b[i] }}"
        );
        let module = parse_module(&source).unwrap();
        let printed = crate::fmt::format_module(&module);
        let reparsed = parse_module(&printed).unwrap();
        assert!(crate::fmt::same_program(&module, &reparsed), "{printed}");
    }
}

#[test]
fn vector_types_require_an_element_and_print_it_even_inside_generic_arguments() {
    let source = "fn bad(x: Map<u64, Vec>) {}";
    let error = parse_module(source).unwrap_err();
    assert_eq!(&source[error.span.start..error.span.end], "Vec");
    assert!(error.message.contains("Vec<u64>"));

    let module = parse_module(
        "module vectors
         fn f(v: Vec<u64>, x: Boxed<Vec<u64>>) -> Vec<Vec<u64>> {
             let a: Vec<i64> = Vec.new();
             let b = new Boxed<Vec<u64>>.Some { item: v };
             let c = match x { Boxed<Vec<u64>>.Empty => 1, _ => 0 };
             Vec<Vec<u64>>.new()
         }",
    )
    .unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected f");
    };
    assert_eq!(f.params[0].ty, TypeExpr::Named("Vec".into()));
    let printed = crate::fmt::format_module(&module);
    assert!(printed.contains("Vec<i64> = Vec.new()"), "{printed}");
    let reparsed = parse_module(&printed).unwrap();
    assert!(crate::fmt::same_program(&module, &reparsed));
}

#[test]
fn wrapping_operators_share_arithmetic_precedence_and_associativity() {
    let expr = parse_expr_str("(a - b) +% c *% d").unwrap();
    let Expr::Binary {
        op: BinOp::WrapAdd,
        lhs,
        rhs,
        ..
    } = expr
    else {
        panic!("expected wrapping addition at root, got {expr:?}");
    };
    assert!(matches!(*lhs, Expr::Binary { op: BinOp::Sub, .. }));
    assert!(matches!(
        *rhs,
        Expr::Binary {
            op: BinOp::WrapMul,
            ..
        }
    ));
}

#[test]
fn trailing_token_reports_its_own_source_location() {
    let error = parse_expr_str("1 + 2\n  unexpected").unwrap_err();
    assert_eq!((error.span.line, error.span.col), (2, 3));
    assert!(error.message.contains("trailing token"));
}

#[test]
fn contract_clauses_keep_their_result_binding() {
    let module = parse_module(
        "module contracts
        fn id(x: u64) -> u64 requires { x > 0 }
            ensures |answer| { answer == x, answer > 0 } { x }",
    )
    .unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    assert_eq!(f.requires.len(), 1);
    assert_eq!(f.ensures_bind.as_deref(), Some("answer"));
    assert_eq!(f.ensures.len(), 2);
    assert!(f.body.tail.is_some());
}

#[test]
fn struct_and_variant_field_shorthand_and_control_flow_disambiguation() {
    let module = parse_module(
        "module shorthand
        struct Command { id: u64, from: u64, amount: u64 }
        enum Boxed { Some { value: u64 }, None }
        fn build(id: u64, from: u64, amount: u64) -> Command {
            new Command { id, from, amount }
        }
        fn mixed(id: u64, amount: u64) -> Command {
            new Command { id, from: 0, amount }
        }
        fn wrap(value: u64) -> Boxed {
            new Boxed.Some { value }
        }
        fn branch(Flag: bool, x: u64) -> u64 {
            if Flag { x } else { 0 }
        }
        fn match_unit() -> u64 {
            match Boxed.None {
                Boxed.None => 1,
                Boxed.Some as v => v.value,
            }
        }
        fn for_over_struct_lit(k: u64) -> u64 {
            let mut a = 0;
            for x in new Command { id: k, from: 0, amount: 1 }.id..3 {
                a = a + x;
            }
            a
        }",
    )
    .unwrap();
    assert_eq!(module.items.len(), 8);
    let Item::Fn(build_fn) = &module.items[2] else {
        panic!("expected build fn")
    };
    let Some(Expr::StructLit { name, fields, .. }) = build_fn.body.tail.as_deref() else {
        panic!("expected StructLit tail")
    };
    assert_eq!(name, "Command");
    assert_eq!(fields.len(), 3);
    assert!(matches!(&fields[0], (k, Expr::Var(v, _)) if k == "id" && v == "id"));
    assert!(matches!(&fields[1], (k, Expr::Var(v, _)) if k == "from" && v == "from"));
    assert!(matches!(&fields[2], (k, Expr::Var(v, _)) if k == "amount" && v == "amount"));
}

#[test]
fn uppercase_and_lowercase_numeric_type_bounds() {
    assert!(matches!(
        parse_expr_str("U64.MAX").unwrap(),
        Expr::IntLit(v, _) if v == u64::MAX as i128
    ));
    assert!(matches!(
        parse_expr_str("U64.MIN").unwrap(),
        Expr::IntLit(0, _)
    ));
    assert!(matches!(
        parse_expr_str("I64.MAX").unwrap(),
        Expr::IntLit(v, _) if v == i64::MAX as i128
    ));
    assert!(matches!(
        parse_expr_str("I64.MIN").unwrap(),
        Expr::IntLit(v, _) if v == i64::MIN as i128
    ));
}
