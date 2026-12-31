//! Restore one historical body through the normal private draft and commit path.
use axiom::ai::semantic::{Workspace, protocol::Sessions};
use serde_json::{Value, json};

const SOURCE: &str = "module demo
fn fee() -> u64 { 10 }
fn keep() -> u64 { 20 }
";

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn checkpoint(cli: &mut Sessions) -> Value {
    ok(cli, json!({"op":"checkpoint"}))["checkpoint"].clone()
}

fn publish(cli: &mut Sessions, name: &str, code: &str) {
    ok(cli, json!({"op":"begin","session":"writer"}));
    ok(
        cli,
        json!({"op":"patch","session":"writer","kind":"replace_body","fn_name":name,"code":code}),
    );
    ok(cli, json!({"op":"commit","session":"writer"}));
}

fn restore_body(name: &str, checkpoint: &Value) -> Value {
    json!({"op":"restore_body","session":"r","name":name,"checkpoint":checkpoint})
}

fn assert_rejected(cli: &mut Sessions, name: &str, saved: &Value) {
    let draft = ok(cli, json!({"op":"read","session":"r"}));
    let head = checkpoint(cli);
    let reply = cli.handle(&restore_body(name, saved));
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "rejected", "{reply}");
    assert_eq!(ok(cli, json!({"op":"read","session":"r"})), draft);
    assert_eq!(checkpoint(cli), head);
}

#[test]
fn restoring_one_imported_body_preserves_other_work_through_preview_rebase_and_commit() {
    let mut cli = Sessions::default();
    let main = "module app
import prices as p;
fn total() -> u64 { p::fee() }
fn local() -> u64 { 30 }
fn later() -> u64 { 40 }
";
    let prices = "module rates
pub fn fee() -> u64 {
    // Original fee.
    10
}
pub fn other() -> u64 { 20 }
";
    let files = json!({"main.ax":main,"prices.ax":prices});
    ok(
        &mut cli,
        json!({"op":"open","entry":"main.ax","files":files}),
    );
    let saved = checkpoint(&mut cli);
    ok(&mut cli, json!({"op":"begin","session":"writer"}));
    ok(
        &mut cli,
        json!({"op":"batch","session":"writer","edits":[
            {"fn_name":"rates::fee","code":"{\n    // Original fee.\n    11\n}"},
            {"fn_name":"rates::other","code":"{ 21 }"}
        ]}),
    );
    ok(&mut cli, json!({"op":"commit","session":"writer"}));

    let before = checkpoint(&mut cli);
    ok(&mut cli, json!({"op":"begin","session":"r"}));
    ok(
        &mut cli,
        json!({"op":"patch","session":"r","kind":"replace_body","fn_name":"local","code":"{ 31 }"}),
    );
    let restored = ok(&mut cli, restore_body("rates::fee", &saved));
    assert!(restored["cache_hits"].is_u64(), "{restored}");
    let mut expected = json!({
        "main.ax":main.replace("30", "31"),
        "prices.ax":prices.replace("20", "21")
    });
    let draft = ok(&mut cli, json!({"op":"read","session":"r"}));
    assert_eq!(draft["files"], expected);
    assert_eq!(draft["base_revision"], 1);
    assert_eq!(checkpoint(&mut cli), before);

    publish(&mut cli, "later", "{ 41 }");
    let head = checkpoint(&mut cli);
    expected["main.ax"] = json!(main.replace("30", "31").replace("40", "41"));
    let preview = ok(&mut cli, json!({"op":"preview","session":"r"}));
    assert_eq!(preview["head_revision"], 2);
    assert_eq!(preview["files"], expected);
    assert_eq!(ok(&mut cli, json!({"op":"read","session":"r"})), draft);
    let rebased = ok(&mut cli, json!({"op":"rebase","session":"r"}));
    assert_eq!(rebased["base_revision"], 2);
    assert_eq!(rebased["files"], expected);
    assert_eq!(checkpoint(&mut cli), head);
    let commit = ok(
        &mut cli,
        json!({"op":"commit","session":"r",
        "expected_head":preview["head_revision"],"expected_digest":preview["digest"]}),
    );
    assert_eq!(commit["revision"], 3);
    assert_eq!(commit["digest"], preview["digest"]);
    let head = ok(&mut cli, json!({"op":"head","name":"rates::fee"}));
    assert_eq!(head["files"], expected);
    assert_eq!(head["version"], 3);
    assert_eq!(
        ok(&mut cli, json!({"op":"head","name":"rates::other"}))["version"],
        1
    );
}

