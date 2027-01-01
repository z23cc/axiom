use crate::engines;
use axiom::{
    check::check_module,
    parser::parse_module,
    runtime::interpreter::Interpreter,
    smt::{VerifyStatus::*, verify_module, verify_single_fn},
    stdlib::link_referenced_stdlib,
};

fn verify(source: &str, cases: &[(&str, axiom::smt::VerifyStatus)]) {
    let mut m = parse_module(source).unwrap();
    link_referenced_stdlib(&mut m);
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let proofs = verify_module(&m);
    for (name, expected) in cases {
        let proof = proofs.iter().find(|p| p.fn_name == *name).unwrap();
        assert_eq!(proof.status, *expected, "{name}: {proof:?}");
    }
}

#[test]
fn exact_sums_use_the_current_length() {
    verify(
        r#"module sums
        fn one(x: u64) -> u64 ensures |r| { r == x } {
            let mut v: Vec<u64> = []; v.push(x); v.wrapping_sum()
        }
        fn input(v: Vec<u64>) -> u64 requires { v.len() == 1 } ensures |r| { r == v[0] } { v.wrapping_sum() }
        fn reversed(v: Vec<u64>) -> u64 requires { 2 == v.len() }
            ensures |r| { r == v[0] +% v[1] } { v.wrapping_sum() }
        fn bad(v: Vec<u64>) -> u64 requires { v.len() == 1 }
            ensures |r| { r == 42 } { v.wrapping_sum() }
        fn may_have_one(v: Vec<u64>) -> u64 requires { v.len() <= 1 }
            ensures |r| { r == 0 } { v.wrapping_sum() }
        fn changed(mut v: Vec<u64>) -> u64 requires { v.len() == 0 }
            ensures |r| { r == 0 } { v.push(7); v.wrapping_sum() }
        fn bounded(v: Vec<u8>) -> u64 requires { v.len() == 16 }
            ensures |r| { r <= 4080 } { v.wrapping_sum() }
        fn too_big(v: Vec<u8>) -> u64 requires { v.len() == 17 }
            ensures |r| { r <= 4335 } { v.wrapping_sum() }
        "#,
        &[
            ("one", Proven),
            ("input", Proven),
            ("reversed", Proven),
            ("bad", ProofFailed),
            ("may_have_one", ProofFailed),
            ("changed", ProofFailed),
            ("bounded", Proven),
            ("too_big", FallbackSim),
        ],
    );
}

#[test]
fn exact_input_length_follows_push_and_pop_without_reusing_stale_facts() {
    verify(
        r#"module mutations
        fn append(mut v: Vec<u64>, x: u64) -> u64 requires { v.len() == 0 }
            ensures |r| { r == x } { v.push(x); v.wrapping_sum() }
        fn truncate(mut v: Vec<u8>) -> u64 requires { 0 == v.len() }
            ensures |r| { r == 1 } { let x: u64 = 257; v.push(x & 255); v.wrapping_sum() }
        fn remove(mut v: Vec<u64>) -> u64 requires { v.len() == 1 }
            ensures |r| { r == 0 } { let x = v.pop(); v.wrapping_sum() }
        fn empty(mut v: Vec<u64>) -> u64 requires { v.len() == 0 }
            ensures |r| { r == 42 } { let x = v.pop(); v.push(42); v.wrapping_sum() }
        fn replace(mut v: Vec<u64>) -> u64 requires { v.len() == 1 }
            ensures |r| { r == 0 } { let x = v.pop(); v.push(42); v.wrapping_sum() }
        fn append_to_maybe_nonempty(mut v: Vec<u64>) -> u64 requires { v.len() <= 1 }
            ensures |r| { r == 42 } { v.push(42); v.wrapping_sum() }
        fn limit(mut v: Vec<u8>) -> u64 requires { v.len() == 15 }
            ensures |r| { r <= 4080 } { v.push(255); v.wrapping_sum() }
        fn over(mut v: Vec<u8>) -> u64 requires { v.len() == 16 }
            ensures |r| { r <= 4335 } { v.push(255); v.wrapping_sum() }
        "#,
        &[
            ("append", Proven),
            ("truncate", Proven),
            ("remove", Proven),
            ("empty", Proven),
            ("replace", ProofFailed),
            ("append_to_maybe_nonempty", ProofFailed),
            ("limit", Proven),
            ("over", FallbackSim),
        ],
    );
}

