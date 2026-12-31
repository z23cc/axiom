//! Adding a parameter should produce a replayable migration without editing the draft.
use axiom::ai::semantic::protocol::Sessions;
use axiom::fmt::comments;
use axiom::lexer::tokenize;
use serde_json::{json, Value};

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

fn request(name: &str, default_value: u64) -> Value {
    json!({
        "op":"plan_add_param","session":"a","name":name,
        "new_name":"charge","param":"bonus","default_value":default_value
    })
}

fn assert_code(actual: &Value, expected: &str) {
    let actual = actual.as_str().unwrap();
    let kinds = |src: &str| {
        tokenize(src)
            .unwrap()
            .into_iter()
            .map(|t| t.kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(actual), kinds(expected), "{actual}");
    assert_eq!(
        comments(actual).unwrap(),
        comments(expected).unwrap(),
        "{actual}"
    );
}

fn replay_and_commit(cli: &mut Sessions, plan: &Value) {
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
    let commit = ok(
        cli,
        json!({
            "op":"commit","session":"a","expected_head":plan["base_revision"],
            "expected_digest":plan["digest"]
        }),
    );
    assert_eq!(commit["revision"], 1);
    assert_eq!(commit["digest"], plan["digest"]);
    assert_eq!(ok(cli, json!({"op":"head"}))["files"], preview["files"]);
}

#[test]
fn nested_and_aliased_calls_each_get_one_default_without_editing_text() {
    let main = r#"module app
import prices as p;
fn total() -> u64 {
    let note: str = "p::fee(10)";
    // p::fee(20) is an example.
    p::fee(p::fee(10)) + p::fee(20)
}
fn indirect() -> u64 { total() }
"#;
    let prices = "module rates
pub fn fee(n: u64) -> u64 { n }
pub fn local() -> u64 { /* fee(1) */ fee(1) }
";
    let mut cli = start(json!({"op":"open","entry":"main.ax","files":{
        "main.ax":main,"prices.ax":prices
    }}));
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    let checkpoint = ok(&mut cli, json!({"op":"checkpoint"}));
    let plan = ok(&mut cli, request("rates::fee", 7));
    assert_eq!(ok(&mut cli, json!({"op":"read","session":"a"})), draft);
    assert_eq!(ok(&mut cli, json!({"op":"checkpoint"})), checkpoint);
    assert_eq!(plan["base_revision"], 0);
    assert_eq!(plan["name"], "rates::fee");
    assert_eq!(plan["new_name"], "charge");
    let original = ok(
        &mut cli,
        json!({"op":"symbol","session":"a","name":"rates::fee"}),
    );
    assert_eq!(plan["symbol_id"], original["symbol_id"]);
    assert_code(
        &plan["code"],
        "pub fn charge(n: u64, bonus: u64) -> u64 { n }",
    );
    let callers = plan["callers"].as_array().unwrap();
    assert_eq!(callers.len(), 2);
    assert_eq!(callers[0]["fn_name"], "rates::local");
    assert_code(&callers[0]["code"], "{ /* fee(1) */ charge(1, 7) }");
    assert_eq!(callers[1]["fn_name"], "total");
    assert_code(
        &callers[1]["code"],
        r#"{
        let note: str = "p::fee(10)";
        // p::fee(20) is an example.
        p::charge(p::charge(10, 7), 7) + p::charge(20, 7)
    }"#,
    );
    replay_and_commit(&mut cli, &plan);
}

#[test]
fn empty_parameter_and_argument_lists_get_their_first_element() {
    let source = "module app
fn fee() -> u64 { 10 }
fn total() -> u64 { fee() }
";
    let mut cli = start(json!({"op":"open","source":source}));
    let plan = ok(&mut cli, request("app::fee", 0));
    assert_eq!(plan["name"], "fee");
    assert_code(&plan["code"], "fn charge(bonus: u64) -> u64 { 10 }");
    assert_eq!(plan["callers"].as_array().unwrap().len(), 1);
    assert_eq!(plan["callers"][0]["fn_name"], "total");
    assert_code(&plan["callers"][0]["code"], "{ charge(0) }");
    replay_and_commit(&mut cli, &plan);
}

fn inline() -> Sessions {
    let source = "module app
fn fee(n: u64) -> u64 { let subtotal: u64 = n; subtotal }
fn total() -> u64 { fee(10) }
";
    start(json!({"op":"open","source":source}))
}

#[test]
fn invalid_and_colliding_names_leave_the_draft_clean() {
    let mut cli = inline();
    for (field, name) in [
        ("param", "n"),
        ("param", "subtotal"),
        ("param", "fn"),
        ("param", "two words"),
        ("new_name", "total"),
        ("new_name", "fee"),
    ] {
        let mut req = request("fee", 7);
        req[field] = json!(name);
        let reply = cli.handle(&req);
        assert_eq!(reply["error"]["code"], "rejected", "{req} returned {reply}");
    }
    let plan = ok(&mut cli, request("fee", 7));
    replay_and_commit(&mut cli, &plan);
}

#[test]
fn parameter_and_unsigned_integer_default_are_required() {
    let mut cli = inline();
    for invalid in [json!(null), json!(-1), json!(1.5), json!("7"), json!(true)] {
        let mut req = request("fee", 7);
        req["default_value"] = invalid;
        let reply = cli.handle(&req);
        assert_eq!(
            reply["error"]["code"], "invalid_request",
            "{req} returned {reply}"
        );
    }
    for field in ["param", "default_value"] {
        let mut req = request("fee", 7);
        req.as_object_mut().unwrap().remove(field);
        let reply = cli.handle(&req);
        assert_eq!(
            reply["error"]["code"], "invalid_request",
            "{req} returned {reply}"
        );
    }
    ok(&mut cli, request("fee", 7));
}

#[test]
fn boundaries_preserve_every_nested_call() {
    for value in [0, u64::MAX] {
        let source = "module app\nfn fee(x: u64) -> u64 { x }\nfn bill() -> u64 { fee(fee(7)) }\n";
        let mut cli = start(json!({"op":"open","source":source}));
        let plan = ok(&mut cli, request("fee", value));
        assert_code(
            &plan["callers"][0]["code"],
            &format!("{{ charge(charge(7, {value}), {value}) }}"),
        );
        replay_and_commit(&mut cli, &plan);
    }
}

#[test]
fn boundaries_reject_interpolation_instead_of_staging_a_partial_edit() {
    let source = "module app\nfn fee(x: u64) -> u64 { x }\nfn bill() -> str { f\"{fee(10)}\" }\n";
    let mut cli = start(json!({"op":"open","source":source}));
    let reply = cli.handle(&request("fee", 1));
    assert_eq!(reply["error"]["code"], "rejected");
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    assert_eq!(draft["source"], source);
}
