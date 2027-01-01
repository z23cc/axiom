use crate::engines;
use crate::support;

const TRACE: &str = r#"
struct R { id: u64 }
impl Drop for R { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn mk(n: u64) -> R uses { Console } { Console.print("make", n); new R { id: n } }
fn look(r: R) -> u64 uses { Console } { Console.print("use", r.id); r.id }
fn p(n: u64) -> u64 uses { Console } { Console.print("p", n); n }
struct H { a: u64, b: u64 }
"#;

const STATEMENT: &[&str] = &["make 1", "use 1", "p 7", "drop 1", "p 8"];

fn trace(program: &str, events: &[&str], result: u64) {
    let source = format!("{TRACE}{program}");
    for args in engines::ALL {
        let (out, _) = support::cli(&source, args, 0);
        let actual: Vec<_> = out
            .lines()
            .filter(|line| {
                ["make ", "use ", "p ", "drop "]
                    .iter()
                    .any(|s| line.starts_with(s))
            })
            .collect();
        assert_eq!(actual, events, "{args:?}: {program}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!(" {result}")),
            "{args:?}: {program}\n{out}"
        );
    }
}

#[test]
fn vector_temporaries_live_through_the_enclosing_call() {
    trace(
        "fn total(v: Vec<u64>, k: u64) -> u64 { v.len() + k }
         fn main() -> u64 uses { Console } {
             let x = total([look(mk(1)), p(7)], p(6)); p(8); x
         }",
        &["make 1", "use 1", "p 7", "p 6", "drop 1", "p 8"],
        8,
    );
}

#[test]
fn column_vector_temporaries_live_through_the_enclosing_call() {
    trace(
        "fn add(a: u64, b: u64) -> u64 { a + b }
         fn total(v: Vec<H>, k: u64) -> u64 { v.len() + k }
         fn main() -> u64 uses { Console } {
             let x = add(total([new H { a: look(mk(1)), b: 2 }], 0), p(7)); p(8); x
         }",
        STATEMENT,
        8,
    );
}

#[test]
fn pipeline_source_lives_through_the_enclosing_call() {
    trace(
        "fn add(a: u64, b: u64) -> u64 { a + b }
         fn main() -> u64 uses { Console } {
             let x = add([look(mk(1))].map(|x| x).sum(), p(7)); p(8); x
         }",
        STATEMENT,
        8,
    );
}

#[test]
fn value_if_drops_condition_temporaries_before_the_branch() {
    let branch = "if yes(look(mk(1))) { p(7) } else { p(6) }";
    let program = |body: &str| {
        format!(
            "fn yes(n: u64) -> bool {{ n > 0 }}
             fn add(a: u64, b: u64) -> u64 {{ a + b }}
             fn main() -> u64 uses {{ Console }} {{ {body} }}"
        )
    };
    for body in [
        format!("let x = {branch}; x"),
        branch.to_owned(),
        format!("return {branch};"),
        format!("if false {{ 0 }} else {branch}"),
        format!("match true {{ true => {branch}, false => 0 }}"),
    ] {
        trace(&program(&body), &["make 1", "use 1", "drop 1", "p 7"], 7);
    }
    trace(
        &program(&format!("add(look(mk(2)), {branch})")),
        &[
            "make 2", "use 2", "make 1", "use 1", "drop 1", "p 7", "drop 2",
        ],
        9,
    );
    trace(
        &program("if yes(look(mk(1))) && yes(look(mk(2))) { p(7) } else { p(6) }"),
        &[
            "make 1", "use 1", "make 2", "use 2", "drop 2", "drop 1", "p 7",
        ],
        7,
    );
}

#[test]
fn parallel_reduction_keeps_the_temporary_through_the_addition() {
    trace(
        "fn main() -> u64 uses { Console, Task } {
             let mut t = 0;
             par_for i in 0..1 reduce(+: t) { t = t + look(mk(1)) + p(7); }
             p(8); t
         }",
        STATEMENT,
        8,
    );
}

#[test]
fn signed_loop_bounds_are_one_statement_even_for_an_empty_range() {
    trace(
        "fn neg(n: u64) -> i64 { -2 }
         fn main() -> u64 uses { Console } {
             for i in neg(look(mk(1)))..neg(p(7)) { p(6); } p(8); 1
         }",
        STATEMENT,
        1,
    );
}