#[test]
fn restoring_an_entry_alias_conflicts_with_a_concurrent_write_to_the_same_body() {
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":SOURCE}));
    let saved = checkpoint(&mut cli);
    publish(&mut cli, "fee", "{ 11 }");
    ok(&mut cli, json!({"op":"begin","session":"r"}));
    ok(&mut cli, restore_body("demo::fee", &saved));
    let draft = ok(&mut cli, json!({"op":"read","session":"r"}));
    assert_eq!(draft["source"], SOURCE);
    publish(&mut cli, "fee", "{ 12 }");
    let head = checkpoint(&mut cli);
    for op in ["preview", "rebase", "commit"] {
        assert_eq!(ok(&mut cli, json!({"op":"read","session":"r"})), draft);
        let reply = cli.handle(&json!({"op":op,"session":"r"}));
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "conflict", "{reply}");
        assert_eq!(reply["error"]["symbol"], "fee");
        assert_eq!(checkpoint(&mut cli), head);
    }
}

#[test]
fn bad_checkpoint_signature_and_age_leave_no_hidden_writes_in_the_draft() {
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":SOURCE}));
    let mut corrupt = checkpoint(&mut cli);
    corrupt["payload"]["files"]["main.ax"] = json!(SOURCE.replace("10", "99"));
    // The historical body still type checks, and the key, path and birth match.
    let different_signature = Workspace::new(SOURCE.replace("fee()", "fee(x: u64)"))
        .unwrap()
        .checkpoint();

    publish(&mut cli, "fee", "{ 11 }");
    let same_age = checkpoint(&mut cli);
    ok(&mut cli, json!({"op":"begin","session":"r"}));
    ok(
        &mut cli,
        json!({"op":"patch","session":"r","kind":"replace_body","fn_name":"keep","code":"{ 21 }"}),
    );
    publish(&mut cli, "fee", "{ 12 }");
    let newer = checkpoint(&mut cli);
    // Both checkpoints are older than the head, but neither predates the draft's base.
    publish(&mut cli, "fee", "{ 13 }");
    for saved in [corrupt, different_signature, same_age, newer] {
        assert_rejected(&mut cli, "fee", &saved);
    }
    ok(&mut cli, json!({"op":"commit","session":"r"}));
    let head = ok(&mut cli, json!({"op":"head","name":"fee"}));
    assert_eq!(
        head["source"],
        SOURCE.replace("10", "13").replace("20", "21")
    );
    assert_eq!(head["version"], 3);
}

#[test]
fn removing_and_readding_the_same_declaration_blocks_its_old_body() {
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":SOURCE}));
    let saved = checkpoint(&mut cli);
    for edit in [
        json!({"op":"patch","session":"writer","kind":"remove_fn","fn_name":"fee"}),
        json!({"op":"patch","session":"writer","kind":"add_fn","fn_name":"fee","code":"fn fee() -> u64 { 10 }"}),
    ] {
        ok(&mut cli, json!({"op":"begin","session":"writer"}));
        ok(&mut cli, edit);
        ok(&mut cli, json!({"op":"commit","session":"writer"}));
    }
    publish(&mut cli, "fee", "{ 12 }");
    ok(&mut cli, json!({"op":"begin","session":"r"}));
    assert_rejected(&mut cli, "fee", &saved);
}

#[test]
fn a_historical_body_must_still_satisfy_the_current_callers_contract() {
    let mut cli = Sessions::default();
    let source = "module demo
fn left() -> u64 { 1 }
fn right() -> u64 { 0 }
fn total() -> u64 ensures |r| { r <= 1 } { left() + right() }
";
    ok(&mut cli, json!({"op":"open","source":source}));
    let saved = checkpoint(&mut cli);
    publish(&mut cli, "left", "{ 0 }");
    publish(&mut cli, "right", "{ 1 }");
    ok(&mut cli, json!({"op":"begin","session":"r"}));
    assert_rejected(&mut cli, "left", &saved);
}