#[test]
fn bounded_byte_sums_respect_each_supported_upper_bound() {
    for max in 0..=16 {
        verify(
            &format!(
                "module bytes
                fn capped(v: Vec<u8>) -> u64 requires {{ v.len() <= {max} }}
                    ensures |r| {{ r <= {} }} {{ v.wrapping_sum() }}",
                max * 255
            ),
            &[("capped", Proven)],
        );
    }
}

#[test]
fn guarded_sums_count_only_present_elements_and_wrap() {
    verify(
        r#"module guarded
        fn prefix(v: Vec<u64>) -> u64 requires { v.len() < 3 }
            ensures |r| { v.len() != 0 || r == 0,
                          v.len() != 1 || r == v[0],
                          v.len() != 2 || r == v[0] +% v[1] } { v.wrapping_sum() }
        fn reversed(v: Vec<u8>) -> u64 requires { 16 >= v.len() }
            ensures |r| { r <= 4080 } { v.wrapping_sum() }
        fn strict(v: Vec<u8>) -> u64 requires { 17 > v.len() }
            ensures |r| { r <= 4080 } { v.wrapping_sum() }
        fn too_low(v: Vec<u8>) -> u64 requires { v.len() <= 16 }
            ensures |r| { r < 4080 } { v.wrapping_sum() }
        "#,
        &[
            ("prefix", Proven),
            ("reversed", Proven),
            ("strict", Proven),
            ("too_low", ProofFailed),
        ],
    );
}

#[test]
fn guarded_sums_follow_push_and_saturating_pop() {
    verify(
        r#"module updates
        fn append(mut v: Vec<u8>) -> u64 requires { v.len() <= 15 }
            ensures |r| { r >= 1, r <= 3826 } { let x: u64 = 257; v.push(x & 255); v.wrapping_sum() }
        fn remove(mut v: Vec<u64>) -> u64 requires { v.len() <= 1 }
            ensures |r| { r == 0 } { let x = v.pop(); v.wrapping_sum() }
        fn back_in_range(mut v: Vec<u8>) -> u64 requires { v.len() <= 17 }
            ensures |r| { r <= 4080 } { let x = v.pop(); v.wrapping_sum() }
        fn may_remain(mut v: Vec<u64>) -> u64 requires { v.len() <= 2 }
            ensures |r| { r == 0 } { let x = v.pop(); v.wrapping_sum() }
        fn over(mut v: Vec<u8>) -> u64 requires { v.len() <= 16 }
            ensures |r| { r <= 4335 } { v.push(255); v.wrapping_sum() }
        "#,
        &[
            ("append", Proven),
            ("remove", Proven),
            ("back_in_range", Proven),
            ("may_remain", ProofFailed),
            ("over", FallbackSim),
        ],
    );
}

#[test]
fn sums_without_a_supported_upper_bound_fall_back() {
    verify(
        r#"module unsupported
        fn large(v: Vec<u8>) -> u64 requires { v.len() <= 17 }
            ensures |r| { r <= 4335 } { v.wrapping_sum() }
        fn unbounded(v: Vec<u64>) -> u64 ensures |r| { r == 0 } { v.wrapping_sum() }
        fn lower(v: Vec<u64>) -> u64 requires { v.len() >= 1 }
            ensures |r| { r == 0 } { v.wrapping_sum() }
        "#,
        &[
            ("large", FallbackSim),
            ("unbounded", FallbackSim),
            ("lower", FallbackSim),
        ],
    );
}

#[test]
fn guarded_sum_does_not_hide_an_earlier_bounds_fault() {
    let module = parse_module(
        r#"module faults
        fn first(v: Vec<u64>) -> u64 requires { v.len() <= 1 }
            ensures |r| { r == 0 } { let x = v[0]; v.wrapping_sum() }"#,
    )
    .unwrap();
    let check = check_module(&module);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let proof = verify_single_fn(&module, "first").unwrap();
    assert_eq!(proof.status, ProofFailed, "{proof:?}");
    assert_eq!(
        proof.counterexample.unwrap().fault,
        "vec_index_out_of_bounds"
    );
}

