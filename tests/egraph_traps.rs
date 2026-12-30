use axiom::egraph::{optimize_expr_egraph, optimize_module_for_codegen};
use axiom::parser::{parse_expr_str, parse_module};
use axiom::runtime::{Interpreter, RuntimeFault, Value};

#[test]
fn unsafe_rewrites_never_erase_checked_arithmetic() {
    for expr in [
        "18446744073709551615 + 1",
        "(18446744073709551615 + 1) * 0",
        "9223372036854775808 * 2",
        "x * 2",
        "(x + 1) - 1",
        "(x + 1) * 0",
        "(x - 1) & 0",
        "(x / y) % 1",
        "(x / 0) - (x / 0)",
        "(x % y) ^ (x % y)",
        "(k * a) + (k * b)",
    ] {
        let e = parse_expr_str(expr).unwrap();
        assert!(optimize_expr_egraph(&e).is_none(), "{expr}");
    }
}

#[test]
fn optimized_ast_preserves_success_and_first_fault() {
    let source = r#"module traps
fn constant() -> u64 { 18446744073709551615 + 1 }
fn loop_constant() -> u64 {
    let mut sum: u64 = 0;
    for i in 0..1 { sum += 18446744073709551615 + 1; }
    sum
}
fn checked(x: u64) -> u64 { (x + 1) - 1 }
fn doubled(x: u64) -> u64 { x * 2 }
fn erased(x: u64) -> u64 { let dead = x + 1; 42 }
fn signed(x: i64) -> i64 { let dead = x * 2; 42 }
fn divided(x: u64) -> u64 { (1 / x) * 0 }
fn first(x: u64) -> u64 { (x - 1) + (1 / x) }
fn factor(k: u64, a: u64, b: u64) -> u64 { (k * a) + (k * b) }
fn wrapped(x: u64) -> u64 { (x +% 1) -% 1 }
"#;
    let mut module = parse_module(source).unwrap();
    optimize_module_for_codegen(&mut module);
    let mut i = Interpreter::new(&module, 1);
    assert!(matches!(
        i.call_fn("constant", &mut []),
        Err(RuntimeFault::Overflow(_))
    ));
    assert!(matches!(
        i.call_fn("loop_constant", &mut []),
        Err(RuntimeFault::Overflow(_))
    ));
    for f in ["checked", "doubled", "erased"] {
        assert!(
            matches!(
                i.call_fn(f, &mut [Value::U64(u64::MAX)]),
                Err(RuntimeFault::Overflow(_))
            ),
            "{f}"
        );
    }
    assert!(matches!(
        i.call_fn("signed", &mut [Value::I64(i64::MAX)]),
        Err(RuntimeFault::Overflow(_))
    ));
    assert!(matches!(
        i.call_fn("divided", &mut [Value::U64(0)]),
        Err(RuntimeFault::DivByZero(_))
    ));
    assert!(matches!(
        i.call_fn("first", &mut [Value::U64(0)]),
        Err(RuntimeFault::Underflow(_))
    ));
    assert_eq!(
        i.call_fn(
            "factor",
            &mut [Value::U64(0), Value::U64(u64::MAX), Value::U64(1)]
        )
        .unwrap(),
        Value::U64(0)
    );
    assert_eq!(
        i.call_fn("wrapped", &mut [Value::U64(u64::MAX)]).unwrap(),
        Value::U64(u64::MAX)
    );
}

#[test]
fn bounded_strength_reduction_and_safe_identities_still_apply() {
    for (source, token) in [
        ("(x & 255) * 8", "<<"),
        ("x / 4", ">>"),
        ("x % 16", "&"),
        ("((x + 1) / 2) * 1", ">>"),
        ("(2 * a) + (2 * b)", "+"),
        ("18446744073709551614 + 1", "18446744073709551615"),
    ] {
        let e = parse_expr_str(source).unwrap();
        let (after, old_cost, cost) =
            optimize_expr_egraph(&e).unwrap_or_else(|| panic!("{source}"));
        assert!(cost < old_cost);
        assert!(axiom::fmt::format_expr(&after).contains(token), "{source}");
    }
}

