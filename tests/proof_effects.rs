use axiom::smt::VerifyStatus::{FallbackSim, ProofFailed, Proven};
use axiom::smt::{VerifyStatus, verify_module};

fn assert_claim(source: &str, claim: &str, expected: VerifyStatus) {
    let contract = format!("ensures |r| {{ {claim} }}");
    assert_statuses(&source.replace("CLAIM", &contract), &[("f", expected)]);
}

fn assert_statuses(source: &str, expected: &[(&str, VerifyStatus)]) {
    let source = format!("module m\n{source}");
    let m = axiom::parser::parse_module(&source).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
    let results = verify_module(&m);
    for (name, status) in expected {
        let f = results.iter().find(|v| v.fn_name == *name).unwrap();
        assert_eq!(&f.status, status, "{source}\n{f:?}");
    }
}

fn check_pairs(cases: &[(&str, &str, &str)]) {
    check_pairs_with(cases, ProofFailed);
}

fn check_pairs_with(cases: &[(&str, &str, &str)], wrong_status: VerifyStatus) {
    for (source, incorrect, correct) in cases {
        assert_claim(source, incorrect, wrong_status.clone());
        assert_claim(source, correct, Proven);
    }
}

#[test]
fn match_patterns_and_guards_select_the_right_paths() {
    check_pairs(&[
        (
            "fn f(x: u64) -> u64 CLAIM { match x { 1 => 10, _ => 20 } }",
            "r == 20",
            "r == 20 || x == 1",
        ),
        (
            "fn f(x: u64) -> u64 CLAIM { match x { let y if y > 5 => 10, _ => 20 } }",
            "r == 10",
            "r == 10 || x <= 5",
        ),
        (
            "fn hit(mut a: u64) -> bool { a = 5; false }
             fn f() -> u64 CLAIM { let mut x: u64 = 0; let y = match 1 { 1 if hit(mut x) => 1, _ => 2 }; x }",
            "r == 0",
            "r == 5",
        ),
        (
            "fn f(x: u64) -> u64 CLAIM { if x == 0 || x > 2 { return 0; } match x { 1 => 10, 2 => 20 } }",
            "r == 10",
            "r <= 20",
        ),
    ]);
    assert_claim(
        "fn f(x: u64) -> u64 CLAIM { match x { 1 => 10, 2 => 20 } }",
        "r <= 20",
        VerifyStatus::ProofFailed,
    );
}

/// A conversion keeps the 64 bits, so a large number becomes negative and the other way around.
#[test]
fn a_proof_follows_the_bits_through_a_conversion() {
    check_pairs(&[
        (
            "fn f(x: u64) -> i64 CLAIM { I64.from_bits(x) }",
            "r >= 0",
            "x >= 9223372036854775808 || (r >= 0 && U64.from_bits(r) == x)",
        ),
        (
            "fn f(x: u64) -> i64 CLAIM { I64.from_bits(x) }",
            "x < 9223372036854775808 || r > -9223372036854775807",
            "x < 9223372036854775808 || r < 0",
        ),
        (
            "fn f(x: i64) -> u64 CLAIM { U64.from_bits(x) }",
            "r < 9223372036854775808",
            "I64.from_bits(r) == x",
        ),
        (
            "fn f() -> i64 CLAIM { I64.from_bits(18446744073709551615) }",
            "r == 1",
            "r == -1",
        ),
    ]);
}

#[test]
fn match_result_type_includes_unselected_arms() {
    check_pairs(&[
        (
            "enum E { A { v: u64 }, B { w: i64 } }
             fn f() -> u64 CLAIM {
                 let e = new E.A { v: 0 };
                 let z = match e { E.A as p => I64.from_bits(p.v), E.B as p => p.w };
                 if z -% 1 > 3 { 1 } else { 0 }
             }",
            "r == 1",
            "r == 0",
        ),
        (
            "fn f() -> u64 CLAIM {
                 let y: i64 = 5;
                 let z = match 1 { _ => 0, 1 => y };
                 if z -% 1 > 3 { 1 } else { 0 }
             }",
            "r == 1",
            "r == 0",
        ),
    ]);
}

#[test]
fn vector_field_reads_preserve_signedness_and_observe_writes() {
    for read in ["v[0]", "v.get(0).unwrap_or(new P { a: -1 })"] {
        let source = format!(
            "struct P {{ a: i64 }}
             fn f(v: Vec<P>) -> bool requires {{ v.len() > 0 }} CLAIM {{ {read}.a >= 0 }}"
        );
        assert_claim(&source, "r", FallbackSim);
    }
    check_pairs_with(
        &[(
            "struct P { a: i64 }
         fn f(mut v: Vec<P>) -> u64 requires { v.len() > 0 } CLAIM {
             if v[0].a == 1 {
                 v.set(0, new P { a: 2 });
                 if v[0].a == 1 { 1 } else { 0 }
             } else { 1 }
         }",
            "r == 1",
            "r <= 1",
        )],
        FallbackSim,
    );
}

#[test]
fn float_vector_reads_allow_negative_values_and_bounded_branches() {
    // Unguarded `v[0]` on `Vec<f64>` is now caught statically as out-of-bounds!
    assert_claim(
        "fn f(v: Vec<f64>) -> bool CLAIM { let a = v[0]; a >= a - a }",
        "r",
        ProofFailed,
    );
    // Once in-bounds is guaranteed, `f64` values remain opaque (may be negative/NaN -> FallbackSim).
    assert_claim(
        "fn f(v: Vec<f64>) -> bool requires { v.len() > 0 } CLAIM { let a = v[0]; a >= a - a }",
        "r",
        FallbackSim,
    );
    check_pairs_with(
        &[(
            "fn f(v: Vec<f64>) -> u64 requires { v.len() >= 2 } CLAIM { if v[0] < v[1] { 1 } else { 2 } }",
            "r == 1",
            "r <= 2",
        )],
        FallbackSim,
    );
}

#[test]
fn local_map_value_type_determines_match_range() {
    // The default is the value in an empty map.
    for ty in ["u64", "i64"] {
        let source = format!(
            "fn f(x: u64) -> {ty} CLAIM {{
                 let mut m = Map<u64,{ty}>.new();
                 let n = match x {{ 0 => m.get_or(1, 0), _ => 1 }};
                 n
             }}"
        );
        assert_claim(&source, "r >= 0", Proven);
    }
    // Parameter maps preserve element signedness via SMT Array theory: u64 is always >= 0,
    // while i64 may contain negative values (exact counterexample).
    for (ty, status) in [("u64", Proven), ("i64", ProofFailed)] {
        let source = format!(
            "fn f(x: u64, m: Map<u64,{ty}>) -> {ty} CLAIM {{
                 let n = match x {{ 0 => m.get_or(1, 0), _ => 1 }};
                 n
             }}"
        );
        assert_claim(&source, "r >= 0", status);
    }
}

