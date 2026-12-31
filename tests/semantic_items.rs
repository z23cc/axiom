use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn rejected(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], false, "{request} returned {reply}");
    reply
}

fn start() -> Sessions {
    let mut cli = Sessions::default();
    ok(
        &mut cli,
        json!({"op":"open","source":"module app\nfn keep() -> u64 { 1 }\n"}),
    );
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    cli
}

fn restore(cli: &mut Sessions) -> Sessions {
    let head = ok(cli, json!({"op":"head"}));
    let checkpoint = ok(cli, json!({"op":"checkpoint"}));
    let mut restored = Sessions::default();
    ok(
        &mut restored,
        json!({"op":"restore","checkpoint":checkpoint["checkpoint"]}),
    );
    assert_eq!(ok(&mut restored, json!({"op":"head"})), head);
    restored
}

#[test]
fn standalone_items_survive_checkpoint_and_can_be_removed_after_restore() {
    let mut cli = start();
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"add_fn",
        "fn_name":"extra","code":"fn extra() -> u64 { keep() }"}),
    );
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"add_test",
        "test_name":"extra works","code":r#"test "extra works" { assert_eq(extra(), 1); }"#}),
    );
    assert_eq!(
        ok(&mut cli, json!({"op":"symbols","session":"a"}))["symbols"],
        json!(["extra", "keep"])
    );
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let mut cli = restore(&mut cli);
    let head = ok(&mut cli, json!({"op":"head","name":"extra"}));
    let source = head["source"].as_str().unwrap();
    assert!(source.contains("fn extra()") && source.contains(r#"test "extra works""#));
    assert_eq!(head["version"], 1);

    ok(&mut cli, json!({"op":"begin","session":"b"}));
    ok(
        &mut cli,
        json!({"op":"patch","session":"b","kind":"remove_test","test_name":"extra works"}),
    );
    ok(
        &mut cli,
        json!({"op":"patch","session":"b","kind":"remove_fn","fn_name":"app::extra"}),
    );
    assert_eq!(
        ok(&mut cli, json!({"op":"symbols","session":"b"}))["symbols"],
        json!(["keep"])
    );
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    let mut cli = restore(&mut cli);
    let head = ok(&mut cli, json!({"op":"head"}));
    assert_eq!(head["revision"], 2);
    assert_eq!(
        head["source"].as_str().unwrap().trim(),
        "module app\nfn keep() -> u64 { 1 }"
    );
}

#[test]
fn batch_moves_callers_and_tests_to_a_new_imported_function_atomically() {
    let mut cli = Sessions::default();
    let files = json!({
        "main.ax":"module app\nimport pricing as p;\nfn total() -> u64 { p::fee() }\n",
        "pricing.ax":"module rates\npub fn fee() -> u64 { 10 }\ntest \"old fee\" { assert_eq(fee(), 10); }\n"
    });
    ok(
        &mut cli,
        json!({"op":"open","entry":"main.ax","files":files}),
    );
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let mut batch = json!({"op":"batch","session":"a","edits":[
        {"kind":"remove_fn","fn_name":"rates::fee"},
        {"kind":"add_fn","fn_name":"rates::charge","code":"pub fn charge() -> u64 { 12 }"},
        {"kind":"remove_test","test_name":"old fee","path":"pricing.ax"},
        {"kind":"add_test","test_name":"new fee","path":"pricing.ax",
         "code":r#"test "new fee" { assert_eq(charge(), 12); }"#},
        {"fn_name":"total","code":"{ p::fee() }"}
    ]});
    // The entry still calls the deleted function.
    let err = rejected(&mut cli, batch.clone());
    assert_eq!(err["error"]["code"], "rejected", "{err}");
    assert_eq!(
        ok(&mut cli, json!({"op":"read","session":"a"}))["files"],
        files
    );

    batch["edits"][4]["code"] = json!("{ p::charge() }");
    ok(&mut cli, batch);
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    let dependency = preview["files"]["pricing.ax"].as_str().unwrap();
    assert!(dependency.contains("pub fn charge()") && dependency.contains(r#"test "new fee""#));
    assert!(!dependency.contains("fee()") && !dependency.contains("old fee"));
    assert!(preview["source"].as_str().unwrap().contains("p::charge()"));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["files"], files);
    let commit = ok(
        &mut cli,
        json!({"op":"commit","session":"a",
        "expected_head":0,"expected_digest":preview["digest"]}),
    );
    assert_eq!(commit["revision"], 1);
    assert_eq!(
        ok(&mut cli, json!({"op":"head"}))["files"],
        preview["files"]
    );
}

#[test]
fn reject_wrong_targets_extra_declarations_and_invalid_fields_without_mutating_the_draft() {
    let mut cli = start();
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"replace_body",
        "fn_name":"keep","code":"{ 2 }"}),
    );
    let read = json!({"op":"read","session":"a"});
    let draft = ok(&mut cli, read.clone());
    for edit in [
        json!({"kind":"add_fn","fn_name":"f","code":"fn g() -> u64 { 1 }"}),
        json!({"kind":"add_fn","fn_name":"f","code":"fn f() -> u64 { 1 }\nfn g() -> u64 { 2 }"}),
        json!({"kind":"add_test","test_name":"x","code":r#"test "y" { assert(true); }"#}),
        json!({"kind":"add_test","test_name":"x","code":r#"test "x" { assert(true); } fn g() -> u64 { 2 }"#}),
        json!({"kind":"add_fn","code":"fn g() -> u64 { 2 }"}),
        json!({"kind":"remove_fn","fn_name":"keep","code":"{ 0 }"}),
        json!({"kind":"remove_test","test_name":"missing"}),
    ] {
        let mut patch = edit.clone();
        patch["op"] = json!("patch");
        patch["session"] = json!("a");
        rejected(&mut cli, patch);
        rejected(&mut cli, json!({"op":"batch","session":"a","edits":[edit]}));
        assert_eq!(ok(&mut cli, read.clone()), draft);
    }
}

#[test]
fn stale_additions_to_the_same_function_or_test_conflict() {
    for (left, right) in [
        (
            json!({"kind":"add_fn","fn_name":"f","code":"fn f() -> u64 { 1 }"}),
            json!({"kind":"add_fn","fn_name":"app::f","code":"fn f() -> u64 { 2 }"}),
        ),
        (
            json!({"kind":"add_test","test_name":"works","code":r#"test "works" { assert(true); }"#}),
            json!({"kind":"add_test","test_name":"works","path":"main.ax",
            "code":r#"test "works" { assert_eq(keep(), 1); }"#}),
        ),
    ] {
        let mut cli = start();
        ok(&mut cli, json!({"op":"begin","session":"b"}));
        ok(&mut cli, json!({"op":"batch","session":"a","edits":[left]}));
        ok(
            &mut cli,
            json!({"op":"batch","session":"b","edits":[
            {"fn_name":"keep","code":"{ 2 }"},right]}),
        );
        ok(&mut cli, json!({"op":"commit","session":"a"}));
        let head = ok(&mut cli, json!({"op":"head"}));
        let err = rejected(&mut cli, json!({"op":"commit","session":"b"}));
        assert_eq!(err["error"]["code"], "conflict", "{err}");
        assert_eq!(ok(&mut cli, json!({"op":"head"})), head);
    }
}

#[test]
fn removing_a_function_conflicts_with_an_older_body_writer() {
    let mut cli = Sessions::default();
    ok(
        &mut cli,
        json!({"op":"open","source":"module app\nfn keep() -> u64 { 1 }\nfn spare() -> u64 { 2 }\n"}),
    );
    for session in ["writer", "remover"] {
        ok(&mut cli, json!({"op":"begin","session":session}));
    }
    ok(
        &mut cli,
        json!({"op":"patch","session":"writer","kind":"replace_body",
        "fn_name":"spare","code":"{ 3 }"}),
    );
    ok(
        &mut cli,
        json!({"op":"patch","session":"remover","kind":"remove_fn",
        "fn_name":"app::spare"}),
    );
    ok(&mut cli, json!({"op":"commit","session":"remover"}));
    let err = rejected(&mut cli, json!({"op":"commit","session":"writer"}));
    assert_eq!(err["error"]["code"], "conflict", "{err}");
    let head = ok(&mut cli, json!({"op":"head"}));
    assert_eq!(head["revision"], 1);
    assert!(!head["source"].as_str().unwrap().contains("fn spare("));
}

fn append(cli: &mut Sessions, session: &str, name: &str) {
    ok(
        cli,
        json!({"op":"patch","session":session,"kind":"add_test",
        "test_name":name,"code":format!("test \"{name}\" {{ assert(keep() == 1); }}")}),
    );
}

#[test]
fn independent_test_declarations_replay_without_losing_versions() {
    let mut cli = start();
    for s in ["b", "c", "reader"] {
        ok(&mut cli, json!({"op":"begin","session":s}));
    }
    append(&mut cli, "a", "one");
    append(&mut cli, "a", "two");
    append(&mut cli, "b", "three");
    append(&mut cli, "c", "two");
    ok(
        &mut cli,
        json!({"op":"observe","session":"reader","name":"keep"}),
    );
    append(&mut cli, "reader", "watched");
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    ok(&mut cli, json!({"op":"rebase","session":"a"}));
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    ok(
        &mut cli,
        json!({"op":"commit","session":"a","expected_head":1,"expected_digest":preview["digest"]}),
    );
    let collision = rejected(&mut cli, json!({"op":"commit","session":"c"}));
    assert_eq!(collision["error"]["code"], "conflict");
    assert_eq!(collision["error"]["symbol"], "test:7:main.ax:two");
    ok(&mut cli, json!({"op":"begin","session":"writer"}));
    ok(
        &mut cli,
        json!({"op":"patch","session":"writer","kind":"replace_body","fn_name":"keep","code":"{ 2 }"}),
    );
    ok(&mut cli, json!({"op":"commit","session":"writer"}));
    let conflict = rejected(&mut cli, json!({"op":"commit","session":"reader"}));
    assert_eq!(conflict["error"]["symbol"], "keep");
    let mut cli = restore(&mut cli);
    let changes = ok(&mut cli, json!({"op":"changes","since":0}));
    assert_eq!(
        changes["changes"],
        json!([
            {"symbol":"keep","path":"main.ax","revision":3},
            {"symbol":"test:7:main.ax:one","path":"main.ax","revision":2},
            {"symbol":"test:7:main.ax:three","path":"main.ax","revision":1},
            {"symbol":"test:7:main.ax:two","path":"main.ax","revision":2}
        ])
    );
    let history = ok(&mut cli, json!({"op":"history"}));
    assert_eq!(history["entries"][1]["writes"].as_array().unwrap().len(), 2);
}

#[test]
fn test_removals_and_mixed_drafts_remain_structural_barriers() {
    let mut cli = start();
    append(&mut cli, "a", "one");
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    for s in ["remove", "append", "mixed"] {
        ok(&mut cli, json!({"op":"begin","session":s}));
    }
    append(&mut cli, "append", "two");
    append(&mut cli, "mixed", "three");
    ok(
        &mut cli,
        json!({"op":"patch","session":"mixed","kind":"replace_body","fn_name":"keep","code":"{ 1 }"}),
    );
    ok(
        &mut cli,
        json!({"op":"patch","session":"remove","kind":"remove_test","test_name":"one"}),
    );
    ok(&mut cli, json!({"op":"commit","session":"remove"}));
    for s in ["append", "mixed"] {
        assert_eq!(
            rejected(&mut cli, json!({"op":"commit","session":s}))["error"]["code"],
            "conflict"
        );
    }
}

#[test]
fn explicit_test_batch_replays_across_files_without_failed_edits() {
    for first in ["legacy", "batch"] {
        let mut cli = Sessions::default();
        ok(
            &mut cli,
            json!({"op":"open","entry":"main.ax","files":{
                "main.ax":"module app\nimport lib;\nfn keep() -> u64 { lib::one() }\n",
                "lib.ax":"module lib\npub fn one() -> u64 { 1 }\n"
            }}),
        );
        for s in ["legacy", "batch", "guarded"] {
            ok(&mut cli, json!({"op":"begin","session":s}));
        }
        append(&mut cli, "guarded", "guarded");
        let test = json!({"kind":"add_test","path":"lib.ax","test_name":"leaf","code":r#"test "leaf" { assert(one() == 1); }"#});
        rejected(
            &mut cli,
            json!({"op":"batch","session":"batch","edits":[test,{"kind":"remove_fn","fn_name":"missing"}]}),
        );
        ok(
            &mut cli,
            json!({"op":"batch","session":"batch","edits":[test,
            {"kind":"add_test","test_name":"root","code":r#"test "root" { assert(keep() == 1); }"#}]}),
        );
        ok(
            &mut cli,
            json!({"op":"add_test","session":"legacy","code":r#"test "old" { assert(true); }"#}),
        );
        let second = if first == "legacy" { "batch" } else { "legacy" };
        ok(&mut cli, json!({"op":"commit","session":first}));
        ok(&mut cli, json!({"op":"commit","session":second}));
        let stale = rejected(
            &mut cli,
            json!({"op":"commit","session":"guarded","expected_head":0}),
        );
        assert_eq!(stale["error"]["code"], "stale_head");
        let mut cli = restore(&mut cli);
        let head = ok(&mut cli, json!({"op":"head"}));
        assert_eq!(head["source"].as_str().unwrap().matches("test ").count(), 2);
        assert_eq!(
            head["files"]["lib.ax"]
                .as_str()
                .unwrap()
                .matches("test ")
                .count(),
            1
        );
        assert_eq!(
            ok(&mut cli, json!({"op":"changes","since":0}))["changes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