#[test]
fn push_of_pop_does_not_force_an_even_sum() {
    verify(
        r#"module parity
        fn even(mut v: Vec<u64>) -> u64 requires { v.len() <= 1 }
            ensures |r| { r % 2 == 0 } { v.push(v.pop().unwrap_or(0)); v.wrapping_sum() }"#,
        &[("even", ProofFailed)],
    );
}

#[test]
fn push_of_pop_restores_a_single_element() {
    let source = r#"module restore
        fn main() -> u64 ensures |r| { r == 5 } {
            let mut v: Vec<u64> = []; v.push(5); v.push(v.pop().unwrap_or(0)); v.wrapping_sum()
        }"#;
    let module = parse_module(source).unwrap();
    let mut interp = Interpreter::new(&module, 1);
    assert_eq!(interp.call_fn("main", &mut []).unwrap().as_i128(), Some(5));
    verify(source, &[("main", Proven)]);
}

#[test]
fn get_checks_bounds_after_popping_its_index() {
    let mut module = parse_module(
        r#"module popped_index
        fn read(mut v: Vec<u64>) -> u64 requires { v.len() == 1, v[0] == 0 }
            ensures |r| { r == 0 } { v[v.pop().unwrap_or(0)] }"#,
    )
    .unwrap();
    link_referenced_stdlib(&mut module);
    let check = check_module(&module);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let proof = verify_module(&module).remove(0);
    assert_eq!(proof.status, ProofFailed, "{proof:?}");
    assert_eq!(
        proof.counterexample.unwrap().fault,
        "vec_index_out_of_bounds"
    );
}

#[test]
fn bounded_sums_require_a_current_unaliased_receiver() {
    engines::no_check(
        "module m fn f(mut v: Vec<u64>) -> u64 { let mut w = v; w.push(3); v.wrapping_sum() }",
        "CONTAINER_ALIAS",
        "'w' and 'v'",
    );
    verify(
        r#"module current
        fn copied(mut v: Vec<u64>) -> u64 requires { v.len() <= 1 } ensures |r| { r == 0 } {
            let mut w = v.clone(); w.push(3); let p = v.pop(); v.wrapping_sum()
        }
        fn cleared(mut v: Vec<u64>) -> u64 requires { v.len() <= 1 } ensures |r| { r == 0 } {
            v.clear(); v.wrapping_sum()
        }
        fn write(mut v: Vec<u64>) -> u64 requires { v.len() == 1 } ensures |r| { r == 0 } {
            v[0] = v.pop().unwrap_or(0); 0
        }
        fn order(mut v: Vec<u64>) -> u64 requires { v.len() == 3, v[2] == 0, v[1] == 5 }
            ensures |r| { r == 5 } { v.set(v.pop().unwrap_or(0), v.pop().unwrap_or(0)); v.wrapping_sum() }
        "#,
        &[
            ("copied", Proven),
            ("cleared", Proven),
            ("write", ProofFailed),
            ("order", Proven),
        ],
    );
}

#[test]
fn sum_matches_wrapping_runtime_arithmetic() {
    let source = r#"module wrapping
        fn main() -> u64 ensures |r| { r == 0 } {
            let mut v: Vec<u64> = []; v.push(18446744073709551615); v.push(1); v.wrapping_sum()
        }"#;
    verify(source, &[("main", Proven)]);
    let module = parse_module(source).unwrap();
    let mut interp = Interpreter::new(&module, 1);
    assert_eq!(interp.call_fn("main", &mut []).unwrap().as_i128(), Some(0));
}

#[test]
fn induction_proves_only_the_requested_identity_fill() {
    let source = r#"module fill
        fn element(n: u64, j: u64) -> u64
            requires { j < n, n <= 1000 } ensures |r| { r == j }
        {
            let mut v: Vec<u64> = [];
            let mut i: u64 = 0;
            while i < n { v.push(i); i += 1; }
            v[j]
        }"#;
    verify(source, &[("element", Proven)]);
    for bad in [
        source.replace("r == j", "r != j"),
        source.replace("j < n", "j <= n"),
        source.replace("v.push(i)", "v.push(42)"),
    ] {
        verify(&bad, &[("element", FallbackSim)]);
    }
}