#[test]
fn loop_proofs_account_for_indirect_writes() {
    check_pairs(&[
        (
            "fn bump(mut a: u64) requires { a < 100 } ensures { a == old(a) + 1 } { a = a + 1; }
             fn f() -> u64 CLAIM {
                 let mut x: u64 = 0; let mut i: u64 = 0;
                 while i < 3 invariant { i <= 3 && x == i } decreases { 3 - i } { bump(mut x); i += 1; }
                 x
             }",
            "r == 0",
            "r == 3",
        ),
        (
            "struct S { a: u64 }
             trait P { fn put(mut self) -> u64; }
             impl P for S { fn put(mut self) -> u64 { self.a = 9; 1 } }
             fn f() -> u64 CLAIM {
                 let mut s = new S { a: 0 }; let mut i: u64 = 0;
                 while i < 3 invariant { i <= 3 } decreases { 3 - i } { let z = s.put(); i += 1; }
                 s.a % 10
             }",
            "r == 0",
            "r <= 9",
        ),
        (
            "table T { v: u64 }
             fn put(k: Key<T>) uses { T } { T[k].v = 7; }
             fn f(k: Key<T>) -> u64 uses { T } requires { k < T.len() } CLAIM {
                 T[k].v = 0; let mut i: u64 = 0;
                 while i < 3 invariant { i <= 3 && (T[k].v == 0 || T[k].v == 7) } decreases { 3 - i } { put(k); i += 1; }
                 T[k].v
             }",
            "r == 0",
            "r == 0 || r == 7",
        ),
        (
            "fn hit(mut a: u64) { a = 5; }
             fn f() -> u64 CLAIM {
                 let mut x: u64 = 0; let mut i: u64 = 0;
                 while i < 3 invariant { i <= 3 && x <= 5 } decreases { 3 - i } {
                     let mut j: u64 = 0;
                     while j < 2 invariant { j <= 2 && x <= 5 } decreases { 2 - j } { hit(mut x); j += 1; }
                     i += 1;
                 }
                 x
             }",
            "r == 0",
            "r <= 5",
        ),
    ]);
}

#[test]
fn skipped_calls_do_not_write_or_constrain_state() {
    check_pairs(&[
        (
            "fn hit(mut a: u64) -> u64 { a = 5; 1 }
             fn f(c: bool) -> u64 CLAIM { let mut x: u64 = 0; let b = if c { hit(mut x) } else { 0 }; x }",
            "r == 0",
            "r == 5 || !c",
        ),
        (
            "fn hit(mut a: u64) -> bool { a = 5; true }
             fn f(c: bool) -> u64 CLAIM { let mut x: u64 = 0; let b = c && hit(mut x); x }",
            "r == 5",
            "r == 5 || !c",
        ),
        (
            "fn hit(mut a: u64) -> bool { a = 5; true }
             fn f(c: bool) -> u64 CLAIM { let mut x: u64 = 0; let b = c || hit(mut x); x }",
            "r == 5",
            "r == 5 || c",
        ),
        (
            "fn g(x: u64) -> u64 requires { x > 0 } ensures |q| { q < x } { 0 }
             fn f(x: u64) -> u64 CLAIM { let y = if x > 0 { g(x) } else { 1 }; y }",
            "r < x",
            "r < x || r == 1",
        ),
    ]);
}

#[test]
fn table_contracts_distinguish_pre_call_and_post_call_values() {
    check_pairs(&[
        (
            "table T { v: u64 }
             fn put(k: Key<T>) uses { T } requires { k < T.len() }
                 ensures { T.len() == old(T.len()), T[k].v == old(T[k].v) +% 1 } { T[k].v = T[k].v +% 1; }
             fn f(k: Key<T>) -> u64 uses { T } requires { k < T.len() } CLAIM { put(k); T[k].v }",
            "r == old(T[k].v)",
            "r == old(T[k].v) +% 1",
        ),
        (
            "table T { v: u64 }
             fn put(k: Key<T>) uses { T } requires { k < T.len() }
                 ensures { T.len() == old(T.len()) } { T[k].v = 7; }
             fn f(k: Key<T>) -> u64 uses { T } requires { k < T.len() } CLAIM { put(k); T[k].v % 10 }",
            "r == old(T[k].v) % 10",
            "r <= 9",
        ),
    ]);
}

#[test]
fn a_row_of_a_table_must_exist() {
    for (params, body) in [
        ("requires { GUARD } ensures |r| { r >= 0 }", "T[k].v"),
        ("requires { GUARD } ensures |r| { r == 1 }", "T[k].v = 1; 1"),
        ("requires { GUARD } ensures { T[k].v >= 0 }", "1"),
        (
            "ensures |r| { r >= 0 }",
            "if GUARD { T[k].v = 1; T[k].v } else { 0 }",
        ),
    ] {
        for (guard, proven) in [
            ("true", false),
            ("k <= T.len()", false),
            ("k < T.len()", true),
        ] {
            let source = format!(
                "module m
                 table T {{ v: u64 }}
                 fn f(k: Key<T>) -> u64 uses {{ T }} {params} {{ {body} }}"
            )
            .replace("GUARD", guard);
            let m = axiom::parser::parse_module(&source).unwrap();
            let check = axiom::check::check_module(&m);
            assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
            let f = verify_module(&m).remove(0);
            if proven {
                assert_eq!(f.status, Proven, "{source}\n{f:?}");
                continue;
            }
            assert_eq!(f.status, ProofFailed, "{source}\n{f:?}");
            let example = f.counterexample.unwrap();
            assert_eq!(example.fault, "table_row_out_of_bounds", "{source}");
            assert_eq!(
                example.violated_clause, "table bounds safety: T[k]",
                "{source}"
            );
        }
    }
}

#[test]
fn an_insert_adds_one_row_with_its_values() {
    let two = "let a = T.insert(1, 0); let b = T.insert(2, 0);";
    for (insert, wrong, right) in [
        (
            "T.insert(3, -4)",
            "T.len() == old(T.len())",
            "T.len() == old(T.len()) + 1",
        ),
        (
            "T.insert(3, -4)",
            "r < old(T.len())",
            "r < T.len() && r >= old(T.len())",
        ),
        (
            "T.insert(3, -4)",
            "T[r].v == 4",
            "T[r].v == 3 && T[r].w == -4",
        ),
        (
            "T.insert(3, -4)",
            "T[k].v == 3",
            "T[k].v == old(T[k].v) && T[k].w == old(T[k].w)",
        ),
        (&format!("{two} a"), "T[r].v == 2", "T[r].v == 1"),
        (
            &format!("{two} b"),
            "T.len() == old(T.len()) + 1",
            "T.len() == old(T.len()) + 2 && T[r].v == 2",
        ),
    ] {
        let source = format!(
            "table T {{ v: u64, w: i64 }}
             fn f(k: Key<T>) -> Key<T> uses {{ T }} requires {{ k < T.len() }} CLAIM {{ {insert} }}"
        );
        check_pairs(&[(&source, wrong, right)]);
    }
}

#[test]
fn every_insert_changes_the_number_of_rows_for_the_caller() {
    let items = "table T { v: u64 }
        struct S { n: u64 }
        impl S { fn add(self) uses { T } { T.insert(self.n); } }
        fn put() uses { T } { T.insert(1); }";
    for (body, right) in [
        (
            "if n > 0 { T.insert(1); }",
            "n > 0 || T.len() == old(T.len())",
        ),
        (
            "let mut i: u64 = 0;
             while i < n invariant { i <= n, T.len() == old(T.len()) + i } decreases { n - i } {
                 T.insert(i); i += 1;
             }",
            "T.len() == old(T.len()) + n",
        ),
        ("put();", "T.len() == old(T.len()) + 1"),
        (
            "let s = new S { n: n }; s.add();",
            "T.len() == old(T.len()) + 1",
        ),
        ("@server { T.insert(1); };", "T.len() == old(T.len()) + 1"),
    ] {
        let source = format!(
            "{items}
             @client fn f(n: u64) -> u64 uses {{ T, Net }} CLAIM {{ {body} 0 }}"
        );
        check_pairs(&[(&source, "T.len() == old(T.len())", right)]);
    }
}

#[test]
fn a_caller_knows_of_the_rows_what_the_contract_says() {
    for (contract, body, status) in [
        ("true", "T[k].v = 7;", ProofFailed),
        ("T.len() >= old(T.len())", "T.insert(1);", Proven),
    ] {
        let source = format!(
            "table T {{ v: u64 }}
             fn put(k: Key<T>) uses {{ T }} requires {{ k < T.len() }} ensures {{ {contract} }} {{ {body} }}
             fn f(k: Key<T>) -> u64 uses {{ T }} requires {{ k < T.len() }} CLAIM {{ put(k); T[k].v % 10 }}"
        );
        assert_statuses(
            &source.replace("CLAIM", "ensures |r| { r <= 9 }"),
            &[("put", Proven), ("f", status)],
        );
    }
}