#[test]
fn tuple_and_vector_elements_share_a_statement() {
    trace(
        "fn main() -> u64 uses { Console } {
             let (a, b) = (look(mk(1)), p(7)); p(8);
             let v = [look(mk(1)), p(7)]; p(8);
             a + b + v.len()
         }",
        &STATEMENT.repeat(2),
        10,
    );
}

#[test]
fn vector_literals_in_a_tuple_share_the_tuple_drop_order() {
    trace(
        "fn main() -> u64 uses { Console } {
             let (a, b) = ([look(mk(1)), p(5)].get(0), [look(mk(2)), p(6)].get(1) + 1);
             p(9); a + b
         }",
        &[
            "make 1", "use 1", "p 5", "make 2", "use 2", "p 6", "drop 2", "drop 1", "p 9",
        ],
        8,
    );
    trace(
        "fn main() -> u64 uses { Console } {
             let (a, b, c) = (look(mk(1)), [6, p(5)].get(0), look(mk(6)));
             p(9); a + b + c
         }",
        &[
            "make 1", "use 1", "p 5", "make 6", "use 6", "drop 6", "drop 1", "p 9",
        ],
        13,
    );
}

#[test]
fn map_literal_temporaries_live_until_the_enclosing_statement_ends() {
    trace(
        "fn main() -> u64 uses { Console } {
             let m = new Map { 1: look(mk(3)), 2: p(5) };
             p(9); m.get(1) + m.get(2) - 8
         }",
        &["make 3", "use 3", "p 5", "drop 3", "p 9"],
        0,
    );
    trace(
        "fn add(m: Map<u64, u64>, n: u64) -> u64 { m.get(1) + m.get(2) + n }
         fn main() -> u64 uses { Console } {
             let x = add(new Map { 1: look(mk(3)), 2: p(5) }, p(7));
             p(9); x
         }",
        &["make 3", "use 3", "p 5", "p 7", "drop 3", "p 9"],
        15,
    );
}

#[test]
fn question_mark_keeps_the_temporary_on_success() {
    trace(
        "fn prod(n: u64) -> u64 fails { Bad } { if n == 0 { fail Bad; } n }
         fn main() -> u64 uses { Console } fails { Bad } {
             let v = [prod(look(mk(1)))?, p(7)]; p(8); v.len()
         }",
        STATEMENT,
        2,
    );
}

#[test]
fn index_temporaries_survive_the_right_hand_side() {
    trace(
        "table T { x: u64 }
         fn pick(k: Key<T>, n: u64) -> Key<T> { k }
         fn main() -> u64 uses { Console, T } {
             let mut v = [1, 2];
             v[look(mk(1))] = p(7); p(8);
             v[look(mk(1))] += p(7); p(8);
             let mut m = Map<u64, u64>.new();
             m[look(mk(1))] = p(7); p(8);
             let k = T.insert(5);
             T[pick(k, look(mk(1)))].x = p(7); p(8);
             v[1] + m.len() + T[k].x
         }",
        &STATEMENT.repeat(4),
        22,
    );
}

#[test]
fn column_writes_keep_temporaries_through_the_last_field() {
    trace(
        "fn main() -> u64 uses { Console } {
             let mut ps = [new H { a: look(mk(1)), b: p(7) }]; p(8);
             ps.push(new H { a: look(mk(1)), b: p(7) }); p(8);
             ps.set(0, new H { a: look(mk(1)), b: p(7) }); p(8);
             ps[1] = new H { a: look(mk(1)), b: p(7) }; p(8);
             ps[0].b + ps[1].b
         }",
        &STATEMENT.repeat(4),
        14,
    );
}

#[test]
fn column_assignment_evaluates_the_index_once_before_either_field() {
    engines::runs(
        "table Log { id: u64 }
         struct Pt { a: u64, b: u64 }
         fn next() -> u64 uses { Log } { Log.insert(1); Log.len() - 1 }
         fn main() -> u64 uses { Log } {
             let mut ps: Vec<Pt> = Vec.new();
             ps.push(new Pt { a: 7, b: 7 });
             ps.push(new Pt { a: 7, b: 7 });
             ps.push(new Pt { a: 7, b: 7 });
             ps[next()] = new Pt { a: next(), b: next() };
             ps.get(0).a * 100 + ps.get(1).a * 10 + ps.get(2).a
         }",
        engines::ALL,
        "177",
    );
}

