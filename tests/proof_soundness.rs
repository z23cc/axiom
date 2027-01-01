use crate::support;

use axiom::smt::VerifyStatus::{FallbackSim, ProofFailed, Proven};
use axiom::smt::{FnVerification, VerifyStatus, verify_module};
use serde_json::{Value, json};

include!("support/proof_cases.rs");

fn verify(source: &str) -> Vec<FnVerification> {
    let m = axiom::parser::parse_module(source).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
    verify_module(&m)
}

fn assert_f(source: &str, expected: VerifyStatus) {
    let rows = verify(source);
    let f = rows.iter().find(|r| r.fn_name == "f").unwrap();
    assert_eq!(f.status, expected, "{source}\n{f:?}");
}

#[test]
fn calls_and_moves_change_what_a_contract_can_read() {
    for (source, status, before, after) in [
        (CHANGED_TAKE, ProofFailed, "r == 1", "r == 0"),
        (
            MOVED_VECTOR,
            FallbackSim,
            "ensures { v.len() == 0 }",
            "ensures { old(v.len()) == 0 }",
        ),
        (NESTED_VECTOR, FallbackSim, "w.len() == n", "z.len() == 0"),
        (
            "module m
             fn f() -> bool ensures |r| { r } {
                 let vv = [[1]]; let b = vv[0]; let n = b.len(); let mut a = [2];
                 let mut i = 1;
                 while i > 0 invariant { i <= 1 } decreases { i } { a = vv[0]; i -= 1; }
                 a.clear(); b.len() == n
             }",
            FallbackSim,
            "b.len() == n",
            "a.len() == 0",
        ),
        (USER_NEW, ProofFailed, "r == 0", "r == 1"),
        (
            SIGNED_JOIN,
            ProofFailed,
            "ensures",
            "requires { u <= 100 } ensures",
        ),
    ] {
        assert_f(source, status);
        assert_f(&source.replace(before, after), Proven);
    }
}

#[test]
fn taking_a_parameter_need_not_change_its_value() {
    for source in [
        "module m
         fn id(take x: Vec<u64>) -> u64 ensures |r| { r == x.len() } { x.len() }
         fn f() -> u64 ensures |r| { r == 1 } { id(take [1]) }",
        "module m
         fn eat(take n: u64) {}
         fn id(take x: u64) -> u64 ensures |r| { r == x } { let r = x; eat(take x); r }
         fn f() -> u64 ensures |r| { r == 1 } { id(take 1) }",
    ] {
        assert_f(source, Proven);
    }
}

#[test]
fn a_short_circuit_branch_can_change_a_shadowed_container() {
    assert_f(
        "module m
         struct S { w: Vec<u64> }
         fn clear_s(mut s: S) -> bool { s.w.clear(); true }
         fn f(take v: Vec<u64>, k: u64) requires { v.len() == 1 } ensures { v.len() == 1 } {
             let mut s = new S { w: v };
             let v: u64 = 0;
             let ok = (k / 2 == 123456789) && clear_s(mut s);
         }",
        FallbackSim,
    );
}

#[test]
fn an_argument_can_change_the_receiver_of_the_same_call() {
    assert_f(
        "module m
         struct S { a: u64 }
         impl S { fn get(self, dummy: u64) -> u64 { self.a } }
         fn zero(mut s: S) -> u64 { s.a = 0; 1 }
         fn f(k: u64) -> u64 ensures |r| { r == 0 } {
             if k / 2 == 123456789 {
                 let mut s = new S { a: 5 };
                 return s.get(zero(mut s));
             }
             0
         }",
        FallbackSim,
    );
}

#[test]
fn the_result_name_hides_a_parameter_only_in_the_postcondition() {
    // Tier 0 refuses the name, and the proof does not depend on that.
    let m = axiom::parser::parse_module(SHADOWED_PARAMETER).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(check.diagnostics.iter().any(|d| d.code == "ENSURES_SHADOW"));
    let status = |source: &str| {
        let m = axiom::parser::parse_module(source).unwrap();
        let rows = verify_module(&m);
        rows.into_iter().find(|r| r.fn_name == "f").unwrap().status
    };
    assert_eq!(status(SHADOWED_PARAMETER), ProofFailed);
    let right = SHADOWED_PARAMETER.replace("g(mut x); x", "g(mut x)");
    assert_eq!(status(&right), Proven);
}

