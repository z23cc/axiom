//! Replay boundaries for the standalone sessions add_fn operation.
use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn error(cli: &mut Sessions, request: Value, code: &str) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], false, "{request} returned {reply}");
    assert_eq!(reply["error"]["code"], code, "{request} returned {reply}");
    reply["error"].clone()
}

fn open() -> Sessions {
    let mut cli = Sessions::default();
    ok(
        &mut cli,
        json!({"op":"open","source":"module app\nfn keep() -> u64 { 1 }\n"}),
    );
    cli
}

fn add(cli: &mut Sessions, session: &str, name: &str, value: u64) {
    ok(cli, json!({"op":"begin","session":session}));
    let code = format!("fn {name}() -> u64 {{ {value} }}");
    ok(cli, json!({"op":"add_fn","session":session,"code":code}));
}

fn commit(cli: &mut Sessions, session: &str) -> Value {
    ok(cli, json!({"op":"commit","session":session}))
}

fn guarded(session: &str, preview: &Value) -> Value {
    json!({"op":"commit","session":session,"commit_id":session,
        "expected_head":preview["head_revision"],"expected_digest":preview["digest"]})
}

#[test]
fn three_independent_additions_keep_versions_history_and_receipts_through_restore() {
    let mut cli = open();
    let initial = ok(&mut cli, json!({"op":"head"}));
    let names = ["zulu", "alpha", "middle"];
    for (i, name) in names.iter().enumerate() {
        add(&mut cli, name, name, 10 + i as u64);
    }
    let draft = ok(&mut cli, json!({"op":"read","session":"middle"}));
    assert_eq!(draft["base_revision"], 0);
    let first = commit(&mut cli, "zulu");
    let preview = ok(&mut cli, json!({"op":"preview","session":"alpha"}));
    assert_eq!(preview["head_revision"], 1);
    let request = guarded("alpha", &preview);
    let second = ok(&mut cli, request.clone());
    assert_eq!(second["digest"], preview["digest"]);

    let published = ok(&mut cli, json!({"op":"checkpoint"}));
    let combined = ok(&mut cli, json!({"op":"preview","session":"middle"}));
    assert_eq!(combined["head_revision"], 2);
    assert_eq!(ok(&mut cli, json!({"op":"read","session":"middle"})), draft);
    let rebased = ok(&mut cli, json!({"op":"rebase","session":"middle"}));
    assert_eq!(rebased["base_revision"], 2);
    assert_eq!(rebased["source"], combined["source"]);
    assert_eq!(ok(&mut cli, json!({"op":"checkpoint"})), published);
    let third = commit(&mut cli, "middle");
    assert_eq!(third["digest"], combined["digest"]);

    let history = ok(&mut cli, json!({"op":"history"}));
    let saved = ok(&mut cli, json!({"op":"checkpoint"}));
    let mut restored = Sessions::default();
    ok(
        &mut restored,
        json!({"op":"restore","checkpoint":saved["checkpoint"]}),
    );
    let head = ok(&mut restored, json!({"op":"head","name":"keep"}));
    assert_eq!(head["revision"], 3);
    assert_eq!(head["version"], 0);
    assert_eq!(head["source"], combined["source"]);
    assert_eq!(head["digest"], third["digest"]);
    assert_eq!(
        ok(&mut restored, json!({"op":"receipt","commit_id":"alpha"})),
        second
    );
    assert_eq!(ok(&mut restored, request)["replayed"], true);
    assert_eq!(ok(&mut restored, json!({"op":"history"})), history);

    let entries = history["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    let publications = [initial, first, second, third];
    ok(&mut restored, json!({"op":"begin","session":"inspect"}));
    for (i, name) in names.iter().enumerate() {
        let symbol = ok(
            &mut restored,
            json!({"op":"symbol","session":"inspect","name":name}),
        );
        assert_eq!(symbol["version"], i + 1);
        assert_eq!(
            symbol["code"],
            format!("fn {name}() -> u64 {{ {} }}", 10 + i)
        );
        assert!(symbol["symbol_id"].is_string());
        assert_eq!(entries[i]["revision"], i + 1);
        assert_eq!(entries[i]["parent_digest"], publications[i]["digest"]);
        assert_eq!(entries[i]["digest"], publications[i + 1]["digest"]);
        assert_eq!(
            entries[i]["writes"],
            json!([{
                "symbol":name,"path":"main.ax","action":"add","symbol_id":symbol["symbol_id"]
            }])
        );
    }
}

fn assert_blocked(cli: &mut Sessions, session: &str, code: &str) -> Value {
    let head = ok(cli, json!({"op":"checkpoint"}));
    let draft = ok(cli, json!({"op":"read","session":session}));
    let mut last = Value::Null;
    for op in ["preview", "rebase", "commit"] {
        assert_eq!(ok(cli, json!({"op":"read","session":session})), draft);
        last = error(cli, json!({"op":op,"session":session}), code);
        assert_eq!(ok(cli, json!({"op":"checkpoint"})), head);
    }
    last
}

#[test]
fn same_name_conflicts_even_after_another_independent_append() {
    let mut cli = open();
    add(&mut cli, "winner", "price", 7);
    add(&mut cli, "stale", "price", 9);
    commit(&mut cli, "winner");
    add(&mut cli, "later", "other", 2);
    commit(&mut cli, "later");
    let conflict = assert_blocked(&mut cli, "stale", "conflict");
    assert_eq!(conflict["symbol"], "price");
}

#[test]
fn explicit_guards_still_pin_the_reviewed_parent_and_candidate() {
    let mut cli = open();
    add(&mut cli, "winner", "first", 2);
    add(&mut cli, "guarded", "second", 3);
    add(&mut cli, "wrong", "third", 4);
    let original = ok(&mut cli, json!({"op":"preview","session":"guarded"}));
    let old = ok(&mut cli, json!({"op":"preview","session":"wrong"}));
    commit(&mut cli, "winner");
    let before = ok(&mut cli, json!({"op":"checkpoint"}));
    let stale = error(&mut cli, guarded("guarded", &original), "stale_head");
    assert_eq!(stale["expected"], 0);
    assert_eq!(stale["actual"], 1);

    let mut request = guarded("wrong", &old);
    request["expected_head"] = json!(1);
    let current = ok(&mut cli, json!({"op":"preview","session":"wrong"}));
    let mismatch = error(&mut cli, request, "digest_mismatch");
    assert_eq!(mismatch["actual"], current["digest"]);
    assert_eq!(ok(&mut cli, json!({"op":"checkpoint"})), before);
}

#[test]
fn a_body_write_anywhere_since_begin_breaks_the_append_sequence() {
    for position in 0..3 {
        let mut cli = open();
        add(&mut cli, "pending", "last", 4);
        for i in 0..3 {
            if i == position {
                ok(&mut cli, json!({"op":"begin","session":"writer"}));
                ok(
                    &mut cli,
                    json!({"op":"patch","session":"writer","kind":"replace_body","fn_name":"keep","code":"{ 9 }"}),
                );
            } else {
                add(&mut cli, "writer", &format!("f{i}"), 2);
            }
            commit(&mut cli, "writer");
        }
        let stale = assert_blocked(&mut cli, "pending", "stale_head");
        assert_eq!(stale["expected"], 0);
        assert_eq!(stale["actual"], 3);
    }
}

#[test]
fn a_test_append_blocks_only_drafts_started_before_it() {
    let mut cli = open();
    add(&mut cli, "old", "older", 2);
    ok(&mut cli, json!({"op":"begin","session":"suite"}));
    ok(
        &mut cli,
        json!({"op":"add_test","session":"suite",
        "code":r#"test "kept" { assert_eq(keep(), 1); }"#}),
    );
    commit(&mut cli, "suite");
    add(&mut cli, "a", "alpha", 3);
    add(&mut cli, "b", "beta", 4);
    commit(&mut cli, "a");
    let stale = error(
        &mut cli,
        json!({"op":"commit","session":"old"}),
        "stale_head",
    );
    assert_eq!(stale["expected"], 0);
    assert_eq!(stale["actual"], 2);
    assert_eq!(commit(&mut cli, "b")["revision"], 3);
    let head = ok(&mut cli, json!({"op":"head","name":"alpha"}));
    assert_eq!(head["version"], 2);
    assert!(head["source"].as_str().unwrap().contains(r#"test "kept""#));
}

#[test]
fn standalone_and_patch_additions_merge_unless_the_patch_also_edits_a_body() {
    for mixed in [false, true] {
        for legacy_first in [false, true] {
            let mut cli = open();
            add(&mut cli, "legacy", "extra", 2);
            ok(&mut cli, json!({"op":"begin","session":"patch"}));
            ok(
                &mut cli,
                json!({"op":"patch","session":"patch","kind":"add_fn",
                "fn_name":"other","code":"fn other() -> u64 { 3 }"}),
            );
            if mixed {
                ok(
                    &mut cli,
                    json!({"op":"patch","session":"patch","kind":"replace_body",
                    "fn_name":"keep","code":"{ 7 }"}),
                );
            }
            let (winner, stale) = if legacy_first {
                ("legacy", "patch")
            } else {
                ("patch", "legacy")
            };
            commit(&mut cli, winner);
            if mixed {
                assert_blocked(&mut cli, stale, "conflict");
            } else {
                assert_eq!(commit(&mut cli, stale)["revision"], 2);
                let head = ok(&mut cli, json!({"op":"head"}));
                let source = head["source"].as_str().unwrap();
                for declaration in ["fn extra() -> u64 { 2 }", "fn other() -> u64 { 3 }"] {
                    assert_eq!(source.matches(declaration).count(), 1, "{source}");
                }
            }
        }
    }
}

#[test]
fn a_constructor_collision_is_rejected_before_commit() {
    let mut cli = open();
    ok(&mut cli, json!({"op":"begin","session":"draft"}));
    let reply = cli.handle(
        &json!({"op":"add_fn","session":"draft","code":"fn Some(x: u64) -> Option<u64> { None }"}),
    );
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(
        reply
            .to_string()
            .contains("reserved for the Option constructor"),
        "{reply}"
    );
    ok(
        &mut cli,
        json!({"op":"add_fn","session":"draft","code":"fn make() -> Option<u64> { Some(1) }"}),
    );
    assert_eq!(commit(&mut cli, "draft")["revision"], 1);
}

#[test]
fn text_and_comments_do_not_create_name_dependencies() {
    let mut cli = open();
    add(&mut cli, "number", "amount", 2);
    ok(&mut cli, json!({"op":"begin","session":"s"}));
    ok(
        &mut cli,
        json!({"op":"add_fn","session":"s","code":
        r#"fn amount_label() -> str { /* amount */ "amount" }"#}),
    );
    commit(&mut cli, "number");
    assert_eq!(commit(&mut cli, "s")["revision"], 2);
}
