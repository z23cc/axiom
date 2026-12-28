use super::*;

#[test]
fn wrapping_operators_share_arithmetic_precedence_and_associativity() {
    let expr = parse_expr_str("a - b +% c *% d").unwrap();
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
