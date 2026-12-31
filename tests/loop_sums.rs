//! The compiler puts a formula in the place of a loop that adds up a polynomial. The variables have the
//! same values as after the loop, and the formula overflows only if the sum does.
#[path = "support/engines.rs"]
mod engines;
mod support;
use axiom::parser::parse_module;
use engines::{runs, ENGINES};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

/// The loops of a program that become formulas.
fn formulas(source: &str) -> usize {
    let mut module = parse_module(source).unwrap();
    axiom::egraph::optimize_module_for_codegen(&mut module).closed_form_loops_synthesized
}

/// In one program, checks that a function `f(n: u64) -> u64` with each body returns the value.
fn all_give(fns: &str, cases: &[(&str, u64, u64)]) {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (body, ..))| format!("fn case_{nth}(n: u64) -> u64 {{ {body} }}\n"))
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, n, value))| {
            format!("if case_{nth}({n}) != {value} {{ return {nth}000; }}\n")
        })
        .collect();
    let source = format!("module m\n{fns}\n{bodies}fn main() -> u64 {{ {checks} 7 }}");
    runs(&source, ENGINES, "7");
    runs(&source, &[LLVM], "7");
}

/// Each polynomial, with each step, before or after the step, and with `<` and `<=`.
#[test]
fn a_loop_adds_the_values_that_its_variable_has_there() {
    type Term = (&'static str, fn(u64) -> u64, bool);
    let terms: [Term; 7] = [
        ("3", |_| 3, true),
        ("i", |i| i, true),
        ("4 * i + 1", |i| 4 * i + 1, true),
        ("i * i", |i| i * i, false),
        ("(i + 1) * (i + 2)", |i| (i + 1) * (i + 2), false),
        ("i * i * i", |i| i * i * i, false),
        ("2 * i * i * i + 5 * i", |i| 2 * i * i * i + 5 * i, false),
    ];
    let (mut fns, mut checks, mut expected) = (String::new(), String::new(), 0);
    for (text, term, is_line) in terms {
        for step in [1, 2, 5] {
            for (cond, inclusive) in [("<", false), ("<=", true)] {
                for step_first in [false, true] {
                    let (add, inc) = (format!("sum += {text};"), format!("i += {step};"));
                    let body = if step_first { inc + &add } else { add + &inc };
                    let nth = fns.lines().count();
                    fns += &format!(
                        "fn f{nth}(n: u64) -> u64 {{ let mut i = 0; let mut sum = 9; while i {cond} n {{ {body} }} sum * 100 + i }}\n"
                    );
                    let mut hash = 0;
                    for n in 0..12 {
                        let (mut i, mut sum) = (0, 9);
                        while i < n || (inclusive && i == n) {
                            i += if step_first { step } else { 0 };
                            sum += term(i);
                            i += if step_first { 0 } else { step };
                        }
                        hash = (hash * 31 + sum * 100 + i) % 1_000_003;
                    }
                    checks += &format!(
                        "h = 0; for n in 0..12 {{ h = (h * 31 + f{nth}(n)) % 1000003; }} if h != {hash} {{ return {nth}000; }}\n"
                    );
                    expected += usize::from(step == 1 || is_line);
                }
            }
        }
    }
    let source = format!("module m\n{fns}fn main() -> u64 {{ let mut h: u64 = 0;\n{checks} 7 }}\n");
    assert_eq!(formulas(&source), expected);
    // These are too many steps for the interpreter.
    runs(&source, &ENGINES[1..], "7");
    runs(&source, &[LLVM], "7");
}

#[test]
fn a_loop_that_does_not_start_at_zero_adds_only_its_own_values() {
    let up = "fn up(mut x: u64) { x = 5; }";
    all_give(
        up,
        &[
            (
                "let mut i = 0; let mut s = 0; while i < 5 { i += 1; } while i < n { s += i; i += 1; } s",
                10,
                35,
            ),
            (
                "let mut i = 0; let mut s = 0; while i < 5 { s += i; i += 1; } while i < n { s += i; i += 1; } s",
                10,
                45,
            ),
            (
                "let mut i = 0; let mut s = 0; if n > 3 { i = 5; } while i < n { s += i; i += 1; } s",
                10,
                35,
            ),
            (
                "let mut i = 0; let mut s = 0; up(mut i); while i < n { s += i; i += 1; } s",
                10,
                35,
            ),
            (
                "let mut i = 0; let mut s = 0; for k in 0..2 { while i < n { s += i; i += 1; } } s",
                10,
                45,
            ),
            // It does start at zero again.
            (
                "let mut i = 0; let mut s = 0; while i < 5 { s += i; i += 1; } i = 0; while i < n { s += i; i += 1; } s",
                10,
                55,
            ),
            (
                "let mut i = 9; let mut s = i; let mut i = 0; while i < n { s += i; i += 1; } s",
                10,
                54,
            ),
        ],
    );
}

#[test]
fn a_limit_that_the_loop_changes_is_read_in_each_round() {
    all_give(
        "fn left(s: u64) -> u64 { 20 - s }",
        &[
            (
                "let mut i = 0; let mut s = 0; while i < left(s) { s += 1; i += 1; } s + n",
                0,
                10,
            ),
            (
                "let v = [1, 2, 3, 3, 3]; let mut i = 0; let mut s = 0; while i < v.get(s) { s += 1; i += 1; } s + n",
                0,
                3,
            ),
            (
                "let mut i = 0; let mut s = n; while i < s % 7 { s += 1; i += 1; } s",
                2,
                7,
            ),
        ],
    );
}

#[test]
fn a_loop_does_everything_that_is_in_it() {
    all_give(
        "",
        &[
            (
                "let k = 3; let mut i = 0; let mut s = 0; let mut o = 0; while i < n { let mut j = 0; if k > 0 { s += 5; o = o + 1; } i += 1; } s * 100 + o",
                10,
                5010,
            ),
            (
                "let mut i = 0; let mut s = 0; let mut o = 0; while i < n { let mut j = 0; if i > 0 { s += i; o = i; } i += 1; } s * 100 + o",
                10,
                4509,
            ),
            (
                "let mut i = 0; let mut s = 0; let mut o = 0; while i < n { let mut j = 0; while j < i { s += j; j += 1; } i += 1; o += j; } s * 1000 + o",
                10,
                120_045,
            ),
            (
                "let mut i = 0; let mut s = 0; while i < n { let mut j = 0; while j < i { j += 1; s += j; } i += 1; } s",
                10,
                165,
            ),
            (
                "let mut i = 0; let mut s = 0; while i < n { let mut j = 0; while j < 4 { s += j; j += 1; } i += 1; } s * 100 + i",
                10,
                6010,
            ),
        ],
    );
}

fn stops(source: &str) {
    let engines = ENGINES[1..].iter().map(|args| (*args, 1));
    for (args, exit) in engines.chain([(LLVM, 101)]) {
        let (out, err) = cli(source, args, exit);
        assert!(
            format!("{out}{err}").contains("overflow"),
            "{args:?}: {source}\n{out}{err}"
        );
    }
}

/// The sums are the largest ones that a `u64` can hold. No engine gets there without a formula.
#[test]
fn a_formula_overflows_only_if_the_sum_does() {
    let choose = |m: u128, k: u128| (0..k).fold(1, |c, i| c * (m - i) / (i + 1));
    type Sum<'a> = (&'a str, u128, &'a dyn Fn(u128) -> u128);
    let sums: [Sum; 6] = [
        ("for i in 0..n { s += i; }", 6_074_001_000, &|n| {
            choose(n, 2)
        }),
        ("for i in 0..n { s += i * i; }", 3_810_778, &|n| {
            (n - 1) * n * (2 * n - 1) / 6
        }),
        ("for i in 0..n { s += i * i * i; }", 92_682, &|n| {
            choose(n, 2).pow(2)
        }),
        (
            "let mut i = 0; while i < n { i += 1; s += i; }",
            6_074_000_999,
            &|n| choose(n + 1, 2),
        ),
        (
            "let mut i = 0; while i < n { s += i; i += 2; }",
            8_589_934_592,
            &|n| 2 * choose(n.div_ceil(2), 2),
        ),
        (
            "let mut i = 0; while i < n { let mut j = 0; while j < i { s += j; j += 1; } i += 1; }",
            4_801_280,
            &|n| choose(n, 3),
        ),
    ];
    for (body, n, sum) in sums {
        let program = |n: u128| {
            format!(
                "module m\nfn f(n: u64) -> u64 {{ let mut s = 0; {body} s }}\nfn main() -> u64 {{ f({n}) }}"
            )
        };
        let last = u128::from(u64::MAX);
        assert!(sum(n) <= last && sum(n + 1) > last, "{body}: {}", sum(n));
        let value = sum(n).to_string();
        runs(&program(n), &ENGINES[1..], &value);
        runs(&program(n), &[LLVM], &value);
        stops(&program(n + 1));
    }
}