#[test]
fn drops_can_change_tables_or_fault() {
    // Clearing a map of values with destructors needs simulation even for a true claim.
    assert_f(CLEAR_MAP, FallbackSim);
    for (source, before, after) in [
        (GENERIC_DROP, "old(T.len())", "old(T.len()) + 1"),
        (FAULTING_DROP, "n: 0", "n: 1"),
    ] {
        assert_f(source, ProofFailed);
        assert_f(&source.replace(before, after), Proven);
    }
}

#[test]
fn a_drop_checks_the_arguments_of_a_foreign_call() {
    let source = "module m
        extern fn abs(x: i32) -> i32;
        struct Bad { n: u64 }
        impl Drop for Bad { fn drop(self) uses { Ffi } { abs(I64.from_bits(self.n)); } }
        fn f(n: u64) uses { Ffi } ensures { true } { let b = new Bad { n }; }";
    assert_f(source, ProofFailed);
    assert_f(
        &source
            .replace("I64.from_bits(self.n)", "self.n")
            .replace("u64", "i32"),
        Proven,
    );
    assert_f(
        "module m
         extern fn c_close(h: u64) uses { Ffi };
         struct Boxed { h: u64 }
         struct D { n: u64 }
         fn boom(n: u64) -> Boxed { new Boxed { h: 1 / n } }
         impl Drop for D { fn drop(self) uses { Ffi } { c_close(boom(self.n).h); } }
         fn f(k: u64) uses { Ffi } ensures { true } {
             if k / 2 == 123456789 { let d = new D { n: 0 }; }
         }",
        ProofFailed,
    );
}

#[test]
fn a_drop_keeps_the_value_and_effects_of_a_container_binding() {
    assert_f(
        "module m
         table T { x: u64 }
         struct D { n: u64 }
         fn side_effect(n: u64) -> Vec<u64> uses { T } { T.insert(1 / n); [1] }
         impl Drop for D { fn drop(self) uses { T } { let v = side_effect(self.n); } }
         fn f(k: u64) uses { T } ensures { T.len() == old(T.len()) } {
             if k / 2 == 123456789 { let d = new D { n: 0 }; }
         }",
        ProofFailed,
    );
    assert_f(
        "module m
         struct D { n: u64 }
         impl Drop for D { fn drop(self) { let v = [1]; let m = v.len(); } }
         fn f() ensures { true } { let d = new D { n: 1 }; }",
        Proven,
    );
}

#[test]
fn a_proof_accounts_for_calls_in_clauses_and_loop_conditions() {
    for (source, status, valid) in [
        (
            RECURSIVE_CLAUSE,
            FallbackSim,
            "module m
            fn d() -> bool ensures |r| { r } { true }
            fn f() -> u64 ensures |r| { d(), r == 1 } { 1 }",
        ),
        (
            RECURSIVE_INVARIANT,
            FallbackSim,
            "module m
            fn ok() -> bool { true }
            fn f() -> bool ensures { true } { while false invariant { ok() } { } true }",
        ),
        (
            LOOP_CONDITION,
            ProofFailed,
            "module m
            fn down(mut n: u64) -> bool requires { n <= 1 }
                ensures |r| { n == 0, r == (old(n) == 1) } {
                let yes = n == 1; n = 0; yes
            }
            fn f() ensures { true } {
                let mut n = 1;
                while down(mut n) invariant { n <= 1 } decreases { n } { }
            }",
        ),
        (
            CALLBACK,
            FallbackSim,
            "module m
            effect E { fn op() -> u64; }
            fn h() -> u64 uses { E } ensures { true } { E.op() }
            fn f() -> u64 uses { E } ensures { true } { h() }
            fn main() -> u64 { handle f() with E { op() => 1 } }",
        ),
    ] {
        assert_f(source, status);
        assert_f(valid, Proven);
    }
}

#[test]
fn a_method_can_fault_in_or_after_a_loop() {
    // The prover cannot follow these loops without invariants.
    for source in [
        METHOD_LOOP,
        "module m
         struct Cell { n: u64 }
         impl Cell {
             fn next(self) -> u64 {
                 let mut i: u64 = 0; while i < self.n && i < 1 { i += 1; }
                 self.n + 1
             }
         }
         fn f(n: u64) -> u64 ensures |r| { r == r } {
             let cell = new Cell { n }; cell.next()
         }",
    ] {
        assert_f(source, FallbackSim);
    }
    assert_f(
        &METHOD_LOOP.replace("for i in 0..k { 1 / i; }", "if k != 0 { 1 / k; }"),
        Proven,
    );
}