const LOG: &str = "
table Log { id: u64 }
struct R { id: u64 }
impl Drop for R { fn drop(self) uses { Log } { Log.insert(self.id); } }
fn look(r: R) -> u64 { r.id }
";

fn proven(source: &str, expected: &str) {
    let (out, _) = support::cli(source, &["check"], 0);
    assert!(
        out.lines()
            .any(|s| s.contains(" f#") && s.contains("Proven")),
        "{out}"
    );
    engines::runs(source, engines::ALL, expected);
}

#[test]
fn proven_if_branch_observes_the_condition_drop() {
    proven(
        &format!(
            "{LOG}
         fn yes(n: u64) -> bool {{ n > 0 }}
         fn f() -> u64 uses {{ Log }} requires {{ Log.len() == 0 }} ensures |r| {{ r == 1 }} {{
             let x = if yes(look(new R {{ id: 1 }})) {{ Log.len() }} else {{ 0 }};
             x
         }}
         fn main() -> u64 uses {{ Log }} {{ f() }}"
        ),
        "1",
    );
}

#[test]
fn proven_vector_reads_the_log_before_drop() {
    proven(
        &format!(
            "{LOG}
        fn f(n: u64) -> u64 uses {{ Log }} ensures |r| {{ r == old(Log.len()) }}
        {{ let v = [look(new R {{ id: n }}), Log.len()]; v.get(1) }}
        fn main() -> u64 uses {{ Log }} {{ f(3) }}"
        ),
        "0",
    );
}

#[test]
fn proven_refined_fields_read_the_log_before_drop() {
    proven(
        &format!(
            "{LOG}
        type Small = u64 where self < 1000;
        struct Two {{ a: Small, b: Small }}
        fn f(n: u64) -> u64 uses {{ Log }}
          requires {{ n < 1000 && Log.len() < 1000 }}
          ensures |r| {{ r == old(Log.len()) }}
        {{ let p = new Two {{ a: look(new R {{ id: n }}), b: Log.len() }}; p.b }}
        fn main() -> u64 uses {{ Log }} {{ f(3) }}"
        ),
        "0",
    );
}

#[test]
fn contracts_cannot_run_effectful_drops() {
    engines::refused(
        &format!(
            "{LOG}
        fn f(n: u64) -> u64 uses {{ Log }}
          requires {{ n < 9 && look(new R {{ id: n }}) == n }}
        {{ Log.len() }}
        fn main() -> u64 uses {{ Log }} {{ f(0) }}"
        ),
        "CONTRACT_EFFECT",
    );
}