#[test]
fn a_proof_does_not_know_the_rows_after_a_clear() {
    for (claim, body) in [
        ("r == 3", "let j = T.insert(3); T.clear(); T[j].v"),
        ("r >= 0", "T.clear(); T[k].v"),
        ("T.len() == old(T.len())", "T.clear(); 0"),
    ] {
        let source = format!(
            "table T {{ v: u64 }}
             fn f(k: Key<T>) -> u64 uses {{ T }} requires {{ k < T.len() }} CLAIM {{ {body} }}"
        );
        assert_claim(&source, claim, FallbackSim);
    }
}

#[test]
fn an_insert_leaves_the_other_tables_alone() {
    check_pairs(&[(
        "table T { v: u64 }
         table U { v: u64 }
         fn f(k: Key<T>) -> u64 uses { T, U } requires { k < T.len() } CLAIM { U.insert(7); 0 }",
        "U.len() == old(U.len())",
        "T.len() == old(T.len()) && T[k].v == old(T[k].v)",
    )]);
}

#[test]
fn nested_block_tails_contribute_to_the_proof() {
    check_pairs(&[
        (
            "fn inc(mut a: u64) { a = a +% 1; }
             fn f(b: bool, u: u64) -> u64 CLAIM {
                 let mut a: u64 = 5;
                 if b { if u > 3 { a = 7; inc(mut a) } else { a = 9; inc(mut a) } }
                 a
             }",
            "r <= 9",
            "r <= 10",
        ),
        (
            "fn inc(mut a: u64) { a = a +% 1; }
             fn f(b: bool, u: u64) -> u64 CLAIM {
                 let mut a: u64 = 5;
                 if b { if u > 3 { a = 7; } else { a = 8; inc(mut a) } }
                 a
             }",
            "r <= 8",
            "r <= 9",
        ),
        (
            "fn inc(mut a: u64) { a = a +% 1; }
             fn f(b: bool, u: u64) -> u64 CLAIM {
                 let mut a: u64 = 5;
                 if b { if u > 3 { a = 7; } else { a = 4; inc(mut a) } }
                 a
             }",
            "r == 5",
            "r <= 7",
        ),
        (
            "fn f(b: bool, u: u64) -> u64 CLAIM { if b { let a = 3; a } else { 9 } }",
            "r == 9",
            "r <= 9",
        ),
    ]);
}

#[test]
fn inner_bindings_do_not_overwrite_the_caller() {
    check_pairs(&[
        (
            "fn f(c: bool) -> u64 CLAIM { let x: u64 = 1; if c { let x: u64 = 2; } x }",
            "r == 2 || !c",
            "r == 1",
        ),
        (
            "fn g(mut a: u64) { let a: u64 = 9; }
             fn f() -> u64 CLAIM { let mut x: u64 = 0; g(mut x); x }",
            "r == 9",
            "r == 0",
        ),
    ]);
}

#[test]
fn aliased_table_columns_require_arithmetic_guards() {
    for (params, expr, guard) in [
        (", n: u64", "T[k].v - n", "T[k].v >= n"),
        ("", "100 / T[k].v", "T[k].v > 0"),
    ] {
        for (condition, expected) in [
            (format!("{expr} > 3"), ProofFailed),
            (format!("{guard} && {expr} > 3"), Proven),
        ] {
            let source = format!(
                "type Cnt = u64 where self >= 0;
                 table T {{ v: Cnt }}
                 fn f(k: Key<T>{params}) -> u64 uses {{ T }} requires {{ k < T.len() }} CLAIM {{
                     if {condition} {{ 1 }} else {{ 0 }}
                 }}"
            );
            assert_claim(&source, "r <= 1", expected);
        }
    }
}

#[test]
fn checker_rejects_builtin_collisions_and_impure_memoization() {
    for (source, error) in [
        (
            "effect Clock { fn now() -> u64; }
             fn f() -> u64 uses { Clock } { Clock.unix_seconds() }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "struct Clock { a: u64 }
             trait D { fn now() -> u64; }
             impl D for Clock { fn now() -> u64 { 1 } }
             fn f() -> u64 uses { Clock } { Clock.unix_seconds() }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "struct Task { a: u64 }
             trait D { fn delta(self) -> i64; }
             impl D for Task { fn delta(self) -> i64 { -1 } }
             fn f(t: Task) -> i64 { t.delta() }",
            None,
        ),
        (
            "struct S { a: u64 }
             trait D { fn now(self) -> u64; }
             impl D for S { fn now(self) -> u64 { 1 } }
             fn f(Clock: S) -> u64 uses { Clock } ensures |r| { r == 1 } {
                 let d = Clock.unix_seconds(); if d >= 0 { 1 } else { 2 }
             }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "table T { v: u64 }
             struct S { a: u64 }
             trait P { fn put(mut self) -> u64; }
             impl P for S { fn put(mut self) -> u64 { self.a = 9; 1 } }
             fn f() -> u64 ensures |r| { r == 1 } {
                 let mut T = new S { a: 1 }; let z = T.put(); T.a
             }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "struct S { a: u64 }
             effect E { fn delta() -> u64; }
             trait D { fn delta(self) -> i64; }
             impl D for S { fn delta(self) -> i64 { -1 } }
             fn f(E: S) -> u64 ensures |r| { r == 1 } {
                 let d = E.delta(); if d >= 0 { 1 } else { 2 }
             }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "fn a(x: u64) -> u64 { let Net = x; Net }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "table T { v: u64 }
             fn b(x: Vec<u64>) -> u64 { let mut s: u64 = 0; for T in x { s += T; } s }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "effect E { fn op() -> u64; }
             enum S { A { value: u64 } }
             fn c(x: S) -> u64 { match x { S.A as E => E.value } }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "fn d(x: u64) -> u64 { let g = |Out| Out + 1; g(x) }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "fn e() -> u64 ensures |Str| { Str == 1 } { 1 }",
            Some("RESERVED_SYMBOL"),
        ),
        (
            "@memo
             fn g(mut a: u64) -> u64 { a += 1; a }",
            Some("MEMO_IMPURE_FN"),
        ),
    ] {
        let m = axiom::parser::parse_module(&format!("module m\n{source}")).unwrap();
        let check = axiom::check::check_module(&m);
        let errors: Vec<_> = check
            .diagnostics
            .iter()
            .filter(|d| d.severity == "ERROR")
            .map(|d| d.code.as_str())
            .collect();
        assert_eq!(
            errors,
            error.as_slice(),
            "{source}\n{:?}",
            check.diagnostics
        );
    }
}

#[test]
fn instance_and_associated_trait_methods_have_distinct_receiver_types() {
    assert_claim(
        "struct S { a: u64 }
         struct R { a: u64 }
         trait A { fn get() -> i64; }
         trait B { fn get(self) -> u64; }
         impl A for S { fn get() -> i64 { -1 } }
         impl B for R { fn get(self) -> u64 { 1 } }
         fn f(row: R) -> u64 CLAIM { let d = row.get(); if d >= 0 { 1 } else { 2 } }",
        "r == 1",
        Proven,
    );
}