#[test]
fn a_type_parameter_can_have_the_name_of_a_module_effect_or_table() {
    for (declaration, param, method) in [
        ("", "Str", "len"),
        ("effect E { fn op() -> u64; }", "E", "go"),
        ("table Row { id: u64, v: u64 }", "Row", "get"),
    ] {
        let source = format!(
            "module m
             {declaration}
             trait P {{ fn {method}(self) -> u64; }}
             struct Bomb {{ a: u64 }}
             impl P for Bomb {{ fn {method}(self) -> u64 {{ 10 / self.a }} }}
             fn f<{param}: P>(x: {param}) -> u64 ensures |r| {{ r <= 100 }} {{
                 let v = x.{method}(); if v > 100 {{ 100 }} else {{ v }}
             }}
             fn main() -> u64 {{ f(new Bomb {{ a: 0 }}) }}"
        );
        assert_f(&source, FallbackSim);
        assert_f(&source.replace("10 / self.a", "10"), Proven);
    }
}

#[test]
fn a_bound_method_must_be_safe_for_every_implementation() {
    for (source, status) in [
        (
            "module m
             trait P { fn put(self) -> u64; }
             struct S { a: u64 }
             impl P for S { fn put(self) -> u64 { self.a } }
             fn f<X: P>(x: X) -> u64 ensures |r| { r <= 100 } { let v = x.put(); if v > 100 { 100 } else { v } }
             fn main() -> u64 { f(new S { a: 500 }) }",
            Proven,
        ),
        (
            "module m
             trait P { fn put(self) -> u64; }
             struct S { a: u64 }
             impl P for S { fn put(self) -> u64 { self.a + 1 } }
             fn f<X: P>(x: X) -> u64 ensures |r| { r <= 100 } { let v = x.put(); if v > 100 { 100 } else { v } }
             fn main() -> u64 { f(new S { a: 18446744073709551615 }) }",
            FallbackSim,
        ),
        (
            "module m
             trait P { fn put(self) -> u64; }
             struct S { a: u64 }
             struct R { a: u64 }
             impl P for S { fn put(self) -> u64 { self.a } }
             impl P for R { fn put(self) -> u64 { self.a * 2 } }
             fn f<X: P>(x: X) -> u64 ensures |r| { r <= 100 } { let v = x.put(); if v > 100 { 100 } else { v } }
             fn main() -> u64 { f(new R { a: 18446744073709551615 }) }",
            FallbackSim,
        ),
        (
            "module m
             trait P { fn put(self) -> u64; }
             trait Q { fn inc(self, n: u64) -> u64; }
             struct S { a: u64 }
             impl P for S { fn put(self) -> u64 { self.a } }
             impl Q for S { fn inc(self, n: u64) -> u64 { n + 1 } }
             fn f<X: P + Q>(x: X, n: u64) -> u64 ensures |r| { r <= 100 } { let v = x.inc(n); if v > 100 { 100 } else { v } }
             fn main() -> u64 { f(new S { a: 5 }, 18446744073709551615) }",
            ProofFailed,
        ),
        (
            "module m
             trait Q { fn inc(self, n: u64) -> u64; }
             struct S { a: u64 }
             impl Q for S { fn inc(self, n: u64) -> u64 { n + 1 } }
             fn f<X: Q>(x: X, n: u64) -> u64 requires { n < 50 } ensures |r| { r <= 100 } { let v = x.inc(n); if v > 100 { 100 } else { v } }
             fn main() -> u64 { f(new S { a: 5 }, 4) }",
            Proven,
        ),
        (
            "module m
             trait Q { fn add(self, o: Self) -> u64; }
             struct S { a: u64 }
             impl Q for S { fn add(self, o: S) -> u64 { self.a + o.a } }
             fn f<X: Q>(x: X, y: X) -> u64 ensures |r| { r <= 100 } { let v = x.add(y); if v > 100 { 100 } else { v } }
             fn main() -> u64 { f(new S { a: 5 }, new S { a: 18446744073709551615 }) }",
            FallbackSim,
        ),
        (
            "module m
             table T { v: u64 }
             trait P { fn put(self) -> u64 uses { T }; }
             struct S { k: Key<T> }
             impl P for S { fn put(self) -> u64 uses { T } { T[self.k].v = 9; 1 } }
             fn f<X: P>(x: X, k: Key<T>) -> bool uses { T } requires { k < T.len() } ensures |r| { r } { T[k].v = 1; let z = x.put(); T[k].v == 1 }
             fn main() -> bool uses { T } { let k = T.insert(3); f(new S { k }, k) }",
            FallbackSim,
        ),
        (
            "module m
             trait P { fn add(self, mut v: Vec<u64>) -> u64; }
             struct S { v: u64 }
             impl P for S { fn add(self, mut v: Vec<u64>) -> u64 { v.push(1); 1 } }
             fn f<X: P>(x: X, mut v: Vec<u64>) -> bool ensures |r| { r } { let n = v.len(); let z = x.add(mut v); v.len() == n }
             fn main() -> bool { let mut v = [1]; f(new S { v: 1 }, mut v) }",
            FallbackSim,
        ),
        (
            "module m
             trait P { fn put(self) -> u64; }
             struct S { a: u64 }
             impl P for S { fn put(self) -> u64 { while self.a > 0 { } 1 } }
             fn f<X: P>(x: X) -> u64 ensures |r| { r == 5 } { let v = x.put(); if v == 1 { 5 } else { 5 } }
             fn main() -> u64 { f(new S { a: 0 }) }",
            FallbackSim,
        ),
    ] {
        assert_f(source, status);
    }
}

