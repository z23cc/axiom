use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn replace(session: &str, name: &str, code: &str) -> Value {
    json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":code})
}

#[test]
fn scalar_retry_replays_in_a_mixed_module_without_unlocking_contract_helpers() {
    let source = r#"module app
struct Price { amount: u64 }
fn limit(x: u64) -> u64 { x + 1 }
fn bounded() -> u64 ensures |r| { r <= limit(10) } { 5 }
fn fee(x: u64) -> u64 { x * 2 }
fn total(x: u64) -> u64 { fee(x) + 3 }
test "bounded" { assert_eq(bounded(), 5); }
"#;
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    for session in ["a", "b"] {
        ok(&mut cli, json!({"op":"begin","session":session}));
    }
    let bad = cli.handle(&replace("a", "total", "{ fee(true) + 7 }"));
    assert_eq!(bad["error"]["code"], "rejected");

    ok(&mut cli, replace("b", "fee", "{ x * 4 }"));
    let impact = ok(&mut cli, json!({"op":"impact","session":"b"}));
    assert_eq!(impact["direct_callers"], json!(["total"]));
    assert_eq!(impact["proofs"]["total"]["inputs_changed"], true);
    ok(&mut cli, json!({"op":"commit","session":"b"}));

    ok(&mut cli, replace("a", "total", "{ fee(x) + 7 }"));
    let merged = ok(&mut cli, json!({"op":"rebase","session":"a"}));
    assert_eq!(merged["base_revision"], 1);
    let expected = source
        .replace("x * 2", "x * 4")
        .replace("fee(x) + 3", "fee(x) + 7");
    assert_eq!(merged["source"], expected);

    // The larger bound still admits 5, but changing limit would weaken the contract.
    let preview = json!({"op":"preview","session":"a"});
    let before = ok(&mut cli, preview.clone());
    let locked = cli.handle(&replace("a", "limit", "{ x + 2 }"));
    assert_eq!(locked["error"]["code"], "rejected");
    assert_eq!(ok(&mut cli, preview), before);
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["source"], expected);
}