#[test]
fn integer_views_are_read_only_array_projections() {
    let source = r#"module projections
        fn make(x: u64) -> Vec<u64> ensures |r| { r.len() == 1, r[0] == x }
        { let mut v: Vec<u64> = []; v.push(x); v }
        fn first(v: Vec<u64>) -> u64 requires { v.len() > 0 }
            ensures |r| { r == v[0] } { v[0] }
        fn lookup(m: Map<u64, u64>, k: u64) -> u64 requires { m.has(k) }
            ensures |r| { m.len() > 0, r == m.get_or(k, 0) } { m.get_or(k, 0) }
        fn main() -> u64 {
            let v = make(99);
            let mut m = Map<u64, u64>.new();
            m[1] = first(v);
            lookup(m, 1)
        }"#;
    verify(
        source,
        &[("make", Proven), ("first", Proven), ("lookup", Proven)],
    );
    // main is unchecked, so compilation inserts executable precondition guards.
    engines::runs(source, engines::ENGINES, "99");
}

#[test]
fn byte_and_signed_map_views_preserve_the_element_type() {
    verify(
        r#"module typed_views
        fn byte(v: Vec<u8>) -> u64 requires { v.len() == 1 }
            ensures |r| { r == v[0], r < 256 } { v[0] }
        fn signed(m: Map<u64,i64>, k: u64) -> i64
            ensures |r| { r == m.get_or(k, 0) } { m.get_or(k, 0) }
        fn missing(m: Map<u64, u64>, k: u64) -> u64 requires { !m.has(k) }
            ensures |r| { r == 0 } { m.get_or(k, 0) }
        "#,
        &[("byte", Proven), ("signed", Proven), ("missing", Proven)],
    );
}

#[test]
fn view_get_must_have_a_valid_index_on_each_reachable_path() {
    verify(
        r#"module checked
        fn guarded(v: Vec<u64>) -> u64
            ensures |r| { v.len() == 0 || r == v[0] }
            { if v.len() == 0 { 0 } else { v[0] } }
        fn bad(v: Vec<u64>) -> u64 ensures |r| { v[0] >= 0 } { 0 }
        fn wrong(v: Vec<u64>) -> u64 requires { v.len() == 1 }
            ensures |r| { r != v[0] } { v[0] }
        "#,
        &[
            ("guarded", Proven),
            ("bad", ProofFailed),
            ("wrong", ProofFailed),
        ],
    );
}

#[test]
fn views_never_escape_into_executable_code_or_mutation() {
    for item in [
        "fn f(v: Vec<u64>) -> u64 { v.view().get(0) }",
        "fn f(v: Vec<u64>) -> Vec<u64> { v.view() }",
        "fn f(v: Vec<u64>) -> u64 ensures |r| { v.view().push(7) == r } { 0 }",
        "fn f(v: Vec<u64>) -> u64 ensures |r| { v.view(0).len() == r } { 0 }",
        "fn f(v: Vec<u64>) -> u64 ensures |r| { v.view().get(true) == r } { 0 }",
        "fn f(v: Vec<u64>) -> u64 ensures |r| { v.view().get() == r } { 0 }",
        "fn f(v: Vec<str>) -> u64 ensures |r| { v.view().len() == r } { 0 }",
        "fn f(m: Map<str,u64>) -> u64 ensures |r| { m.view().len() == r } { 0 }",
        "fn f(mut v: Vec<u64>) -> u64 ensures |r| { v.view().len() == r } { 0 }",
    ] {
        let m = parse_module(&format!("module reject\n{item}")).unwrap();
        assert!(check_module(&m).has_errors(), "{item}");
    }
}

