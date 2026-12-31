//! A rename plan describes a migration without staging edits or pinning reads.
use axiom::ai::semantic::protocol::Sessions;
use serde_json::{Value, json};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn start(open: Value) -> Sessions {
    let mut cli = Sessions::default();
    ok(&mut cli, open);
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    cli
}

fn inline() -> Sessions {
    let source = "module app
fn fee() -> u64 { 10 }
fn total() -> u64 { fee() }
fn spare() -> u64 { 3 }
";
    start(json!({"op":"open","source":source}))
}

fn query(cli: &mut Sessions, name: &str, new_name: &str) -> Value {
    let read = json!({"op":"read","session":"a"});
    let draft = ok(cli, read.clone());
    let checkpoint = ok(cli, json!({"op":"checkpoint"}));
    let reply = cli.handle(&json!({
        "op":"plan_rename","session":"a","name":name,"new_name":new_name
    }));
    assert_eq!(ok(cli, read), draft);
    assert_eq!(ok(cli, json!({"op":"checkpoint"})), checkpoint);
    reply
}

fn replay(cli: &mut Sessions, plan: &Value) -> Value {
    ok(
        cli,
        json!({
            "op":"migrate_fn","session":"a","name":plan["name"],"symbol_id":plan["symbol_id"],
            "code":plan["code"],"callers":plan["callers"]
        }),
    );
    let preview = ok(cli, json!({"op":"preview","session":"a"}));
    assert_eq!(preview["head_revision"], plan["base_revision"]);
    assert_eq!(preview["digest"], plan["digest"]);
    preview
}

#[test]
fn aliased_calls_are_rewritten_in_canonical_order_without_changing_literals_or_comments() {
    let main = r#"module app
import prices as p;
fn total() -> u64 {
    let note: str = "p::fee(10)";
    // p::fee(20) is an example.
    p::fee(10) + p::fee(20)
}
fn label() -> str { "fee" }
fn indirect() -> u64 { total() }
"#;
    let prices = "module rates
pub fn fee(n: u64) -> u64 { n }
pub fn local() -> u64 { /* fee(1) */ fee(1) }
";
    let mut cli = start(json!({"op":"open","entry":"main.ax","files":{
        "main.ax":main,"prices.ax":prices
    }}));
    let plan = query(&mut cli, "rates::fee", "charge");
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["base_revision"], 0);
    assert_eq!(plan["name"], "rates::fee");
    assert_eq!(plan["new_name"], "charge");
    let original = ok(
        &mut cli,
        json!({"op":"symbol","session":"a","name":"rates::fee"}),
    );
    assert!(plan["symbol_id"].is_string());
    assert_eq!(plan["symbol_id"], original["symbol_id"]);
    assert_eq!(plan["code"], "pub fn charge(n: u64) -> u64 { n }");
    assert_eq!(
        plan["callers"],
        json!([
            {"fn_name":"rates::local","code":"{ /* fee(1) */ charge(1) }"},
            {"fn_name":"total","code":r#"{
    let note: str = "p::fee(10)";
    // p::fee(20) is an example.
    p::charge(10) + p::charge(20)
}"#}
        ])
    );
    assert_eq!(
        cli.handle(&json!({"op":"preview","session":"a"}))["error"]["code"],
        "empty"
    );
    let preview = replay(&mut cli, &plan);
    assert_eq!(
        preview["source"],
        main.replace("p::fee(10) + p::fee(20)", "p::charge(10) + p::charge(20)")
    );
    let commit = ok(
        &mut cli,
        json!({"op":"commit","session":"a",
        "expected_head":plan["base_revision"],"expected_digest":plan["digest"]}),
    );
    assert_eq!(commit["digest"], plan["digest"]);
    assert_eq!(
        ok(&mut cli, json!({"op":"head"}))["files"],
        preview["files"]
    );
}

#[test]
fn a_qualified_entry_target_without_callers_produces_a_replayable_empty_list() {
    let mut cli = inline();
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"spare","code":"{ 4 }"}),
    );
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let plan = query(&mut cli, "app::spare", "reserve");
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["base_revision"], 1);
    assert_eq!(plan["name"], "spare");
    assert_eq!(plan["new_name"], "reserve");
    assert_eq!(plan["code"], "fn reserve() -> u64 { 4 }");
    assert_eq!(plan["callers"], json!([]));
    replay(&mut cli, &plan);
}

#[test]
fn planning_does_not_pin_the_target_or_its_callers() {
    let mut cli = inline();
    let plan = query(&mut cli, "fee", "charge");
    assert_eq!(plan["ok"], true, "{plan}");
    ok(&mut cli, json!({"op":"begin","session":"other"}));
    ok(
        &mut cli,
        json!({"op":"batch","session":"other","edits":[
            {"fn_name":"fee","code":"{ 11 }"},{"fn_name":"total","code":"{ fee() + 1 }"}
        ]}),
    );
    ok(&mut cli, json!({"op":"commit","session":"other"}));
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"spare","code":"{ 4 }"}),
    );
    assert_eq!(
        ok(&mut cli, json!({"op":"commit","session":"a"}))["revision"],
        2
    );
}

#[test]
fn invalid_names_and_collisions_are_rejected_without_dirtying_the_session() {
    let mut cli = inline();
    for name in [
        "",
        "9bad",
        "two words",
        "a-b",
        "fn",
        "app::charge",
        "fee",
        "total",
    ] {
        let reply = query(&mut cli, "fee", name);
        assert_eq!(reply["ok"], false, "{name:?}: {reply}");
        assert_eq!(reply["error"]["code"], "rejected", "{name:?}: {reply}");
    }
    let plan = query(&mut cli, "fee", "charge");
    assert_eq!(plan["ok"], true, "{plan}");
    replay(&mut cli, &plan);
}

#[test]
fn a_dirty_draft_keeps_its_previous_preview() {
    let mut cli = inline();
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"spare","code":"{ 4 }"}),
    );
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    let reply = query(&mut cli, "fee", "charge");
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "rejected", "{reply}");
    assert_eq!(ok(&mut cli, json!({"op":"preview","session":"a"})), preview);
}

#[test]
fn a_reference_in_a_test_cannot_be_rewritten_as_a_caller_body() {
    let source = r#"module app
fn fee() -> u64 { 10 }
test "amount" { assert_eq(fee(), 10); }
"#;
    let mut cli = start(json!({"op":"open","source":source}));
    let reply = query(&mut cli, "fee", "charge");
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "rejected", "{reply}");
}