#[test]
fn a_method_on_a_result_can_have_effects_outside_its_receiver() {
    for (source, status) in [
        (
            "module m
             struct P { a: u64, b: u64 }
             struct Q { p: P }
             impl P { fn inc(mut self, x: u64) { self.a = x; } }
             fn make(mut n: u64) -> Q requires { n < 100 } ensures |r| { n == old(n) + 1 } { n += 1; new Q { p: new P { a: 1, b: 100 } } }
             fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut n: u64 = 0; make(mut n).p.inc(x); n }
             fn main() -> u64 { f(1) }",
            Proven,
        ),
        (
            "module m
             struct P { a: u64 }
             impl P { fn inc(mut self) { self.a = 2; } }
             fn id(p: P) -> P { p }
             fn f() -> u64 ensures |r| { r == 1 } { let mut v = new P { a: 1 }; id(v).inc(); v.a }
             fn main() -> u64 { f() }",
            Proven,
        ),
        (
            "module m
             table T { v: u64 }
             struct P { k: Key<T> }
             impl P { fn inc(mut self) uses { T } { T[self.k].v = 2; } }
             fn id(p: P) -> P { p }
             fn f(k: Key<T>) -> bool uses { T } requires { k < T.len() } ensures |r| { r } { T[k].v = 1; id(new P { k }).inc(); T[k].v == 1 }
             fn main() -> bool uses { T } { let k = T.insert(3); f(k) }",
            ProofFailed,
        ),
    ] {
        assert_f(source, status);
    }
}