fn proof_fault(source: &str, fault: &str) {
    let (out, _) = support::cli(source, &["check", "--json"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let proof = &report["tier1_verifications"][0];
    assert_eq!(proof["status"], "PROOF_FAILED", "{out}");
    assert_eq!(proof["counterexample"]["fault"], fault, "{out}");
}

#[test]
fn random_range_requires_strictly_ordered_bounds() {
    proof_fault(
        "fn f() -> u64 uses { Rand } ensures |r| { r == 1 } { Rand.range(5, 5); 1 }
         fn main() -> u64 uses { Rand } { f() }",
        "empty_random_range",
    );
    proven(
        "fn f(lo: u64, hi: u64) -> u64 uses { Rand }
           requires { lo < hi } ensures |r| { r == 1 }
         { Rand.range(lo, hi); 1 }
         fn main() -> u64 uses { Rand } { f(5, 6) }",
        "1",
    );
}

#[test]
fn capacity_counts_the_enum_tag_and_payload() {
    // 2^59 elements fit in one word each, but 16 bytes each exceed isize::MAX.
    proof_fault(
        "enum Shape { Square { side: u64 }, Empty }
         fn f() -> u64 ensures |r| { r == 1 } {
             let v = Vec<Shape>.with_capacity(576460752303423488); 1
         }
         fn main() -> u64 { f() }",
        "capacity_overflow",
    );
}

#[test]
fn range_sum_requires_each_partial_sum_to_fit() {
    for bounds in [
        "18446744073709551613, 18446744073709551615",
        "-4294967296, 4294967297",
    ] {
        proof_fault(
            &format!(
                "fn f() -> u64 ensures |r| {{ r == 1 }} {{ Range.new({bounds}).sum(); 1 }}
                      fn main() -> u64 {{ f() }}"
            ),
            "overflow on range sum",
        );
    }
    proven(
        "fn f() -> u64 ensures |r| { r == 9 } { Range.new(2, 5).sum() }
         fn main() -> u64 { f() }",
        "9",
    );
}

#[test]
fn scalar_tuple_does_not_leave_markers_in_the_optimized_body() {
    let mut module =
        axiom::parser::parse_module("fn f(n: u64) -> u64 { let (a, b) = (n, 5); a + b }").unwrap();
    axiom::mono::specialize_module(&mut module);
    let lowered = axiom::fmt::format_module(&module);
    assert!(!lowered.contains("$statement"), "{lowered}");
}

#[test]
fn a_move_in_a_condition_disarms_the_outer_owner() {
    for test in [
        "pass(take r).id == 3",
        "r.me().id == 3",
        "1 == 2 || pass(take r).id == 3",
        "if pass(take r).id == 3 { true } else { false }",
    ] {
        trace(
            &format!(
                "fn pass(take r: R) -> R uses {{ Console }} {{ r }}
                impl R {{ fn me(take self) -> R uses {{ Console }} {{ self }} }}
                fn main() -> u64 uses {{ Console }} {{
                    let r = mk(3);
                    let result = if {test} {{ p(5) }} else {{ 6 }};
                    result
                }}"
            ),
            &["make 3", "drop 3", "p 5"],
            5,
        );
    }
    trace(
        "fn pass(take r: R) -> R uses { Console } { r }
         fn main() -> u64 uses { Console } {
             let r = mk(3);
             if 1 == 1 || pass(take r).id == 3 { p(5) } else { 6 }
         }",
        &["make 3", "p 5", "drop 3"],
        5,
    );
}

#[test]
fn a_moved_vector_field_is_not_released_again_after_the_if() {
    engines::runs(
        "struct P { v: Vec<u64>, n: u64 }
         fn pass(take p: P) -> P { p }
         fn main() -> u64 {
             let p = new P { v: [1], n: 2 };
             if pass(take p).n == 2 { 1 } else { 0 }
         }",
        engines::ALL,
        "1",
    );
}

#[test]
fn a_range_bound_keeps_the_left_side_of_and_through_the_right() {
    for (setup, left) in [("let r = mk(3);", "pass(take r)"), ("", "mk(3)")] {
        trace(
            &format!(
                "fn pass(take r: R) -> R uses {{ Console }} {{ r }}
                 fn turns(both: bool) -> u64 {{ if both {{ 2 }} else {{ 1 }} }}
                 fn main() -> u64 uses {{ Console }} {{
                     {setup}
                     let mut n = 0;
                     for i in 0..turns({left}.id == 3 && look(mk(4)) == 4) {{ n = n + 1; }}
                     n
                 }}"
            ),
            &["make 3", "make 4", "use 4", "drop 4", "drop 3"],
            2,
        );
    }
}

#[test]
fn only_a_move_in_a_nested_block_needs_a_drop_flag() {
    let flags = |body: &str| {
        let source = format!(
            "struct R {{ id: u64 }}
             impl Drop for R {{ fn drop(self) uses {{ Console }} {{ Console.print(self.id); }} }}
             fn eat(take r: R) -> u64 uses {{ Console }} {{ r.id }}
             fn f(n: u64) -> u64 uses {{ Console }} {{ let r = new R {{ id: n }}; {body} }}"
        );
        let mut module = axiom::parser::parse_module(&source).unwrap();
        axiom::mono::specialize_module(&mut module);
        axiom::fmt::format_module(&module).contains("__ax_live_")
    };
    assert!(!flags("eat(take r)"));
    assert!(!flags(
        "if n == 1 { return 1; } let got = eat(take r); got + n"
    ));
    assert!(flags("if eat(take r) == n { 1 } else { 2 }"));
}

#[test]
fn a_pipeline_does_not_end_the_temporaries_of_its_statement() {
    for value in [
        "look(mk(1)) + (0..3).map(|i| i).sum() + p(7)",
        "look(mk(1)) + (0..3).count() + p(7)",
        "look(mk(1)) + (0..look(mk(2))).map(|i| i).sum() + p(7)",
    ] {
        let program = format!("fn main() -> u64 uses {{ Console }} {{ let x = {value}; p(8); x }}");
        let (events, result): (&[_], _) = if value.contains("mk(2)") {
            (
                &[
                    "make 1", "use 1", "make 2", "use 2", "p 7", "drop 2", "drop 1", "p 8",
                ],
                9,
            )
        } else {
            (STATEMENT, 11)
        };
        trace(&program, events, result);
    }
    trace(
        "fn main() -> u64 uses { Console } {
             let v = [look(mk(1)), (0..3).sum(), p(7)]; p(8); v[2]
         }",
        STATEMENT,
        7,
    );
}

#[test]
fn a_vector_literal_in_an_expression_ends_with_its_statement() {
    for (body, events, result) in [
        (
            "let n = [mk(1), mk(2)].len() + p(7); p(8); n",
            &["make 1", "make 2", "p 7", "drop 1", "drop 2", "p 8"][..],
            9,
        ),
        (
            "let mut n = 0; n = [mk(1)].len() + p(7); p(8); n",
            &["make 1", "p 7", "drop 1", "p 8"],
            8,
        ),
        (
            "let mut s = 0; for i in 0..2 { let n = [mk(1)].len(); p(i); s = s + n; } s",
            &["make 1", "drop 1", "p 0", "make 1", "drop 1", "p 1"],
            2,
        ),
        (
            "let x = match [mk(1)].len() { 1 => p(8), _ => 0 }; p(9); x",
            &["make 1", "p 8", "drop 1", "p 9"],
            8,
        ),
        (
            "let n = [[look(mk(1))], [2]].len() + p(7); p(8); n",
            STATEMENT,
            9,
        ),
    ] {
        trace(
            &format!("fn main() -> u64 uses {{ Console }} {{ {body} }}"),
            events,
            result,
        );
    }
}

#[test]
fn what_a_pass_lifts_out_of_a_condition_or_bound_ends_before_the_branch() {
    for (body, events, result) in [
        (
            "if [mk(1)].len() == 1 { p(8) } else { 0 }",
            &["make 1", "drop 1", "p 8"][..],
            8,
        ),
        (
            "let mut x = 0; if [mk(1)].len() == 1 { x = p(8); } x",
            &["make 1", "drop 1", "p 8"],
            8,
        ),
        (
            "if look(mk(1)) + (0..3).sum() == 4 { p(8) } else { 0 }",
            &["make 1", "use 1", "drop 1", "p 8"],
            8,
        ),
        (
            "let mut s = 0; for i in 0..[mk(1)].len() + 1 { s += p(1); } s",
            &["make 1", "drop 1", "p 1", "p 1"],
            2,
        ),
        (
            "let mut s = 0; for i in 0..look(mk(1)) + (0..2).sum() { s += p(1); } s",
            &["make 1", "use 1", "drop 1", "p 1", "p 1"],
            2,
        ),
    ] {
        trace(
            &format!("fn main() -> u64 uses {{ Console }} {{ {body} }}"),
            events,
            result,
        );
    }
}

#[test]
fn what_runs_before_a_callback_lives_as_long_as_the_call() {
    let program = |body: &str| {
        format!(
            "fn bump(mut k: u64) -> u64 uses {{ Console }} {{ k += 1; p(7) }}
             fn ap(a: u64, f: fn(u64) -> u64, b: u64) -> u64 {{ f(a) + b }}
             impl R {{
                 fn ap(self, a: u64, f: fn(u64) -> u64, b: u64) -> u64 uses {{ Console }} {{
                     look(self) + f(a) + b
                 }}
             }}
             fn main() -> u64 uses {{ Console }} {{ let mut k = 1; let x = {body}; p(8); x }}"
        )
    };
    trace(
        &program("ap(look(mk(1)), |a| a + k, bump(mut k))"),
        STATEMENT,
        9,
    );
    trace(
        &program("mk(2).ap(look(mk(1)), |a| a + k, bump(mut k))"),
        &[
            "make 2", "make 1", "use 1", "p 7", "use 2", "drop 1", "drop 2", "p 8",
        ],
        11,
    );
    trace(
        &program("mk(2).ap(3, |a| a + k, bump(mut k)) + p(6)"),
        &["make 2", "p 7", "use 2", "p 6", "drop 2", "p 8"],
        19,
    );
}

#[test]
fn a_checked_compound_assignment_is_one_statement() {
    trace(
        "type Pct = u64 where self <= 100;
         fn main() -> u64 uses { Console } {
             let mut v: Vec<Pct> = [5, 5]; v[look(mk(1))] += p(7); p(8); v[1] + 1
         }",
        STATEMENT,
        13,
    );
}

#[test]
fn a_proven_result_after_a_literal_in_a_condition_holds_in_compiled_code() {
    proven(
        "table Log { id: u64 }
         struct R { id: u64 }
         impl Drop for R { fn drop(self) uses { Log } { Log.insert(self.id); } }
         fn look(r: R) -> u64 { r.id }
         fn f() -> u64 uses { Log } requires { Log.len() == 0 } ensures |r| { r == 1 } {
             if [look(new R { id: 1 }), 5].len() == 2 { Log.len() } else { 9 }
         }
         fn main() -> u64 uses { Log } { f() }",
        "1",
    );
}

#[test]
fn an_unused_value_ends_in_its_own_block_at_any_depth() {
    let program =
        |body: &str| format!("fn main() -> u64 uses {{ Console }} {{ let n = 1; {body} p(9); 0 }}");
    let inner = "{ let a = mk(1); mk(2) }";
    for body in [
        format!("if n > 0 {{ if n == 1 {inner} else {{ mk(3) }} }}"),
        format!("if n > 0 {{ if n > 0 {{ if n == 1 {inner} else {{ mk(3) }} }} }}"),
        format!("for i in 0..1 {{ if n == 1 {inner} else {{ mk(3) }} }}"),
        format!("if n > 0 {{ match n {{ 1 => if n == 1 {inner} else {{ mk(4) }}, _ => mk(3) }} }}"),
    ] {
        trace(
            &program(&body),
            &["make 1", "make 2", "drop 2", "drop 1", "p 9"],
            0,
        );
    }
    // Another arm of the same `match` has a value without a block.
    trace(
        &program("if n > 0 { match n { 2 => if n == 1 { mk(1) } else { mk(4) }, _ => mk(3) } }"),
        &["make 3", "drop 3", "p 9"],
        0,
    );
}

#[test]
fn an_unused_question_mark_gives_its_error_to_the_caller_once() {
    let program = |body: &str| {
        format!(
            "fn owner(n: u64) -> Result<u64, R> uses {{ Console }} {{
                 if n == 1 {{ Err(mk(1)) }} else {{ Ok(n) }}
             }}
             fn f(n: u64) -> Result<u64, R> uses {{ Console }} {{ {body} p(7); Ok(3) }}
             fn main() -> u64 uses {{ Console }} {{
                 match f(1) {{ Ok(x) => x, Err(r) => p(look(r)) }}
             }}"
        )
    };
    for body in [
        "owner(n)?;",
        "if n > 0 { if n < 3 { owner(n)? } else { 0 } }",
        "if n > 0 { match n { 1 => if n < 3 { owner(n)? } else { 0 }, _ => 0 } }",
    ] {
        trace(&program(body), &["make 1", "use 1", "p 1", "drop 1"], 1);
    }
    engines::runs(
        "fn owner(n: u64) -> Result<u64, Vec<u64>> { if n == 1 { Err([4, 5]) } else { Ok(n) } }
         fn f() -> Result<u64, Vec<u64>> { owner(1)?; Ok(3) }
         fn main() -> u64 { match f() { Ok(x) => x, Err(v) => v[1] } }",
        engines::ALL,
        "5",
    );
}