#[test]
fn repeated_short_circuits_and_matches_prove_within_ten_seconds() {
    use std::time::{Duration, Instant};

    let calls = (1..=16)
        .map(|i| format!("let s{i} = p.ok && next(mut p, 1);\n"))
        .collect::<String>();
    let matches = "y = match y { 0 => 1, _ => y };\n".repeat(16);
    for (source, claim) in [
        (
            format!(
                "struct P {{ pos: u64, ok: bool }}
                fn next(mut p: P, want: u64) -> bool {{
                    p.pos = p.pos +% want; p.ok = p.pos < 100; p.ok
                }}
                fn f(x: u64) -> u64 CLAIM {{
                    let mut p = new P {{ pos: x, ok: true }};
                    {calls}
                    if p.ok {{ 1 }} else {{ 0 }}
                }}"
            ),
            "r <= 1",
        ),
        (
            format!(
                "fn f(x: u64) -> u64 requires {{ x < 100 }} CLAIM {{
                let mut y = x; {matches} y
            }}"
            ),
            "r <= x + 1",
        ),
    ] {
        let start = Instant::now();
        assert_claim(&source, claim, Proven);
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}\n{source}");
    }
}

#[test]
fn untracked_container_and_operator_results_need_simulation() {
    // Tracked scalar Vec and Map<u64, u64> now prove directly in SMT Array theory.
    for (source, claim) in [
        (
            "fn f() -> u64 CLAIM {
                let mut m: Map<u64,u64> = Map.new(); m.set(1, 5);
                if m.has(1) { 1 } else { 2 }
            }",
            "r == 1",
        ),
        (
            "fn f() -> u64 CLAIM { let mut v: Vec<u64> = []; v.push(3); v[0] }",
            "r == 3",
        ),
        (
            r#"fn f() -> u64 CLAIM { if "abc" == "abc" { 1 } else { 2 } }"#,
            "r == 1",
        ),
        (
            "fn f() -> u64 CLAIM {
                let mut m = Map<str,u64>.new(); m.set(\"k\", 5);
                if m.has(\"k\") { 1 } else { 2 }
            }",
            "r == 1",
        ),
        (
            "fn f() -> u64 CLAIM {
                let mut m = Map<i64,u64>.new(); m.set(-1, 5);
                if m.has(-1) { 1 } else { 2 }
            }",
            "r == 1",
        ),
    ] {
        assert_claim(source, claim, Proven);
    }
    // Untracked containers (bool-keyed maps, f64 vecs) and opaque str/f64 operators defer to Tier 2.
    for (source, claim) in [
        (
            "fn f() -> u64 CLAIM {
                let mut m = Map<bool,u64>.new(); m.set(true, 5);
                if m.has(true) { 1 } else { 2 }
            }",
            "r == 1",
        ),
        (
            r#"fn f() -> u64 CLAIM { if Str.contains("abc", "b") { 1 } else { 2 } }"#,
            "r == 1",
        ),
        (
            "fn lt(a: f64, b: f64) -> bool { a < b }
             fn f(a: f64, b: f64) -> u64 requires { lt(a, b) } CLAIM { 1 }",
            "lt(a, b) && r == 1",
        ),
    ] {
        assert_claim(source, claim, FallbackSim);
    }
}

#[test]
fn method_results_and_writes_depend_on_the_receiver_and_impl() {
    // Valid matching impls: u64 proves boundedness, i64 preserves signedness (no false Proven).
    for (ret_ty, body, result, claim, status) in [
        (
            "u64",
            "self.a",
            "if v > 100 { 100 } else { v }",
            "r <= 100",
            Proven,
        ),
        (
            "i64",
            "-1",
            "if v >= 0 { 1 } else { 2 }",
            "r == 1",
            FallbackSim,
        ),
    ] {
        let source = format!(
            "trait P {{ fn put(self) -> {ret_ty}; }}
             struct S {{ a: u64 }}
             impl P for S {{ fn put(self) -> {ret_ty} {{ {body} }} }}
             fn f<X: P>(x: X) -> u64 CLAIM {{ let v = x.put(); {result} }}
             fn main() -> u64 {{ f(new S {{ a: 500 }}) }}"
        );
        assert_claim(&source, claim, status);
    }

    // Mismatched impl return type vs trait declaration is now rejected statically at Tier 0.
    let mismatched = axiom::parser::parse_module(
        "module m
         trait P { fn put(self) -> u64; }
         struct S { a: u64 }
         impl P for S { fn put(self) -> i64 { -1 } }",
    )
    .unwrap();
    let chk = axiom::check::check_module(&mismatched);
    assert!(
        chk.diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_SIGNATURE_MISMATCH"),
        "{:?}",
        chk.diagnostics
    );

    let methods = "struct S { a: u64 }
        struct R { b: u64 }
        trait P { fn put(self) -> u64; }
        trait Q { fn put(mut self) -> u64; }
        impl P for S { fn put(self) -> u64 { 1 } }
        impl Q for R { fn put(mut self) -> u64 { self.b = 2; 1 } }";
    for (ty, field, status) in [("S", "a", Proven), ("R", "b", ProofFailed)] {
        let source = format!(
            "{methods}
             fn f() -> u64 CLAIM {{
                 let mut s = new {ty} {{ {field}: 7 }}; let z = s.put(); s.{field}
             }}"
        );
        assert_claim(&source, "r == 7", status);
    }
}

#[test]
fn loops_forget_only_written_columns_and_check_invariant_calls() {
    for (field, status) in [("w", Proven), ("v", ProofFailed)] {
        let source = format!(
            "table T {{ v: u64, w: u64 }}
             fn f(k: Key<T>) -> u64 uses {{ T }} requires {{ k < T.len() }} CLAIM {{
                 let mut i: u64 = 0;
                 while i < 3 invariant {{ i <= 3 }} decreases {{ 3 - i }} {{ T[k].v = 3; i = i + 1; }}
                 T[k].{field}
             }}"
        );
        assert_claim(&source, &format!("r == old(T[k].{field})"), status);
    }
    assert_claim(
        "fn h(x: u64) -> u64 requires { x > 0 } ensures |r| { r < x } { 0 }
         fn f(x: u64) -> u64 requires { x == 0 } CLAIM {
             let mut i: u64 = 0;
             while i < 1 invariant { i <= 1 && h(x) < x } { i = i + 1; }
             7
         }",
        "r == 5",
        ProofFailed,
    );
}

#[test]
fn table_writes_in_handlers_and_destructors_affect_the_caller() {
    for (callee, call) in [
        ("", "E.op(k)"),
        (
            "fn call(k: Key<T>) -> u64 uses { E } ensures |r| { r >= 0 } { E.op(k) }",
            "call(k)",
        ),
    ] {
        let source = format!(
            "table T {{ v: u64 }}
             effect E {{ fn op(k: Key<T>) -> u64; }}
             fn w(j: Key<T>) -> u64 uses {{ T }} {{ T[j].v = 3; 0 }}
             {callee}
             fn f(k: Key<T>) -> u64 uses {{ T, E }} requires {{ k < T.len() }} CLAIM {{
                 T[k].v = 1; let z = {call}; T[k].v
             }}
             fn main() -> u64 uses {{ T }} {{
                 let a = T.insert(0); handle f(a) with E {{ op(j) => w(j), }}
             }}"
        );
        assert_claim(&source, "r == 1", FallbackSim);
    }
    assert_statuses(
        "table T { v: u64 }
         struct S { id: Key<T> }
         impl Drop for S { fn drop(self) uses { T } { T[self.id].v = 9; } }
         fn g(k: Key<T>) -> u64 uses { T } { let s = new S { id: k }; 0 }
         fn f(k: Key<T>) -> u64 uses { T } requires { k < T.len() } ensures |r| { r == 1 } {
             T[k].v = 1; let z = g(k); T[k].v
         }
         fn local(k: Key<T>) -> u64 uses { T } requires { k < T.len() } ensures |r| { T[k].v == 1 } {
             T[k].v = 1; let s = new S { id: k }; 0
         }
         fn borrow(s: S) -> u64 uses { T } requires { s.id < T.len() } ensures |r| { T[s.id].v == 1 } {
             T[s.id].v = 1; 0
         }",
        &[
            ("f", ProofFailed),
            ("local", ProofFailed),
            ("borrow", Proven),
        ],
    );
}

