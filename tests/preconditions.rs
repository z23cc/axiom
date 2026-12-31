use axiom::acp::{analyze_source, render_check_json};
use axiom::ast::Item;
use axiom::autofix::auto_fix_source;
use axiom::heal::heal_source;
use axiom::incremental::IncrementalDb;
use axiom::infer_specs::infer_specs_source;
use axiom::parser::parse_module;
use axiom::runtime::Interpreter;
use axiom::smt::{FnVerification, VerifyStatus};

fn check(function: &str) -> FnVerification {
    let report = analyze_source(&format!("module entry\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    report.tier1.into_iter().find(|v| v.fn_name == "f").unwrap()
}

#[test]
fn contradictory_entry_cannot_prove_a_body_or_hide_behind_no_obligations() {
    for function in [
        "fn f(x: u64) -> u64 requires { x < 3, x >= 3 } ensures |r| { r != x } { x }",
        "fn f(x: u64) -> u64 requires { x < 0 } { x }",
        "fn f() -> u64 requires { false } { 42 }",
        "type Positive = u64 where self > 0;
         fn f(x: Positive) -> u64 requires { x == 0 } { x }",
        "type Impossible = u64 where self < 0;
         fn f(x: Impossible) -> u64 ensures |r| { r == x } { x }",
        "type Impossible = u64 where self < 0;
         struct S { a: Impossible }
         struct O { n: u64, s: S }
         fn f(o: O) -> u64 ensures |r| { r == 5 } { o.n }",
    ] {
        let v = check(function);
        assert_eq!(v.status, VerifyStatus::ProofFailed, "{function}: {v:?}");
        assert!(v.note.unwrap().starts_with("UNSATISFIABLE_PRECONDITION"));
        assert!(v.counterexample.is_none());
        assert_eq!((v.obligations_checked, v.obligations_proven), (0, 0));
    }
    let report = analyze_source("module m\nfn f() -> u64 requires { false } { 42 }").unwrap();
    let json: serde_json::Value = serde_json::from_str(&render_check_json(&report)).unwrap();
    assert_eq!(json["status"], "PROOF_FAILED");
    let v = &json["tier1_verifications"][0];
    assert!(
        v["note"]
            .as_str()
            .unwrap()
            .contains("UNSATISFIABLE_PRECONDITION")
    );
    assert!(v["counterexample"].is_null());
}

#[test]
fn satisfiability_does_not_count_as_proving_a_contract() {
    let v = check("fn f(x: u64) -> u64 requires { x == 5 } { x }");
    assert_eq!(v.status, VerifyStatus::Unchecked);
    assert_eq!((v.obligations_checked, v.obligations_proven), (0, 0));
    let v = check("fn f(x: u64) -> u64 requires { x == 5 } ensures |r| { r == 5 } { x }");
    assert_eq!(v.status, VerifyStatus::Proven);
    assert_eq!((v.obligations_checked, v.obligations_proven), (1, 1));
    let v = check("fn f(x: u64) -> u64 requires { x == 5 } ensures |r| { r == 6 } { x }");
    assert_eq!(v.status, VerifyStatus::ProofFailed);
    assert_eq!(v.counterexample.unwrap().values["x"], "5");
}

#[test]
fn editing_a_precondition_invalidates_the_proof_and_rechecks_failed_entries() {
    let src = "module cached\nfn f(x: u64) -> u64 requires { x > 0 } ensures |r| { r == x } { x }";
    let valid = parse_module(src).unwrap();
    let invalid = parse_module(&src.replace("x > 0", "x > 0, x == 0")).unwrap();
    let mut db = IncrementalDb::new();
    let first = db.check_incremental(&valid);
    assert_eq!(first.verifications[0].status, VerifyStatus::Proven);
    assert_eq!(db.check_incremental(&valid).z3_invocations, 0);
    for _ in 0..2 {
        let result = db.check_incremental(&invalid);
        assert_eq!(result.verifications[0].status, VerifyStatus::ProofFailed);
        assert_eq!((result.cache_hits, result.z3_invocations), (0, 1));
    }
    assert_eq!(db.check_incremental(&valid).cache_hits, 1);
}

#[test]
fn inference_rejects_contradictions_in_existing_and_candidate_requires() {
    let r = infer_specs_source(
        "module infer
         fn impossible(x: u64) -> u64 requires { x == 1, x == 2 } { x }
         test \"between\" { assert_eq(1, 1); }
         fn invalid_div(d: u64) -> u64 requires { d == 0 } { 10 / d }
         fn valid_div(d: u64) -> u64 { 10 / d }",
    )
    .unwrap();
    assert!(r.inferred.iter().all(|c| c.fn_name == "valid_div"), "{r:?}");
    assert!(
        r.inferred
            .iter()
            .any(|c| c.kind == "requires" && c.clause == "d != 0"),
        "{r:?}"
    );
    assert_eq!(r.proven_after, 1);
}

/// What `main` returns or how it faults, and the fault of the first test that does not pass.
fn outcome(src: &str) -> String {
    let m = match parse_module(src) {
        Ok(m) => m,
        Err(e) => return e.message,
    };
    let main = match Interpreter::new(&m, 42).call_fn("main", &mut []) {
        Ok(value) => value.display(),
        Err(fault) => fault.display(),
    };
    let faults = m.items.iter().find_map(|item| match item {
        Item::Test(test) => Interpreter::new(&m, 42).run_test(test).err(),
        _ => None,
    });
    format!("{main} {:?}", faults.map(|fault| fault.display()))
}

#[test]
fn a_new_precondition_is_met_by_every_caller() {
    // `part(false, 0)` returns 0, but the prover wants `d != 0` for the other branch.
    let part =
        "fn part(c: bool, d: u64) -> u64 ensures |r| { r <= 10 } { if c { 10 / d } else { 0 } }";
    let low = "fn low(x: u64) -> u64 { x % 7 }";
    let sources = [
        "fn mul(a: u64, b: u64) -> u64 { a * b }
         fn main() -> u64 { mul(2000000000, 2) }"
            .to_string(),
        "fn divides(n: u64) -> bool { n != 0 && 120 % n == 0 }
         fn at_or_zero(v: Vec<u64>, i: u64) -> u64 { if i < v.len() { v.get(i) } else { 0 } }
         fn main() -> u64 { let v = [1, 2]; if divides(0) { 1 } else { 7 + at_or_zero(v, 9) } }"
            .to_string(),
        format!("{part} {low} fn main() -> u64 {{ part(false, 0) + low(9) }}"),
        format!(
            "{part} {low} fn main() -> u64 {{ let mut n = 3; while part(false, n - n) == 0 && n > 1 {{ n -= 1; }} n }}"
        ),
        format!(
            "{part} {low} fn apply(f: fn(bool, u64) -> u64) -> u64 {{ f(false, 0) }}
             fn main() -> u64 {{ apply(part) }}"
        ),
        format!(
            "{part} {low} struct A {{ x: u64 }}
             impl A {{ fn go(self) -> u64 {{ part(false, self.x) }} }}
             fn main() -> u64 {{ let a = new A {{ x: 0 }}; a.go() }}"
        ),
        format!(
            "{part} {low} fn main() -> u64 {{ 1 }}
             test \"zero\" {{ assert_eq(part(false, 0), 0); }}"
        ),
        // Only a proof reads the measure. It has braces of its own around a call and before one.
        format!(
            "{part} {low} struct Boxed {{ v: u64 }}
             fn main() -> u64 {{ let mut i = 0; while i < 3 decreases {{ new Boxed {{ v: 9 + part(false, 0) }}.v - i }} {{ i += 1; }} i }}"
        ),
        format!(
            "{part} {low} struct Boxed {{ v: u64 }}
             fn main() -> u64 {{ let mut i = 0; while i < 3 decreases {{ new Boxed {{ v: 9 }}.v + part(false, 0) - i }} {{ i += 1; }} i }}"
        ),
        format!(
            "{part} {low} fn apply(f: fn(bool, u64) -> u64, x: u64) -> u64 {{ f(false, x) }}
             fn main() -> str {{ f\"{{apply(part, 0)}}\" }}"
        ),
    ];
    let mut faults = Vec::new();
    for source in sources.map(|items| format!("module m\n{items}\n")) {
        let before = outcome(&source);
        assert!(before.ends_with("None"), "{source}: {before}");
        let inferred = infer_specs_source(&source).unwrap();
        let assumed = inferred.inferred.iter().filter(|c| c.kind == "requires");
        for clause in assumed.filter(|c| c.z3_proven) {
            faults.push(format!("called proven: {clause:?}"));
        }
        assert!(!inferred.inferred.is_empty(), "nothing inferred: {source}");
        let healed = heal_source(&source, false);
        for (tool, text) in [
            ("infer-specs", Ok(inferred.annotated_source)),
            ("fix", auto_fix_source(&source).map(|r| r.fixed_source)),
            ("heal", healed.map(|r| r.healed_source.unwrap())),
        ] {
            let text = text.unwrap_or_else(|e| e);
            let after = outcome(&text);
            if after != before {
                faults.push(format!("{tool}: {before} is now {after}\n{text}"));
            }
            if source.contains(part) && text.contains("requires") {
                faults.push(format!("{tool}: a caller does not meet this\n{text}"));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn a_parameter_with_the_name_of_a_function_does_not_stop_its_repair() {
    let source = "module m
fn scale(x: i64) -> i64 ensures |r| { r <= 100 } { 100 / x }
fn id(scale: i64) -> i64 { scale }
fn main() -> i64 { id(3) }
";
    let healed = heal_source(source, false).unwrap();
    for (tool, text) in [
        (
            "infer-specs",
            infer_specs_source(source).unwrap().annotated_source,
        ),
        ("fix", auto_fix_source(source).unwrap().fixed_source),
        ("heal", healed.healed_source.unwrap()),
    ] {
        let report = analyze_source(&text).unwrap();
        let scale = report.tier1.iter().find(|v| v.fn_name == "scale").unwrap();
        assert_eq!(scale.status, VerifyStatus::Proven, "{tool}: {text}");
        assert!(text.contains("requires { x != 0 }"), "{tool}: {text}");
        assert_eq!(outcome(&text), outcome(source), "{tool}: {text}");
    }
}

#[test]
fn signed_checked_arithmetic_has_an_independent_safety_obligation() {
    for body in [
        "x + 1",
        "x - 1",
        "x * 2",
        "let mut y = x; y += 1; y",
        "let mut y = x; y -= 1; y",
    ] {
        let v = check(&format!(
            "fn f(x: i64) -> i64 ensures |r| {{ true }} {{ {body} }}"
        ));
        assert_eq!(v.status, VerifyStatus::ProofFailed, "{body}: {v:?}");
        assert!(v.counterexample.unwrap().fault.starts_with("i64_overflow"));
    }
    for (body, expected) in [
        ("x / -1", "-9223372036854775808"),
        ("x % -1", "0"),
        ("x -% 1", "9223372036854775807"),
        ("x *% -1", "-9223372036854775808"),
        ("x +% -1", "9223372036854775807"),
        ("x + 1", "-9223372036854775807"),
    ] {
        let v = check(&format!(
            "fn f(x: i64) -> i64 requires {{ x == -9223372036854775808 }}
             ensures |r| {{ r == {expected} }} {{ {body} }}"
        ));
        assert_eq!(v.status, VerifyStatus::Proven, "{body}: {v:?}");
    }
}