#[test]
fn a_proof_sees_the_order_of_unused_nested_values() {
    for unused in [
        "if n > 0 { let a = new R { id: 1 }; new R { id: 2 } } else { new R { id: 3 } }",
        "let a = new R { id: 1 }; match n { 3 => if n > 0 { new R { id: 2 } } else { new R { id: 3 } }, _ => new R { id: 4 } }",
    ] {
        proven(
            &format!(
                "{LOG}
        fn f(n: u64) -> u64 uses {{ Log }} requires {{ n == 3 && Log.len() == 0 }} ensures |r| {{ r == 2 }} {{
            if n > 0 {{ {unused} }}
            Log.len()
        }}
        fn main() -> u64 uses {{ Log }} {{ f(3) }}"
            ),
            "2",
        );
    }
}

const FOR_ITEMS: &str = "
    struct G { r: R, v: Vec<u64> }
    fn mg(n: u64) -> G uses { Console } { new G { r: mk(n), v: [n, n + 1] } }
    fn two() -> Vec<R> uses { Console } { [mk(1), mk(2)] }
";

#[test]
fn the_container_of_a_for_ends_with_the_loop() {
    let program = |body: &str| {
        format!(
            "{FOR_ITEMS} fn main() -> u64 uses {{ Console }} {{ let mut s = 0; {body} p(8); s }}"
        )
    };
    let field = ["make 1", "p 1", "p 2", "drop 1", "p 8"];
    let rows = [
        "make 1", "make 2", "use 1", "use 2", "drop 1", "drop 2", "p 8",
    ];
    for (body, events, result) in [
        ("for x in mg(1).v { s += p(x); }", &field[..], 3),
        (
            "for x in mg(1).v.map(|x| x + 1) { s += p(x - 1); }",
            &field,
            3,
        ),
        (
            "for x in mg(1).v { p(x); if x == 1 { continue; } s += x; }",
            &field,
            2,
        ),
        ("if s == 0 { for x in mg(1).v { s += p(x); } }", &field, 3),
        ("for x in two() { s += look(x); }", &rows, 3),
        ("for x in [mk(1), mk(2)] { s += look(x); }", &rows, 3),
        (
            "for x in if s == 0 { two() } else { [mk(5)] } { s += look(x); }",
            &rows,
            3,
        ),
        (
            "for x in mg(1).v { s += p(x); break; }",
            &["make 1", "p 1", "drop 1", "p 8"],
            1,
        ),
        (
            "for x in [mk(1), mk(2)] { s += look(x); break; }",
            &["make 1", "make 2", "use 1", "drop 1", "drop 2", "p 8"],
            1,
        ),
        (
            "for h in [new H { a: look(mk(1)), b: 2 }, new H { a: 3, b: 4 }] { s += p(h.a); }",
            &["make 1", "use 1", "p 1", "p 3", "drop 1", "p 8"],
            4,
        ),
        (
            "for x in mg(1).v { for y in mg(5).v { s += p(y); if x == 1 { break; } } }",
            &[
                "make 1", "make 5", "p 5", "drop 5", "make 5", "p 5", "p 6", "drop 5", "drop 1",
                "p 8",
            ],
            16,
        ),
        // The variable owns this one.
        (
            "let v = two(); for x in v { s += look(x); }",
            &[
                "make 1", "make 2", "use 1", "use 2", "p 8", "drop 1", "drop 2",
            ],
            3,
        ),
    ] {
        trace(&program(body), events, result);
    }
}

