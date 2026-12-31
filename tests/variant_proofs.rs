use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus::{ProofFailed, Proven};
use axiom::smt::{FnVerification, VerifyStatus};

#[track_caller]
fn check(source: &str, name: &str, expected: VerifyStatus) -> FnVerification {
    let report = analyze_source(source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let v = report
        .tier1
        .into_iter()
        .find(|v| v.fn_name == name)
        .unwrap();
    assert_eq!(v.status, expected, "{v:?}");
    v
}

#[test]
fn explicit_option_keeps_the_payload_and_guard_after_a_join() {
    check(
        "pure module limits
         fn f(x: u64) -> u64 ensures |r| { if x > 10 { r == 10 } else { r == x } } {
             let n = if x == 0 { Option<u64>.None } else { new Option<u64>.Some { value: x } };
             match n {
                 Option<u64>.Some as s if s.value > 10 => 10,
                 Option<u64>.Some as s => s.value,
                 Option<u64>.None => 0,
             }
         }",
        "f",
        Proven,
    );
}

const DECREMENT: &str = "pure module decrement
    fn f(x: u64) -> u64 ensures |r| { if x == 0 { r == 7 } else { r + 1 == x } } {
        let choice = if x == 0 { Err(7) } else { Ok(x) };
        match choice { Ok(v) => v - 1, Err(code) => code }
    }";

#[test]
fn only_the_success_arm_decrements() {
    check(DECREMENT, "f", Proven);
}

#[test]
fn wrong_error_payload_has_a_zero_input_witness() {
    let v = check(&DECREMENT.replace("Err(7)", "Err(8)"), "f", ProofFailed);
    let witness = v.counterexample.unwrap();
    assert_eq!(witness.fault, "postcondition_violated");
    assert_eq!(witness.values["x"], "0");
}

#[test]
fn division_in_a_reachable_guard_has_a_zero_input_witness() {
    let v = check(
        "pure module guards
         fn f(x: u64) -> u64 ensures |r| { r <= 1 } {
             let n = if x <= 10 { Some(x) } else { None };
             match n { Some(v) if 10 / v > 0 => 1, Some(_) => 0, None => 0 }
         }",
        "f",
        ProofFailed,
    );
    let witness = v.counterexample.unwrap();
    assert!(witness.fault.starts_with("div_by_zero"));
    assert_eq!(witness.values["x"], "0");
}

#[test]
fn named_enum_argument_is_safe_only_after_the_guard() {
    check(
        "pure module rates
         enum Rate { Divide { by: u64 }, Free }
         fn f(rate: Rate) -> u64 ensures |r| { r <= 100 } {
             match rate {
                 Rate.Divide as d if d.by > 0 => 100 / d.by,
                 Rate.Divide => 0,
                 Rate.Free => 100,
             }
         }",
        "f",
        Proven,
    );
}

#[test]
fn question_mark_propagates_the_joined_error_and_refines_success() {
    check(
        "pure module propagation
         fn f(x: u64) -> Result<u64, u64>
             ensures |r| { match r { Ok(v) => x > 0 && v + 1 == x, Err(e) => x == 0 && e == 7 } }
         {
             let choice = if x == 0 { Err(7) } else { Ok(x) };
             let n = choice?;
             Ok(n - 1)
         }",
        "f",
        Proven,
    );
}

#[test]
fn caller_destructures_the_contracted_result() {
    check(
        "pure module lookup
         fn find(x: u64) -> Result<u64, u64>
             ensures |r| { match r { Ok(v) => v == x, Err(e) => e == x } }
         { if x == 0 { Err(0) } else { Ok(x) } }
         fn f(x: u64) -> u64 ensures |r| { r == x } {
             match find(x) { Ok(v) => v, Err(e) => e }
         }",
        "f",
        Proven,
    );
}

#[test]
fn nested_records_keep_same_named_payloads_distinct() {
    check(
        "pure module updates
         struct Detail { value: u64 }
         struct Row { detail: Detail }
         enum Update { Added { data: Row }, Removed { data: Row } }
         fn f(add: bool) -> u64 ensures |r| { if add { r == 3 } else { r == 5 } } {
             let change = if add { new Update.Added { data: new Row { detail: new Detail { value: 3 } } } }
                          else { new Update.Removed { data: new Row { detail: new Detail { value: 5 } } } };
             match change { Update.Added as p => p.data.detail.value, Update.Removed as p => p.data.detail.value }
         }",
        "f",
        Proven,
    );
}

#[test]
fn ledger_apply_is_proven() {
    check(
        include_str!("../examples/ledger/ledger.ax"),
        "apply",
        Proven,
    );
}

#[test]
fn binary_search_is_proven() {
    check(
        include_str!("../src/stdlib/std_collections.ax"),
        "binary_search",
        Proven,
    );
}

#[test]
fn ledger_contract_rejects_reapplying_a_retry() {
    let source = include_str!("../examples/ledger/ledger.ax");
    let retry = "\n    if command.id == state.last_id {";
    assert_eq!(source.matches(retry).count(), 1);
    let broken = source.replace(retry, "\n    if false {");
    check(&broken, "apply", ProofFailed);
}

#[test]
fn binary_search_contract_rejects_a_past_the_end_hit() {
    let source = include_str!("../src/stdlib/std_collections.ax");
    let hit = "new Option<u64>.Some { value: lo }";
    assert_eq!(source.matches(hit).count(), 1);
    let broken = source.replace(hit, "new Option<u64>.Some { value: values.len() }");
    check(&broken, "binary_search", ProofFailed);
}

const MANY_RETURNS: &str = "pure module codes
    fn classify(x: u64) -> Result<u64, u64> {
        if x == 0 { return Err(10); }
        if x == 1 { return Ok(1); }
        if x == 2 { return Err(12); }
        if x == 3 { return Ok(3); }
        if x == 4 { return Err(14); }
        Ok(x)
    }
    fn f(x: u64) -> u64 ensures |r| { r == x } {
        match classify(x) { Ok(v) => v, Err(code) => code - 10 }
    }";

#[test]
fn caller_preserves_each_payload_across_repeated_return_variants() {
    check(MANY_RETURNS, "f", Proven);
}

#[test]
fn wrong_middle_return_has_an_exact_input_witness() {
    let broken = MANY_RETURNS.replace("Err(12)", "Err(13)");
    let v = check(&broken, "f", ProofFailed);
    let witness = v.counterexample.unwrap();
    assert_eq!(witness.fault, "postcondition_violated");
    assert_eq!(witness.values["x"], "2");
}

#[test]
fn replay_proves_the_final_balances_and_rejects_a_wrong_balance() {
    let ledger = include_str!("../examples/ledger/ledger.ax");
    let replay = include_str!("../examples/ledger/replay.ax")
        .strip_prefix("module replay\n\nimport ledger;")
        .unwrap();
    let source = format!("{ledger}\n{replay}");
    check(&source, "replay", Proven);

    assert_eq!(replay.matches("== 42").count(), 1);
    let wrong = replay.replace("== 42", "== 43");
    check(&format!("{ledger}\n{wrong}"), "replay", ProofFailed);
}