#[test]
fn a_proof_knows_only_the_range_of_an_extern_result() {
    let externs = "type Port = u64 where self > 0;
        type Code = i32 where self != 5;
        extern fn abs(x: i32) -> i32;
        extern fn byte(x: u64) -> u8;
        extern fn port() -> Port;
        extern fn code() -> Code;
        extern fn wide() -> i64;";
    for (ty, claim, body, status) in [
        ("i32", "true", "sanitize(abs(k))", Proven),
        ("i32", "true", "let g = abs(k); sanitize(g)", Proven),
        ("i32", "r >= 0", "sanitize(abs(k))", FallbackSim),
        ("u64", "r <= 255", "sanitize(byte(3))", Proven),
        ("u64", "r <= 254", "sanitize(byte(3))", FallbackSim),
        ("i32", "true", "sanitize(wide())", FallbackSim),
        // The condition of an alias is not a part of its C type.
        ("Port", "true", "sanitize(port())", FallbackSim),
        ("Code", "true", "sanitize(code())", FallbackSim),
        ("i64", "r <= 2147483647", "sanitize(code())", Proven),
        // Two calls can give two results.
        (
            "bool",
            "r",
            "sanitize(abs(k)) == sanitize(abs(k))",
            FallbackSim,
        ),
    ] {
        let source = format!("{externs}\nfn f(k: i32) -> {ty} uses {{ Ffi }} CLAIM {{ {body} }}");
        assert_claim(&source, claim, status);
    }
}

#[test]
fn a_proof_checks_an_extern_argument_as_the_number_that_arrives() {
    // The literal must first fit Axiom's signed word. The proof then checks the C width.
    crate::engines::no_check(
        "module m extern fn abs(x: i32) -> i32; fn f(y: u64) uses { Ffi } { let r = abs(y); }",
        "SIGN_MISMATCH",
        "`y` has the type u64",
    );
    let source = "module m
        extern fn abs(x: i32) -> i32;
        fn f(y: u64) -> u64 uses { Ffi } ensures |r| { true } {
            if true { let r = abs(18446744073709551615); } 0
        }";
    let m = axiom::parser::parse_module(source).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| { d.code == "TYPE_MISMATCH" && d.message.contains("18446744073709551615") }),
        "{check:?}"
    );

    for (ty, guard, call, status) in [
        ("u64", "true", "abs(2147483648)", ProofFailed),
        (
            "u64",
            "y > 9223372036854775807 && y < 9223372036854775900",
            "abs(I64.from_bits(y))",
            ProofFailed,
        ),
        (
            "u64",
            "y > 18446744073709551000",
            "abs(I64.from_bits(y))",
            Proven,
        ),
        (
            "u64",
            "y <= 2147483648",
            "abs(I64.from_bits(y))",
            ProofFailed,
        ),
        ("u64", "y <= 2147483647", "abs(I64.from_bits(y))", Proven),
        (
            "i64",
            "y >= -2147483648 && y <= 2147483647",
            "abs(y)",
            Proven,
        ),
        ("u64", "y < 257", "byte(y)", ProofFailed),
        ("u64", "y < 256", "byte(y)", Proven),
        // C reads a whole word as signed: these numbers arrive as small negative ones.
        (
            "u64",
            "y > 18446744073709551000",
            "labs(I64.from_bits(y))",
            Proven,
        ),
    ] {
        let source = format!(
            "type S = i64 where self < 10;
             extern fn abs(x: i32) -> i32;
             extern fn byte(x: u8) -> u8;
             extern fn labs(x: S) -> i64;
             fn f(y: {ty}) -> u64 uses {{ Ffi }} CLAIM {{ if {guard} {{ let r = {call}; }} 0 }}"
        );
        assert_claim(&source, "true", status);
    }
}

#[test]
fn a_read_of_a_map_needs_the_key() {
    for (map, body, status) in [
        ("u64, K", "m[i];", ProofFailed),
        ("u64, E", "m[i];", ProofFailed),
        ("u64, Vec<u64>", "m[i];", ProofFailed),
        ("u64, (u64, u64)", "m[i];", ProofFailed),
        ("u64, K", "if m.has(i) { m[i]; }", Proven),
        ("u64, K", "if m.has(3) { m[4]; }", ProofFailed),
        ("u64, K", "m.set(i, k); m[i];", Proven),
        ("u64, K", "m.set(i, k); m.remove(i); m[i];", ProofFailed),
        ("u64, K", "m.set(3, k); m.remove(4); m[3];", Proven),
        ("u64, K", "m.set(i, k); m.clear(); m[i];", ProofFailed),
        (
            "u64, K",
            "m.set(i, k); forget(mut m, i); m[i];",
            ProofFailed,
        ),
        (
            "u64, K",
            "m.set(i, k); let mut j = 0; while j < 4 { m.remove(j); j += 1; } m[i];",
            ProofFailed,
        ),
        ("u64, K", "h.m[i];", ProofFailed),
        ("u64, K", "if h.m.has(i) { h.m[i]; }", Proven),
        ("u64, K", "m.get_or(i, k);", Proven),
        ("str, K", r#"m.set("a", k); m["a"];"#, Proven),
        ("str, K", r#"m.set("a", k); m["b"];"#, ProofFailed),
        // Two texts can be equal.
        ("str, K", "m.set(s, k); m.remove(t); m[s];", ProofFailed),
        // A value with a zero needs the key, too.
        ("u64, u64", "m[i];", ProofFailed),
        ("u64, u64", "if m.has(i) { m[i]; }", Proven),
        ("u64, bool", "m[i];", ProofFailed),
        ("u64, bool", "if m.has(i) { m[i]; }", Proven),
        ("str, str", "m[s];", ProofFailed),
        ("str, str", "if m.has(s) { m[s]; }", Proven),
        ("i64, K", "if m.has(3) { m[3]; }", Proven),
        ("i64, K", "if m.has(-1) { m[1]; }", ProofFailed),
        ("i64, K", "m.set(-1, k); m[-1];", Proven),
        ("Key<T>, K", "if m.has(a) { m[a]; }", Proven),
        ("Key<T>, K", "if m.has(a) { m[b]; }", ProofFailed),
        // A proof does not follow these keys.
        ("bool, K", "if m.has(true) { m[true]; }", FallbackSim),
        ("i64, u64", "m[3];", ProofFailed),
        ("i64, u64", "m.set(3, 1); m[3];", Proven),
    ] {
        let source = format!(
            "module m
             struct K {{ q: u64 }}
             enum E {{ A {{ q: u64 }}, B }}
             struct H {{ m: Map<u64, K> }}
             table T {{ v: u64 }}
             fn forget(mut m: Map<u64, K>, i: u64) {{ m.remove(i); }}
             fn f(mut m: Map<{map}>, h: H, k: K, i: u64, s: str, t: str, a: Key<T>, b: Key<T>) -> u64
                 ensures |r| {{ r == 1 }} {{ {body} 1 }}"
        );
        let m = axiom::parser::parse_module(&source).unwrap();
        let check = axiom::check::check_module(&m);
        assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
        let results = verify_module(&m);
        let f = results.iter().find(|v| v.fn_name == "f").unwrap();
        assert_eq!(f.status, status, "{source}\n{f:?}");
        if let Some(example) = &f.counterexample {
            assert_eq!(example.fault, "map_key_missing", "{source}\n{f:?}");
        }
    }
}

#[test]
fn generated_names_do_not_alias_parameters() {
    for (source, status) in [
        (
            "fn f(v: Vec<u64>, len_1: u64) -> u64 CLAIM {
                 let n = v.len(); if n == len_1 { 1 } else { 2 }
             }",
            ProofFailed,
        ),
        (
            "fn f(v: Vec<f64>, len_1: u64) -> u64 CLAIM {
                 let n = v.len(); if n == len_1 { 1 } else { 2 }
             }",
            ProofFailed,
        ),
        (
            "fn f(m: Map<str, u64>, len_1: u64) -> u64 CLAIM {
                 let n = m.len(); if n == len_1 { 1 } else { 2 }
             }",
            ProofFailed,
        ),
        (
            "struct P { a: u64 }
             fn f(p: P, p__a: u64) -> u64 CLAIM { if p.a == p__a { 1 } else { 2 } }",
            ProofFailed,
        ),
    ] {
        assert_claim(source, "r == 1", status);
    }
}