#[test]
fn byte_vector_literals_hold_each_element_as_u8() {
    for (wrong, right) in [
        (
            "module m
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 300 } {
                 let v: Vec<u8> = [n]; v[0]
             }",
            "module m
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 44 } {
                 let v: Vec<u8> = [n & 255]; v[0]
             }",
        ),
        (
            "module m
             fn f(mut t: Vec<u64>, n: u64) -> u64
                 requires { t.len() == 2, n == 300 } ensures |r| { r == 0 } {
                 let v: Vec<u8> = [n];
                 if v[0] == 300 { 0 } else { t[5000] = 7; 0 }
             }",
            "module m
             fn f(mut t: Vec<u64>, n: u64) -> u64
                 requires { t.len() == 2, n == 300 } ensures |r| { r == 0 } {
                 let v: Vec<u8> = [n & 255];
                 if v[0] == 44 { 0 } else { t[5000] = 7; 0 }
             }",
        ),
        (
            "module m
             fn g(v: Vec<u8>) -> u64 { v[0] }
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 300 } { g([n]) }",
            "module m
             fn g(v: Vec<u8>) -> u64 { v[0] }
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 44 } { g([n & 255]) }",
        ),
        (
            "module m
             struct B { b: Vec<u8> }
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 300 } {
                 let b = new B { b: [n] }; b.b[0]
             }",
            "module m
             struct B { b: Vec<u8> }
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 44 } {
                 let b = new B { b: [n & 255] }; b.b[0]
             }",
        ),
        (
            "module m
             fn make(n: u64) -> Vec<u8> { [n] }
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 300 } { make(n)[0] }",
            "module m
             fn make(n: u64) -> Vec<u8> { [n & 255] }
             fn f(n: u64) -> u64 requires { n == 300 } ensures |r| { r == 44 } { make(n)[0] }",
        ),
    ] {
        verify(wrong, &[("f", ProofFailed)]);
        verify(right, &[("f", Proven)]);
    }
}

#[test]
fn vector_element_access_requires_bounds_for_signed_and_struct_elements() {
    for (wrong, right) in [
        (
            "module m
             fn f(v: Vec<i64>, i: u64) -> i64 ensures |r| { true } { v[i] }",
            "module m
             fn f(v: Vec<i64>, i: u64) -> i64
                 requires { i < v.len() } ensures |r| { true } { v[i] }",
        ),
        (
            "module m
             fn f(mut v: Vec<i64>, i: u64) -> u64 ensures |r| { r == 1 } { v[i] = -7; 1 }",
            "module m
             fn f(mut v: Vec<i64>, i: u64) -> u64
                 requires { i < v.len() } ensures |r| { r == 1 } { v[i] = -7; 1 }",
        ),
        (
            "module m
             struct P { x: u64, y: u64 }
             fn f(vs: Vec<P>, i: u64) -> u64 ensures |r| { r >= 0 } { vs[i].x }",
            "module m
             struct P { x: u64, y: u64 }
             fn f(vs: Vec<P>, i: u64) -> u64
                 requires { i < vs.len() } ensures |r| { r >= 0 } { vs[i].x }",
        ),
        (
            "module m
             struct P { x: u64, y: u64 }
             fn f(mut vs: Vec<P>, i: u64) -> u64 ensures |r| { r == 5 } {
                 vs[i] = new P { x: 1, y: 2 }; 5
             }",
            "module m
             struct P { x: u64, y: u64 }
             fn f(mut vs: Vec<P>, i: u64) -> u64
                 requires { i < vs.len() } ensures |r| { r == 5 } {
                 vs[i] = new P { x: 1, y: 2 }; 5
             }",
        ),
        (
            "module m
             struct P { x: u64, y: u64 }
             fn f(vs: Vec<P>, i: u64) -> u64 ensures |r| { r >= 0 } { let p = vs[i]; p.x }",
            "module m
             struct P { x: u64, y: u64 }
             fn f(vs: Vec<P>, i: u64) -> u64
                 requires { i < vs.len() } ensures |r| { r >= 0 } { let p = vs[i]; p.x }",
        ),
    ] {
        verify(wrong, &[("f", ProofFailed)]);
        verify(right, &[("f", Proven)]);
    }
}

#[test]
fn a_proof_follows_signed_vector_elements_and_keeps_bounds() {
    for (claim, status) in [("r", Proven), ("!r", ProofFailed)] {
        let source = format!(
            "module m
             fn f() -> bool ensures |r| {{ {claim} }} {{ let v: Vec<i64> = [-1]; v[0] < 0 }}"
        );
        verify(&source, &[("f", status)]);
    }
    let m = parse_module(
        "module m
         fn f(v: Vec<i64>) -> u64 ensures |r| { r == 0 } { let x = v[0]; 0 }",
    )
    .unwrap();
    assert!(!check_module(&m).has_errors());
    let proof = verify_single_fn(&m, "f").unwrap();
    assert_ne!(proof.status, Proven, "{proof:?}");
}

