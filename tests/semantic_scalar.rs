use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

const SOURCE: &str = "module app
fn fee(x: u64) -> u64 { x + 1 }
fn total(x: u64) -> u64 { x * 2 }
";

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn start() -> Sessions {
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":SOURCE}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    cli
}

fn replace(session: &str, name: &str, code: &str) -> Value {
    json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":code})
}

#[test]
fn type_error_preserves_the_private_edit_for_retry_and_rebase() {
    let mut cli = start();
    ok(&mut cli, json!({"op":"begin","session":"b"}));
    ok(&mut cli, replace("a", "total", "{ x * 3 }"));
    let bad = cli.handle(&replace("a", "total", "{ x + true }"));
    assert_eq!(bad["error"]["code"], "rejected");
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    assert_eq!(draft["source"], SOURCE.replace("x * 2", "x * 3"));
    assert_eq!(
        ok(&mut cli, json!({"op":"read","session":"b"}))["source"],
        SOURCE
    );

    ok(&mut cli, replace("a", "total", "{ x * 4 + 3 }"));
    ok(&mut cli, replace("b", "fee", "{ x + 5 }"));
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    let merged = ok(&mut cli, json!({"op":"rebase","session":"a"}));
    let expected = SOURCE
        .replace("x + 1", "x + 5")
        .replace("x * 2", "x * 4 + 3");
    assert_eq!(merged["base_revision"], 1);
    assert_eq!(merged["source"], expected);
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["source"], expected);
}

#[test]
fn replacing_arithmetic_with_a_call_invalidates_the_caller_on_the_next_fee_edit() {
    let mut cli = start();
    let patch = ok(&mut cli, replace("a", "total", "{ fee(x) * 2 }"));
    assert_eq!(patch["cache_hits"], 1);
    ok(&mut cli, json!({"op":"commit","session":"a"}));

    ok(&mut cli, json!({"op":"begin","session":"b"}));
    let patch = ok(&mut cli, replace("b", "fee", "{ x + 5 }"));
    assert_eq!(patch["cache_hits"], 0);
    let impact = ok(&mut cli, json!({"op":"impact","session":"b"}));
    assert_eq!(impact["direct_callers"], json!(["total"]));
    assert_eq!(impact["proofs"]["total"]["inputs_changed"], true);
}