#[test]
fn mutual_recursion_through_contracted_callee_does_not_falsely_prove_decreases() {
    assert_statuses(
        "fn g(n: u64) -> u64 ensures |r| { r == 0 } { f(n) }
         fn f(n: u64) -> u64 decreases { n } ensures |r| { r == 0 } {
             if n == 0 { 0 } else { g(n) }
         }",
        &[("f", FallbackSim)],
    );
    // Non-cyclic contracted helper still proves termination cleanly.
    assert_statuses(
        "fn dec1(n: u64) -> u64 requires { n > 0 } ensures |r| { r == n - 1 } { n - 1 }
         fn f(n: u64) -> u64 decreases { n } ensures |r| { r == 0 } {
             if n == 0 { 0 } else { f(dec1(n)) }
         }",
        &[("dec1", Proven), ("f", Proven)],
    );
}

#[test]
fn proof_failed_is_not_masked_by_earlier_untracked_fallback() {
    // `v.len() + 1` triggers an untracked overflow obligation (FallbackSim),
    // but the postcondition `r == 0` is deterministically false (ProofFailed).
    assert_claim(
        "fn f(v: Vec<u64>) -> u64 CLAIM {
             let tmp = v.len() + 1;
             1
         }",
        "r == 0",
        ProofFailed,
    );
}

#[test]
fn generic_copies_enforce_concurrent_and_arena_ownership() {
    let send_src = "module m
        fn forward<T>(x: T, ch: Channel<Vec<u64>>) uses { Task } {
            ch.send(x);
        }
        fn main() -> u64 uses { Task } {
            let v: Vec<u64> = [];
            let ch = Channel<Vec<u64>>.new();
            forward(v, ch);
            0
        }";
    let m = axiom::parser::parse_module(send_src).unwrap();
    let res = axiom::check::check_module(&m);
    assert!(
        res.diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SEND_REQUIRES_TAKE"),
        "expected CONCURRENT_SEND_REQUIRES_TAKE, got: {:?}",
        res.diagnostics
    );

    let spawn_src = "module m
        fn share_in_spawn<T>(x: T) -> u64 uses { Task } {
            spawn {
                let copy_v = x;
            }
            0
        }
        fn main() -> u64 uses { Task } {
            let v: Vec<u64> = [];
            share_in_spawn(v)
        }";
    let m2 = axiom::parser::parse_module(spawn_src).unwrap();
    let res2 = axiom::check::check_module(&m2);
    assert!(
        res2.diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SHARED_OWNED_HANDLE"),
        "expected CONCURRENT_SHARED_OWNED_HANDLE on generic copy, got: {:?}",
        res2.diagnostics
    );

    let arena_src = "module m
        fn leak_arena<T>(x: T) -> u64 {
            let mut out: T = x;
            arena {
                let inner: T = out;
                out = inner;
            }
            0
        }
        fn main() -> u64 {
            let v: Vec<u64> = [];
            leak_arena(v)
        }";
    let m3 = axiom::parser::parse_module(arena_src).unwrap();
    let res3 = axiom::check::check_module(&m3);
    assert!(
        res3.diagnostics
            .iter()
            .any(|d| d.code == "ARENA_ESCAPE_VIOLATION"),
        "expected ARENA_ESCAPE_VIOLATION on generic copy, got: {:?}",
        res3.diagnostics
    );
}

#[test]
fn smt_builtin_parameter_names_preserve_symbol_identity() {
    for (wrong, right) in [
        (
            "fn f(and: u64, or: u64) -> u64 ensures |r| { r == 1, r * 7 == 7 } { and + or }",
            "fn f(and: u64, or: u64) -> u64 requires { and <= 10, or <= 10 }
                 ensures |r| { r == and + or, r <= 20 } { and + or }",
        ),
        (
            "fn f(a: u64, xor: u64) -> u64 ensures |r| { r == a, xor * a == 0 } { a - xor }",
            "fn f(a: u64, xor: u64) -> u64 requires { a >= xor }
                 ensures |r| { r == a - xor, r <= a } { a - xor }",
        ),
        (
            "fn f(distinct: u64) -> u64 ensures |r| { r == 1, r * 3 == 3 } { distinct }",
            "fn f(distinct: u64) -> u64 requires { distinct <= 10 }
                 ensures |r| { r == distinct, r <= 10 } { distinct }",
        ),
    ] {
        assert_statuses(wrong, &[("f", ProofFailed)]);
        assert_statuses(right, &[("f", Proven)]);
    }

    let prove_ni = |source: &str, name: &str| -> serde_json::Value {
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "axiom_prove",
                "arguments": {
                    "source": format!("module m\n{source}"),
                    "fn": name,
                    "noninterference": true
                }
            }
        });
        let reply =
            axiom::acp::handle_mcp_message(&mut axiom::acp::McpState::default(), &req.to_string())
                .unwrap();
        let response: serde_json::Value = serde_json::from_str(&reply).unwrap();
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };

    let leak = prove_ni(
        "fn f(or: bool, x: u64, s: Secret<owner, u64>) -> u64 {
             let k = audit declassify(s); let z = x / 2 + k / 2; if or { k } else { 0 }
         }",
        "f",
    );
    assert!(
        leak["error"]
            .as_str()
            .is_some_and(|e| e.contains("PROOF_FAILED")),
        "{leak}"
    );
    let safe = prove_ni(
        "fn f(or: bool, x: u64, s: Secret<owner, u64>) -> u64 {
             let k = audit declassify(s); let z = x / 2 + k / 2; if or { x } else { 0 }
         }",
        "f",
    );
    assert_eq!(safe["status"], "PROVEN", "{safe}");
}

#[test]
fn function_parameter_shadowing_a_global_does_not_use_its_body() {
    let inc = "fn inc(x: u64) -> u64 { if x < 100 { x + 1 } else { x } }";
    for (wrong, right) in [
        (
            format!(
                "{inc}
                 fn f(inc: fn(u64) -> u64, x: u64) -> u64
                     requires {{ x < 50 }} ensures |r| {{ r == x + 1 }} {{ inc(x) }}"
            ),
            format!(
                "{inc}
                 fn f(x: u64) -> u64
                     requires {{ x < 50 }} ensures |r| {{ r == x + 1 }} {{ inc(x) }}"
            ),
        ),
        (
            format!(
                "{inc}
                 fn f(g: fn(u64) -> u64, x: u64) -> u64
                     requires {{ x < 50 }} ensures |r| {{ r == x + 1 }} {{ let inc = g; inc(x) }}"
            ),
            format!(
                "{inc}
                 fn f(x: u64) -> u64
                     requires {{ x < 50 }} ensures |r| {{ r == x + 1 }} {{ inc(x) }}"
            ),
        ),
    ] {
        assert_statuses(&wrong, &[("f", FallbackSim)]);
        assert_statuses(&right, &[("f", Proven)]);
    }
}