/// The module has no generic type: with one, the names of types are replaced before the proof.
#[test]
fn a_proof_follows_the_elements_of_an_aliased_type() {
    let proof = |f: &str| {
        let source = format!(
            "module m
             type Pos = u64 where self > 0;
             type Again = Pos;
             type Many = Vec<Pos>;
             {f}"
        );
        let m = parse_module(&source).unwrap();
        let check = check_module(&m);
        assert!(!check.has_errors(), "{f}: {:?}", check.diagnostics);
        // `verify_single_fn` would leave out the condition of an element.
        let proof = verify_module(&m).remove(0);
        assert_eq!(proof.fn_name, "f");
        (proof.status, proof.counterexample.map(|c| c.fault))
    };
    let failed = |fault: &str| (ProofFailed, Some(fault.to_string()));
    for ty in ["Pos", "Again"] {
        for start in [
            format!("let mut v = Vec<{ty}>.new(); let p: {ty} = 10; v.push(p);"),
            format!("let mut v: Vec<{ty}> = [10];"),
        ] {
            let sum = |sum: u64| {
                proof(&format!(
                    "fn f() -> u64 ensures |r| {{ r == {sum} }} {{ {start} v[0] += 5; v[0] }}"
                ))
            };
            assert_eq!(sum(15), (Proven, None), "{start}");
            assert_eq!(sum(16), failed("postcondition_violated"), "{start}");
            for (write, expected) in [
                ("v[0] = 1;", (Proven, None)),
                ("v[0] = 0;", failed("refinement_violated(Pos)")),
                ("v[0] -= 9;", (Proven, None)),
                ("v[0] -= 10;", failed("refinement_violated(Pos)")),
                ("v.push(0);", failed("refinement_violated(Pos)")),
            ] {
                let f = format!("fn f() -> u64 ensures |r| {{ r == 1 }} {{ {start} {write} 1 }}");
                assert_eq!(proof(&f), expected, "{f}");
            }
        }
    }
    // The checker lets a program write to an element of `Many`, but not ask for its length.
    for (value, fault) in [
        (0, "refinement_violated(Pos)"),
        (1, "vec_index_out_of_bounds"),
    ] {
        let f = format!("fn f(mut v: Many) {{ v[0] = {value}; }}");
        assert_eq!(proof(&f), failed(fault), "{f}");
    }
}

#[test]
fn a_generic_push_changes_only_the_length() {
    verify(
        "module m
         fn good<T>(x: T) -> u64 ensures |r| { r == 1 } { let mut v: Vec<T> = []; v.push(x); v.len() }
         fn bad<T>(x: T) -> u64 ensures |r| { r == 0 } { let mut v: Vec<T> = []; v.push(x); v.len() }",
        &[("good", Proven), ("bad", ProofFailed)],
    );
}

#[test]
fn map_len_fits_without_overflow_and_clear_sets_length_to_zero() {
    verify(
        "module m
         fn insert_len(mut m: Map<u64, u64>, k: u64) -> u64
             requires { !m.has(k) } ensures |r| { r == old(m.len()) + 1 }
         { m[k] = 1; m.len() }
         fn clear_len(mut m: Map<u64, u64>) -> u64
             ensures |r| { r == 0 }
         { m.clear(); m.len() }",
        &[("insert_len", Proven), ("clear_len", Proven)],
    );
}

#[test]
fn a_view_resolves_the_container_and_its_type_arguments() {
    let source = "module m
        type N = u64;
        type Row = Vec<u64>;
        fn size(v: Row) -> u64 ensures |r| { r == v.len() } { v.len() }
        fn length(v: Vec<N>) -> u64 ensures |r| { r == v.len() } { v.len() }
        fn lookup(m: Map<u64, N>, k: N) -> u64 requires { m.has(k) }
            ensures |r| { r == m.get_or(k, 0) } { m.get_or(k, 0) }
        fn main() -> u64 {
            let row: Row = [1];
            let numbers: Vec<N> = [2, 3];
            let mut m = Map<u64, N>.new();
            m[1] = 39;
            size(row) + length(numbers) + lookup(m, 1)
        }";
    verify(
        source,
        &[("size", Proven), ("length", Proven), ("lookup", Proven)],
    );
    engines::agree(source, 42);
}