#[test]
fn a_module_with_drops_reports_only_source_names() {
    let source = "module m
        struct T { a: u64 }
        impl Drop for T { fn drop(self) { 10 / self.a; } }
        fn unused<X>(x: X, n: u64) -> u64 requires { n < 5 } ensures |r| { r == n + 1 } { n + 1 }
        fn f(n: u64) ensures { true } { let t = new T { a: n }; }
        fn shadow(n: u64) -> u64 requires { n < 9 } ensures |r| { r == n } {
            let mut i: u64 = 0;
            if n > 3 { let i: u64 = 5; while i > 9 invariant { i > 6 } decreases { i } { } }
            i
        }
        fn main() { f(0); }";
    let rows = verify(source);
    for (name, status) in [
        ("unused", Proven),
        ("f", ProofFailed),
        ("shadow", ProofFailed),
    ] {
        let row = rows.iter().find(|r| r.fn_name == name).unwrap();
        assert_eq!(row.status, status, "{row:?}");
        if status == ProofFailed {
            assert!(row.counterexample.is_some(), "{row:?}");
        }
    }
    let (report, _) = support::cli(source, &["check", "--json"], 2);
    let json: Value = serde_json::from_str(&report).unwrap();
    assert!(
        json["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "unused")
    );
    for text in [format!("{rows:?}"), report] {
        for generated in ["T__drop", "__ax_drop_glue_", "$local_"] {
            assert!(!text.contains(generated), "{text}");
        }
    }
}

#[test]
fn check_reports_runs_only_for_proven_functions() {
    let proven = "module m\nfn f() -> u64 ensures |r| { r == 1 } { 1 }";
    let unchecked = "module m\nfn f() -> u64 { 1 }";
    for flags in [&[][..], &["--no-cache"], &["--incremental"]] {
        let mut args = vec!["check"];
        args.extend_from_slice(flags);
        let (human, _) = support::cli(proven, &args, 0);
        assert!(
            human.contains("recheck: 1 runs agree with the proof"),
            "{human}"
        );
        let (human, _) = support::cli(unchecked, &args, 0);
        assert!(!human.contains("recheck:"), "{human}");

        args.push("--json");
        let report = |source| {
            let (out, _) = support::cli(source, &args, 0);
            serde_json::from_str::<Value>(&out).unwrap()
        };
        assert_eq!(
            report(proven)["proof_rechecks"],
            json!([{
                "fn": "f", "result": "AGREES", "runs": 1, "reason": null, "regression_test": null
            }])
        );
        assert_eq!(report(unchecked)["proof_rechecks"], json!([]));
    }
}

#[test]
fn a_contract_can_leave_two_mutable_arguments_aliased() {
    let source = "module m
        fn g(mut a: Vec<Vec<u64>>, mut x: Vec<u64>)
            requires { a.len() == 1 } ensures { a.len() == 1 } { x = a[0]; }
        fn f(mut a: Vec<Vec<u64>>) -> u64 requires { a.len() == 1 } ensures |r| { r == 0 } {
            let mut x: Vec<u64> = [];
            g(mut a, mut x);
            let n = x.len();
            let mut y = a[0]; y.push(1);
            x.len() - n
        }";
    assert!(
        verify(source)
            .iter()
            .any(|r| r.fn_name == "f" && r.status != Proven)
    );
}

#[test]
fn unrelated_drop_keeps_container_assignments_and_moves_provable() {
    assert_f(
        "module m
        struct D { n: u64 }
        impl Drop for D { fn drop(self) { 1 / self.n; } }
        fn eat(take v: Vec<u64>) -> u64 { 1 }
        fn f(b: bool) -> u64 ensures |r| { r <= 1 } {
            let mut v = [1, 2]; v = [3];
            let n = if b { eat(take v) } else { 0 }; n
        }",
        Proven,
    );
}

#[test]
fn recheck_charges_for_text_growth() {
    let source = r#"module m
        fn f() -> str ensures { true } {
            let mut out = "a";
            let mut i: u64 = 0;
            while i < 19 invariant { i <= 19 } decreases { 19 - i } {
                out = f"{out}{out}"; i += 1;
            }
            out
        }"#;
    let (out, _) = support::cli(source, &["check", "--json"], 0);
    let report: Value = serde_json::from_str(&out).unwrap();
    let result = &report["proof_rechecks"][0];
    assert_eq!(result["result"], "NOT_RUN", "{out}");
    assert!(result["reason"].as_str().unwrap().contains("steps"));
}

/// A proof does not know the text of an f-string, but each part of it runs.
#[test]
fn a_proof_follows_the_parts_of_an_f_string_but_not_its_text() {
    for (function, status) in [
        (
            "fn f(n: u64) -> u64 ensures |r| { r == n } { let t = f\"n={n / 2}\"; n }",
            "PROVEN",
        ),
        (
            "fn f(n: u64) -> u64 ensures |r| { r == n } { let t = f\"{n + 1}\"; n }",
            "PROOF_FAILED",
        ),
        (
            "fn f(n: u64, d: u64) -> u64 ensures |r| { r == n } { let t = f\"{n / d}\"; n }",
            "PROOF_FAILED",
        ),
        (
            "fn f(n: u64) -> str ensures |r| { r == \"7\" } { f\"{n}\" }",
            "FALLBACK_SIM",
        ),
        (
            "fn f(n: u64) -> str ensures |r| { r == f\"{n}\" } { f\"{n}\" }",
            "FALLBACK_SIM",
        ),
    ] {
        let source = format!("module m\n{function}");
        let (_, out, _) = support::outcome(&source, &[], &["check", "--json", "--no-cache"]);
        let report: Value = serde_json::from_str(&out).unwrap();
        let proof = &report["tier1_verifications"][0];
        assert_eq!(proof["status"], status, "{function}: {out}");
    }
}