#[test]
fn signed_vector_proofs_track_the_element_through_reads_and_writes() {
    check_pairs(&[
        (
            "fn f(c: bool) -> Vec<i64> CLAIM { if c { [-7, 2] } else { [] } }",
            "r.len() == 2",
            "r.len() < 3",
        ),
        (
            "fn f(c: bool) -> Vec<i32> CLAIM { if c { [] } else { [-7, 2] } }",
            "r.len() == 0 || r[0] >= 0",
            "r.len() == 0 || r[0] == -7",
        ),
        (
            "fn f(n: u64) -> i64 CLAIM { let v: Vec<i64> = [7, 2]; v[0] }",
            "r == 8",
            "r == 7",
        ),
        (
            "fn f(v: Vec<i64>) -> i64 requires { v.len() > 0 } CLAIM { v[0] }",
            "r >= 0",
            "r == v[0]",
        ),
        (
            "fn f() -> i64 CLAIM { let v: Vec<i32> = [-7, 2]; v[0] / 2 }",
            "r > 2147483647",
            "r == -3",
        ),
        (
            "fn change(mut v: Vec<i64>) { v.set(0, -9); }
             fn f() -> i64 CLAIM { let mut v: Vec<i64> = [7]; change(mut v); v[0] }",
            "r == 7",
            "r == -9",
        ),
        (
            "fn f() -> bool CLAIM { let v = [-7, 2]; v.wrapping_sum() >= 0 }",
            "r",
            "!r",
        ),
    ]);
    assert_claim(
        "fn f(v: Vec<i32>) -> i64 requires { v.len() > 0 } CLAIM { v[0] }",
        "r > 2147483647",
        ProofFailed,
    );
    assert_claim(
        "fn f() -> i64 CLAIM { let v: Vec<i32> = [2147483648]; v[0] }",
        "r == 2147483648",
        ProofFailed,
    );
}

#[test]
fn container_indexing_and_compound_assignment_require_safety() {
    for (wrong, wrong_status, right) in [
        (
            "fn f(v: Vec<i64>, i: u64) -> i64 ensures |r| { r <= 9223372036854775807 } { v[i] }",
            ProofFailed,
            "fn f(v: Vec<i64>, i: u64) -> i64
                 requires { i < v.len() } ensures |r| { r <= 9223372036854775807 } { v[i] }",
        ),
        (
            "struct S { a: u64 }
             fn f(v: Vec<S>, i: u64) -> u64 ensures |r| { r <= 18446744073709551615 } { v[i].a }",
            ProofFailed,
            "struct S { a: u64 }
             fn f(v: Vec<S>, i: u64) -> u64
                 requires { i < v.len() } ensures |r| { r <= 18446744073709551615 } { v[i].a }",
        ),
        (
            r#"fn f(mut m: Map<str, u64>, i: u64) -> u64 ensures |r| { r == i } { m["a"] = m.get_or("a", 0) + 1; i }"#,
            ProofFailed,
            r#"fn f(mut m: Map<str, u64>, i: u64) -> u64 ensures |r| { r == i } { m["a"] = 1; i }"#,
        ),
    ] {
        assert_statuses(wrong, &[("f", wrong_status)]);
        assert_statuses(right, &[("f", Proven)]);
    }
}

#[test]
fn index_assignment_and_call_argument_evaluation_order() {
    for (wrong, right) in [
        (
            "fn reset(mut i: u64) -> u64 { i = 0; 7 }
             fn f(mut v: Vec<u64>, a: u64) -> u64 requires { v.len() == 2 } ensures |r| { r == 7 } {
                 let mut i = a; v[i] = reset(mut i); v[0]
             }",
            "fn reset(mut i: u64) -> u64 { i = 0; 7 }
             fn f(mut v: Vec<u64>, a: u64) -> u64
                 requires { v.len() == 2, a == 0 } ensures |r| { r == 7 } {
                 let mut i = a; v[i] = reset(mut i); v[0]
             }",
        ),
        (
            "fn bump(mut n: u64) -> u64 { n += 1; n }
             fn f(a: u64) -> u64 requires { a == 0 } ensures |r| { r == 1 } {
                 let mut x = a; let mut v = [10, 20, 30]; v[x] = bump(mut x);
                 if v[0] == 10 && v[1] == 1 { 1 } else { 2 }
             }",
            "fn bump(mut n: u64) -> u64 { n += 1; n }
             fn f(a: u64) -> u64 requires { a == 0 } ensures |r| { r == 2 } {
                 let mut x = a; let mut v = [10, 20, 30]; v[x] = bump(mut x);
                 if v[0] == 10 && v[1] == 1 { 1 } else { 2 }
             }",
        ),
        (
            "fn shrink(mut v: Vec<u64>) -> u64 { let x = v.pop(); 7 }
             fn f(mut v: Vec<u64>) -> u64 requires { v.len() == 2 } ensures |r| { r == 7 } {
                 v[1] = shrink(mut v); v[0]
             }",
            "fn shrink(mut v: Vec<u64>) -> u64 { let x = v.pop(); 7 }
             fn f(mut v: Vec<u64>) -> u64 requires { v.len() == 2 } ensures |r| { r == 7 } {
                 v[0] = shrink(mut v); v[0]
             }",
        ),
        (
            "fn two(mut v: Vec<u64>) -> u64 { v[0] = 50; 2 }
             fn f() -> u64 ensures |r| { r == 3 } { let mut v = [1]; v[0] += two(mut v); v[0] }",
            "fn two(mut v: Vec<u64>) -> u64 { v[0] = 50; 2 }
             fn f() -> u64 ensures |r| { r == 52 } { let mut v = [1]; v[0] += two(mut v); v[0] }",
        ),
    ] {
        assert_statuses(wrong, &[("f", ProofFailed)]);
        assert_statuses(right, &[("f", Proven)]);
    }

    assert_statuses(
        "fn pick(v: Vec<u64>, x: u64) -> u64 { v.len() }
         fn shrink(mut v: Vec<u64>) -> u64 { let x = v.pop(); 0 }
         fn f(mut v: Vec<u64>) -> u64 requires { v.len() == 1 } ensures |r| { r == 1 } {
             pick(v, shrink(mut v))
         }",
        &[("f", FallbackSim)],
    );
    // No program can ask what the function gets here.
    for source in [
        "fn add(mut v: Vec<u64>, x: u64) { v.push(x); }
         fn f(mut v: Vec<u64>) -> u64 { add(mut v, v.pop().unwrap_or(0)); v.len() }",
        "fn poke(mut v: Vec<u64>, i: u64, x: u64) requires { i < v.len() } { v[i] = x; }
         fn reset(mut v: Vec<u64>) -> u64 { v = [1]; 7 }
         fn f(mut v: Vec<u64>) requires { v.len() == 5000 } { poke(mut v, 4999, reset(mut v)); }",
        "fn add(mut n: u64, x: u64) { n +%= x; }
         fn inc(mut n: u64) -> u64 { n +%= 1; n }
         fn f() -> u64 { let mut n: u64 = 0; add(mut n, inc(mut n)); n }",
    ] {
        let m = axiom::parser::parse_module(&format!("module m\n{source}")).unwrap();
        let found = axiom::check::check_module(&m).diagnostics;
        let codes: Vec<_> = found.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["MVS_ALIASING_VIOLATION"], "{source}\n{found:?}");
    }
}

#[test]
fn a_change_in_a_struct_that_a_vector_holds_falls_back() {
    for source in [
        "struct P { v: Vec<u64> }
         fn f() -> u64 ensures |r| { r == 1 } {
             let p = new P { v: [1] }; let mut w = [p]; w[0].v.push(2); w[0].v.len()
         }",
        "struct P { v: Vec<u64> }
         fn f() -> u64 ensures |r| { r == 1 } {
             let p = new P { v: [1] }; let mut w: Vec<P> = []; w.push(p); w[0].v.push(2); w[0].v.len()
         }",
    ] {
        assert_statuses(source, &[("f", FallbackSim)]);
    }
}

