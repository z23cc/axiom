use crate::support;

use axiom::ast::Item;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, RuntimeFault};
use serde_json::Value;

fn check(source: &str, exit: i32) -> Value {
    let (out, _) = support::cli(source, &["check", "--json", "--no-cache"], exit);
    serde_json::from_str(&out).unwrap()
}

fn replay(source: &str, row: &Value) -> RuntimeFault {
    let repro = row["repro_assertion"].as_str().expect("missing reproducer");
    let module = parse_module(&format!("{source}\n{repro}")).unwrap();
    let checked = axiom::check::check_module(&module);
    assert!(!checked.has_errors(), "{repro}: {:?}", checked.diagnostics);
    let Some(Item::Test(test)) = module.items.last() else {
        panic!("expected an Axiom test: {repro}");
    };
    // The CLI test runner stops at the original failed proof before running tests.
    Interpreter::new(&module, 0).run_test(test).unwrap_err()
}

#[test]
fn repro_and_contract_patches_use_the_name_in_the_defining_module() {
    for (name, imported) in [
        ("divide", true),
        ("net__divide", true),
        ("prices__divide", false),
    ] {
        let prices = format!(
            "module prices
             pub fn {name}(x: u64, d: u64) -> u64 ensures {{ true }} {{ x / d }}"
        );
        let report = if imported {
            let main = format!(
                "module main
                 import prices;
                 fn main() -> u64 {{ prices::{name}(4, 2) }}"
            );
            let (out, _) = support::workspace(
                &main,
                &[("prices.ax", &prices)],
                &["check", "--json", "--no-cache"],
                2,
            );
            serde_json::from_str(&out).unwrap()
        } else {
            check(&prices, 2)
        };
        let row = report["tier1_verifications"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["status"] == "PROOF_FAILED")
            .unwrap_or_else(|| panic!("{report}"));
        assert!(
            matches!(replay(&prices, row), RuntimeFault::DivByZero(_)),
            "{row}"
        );
        let patches = row["contract_patches"].as_array().unwrap();
        assert!(!patches.is_empty(), "{row}");
        for patch in patches {
            assert_eq!(patch["target"], name, "{row}");
        }
    }
}

#[test]
fn each_failed_proof_explains_its_own_cause_and_replays_the_fault() {
    let source = "module entry
        fn divide(x: u64, d: u64) -> u64 ensures { true } { x / d }
        fn increment(x: u64) -> u64 ensures { true } { x + 1 }
        fn identity(x: u64) -> u64 ensures |r| { r != x } { x }
        fn impossible() -> u64 requires { false } { 42 }";
    let report = check(source, 2);
    assert_eq!(report["status"], "PROOF_FAILED", "{report}");
    let rows = report["tier1_verifications"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{report}");
    for row in rows {
        assert_eq!(row["status"], "PROOF_FAILED", "{row}");
        assert!(
            row["root_cause"].as_str().is_some_and(|s| !s.is_empty()),
            "{row}"
        );
        assert!(
            matches!(
                row.get("repro_assertion"),
                Some(Value::String(_) | Value::Null)
            ),
            "{row}"
        );
        for patch in row["contract_patches"].as_array().unwrap() {
            assert!(
                matches!(patch["kind"].as_str(), Some("requires" | "invariant")),
                "{patch}"
            );
            assert!(
                patch["replacement"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty()),
                "{patch}"
            );
            assert_eq!(patch["machine_applicable"], false, "{patch}");
        }
    }
    let failed = |name: &str| {
        let prefix = format!("entry.{name}#");
        rows.iter()
            .find(|row| row["symbol"].as_str().unwrap().starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing {name}: {report}"))
    };

    let divide = failed("divide");
    assert_eq!(divide["root_cause"], "missing_requires", "{divide}");
    assert!(
        divide["contract_patches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|patch| patch["kind"] == "requires"
                && patch["replacement"].as_str().unwrap().contains("d != 0")),
        "{divide}"
    );
    assert!(
        matches!(replay(source, divide), RuntimeFault::DivByZero(_)),
        "{divide}"
    );

    let increment = failed("increment");
    assert_eq!(
        increment["root_cause"], "arithmetic_overflow",
        "{increment}"
    );
    assert!(
        matches!(replay(source, increment), RuntimeFault::Overflow(_)),
        "{increment}"
    );

    assert_eq!(failed("identity")["root_cause"], "contract_violation");
    assert_eq!(
        failed("impossible").get("repro_assertion"),
        Some(&Value::Null)
    );
}

#[test]
fn guarding_the_divisor_proves_the_function_without_failure_advice() {
    let report = check(
        "module entry
         fn divide(x: u64, d: u64) -> u64 requires { d != 0 } ensures { true } { x / d }",
        0,
    );
    assert_eq!(report["status"], "OK", "{report}");
    let row = &report["tier1_verifications"][0];
    assert_eq!(row["status"], "PROVEN", "{report}");
    assert!(row["root_cause"].is_null(), "{row}");
    assert!(row["repro_assertion"].is_null(), "{row}");
    assert!(
        row["contract_patches"].is_null() || row["contract_patches"] == serde_json::json!([]),
        "{row}"
    );
}

#[test]
fn a_loop_missing_an_invariant_suggests_the_counter_bound() {
    // A direct i += 1 would let the verifier infer the invariant.
    let report = check(
        "module entry
         fn count(n: u64) -> u64 ensures |r| { r == n } {
             let mut i: u64 = 0;
             while i < n { let next = i + 1; i = next; }
             i
         }",
        2,
    );
    let row = &report["tier1_verifications"][0];
    assert_eq!(row["status"], "FALLBACK_SIM", "{report}");
    assert_eq!(row["root_cause"], "missing_invariant", "{row}");
    assert!(
        row["contract_patches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|patch| patch["kind"] == "invariant"
                && patch["replacement"].as_str().unwrap().contains("i <= n")
                && patch["machine_applicable"] == false),
        "{row}"
    );
}