#[test]
fn unsupported_parents_still_optimize_only_unsigned_children() {
    let mut module = parse_module(
        "module children
        fn wrapped(x: u64, y: u64) -> u64 { (x / 4) +% y }
        fn mixed(x: u64, y: i64) -> i64 { (x / 4) + ((y + 1) / 4) }",
    )
    .unwrap();
    let stats = optimize_module_for_codegen(&mut module);
    let formatted = axiom::fmt::format_module(&module);
    assert_eq!(stats.exprs_optimized, 2, "{formatted}");
    assert_eq!(formatted.matches(">>").count(), 2, "{formatted}");

    let mut i = Interpreter::new(&module, 1);
    assert_eq!(
        i.call_fn("wrapped", &mut [Value::U64(4), Value::U64(u64::MAX)])
            .unwrap(),
        Value::U64(0)
    );
    // Signed -7 / 4 truncates toward zero, unlike an arithmetic right shift.
    assert_eq!(
        i.call_fn("mixed", &mut [Value::U64(12), Value::I64(-8)])
            .unwrap(),
        Value::I64(2)
    );
    assert!(matches!(
        i.call_fn("mixed", &mut [Value::U64(12), Value::I64(i64::MAX)]),
        Err(RuntimeFault::Overflow(_))
    ));
}

#[test]
fn saturation_budget_skips_large_roots_but_visits_their_children() {
    // Binary trees have odd size. A unary minus adds one node at the 24-node boundary.
    let child = format!("(x{}) / 4", " >> 1".repeat(9)); // 21 nodes
    let inside = format!("({child}) >> 1"); // 23
    let boundary = format!("(-y) + ({child})"); // 24
    let over = format!("({inside}) >> 1"); // 25
    let (best, before, after) = optimize_expr_egraph(&parse_expr_str(&inside).unwrap()).unwrap();
    assert!(after < before);
    assert!(optimize_expr_egraph(&best).is_none());
    assert!(optimize_expr_egraph(&parse_expr_str(&over).unwrap()).is_none());

    let mut module = parse_module(&format!(
        "module budget
        fn boundary(x: u64, y: i64) -> i64 {{ {boundary} }}
        fn over(x: u64) -> u64 {{ {over} }}"
    ))
    .unwrap();
    let stats = optimize_module_for_codegen(&mut module);
    assert_eq!(stats.exprs_optimized, 2);
    let mut i = Interpreter::new(&module, 1);
    assert_eq!(
        i.call_fn("boundary", &mut [Value::U64(6144), Value::I64(1)])
            .unwrap(),
        Value::I64(2)
    );
    assert_eq!(
        i.call_fn("over", &mut [Value::U64(u64::MAX)]).unwrap(),
        Value::U64(u64::MAX >> 13)
    );
}

#[test]
fn synthesized_matrix_does_not_evaluate_unused_powers_or_skip_modulo_zero() {
    let mut module = parse_module(
        r#"module fib_traps
fn fib(n: u64) -> u64 {
    if n < 2 { return n; }
    fib(n - 1) + fib(n - 2)
}
fn fib_mod(n: u64, m: u64) -> u64 {
    if n < 2 { return n % m; }
    (fib_mod(n - 1, m) + fib_mod(n - 2, m)) % m
}
"#,
    )
    .unwrap();
    assert_eq!(
        optimize_module_for_codegen(&mut module).matrix_fast_pow_synthesized,
        2
    );
    let mut i = Interpreter::new(&module, 1);
    assert_eq!(
        i.call_fn("fib", &mut [Value::U64(93)]).unwrap(),
        Value::U64(12200160415121876738)
    );
    assert!(matches!(
        i.call_fn("fib", &mut [Value::U64(94)]),
        Err(RuntimeFault::Overflow(_))
    ));
    assert!(matches!(
        i.call_fn("fib_mod", &mut [Value::U64(3), Value::U64(0)]),
        Err(RuntimeFault::DivByZero(_))
    ));
}