#[test]
fn tier_blocks_prove_values_and_table_writes() {
    assert_statuses(
        "table T { n: u64 }
         @client fn a(x: u64) -> u64 uses { Net } requires { x <= 100 } ensures |r| { r <= 100 } {
             @server { 100 - x }
         }
         @client fn b(x: u64) -> u64 uses { Net } requires { x <= 100 } ensures |r| { r <= 101 } {
             let y = @server { let d = 100 - x; d }; y + 1
         }
         @client fn c(x: u64) -> u64 uses { Net } requires { x <= 100 } ensures |r| { r <= 99 } {
             @server { 100 - x }
         }
         @client fn put(k: Key<T>, x: u64) -> u64 uses { Net, T } requires { k < T.len() }
             ensures |r| { T[k].n == x && r == x } {
             @server { T[k].n = x; }; T[k].n
         }",
        &[
            ("a", Proven),
            ("b", Proven),
            ("c", ProofFailed),
            ("put", Proven),
        ],
    );
}

#[test]
fn user_and_effect_len_or_eq_are_not_treated_as_string_methods() {
    let m = axiom::parser::parse_module(
        r#"module m
           struct Custom { x: u64 }
           impl Custom { fn len(s: str) -> u64 { 999 } }
           fn victim() -> u64 ensures |r| { r == 5 } { Custom.len("hello") }"#,
    )
    .unwrap();
    assert!(!axiom::check::check_module(&m).has_errors());
    let v = verify_module(&m)
        .into_iter()
        .find(|r| r.fn_name == "victim")
        .unwrap();
    assert_eq!(v.status, ProofFailed, "{v:?}");
    assert_eq!(v.counterexample.unwrap().fault, "postcondition_violated");

    assert_statuses(
        r#"effect Oracle { fn eq(a: str, b: str) -> bool; }
           fn victim() -> bool uses { Oracle } ensures |r| { r } { Oracle.eq("a", "a") }"#,
        &[("victim", FallbackSim)],
    );
}

#[test]
fn container_lent_to_an_effect_falls_back() {
    assert_statuses(
        "effect Sink { fn put(v: Vec<u64>) -> u64; }
         fn f() -> u64 uses { Sink } ensures |r| { r == 0 } {
             let mut v: Vec<u64> = []; Sink.put(v); v.len()
         }",
        &[("f", FallbackSim)],
    );
}

#[test]
fn callers_follow_method_bodies_and_check_method_safety() {
    assert_statuses(
        "struct C { n: u64 }
         impl C {
             fn inc(mut self) { self.n += 1; }
             fn get(self) -> u64 { self.n }
             fn new(n: u64) -> C { new C { n } }
             fn div(self, d: u64) -> u64 { self.n / d }
             fn pick(self, k: u64) -> u64 {
                 if k == 0 { 1 }
                 else { if k == 1 { 2 } else { if k == 2 { 3 } else { if k == 3 { 4 } else { 5 } } } }
             }
         }
         fn f() -> u64 ensures |r| { r == 8 } { let mut c = C.new(7); c.inc(); c.get() }
         fn g(c: C, d: u64) -> u64 ensures |r| { r <= c.n } { c.div(d) }
         fn h(c: C, d: u64) -> u64 requires { d > 0 } ensures |r| { r <= c.n } { c.div(d) }
         fn k(c: C, d: u64) -> u64 ensures |r| { r < 6 } { c.pick(d) }",
        &[
            ("f", Proven),
            ("g", ProofFailed),
            ("h", Proven),
            ("k", Proven),
        ],
    );
}

#[test]
fn methods_follow_borrowed_and_mut_containers() {
    assert_statuses(
        "struct B { n: u64 }
         impl B {
             fn look(self, v: Vec<u64>) -> u64 { v.len() }
             fn add(self, mut v: Vec<u64>) { v.push(self.n); }
         }
         fn g(b: B) -> u64 ensures |r| { r == 0 } {
             let mut v: Vec<u64> = []; b.look(v); v.len()
         }
         fn h(b: B) -> u64 ensures |r| { r == b.n } {
             let mut v: Vec<u64> = []; b.add(mut v); v[0]
         }",
        &[("g", Proven), ("h", Proven)],
    );
}

#[test]
fn nested_mut_field_calls_and_methods_in_loops_prove_and_run() {
    let source = "struct T { n: u64 }
        struct Node { t: T, u: T }
        impl T { fn bump(mut self) { self.n += 1; } }
        fn set(mut x: u64) { x = 5; }
        fn f() -> u64 ensures |r| { r == 312 } {
            let mut k = new Node { t: new T { n: 1 }, u: new T { n: 2 } };
            k.t.bump();
            k.t.bump();
            let mut n = k.t.n * 100;
            k.u.bump();
            set(mut k.t.n);
            n = n + k.u.n + k.t.n + 4;
            n
        }
        fn loopy() -> u64 ensures |r| { r == 3 } {
            let mut c = new T { n: 0 };
            let mut i: u64 = 0;
            while i < 3 invariant { c.n == i, i <= 3 } { c.bump(); i += 1; }
            c.n
        }
        fn main() -> u64 { f() + loopy() }";
    assert_statuses(source, &[("f", Proven), ("loopy", Proven)]);
    let m = axiom::parser::parse_module(&format!("module m\n{source}")).unwrap();
    let mut interp = axiom::runtime::interpreter::Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).unwrap().as_i128(),
        Some(315)
    );
}

#[test]
fn decreases_checks_recursion_through_a_method() {
    assert_statuses(
        "struct R { n: u64 }
         impl R {
             fn down(self, k: u64) -> u64 { if k == 0 { 0 } else { self.down(k - 1) } }
             fn call(self, k: u64) -> u64 { spin(k) }
         }
         fn spin(k: u64) -> u64 decreases { k } { let r = new R { n: 1 }; r.call(k) }",
        &[("spin", ProofFailed)],
    );
}

#[test]
fn trait_generic_table_and_value_methods_prove_in_callers() {
    for (source, expected) in [
        (
            "struct A { n: u64 }
             struct B { n: u64 }
             trait Z { fn z(self) -> u64; }
             impl Z for A { fn z(self) -> u64 { 1 } }
             impl Z for B { fn z(self) -> u64 { 2 } }
             fn f(a: A, b: B) -> u64 ensures |r| { r == 12 } { a.z() * 10 + b.z() }",
            &[("f", Proven)][..],
        ),
        (
            "struct Box<T> { v: T }
             impl<T> Box<T> {
                 fn get(self) -> T { self.v }
                 fn put(mut self, v: T) { self.v = v; }
             }
             fn f() -> u64 ensures |r| { r == 7 } {
                 let mut b: Box<u64> = new Box<u64> { v: 3 }; b.put(7); b.get()
             }",
            &[("f", Proven)],
        ),
        (
            "table T { a: u64 }
             struct A { n: u64 }
             impl A {
                 fn wipe(self) uses { T } { T[0].a = self.n; }
                 fn drop2(take self) -> u64 { self.n }
             }
             fn f(x: A) -> u64 uses { T } requires { T.len() > 0 }
                 ensures |r| { r == old(T[0].a) } { x.wipe(); T[0].a }
             fn g(x: A) -> u64 uses { T } requires { T.len() > 0 }
                 ensures |r| { r == x.n } { x.wipe(); T[0].a }",
            &[("f", ProofFailed), ("g", Proven)],
        ),
        (
            "struct A { n: u64 }
             impl A {
                 fn n2(self) -> u64 { let n = self.n; let r = n + 1; r }
                 fn inc(mut self) -> u64 { self.n += 1; self.n }
             }
             fn f() -> u64 ensures |r| { r == 126 } {
                 let n: u64 = 5; let mut a = new A { n: 1 };
                 let r = a.inc() * 10 + a.n * 50 + n + 1; r
             }
             fn g() -> u64 ensures |r| { r == 6 } {
                 let mut a = new A { n: 1 }; let mut b = new A { n: 0 };
                 a.n2() + a.inc() + b.n2() + a.n - b.inc()
             }",
            &[("f", Proven), ("g", Proven)],
        ),
    ] {
        assert_statuses(source, expected);
    }
}