#[test]
fn a_jump_out_of_a_for_evaluates_its_value_before_the_container_ends() {
    let program = |body: &str, main: &str| {
        format!(
            "{FOR_ITEMS}
             fn odd(n: u64) -> Result<u64, u64> {{ if n == 1 {{ Err(6) }} else {{ Ok(n) }} }}
             {body}
             fn main() -> u64 uses {{ Console }} {{ {main} }}"
        )
    };
    for (body, main, events, result) in [
        (
            "fn f() -> u64 uses { Console } { for x in mg(1).v { return p(x + 4); } 0 }",
            "let r = f(); p(8); r",
            &["make 1", "p 5", "drop 1", "p 8"][..],
            5,
        ),
        (
            "fn f() -> R uses { Console } { for x in two() { return mk(look(x) + 8); } mk(3) }",
            "let r = f(); p(8); r.id",
            &[
                "make 1", "make 2", "use 1", "make 9", "drop 1", "drop 2", "p 8", "drop 9",
            ],
            9,
        ),
        (
            "fn f() -> u64 uses { Console } {
                 for x in mg(1).v { for y in mg(5).v { return p(x + y); } } 0
             }",
            "let r = f(); p(8); r",
            &["make 1", "make 5", "p 6", "drop 5", "drop 1", "p 8"],
            6,
        ),
        (
            "fn f() -> Result<u64, u64> uses { Console } {
                 let mut s = 0; for x in mg(1).v { p(x); s += odd(x)?; } Ok(s)
             }",
            "let r = f(); p(8); match r { Ok(x) => x, Err(e) => e }",
            &["make 1", "p 1", "drop 1", "p 8"],
            6,
        ),
    ] {
        trace(&program(body, main), events, result);
    }
}

