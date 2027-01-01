//! Commit policies for the sessions JSON-lines CLI.
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const PROOF: &str = "--forbid-proof-regression";
const SPEC: &str = "--forbid-spec-weakening";
const CAPABILITY: &str = "--forbid-capability-escalation";
const TESTS: &str = "--forbid-test-deletion";

const SOURCE: &str = r#"module demo
type Pct = u64 where self <= 100;
fn rate() -> u64 { let p: Pct = 80; p }
fn bounded() -> u64 ensures |r| { r <= 10 } { 5 }
fn limited(x: u64) -> u64 requires { x <= 10 } { x }
test "rate" { assert(rate() <= 100); }
test "positive" { assert(rate() > 0); }
"#;

fn commit(flags: &[&str], mut patch: Value, commit: Value, violation: Option<&str>) -> Value {
    patch["op"] = json!("patch");
    patch["session"] = json!("a");
    let requests = [
        json!({"op":"open","source":SOURCE}),
        json!({"op":"head"}),
        json!({"op":"begin","session":"a"}),
        patch,
        json!({"op":"impact","session":"a"}),
        json!({"op":"preview","session":"a"}),
        commit,
        json!({"op":"head"}),
        json!({"op":"read","session":"a"}),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in &requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{flags:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let [
        open,
        before,
        begin,
        patch,
        impact,
        preview,
        result,
        head,
        read,
    ] = replies.as_slice()
    else {
        panic!("{flags:?}: unexpected replies {replies:?}");
    };
    for reply in [open, before, begin, patch, impact, preview, head] {
        assert_eq!(reply["ok"], true, "{flags:?}: {reply}");
    }
    assert_eq!(read["error"]["code"], "unknown_session", "{read}");
    if let Some(flag) = violation {
        assert_eq!(result["ok"], false, "{flag}: {result}");
        assert_eq!(result["error"]["code"], "policy_violation", "{result}");
        assert!(
            result["error"]["message"]
                .as_str()
                .is_some_and(|s| s.contains(flag)),
            "{flag}: {result}"
        );
        assert_eq!(head, before);
    } else {
        assert_eq!(result["ok"], true, "{flags:?}: {result}");
        assert_eq!(result["revision"], 1);
        assert_eq!(head["revision"], 1);
        assert_eq!(head["digest"], preview["digest"]);
        assert_eq!(head["source"], preview["source"]);
    }
    impact.clone()
}

fn assert_opt_in(flag: &str, patch: Value) -> Value {
    let request = json!({"op":"commit","session":"a"});
    commit(&[], patch.clone(), request.clone(), None);
    commit(&[flag], patch, request, Some(flag))
}

#[test]
fn proof_regression_rejects_losing_a_body_refinement_proof() {
    let impact = assert_opt_in(
        PROOF,
        json!({"kind":"replace_body","fn_name":"rate","code":"{ 80 }"}),
    );
    assert_eq!(impact["proofs"]["rate"]["before"], "PROVEN");
    assert_eq!(impact["proofs"]["rate"]["after"], "UNCHECKED");
}

#[test]
fn spec_weakening_rejects_removing_ensures_or_requires() {
    // A draft cannot redeclare the same name, so remove each contract with its function.
    for name in ["bounded", "limited"] {
        assert_opt_in(SPEC, json!({"kind":"remove_fn","fn_name":name}));
    }
}

#[test]
fn capability_escalation_rejects_new_uses() {
    assert_opt_in(
        CAPABILITY,
        json!({
            "kind":"add_fn","fn_name":"tick","code":"fn tick() -> u64 uses { Clock } { Clock.unix_seconds() }"
        }),
    );
}

#[test]
fn test_deletion_is_rejected_even_when_the_remaining_test_passes() {
    let patch = json!({"kind":"remove_test","test_name":"positive"});
    assert_opt_in(TESTS, patch.clone());
    commit(
        &[TESTS, "--require-tests"],
        patch,
        json!({"op":"commit","session":"a","expected_head":0}),
        Some(TESTS),
    );
}

#[test]
fn all_gates_accept_a_proof_preserving_edit() {
    commit(
        &[PROOF, SPEC, CAPABILITY, TESTS],
        json!({"kind":"replace_body","fn_name":"rate","code":"{ let p: Pct = 90; p }"}),
        json!({"op":"commit","session":"a","expected_head":0}),
        None,
    );
}
