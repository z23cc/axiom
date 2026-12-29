use axiom::egraph::optimize_module_for_codegen;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, RuntimeFault, Value};

#[test]
fn companion_modulus_is_checked_only_when_the_source_uses_it() {
    let mut module = parse_module(
        "module residues
         fn pell(n: u64, m: u64) -> u64 {
             if n < 2 { return n; }
             (2 * pell(n - 1, m) + pell(n - 2, m)) % m
         }
         fn trib(n: u64, m: u64) -> u64 {
             if n < 2 { return n % m; }
             if n == 2 { return 1 % m; }
             (trib(n - 1, m) + trib(n - 2, m) + trib(n - 3, m)) % m
         }",
    )
    .unwrap();
    assert_eq!(
        optimize_module_for_codegen(&mut module).matrix_fast_pow_synthesized,
        2
    );
    let mut interp = Interpreter::new(&module, 42);
    let mut run = |name, n, m| interp.call_fn(name, &mut [Value::U64(n), Value::U64(m)]);
    assert_eq!(run("pell", 1, 0).unwrap(), Value::U64(1));
    assert_eq!(run("pell", 2, 1).unwrap(), Value::U64(0));
    assert_eq!(run("pell", 10, 101).unwrap(), Value::U64(2378 % 101));
    assert_eq!(run("trib", 10, 101).unwrap(), Value::U64(149 % 101));
    for (name, n) in [("pell", 2), ("trib", 1), ("trib", 2), ("trib", 3)] {
        assert!(matches!(run(name, n, 0), Err(RuntimeFault::DivByZero(_))));
    }
}

#[test]
fn companion_powers_stop_at_the_first_overflow_of_the_source_recurrence() {
    let mut module = parse_module(
        "module powers
         fn pell(n: u64) -> u64 {
             if n < 2 { return n; }
             2 * pell(n - 1) + pell(n - 2)
         }
         fn weighted(n: u64) -> u64 {
             if n < 2 { return n; }
             weighted(n - 1) + 1000 * weighted(n - 2)
         }
         fn trib(n: u64) -> u64 {
             if n < 2 { return n; }
             if n == 2 { return 1; }
             trib(n - 1) + trib(n - 2) + trib(n - 3)
         }",
    )
    .unwrap();
    assert_eq!(
        optimize_module_for_codegen(&mut module).matrix_fast_pow_synthesized,
        3
    );
    for (name, coefficients) in [
        ("pell", &[2_u128, 1][..]),
        ("weighted", &[1, 1000][..]),
        ("trib", &[1, 1, 1][..]),
    ] {
        // Use a wider, linear recurrence as an independent reference. No
        // unrequested future term or intermediate matrix column may trap.
        let mut terms = vec![0_u128, 1];
        if coefficients.len() == 3 {
            terms.push(1);
        }
        for n in 0..=100 {
            if n == terms.len() {
                let next = terms
                    .iter()
                    .rev()
                    .zip(coefficients)
                    .map(|(x, c)| x * c)
                    .sum();
                terms.push(next);
            }
            let result = Interpreter::new(&module, 42).call_fn(name, &mut [Value::U64(n as u64)]);
            if let Ok(expected) = u64::try_from(terms[n]) {
                assert_eq!(result.unwrap(), Value::U64(expected), "{name}({n})");
            } else {
                assert!(
                    matches!(result, Err(RuntimeFault::Overflow(_))),
                    "{name}({n}) = {result:?}"
                );
                break;
            }
        }
        assert!(terms.last().unwrap() > &(u64::MAX as u128));
    }
}