#[test]
fn what_the_body_of_a_for_saves_outlives_the_container() {
    let items = "
        struct Row { id: u64, v: Vec<u64> }
        fn rows() -> Vec<Vec<u64>> { [[1, 2], [3, 4]] }
        fn structs() -> Vec<Row> { [new Row { id: 1, v: [1, 2] }, new Row { id: 2, v: [3, 4] }] }
        fn text(s: str) -> StrBuf { let mut b = StrBuf.new(); b.push_str(s); b }
        fn texts() -> Vec<StrBuf> { [text(\"ab\"), text(\"cde\")] }
        fn last() -> str { let mut t = \"\"; for b in texts() { t = b.as_str(); } t }";
    for (body, result) in [
        (
            "let mut b = [9]; for r in rows() { b = r.clone(); } let z = [7, 7]; b[0] + b[1]",
            "7",
        ),
        (
            "let mut b = [9]; for r in rows() { b = r.clone(); break; } let z = [7, 7]; b[0] + b[1]",
            "3",
        ),
        (
            "let mut b = [9]; for r in structs() { b = r.v; } let z = [7, 7]; b[0] + b[1]",
            "7",
        ),
        (
            "let mut b = text(\"\"); for r in texts() { b = r.clone(); } let z = text(\"zzz\"); b.len()",
            "3",
        ),
        (
            "let t = last(); let z = text(\"zzz\"); if t == \"cde\" { 1 } else { 0 }",
            "1",
        ),
    ] {
        engines::runs(
            &format!("{items} fn main() -> u64 {{ {body} }}"),
            engines::ALL,
            result,
        );
    }
}

#[test]
fn a_for_gives_back_its_container_before_the_next_statement() {
    let items = "
        struct G { r: R, v: Vec<u64> }
        struct R { id: u64 }
        impl Drop for R { fn drop(self) {} }
        fn mg() -> G { new G { r: new R { id: 1 }, v: [1, 2] } }
        fn rows() -> Vec<Vec<u64>> { [[1, 2], [3, 4]] }
        struct C { a: u64, b: f64 }
        fn cols() -> Vec<C> { [new C { a: 1, b: 1.0 }, new C { a: 2, b: 2.0 }] }";
    for turn in [
        "for x in mg().v { s += x; }",
        "for x in mg().v { s += x; if x == 2 { break; } }",
        "for x in rows() { s += x[0] + x[1] - x[1]; if x[0] == 3 { s -= 1; } }",
        "for x in [i - i + 1, 2] { s += x; }",
        "for x in cols() { s += x.a; }",
        "for x in mg().v.map(|x| x + 1) { s += x - 1; }",
    ] {
        // `held` is what is still there right after the loop.
        engines::runs(
            &format!(
                "{items} fn main() -> u64 uses {{ Mem }} {{
                     let before = Mem.live_allocs(); let mut s = 0; let mut held = 0;
                     for i in 0..100000 {{ {turn} held += Mem.live_allocs() - before; }}
                     if s != 300000 {{ return 7; }}
                     held + Mem.live_allocs() - before
                 }}"
            ),
            engines::ALL,
            "0",
        );
    }
}
