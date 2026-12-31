//! A formula for a loop and a matrix power for a recurrence give the value and the fault of the
//! source for every type and range, not only where the numbers stay small.
#[path = "support/engines.rs"]
mod engines;
mod support;
use axiom::parser::parse_module;
use engines::{runs, ENGINES};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

/// `main` returns 7 if each of the calls gives its value.
fn program(items: &str, calls: &[(String, String)]) -> String {
    let checks: String = (calls.iter().enumerate())
        .map(|(nth, (call, value))| {
            format!("let got_{nth} = {call}; if got_{nth} != {value} {{ return {nth}000; }}\n")
        })
        .collect();
    format!("module m\n{items}\nfn main() -> u64 {{ {checks} 7 }}")
}

/// The loops that become formulas and the recurrences that become matrix powers.
fn rewritten(source: &str) -> (usize, usize) {
    let mut module = parse_module(source).unwrap();
    let stats = axiom::egraph::optimize_module_for_codegen(&mut module);
    let loops = stats.closed_form_loops_synthesized;
    (loops, stats.matrix_fast_pow_synthesized)
}

fn overflows(source: &str, engines: &[(&[&str], i32)]) {
    for (args, exit) in engines {
        let (out, err) = cli(source, args, *exit);
        assert!((out + &err).contains("overflow"), "{args:?}: {source}");
    }
}

/// Only the formula can get to these limits, so the expected values come from exact arithmetic.
#[test]
fn a_loop_with_a_step_counts_right_up_to_the_largest_limit() {
    const MAX: u128 = u64::MAX as u128;
    let (mut items, mut calls, mut stops) = (String::new(), Vec::new(), Vec::new());
    for step in [2, 3, 65_537, 1_000_000] {
        for (name, cond) in [("lt", "<"), ("le", "<=")] {
            let name = format!("{name}_{step}");
            items += &format!(
                "fn {name}(n: u64) -> u64 {{ let mut i = 0; let mut s = 5; while i {cond} n {{ s += 1; i += {step}; }} s % 1000003 * 3 + i % 3 }}\n"
            );
            let near = [step - 1, step, step + 1, 2 * step].map(|below| MAX - below);
            for n in [0, 1, step - 1, step, step + 1, MAX]
                .into_iter()
                .chain(near)
            {
                let limit = n + u128::from(cond == "<=");
                let rounds = limit.div_ceil(step);
                let (sum, end) = (5 + rounds, rounds * step);
                if end > MAX {
                    stops.push(format!("{name}({n})"));
                } else {
                    calls.push((
                        format!("{name}({n})"),
                        (sum % 1_000_003 * 3 + end % 3).to_string(),
                    ));
                }
            }
        }
    }
    let source = program(&items, &calls);
    assert_eq!(rewritten(&source).0, 8);
    runs(&source, &ENGINES[1..], "7");
    runs(&source, &[LLVM], "7");
    assert!(calls.len() > 50 && !stops.is_empty(), "{calls:?} {stops:?}");
    for call in stops.iter().step_by(3) {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {call} }}");
        overflows(&source, &[(LLVM, 101)]);
    }
}

#[test]
fn a_loop_over_signed_numbers_stays_a_loop() {
    const BIG: &str = "4611686018427387904";
    let min = "I64.MIN";
    let items = format!(
        "fn count(start: i64) -> i64 {{ let mut s: i64 = start; for i in 0..3 {{ s += {BIG}; }} s }}
         fn steps(start: i64) -> i64 {{ let mut s: i64 = start; let mut i = 0; while i < 5 {{ s += {BIG}; i += 2; }} s }}
         fn nested(start: i64) -> i64 {{ let mut s: i64 = start; let mut i = 0; while i < 3 {{ let mut j = 0; while j < 1 {{ s += {BIG}; j += 1; }} i += 1; }} s }}
         fn below(n: i64) -> u64 {{ let mut s = 0; let mut i: i64 = 0; while i < n {{ s += 2; i += 1; }} s }}
         fn shadow(n: u64) -> i64 {{ let s: u64 = 1; let mut r: i64 = 0; if s == 1 {{ let mut s: i64 = {min}; for i in 0..n {{ s += {BIG}; }} r = s; }} r }}"
    );
    let calls = [
        (format!("count({min})"), BIG),
        (format!("steps({min})"), BIG),
        (format!("nested({min})"), BIG),
        ("below(-4)".into(), "0"),
        ("below(6)".into(), "12"),
        ("shadow(3)".into(), BIG),
    ]
    .map(|(call, value)| (call, value.to_string()));
    let source = program(&items, &calls);
    assert_eq!(rewritten(&source).0, 0);
    runs(&source, ENGINES, "7");
    runs(&source, &[LLVM], "7");
    for call in ["count(0)", "steps(0)", "nested(0)"] {
        let source = format!("module m\n{items}\nfn main() -> i64 {{ {call} }}");
        overflows(&source, &[(&["run"], 1), (LLVM, 101)]);
    }
}

/// `f(n) = (a * f(n - 1) + b * f(n - 2) + c * f(n - 3)) % m` with exact numbers.
fn residue([a, b, c]: [i128; 3], n: usize, m: i128) -> i128 {
    let mut terms = vec![0, 1 % m];
    if c != 0 {
        terms.push(1 % m);
    }
    while terms.len() <= n {
        let at = |back| terms.get(terms.len() - back).copied().unwrap_or(0);
        let third = if c == 0 { 0 } else { c * at(3) };
        terms.push((a * at(1) + b * at(2) + third) % m);
    }
    terms[n]
}

#[test]
fn a_recurrence_takes_every_modulus() {
    let unsigned = [
        1,
        2,
        7,
        (1 << 30) + 1,
        1 << 31,
        (1 << 31) + 1,
        (1 << 32) + 1,
        1 << 62,
    ];
    let signed = [
        -(1 << 62),
        -7,
        -2,
        -1,
        1,
        2,
        7,
        1 << 30,
        (1 << 30) + 1,
        1 << 31,
        (1 << 32) + 1,
        1 << 61,
    ];
    let shapes = [
        ("fib", [1, 1, 0], "f(n - 1, m) + f(n - 2, m)"),
        ("pell", [2, 1, 0], "2 * f(n - 1, m) + f(n - 2, m)"),
        ("trib", [1, 1, 1], "f(n - 1, m) + f(n - 2, m) + f(n - 3, m)"),
    ];
    for (ty, moduli) in [("u64", &unsigned[..]), ("i64", &signed[..])] {
        let (mut items, mut calls) = (String::new(), Vec::new());
        for (name, factors, sum) in shapes {
            let sum = sum.replace("f(", &format!("{name}("));
            let third = if factors[2] == 0 {
                ""
            } else {
                "if n == 2 { return 1 % m; }"
            };
            items += &format!(
                "fn {name}(n: {ty}, m: {ty}) -> {ty} {{ if n < 2 {{ return n % m; }} {third} ({sum}) % m }}\n"
            );
            for m in moduli {
                for n in [1, 2, 3, 4, 9, 16] {
                    let value = residue(factors, n, *m).to_string();
                    calls.push((format!("{name}({n}, {m})"), value));
                }
            }
        }
        let source = program(&items, &calls);
        assert_eq!(rewritten(&source).1, 3);
        runs(&source, &ENGINES[1..], "7");
        runs(&source, &[LLVM], "7");
        // The power needs few steps where the recursion would not end.
        let source = program(
            &items,
            &[(
                format!("fib(90, {})", 1 << 30),
                residue([1, 1, 0], 90, 1 << 30).to_string(),
            )],
        );
        runs(&source, &ENGINES[1..], "7");
    }
}
