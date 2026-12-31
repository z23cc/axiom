use axiom::ai::semantic::{Workspace, protocol::Sessions};
use axiom::patch::PatchOp;
use serde_json::{Value, json};

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

fn ok(client: &mut Sessions, request: Value) -> Value {
    let reply = client.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

#[test]
fn protocol_follows_aliased_references_and_distinguishes_proof_reuse() {
    let mut client = Sessions::default();
    let files = json!({
        "main.ax": "module app
            import prices as p;
            import backup as b;
            fn subtotal() -> u64 ensures |r| { r <= 2 } { p::fee() }
            fn total() -> u64 { subtotal() + subtotal() }
            fn spare() -> u64 { b::fee() }",
        "prices.ax": "module rates\npub fn fee() -> u64 ensures |r| { r <= 2 } { 1 }",
        "backup.ax": "module other\npub fn fee() -> u64 { 10 }",
    });
    ok(
        &mut client,
        json!({"op":"open","entry":"main.ax","files":files}),
    );
    let query = json!({"op":"impact","session":"s"});
    assert_eq!(client.handle(&query)["error"]["code"], "unknown_session");
    ok(&mut client, json!({"op":"begin","session":"s"}));
    assert_eq!(ok(&mut client, query.clone())["writes"], json!([]));
    let edit = json!({"op":"patch","session":"s","kind":"replace_body",
                      "fn_name":"rates::fee","code":"{ 2 }"});
    ok(&mut client, edit.clone());
    let impact = ok(&mut client, query.clone());
    assert_eq!(impact["base_revision"], 0);
    assert_eq!(impact["conservative"], true);
    assert_eq!(impact["writes"], json!(["rates::fee"]));
    assert_eq!(impact["direct_callers"], json!(["subtotal"]));
    assert_eq!(impact["transitive_callers"], json!(["subtotal", "total"]));
    let proofs = &impact["proofs"];
    assert_eq!(proofs.as_object().unwrap().len(), 3);
    assert_eq!(
        proofs["rates::fee"],
        json!({"before":"PROVEN","after":"PROVEN","inputs_changed":true})
    );
    assert_eq!(
        proofs["subtotal"],
        json!({"before":"PROVEN","after":"PROVEN","inputs_changed":false})
    );
    assert_eq!(proofs["total"]["after"], "UNCHECKED");
    let mut bad = edit;
    bad["code"] = json!("{ 3 }");
    assert_eq!(client.handle(&bad)["error"]["code"], "rejected");
    assert_eq!(ok(&mut client, query.clone()), impact);
    assert_eq!(
        ok(&mut client, json!({"op":"commit","session":"s"}))["revision"],
        1
    );
    assert_eq!(client.handle(&query)["error"]["code"], "unknown_session");
}

#[test]
fn callers_distinguish_module_names_and_same_named_functions() {
    let ws = Workspace::from_files(
        "main.ax".into(),
        [
            (
                "main.ax".into(),
                r#"module main
                import prices as p;
                import backup as b;
                fn fee() -> u64 { p::fee() }
                fn main() -> u64 { fee() }
                fn spare() -> u64 { b::fee() }
                fn label() -> str { "rates::fee()" }
                fn example() -> u64 { /* p::fee() */ 0 }
                fn local(fee: u64) -> u64 { fee }"#
                    .into(),
            ),
            (
                "prices.ax".into(),
                "module rates\npub fn fee() -> u64 { 1 }".into(),
            ),
            (
                "backup.ax".into(),
                "module other\npub fn fee() -> u64 { 2 }".into(),
            ),
        ]
        .into(),
    )
    .unwrap();
    let mut tx = ws.begin();
    let prices = tx.dependents("rates::fee").unwrap();
    let backup = tx.dependents("other::fee").unwrap();
    assert_ne!(prices["symbol_id"], backup["symbol_id"]);
    assert_eq!(prices["direct_callers"], json!(["fee"]));
    assert_eq!(prices["transitive_callers"], json!(["fee", "main"]));
    assert_eq!(backup["transitive_callers"], json!(["spare"]));
    assert_eq!(
        tx.dependents("fee").unwrap()["direct_callers"],
        json!(["main"])
    );
    assert_eq!(tx.dependents("main").unwrap()["direct_callers"], json!([]));

    tx.patch(replace("rates::fee", "{ 3 }")).unwrap();
    let impact = tx.impact().unwrap();
    assert_eq!(impact["direct_callers"], prices["direct_callers"]);
    assert_eq!(impact["transitive_callers"], prices["transitive_callers"]);
    assert_eq!(impact["proofs"].as_object().unwrap().len(), 3);
}

#[test]
fn query_keeps_the_private_base_and_does_not_pin_callers_or_change_publication() {
    let ws = Workspace::new(
        "module demo
        type Pct = u64 where self <= 100;
        fn rate() -> u64 { 1 }
        fn client() -> u64 { rate() }
        fn other() -> u64 { 0 }"
            .into(),
    )
    .unwrap();
    let mut tx = ws.begin();
    tx.patch(replace("demo::rate", "{ let p: Pct = 80; p }"))
        .unwrap();
    let hits = tx.cache_hits();
    let files = tx.files().clone();
    let head = ws.checkpoint();
    let impact = tx.impact().unwrap();
    assert_eq!(
        impact["proofs"]["rate"],
        json!({"before":"UNCHECKED","after":"PROVEN","inputs_changed":true})
    );
    assert_eq!(impact["direct_callers"], json!(["client"]));
    assert_eq!(tx.files(), &files);
    assert_eq!(tx.cache_hits(), hits);
    assert_eq!(ws.checkpoint(), head);

    let mut concurrent = ws.begin();
    concurrent.patch(replace("client", "{ 3 }")).unwrap();
    ws.commit(concurrent).unwrap();
    assert_eq!(tx.impact().unwrap(), impact);
    let preview = ws.preview(&tx).unwrap();
    ws.rebase(&mut tx).unwrap();
    let refreshed = tx.impact().unwrap();
    assert_eq!(refreshed["base_revision"], 1);
    assert_eq!(refreshed["transitive_callers"], json!([]));
    let committed = ws.commit_if_head(tx, 1).unwrap();
    assert_eq!(committed.content_digest(), preview.content_digest());
    assert_eq!(committed.version("client"), Some(1));
    assert_eq!(committed.version("rate"), Some(2));
}

#[test]
fn batch_cycles_and_repeated_writes_have_one_sorted_result_per_function() {
    let ws = Workspace::new(
        "module demo
        fn leaf() -> u64 { cycle() }
        fn cycle() -> u64 { leaf() }
        fn mid() -> u64 { cycle() }
        fn top() -> u64 { mid() }
        fn also() -> u64 { leaf() + mid() }"
            .into(),
    )
    .unwrap();
    let mut tx = ws.begin();
    tx.patch(PatchOp::Batch(vec![
        replace("mid", "{ cycle() + 1 }"),
        replace("leaf", "{ cycle() + 1 }"),
    ]))
    .unwrap();
    tx.patch(replace("leaf", "{ cycle() }")).unwrap();
    let impact = tx.impact().unwrap();
    assert_eq!(impact["writes"], json!(["leaf", "mid"]));
    assert_eq!(impact["direct_callers"], json!(["also", "cycle", "top"]));
    assert_eq!(impact["transitive_callers"], impact["direct_callers"]);
    assert_eq!(impact["proofs"]["leaf"]["inputs_changed"], false);
}

#[test]
fn new_functions_have_no_base_proof_and_tests_do_not_claim_function_writes() {
    let ws = Workspace::new("module demo\nfn f() -> u64 { 1 }".into()).unwrap();
    let mut tx = ws.begin();
    tx.patch(PatchOp::AddFn {
        fn_src: "fn g() -> u64 { f() }".into(),
    })
    .unwrap();
    let impact = tx.impact().unwrap();
    assert_eq!(impact["writes"], json!(["g"]));
    assert_eq!(
        impact["proofs"],
        json!({"g":{"before":null,"after":"UNCHECKED","inputs_changed":true}})
    );
    let mut tests = ws.begin();
    tests
        .patch(PatchOp::AddTest {
            test_src: r#"test "check" { assert(f() == 1); }"#.into(),
        })
        .unwrap();
    assert_eq!(tests.impact().unwrap(), ws.begin().impact().unwrap());
    assert_eq!(ws.commit(tests).unwrap().revision(), 1);
}

#[test]
fn declaration_edits_only_report_function_proofs() {
    let mut client = Sessions::default();
    ok(
        &mut client,
        json!({"op":"open","source":"module app\nfn keep() -> u64 { 1 }\nfn two() -> u64 { 2 }\n"}),
    );
    ok(&mut client, json!({"op":"begin","session":"a"}));
    let query = json!({"op":"impact","session":"a"});
    let empty = ok(&mut client, query.clone());
    ok(
        &mut client,
        json!({"op":"patch","session":"a","kind":"add_test","test_name":"one","code":"test \"one\" { assert(keep() == 1); }"}),
    );
    assert_eq!(ok(&mut client, query.clone()), empty);
    ok(
        &mut client,
        json!({"op":"patch","session":"a","kind":"remove_fn","fn_name":"two"}),
    );
    let mixed = ok(&mut client, query);
    assert_eq!(mixed["writes"], json!(["two"]));
    assert_eq!(
        mixed["proofs"],
        json!({"two":{"before":"UNCHECKED","after":null,"inputs_changed":true}})
    );
}

#[test]
fn dependents_can_plan_before_editing_and_follows_draft_changes() {
    let mut client = Sessions::default();
    let files = json!({
        "main.ax": "module app\nimport prices as p;\nfn subtotal() -> u64 { p::fee() }\nfn total() -> u64 { subtotal() }",
        "prices.ax": "module rates\npub fn fee() -> u64 { 1 }",
    });
    ok(
        &mut client,
        json!({"op":"open","entry":"main.ax","files":files}),
    );
    let query = json!({"op":"dependents","session":"plan","name":"rates::fee"});
    assert_eq!(client.handle(&query)["error"]["code"], "unknown_session");
    ok(&mut client, json!({"op":"begin","session":"plan"}));
    let result = ok(&mut client, query.clone());
    assert_eq!(result["name"], "rates::fee");
    assert_eq!(result["path"], "prices.ax");
    assert_eq!(result["version"], 0);
    assert_eq!(result["base_revision"], 0);
    assert_eq!(result["conservative"], true);
    assert_eq!(result["symbol_id"].as_str().unwrap().len(), 64);
    assert_eq!(result["direct_callers"], json!(["subtotal"]));
    assert_eq!(result["transitive_callers"], json!(["subtotal", "total"]));
    assert_eq!(
        client.handle(&json!({"op":"preview","session":"plan"}))["error"]["code"],
        "empty"
    );
    ok(
        &mut client,
        json!({"op":"patch","session":"plan","kind":"replace_body","fn_name":"subtotal","code":"{ 7 }"}),
    );
    assert_eq!(ok(&mut client, query)["transitive_callers"], json!([]));
    ok(&mut client, json!({"op":"begin","session":"other"}));
    ok(
        &mut client,
        json!({"op":"patch","session":"other","kind":"replace_body","fn_name":"rates::fee","code":"{ 2 }"}),
    );
    ok(&mut client, json!({"op":"commit","session":"other"}));
    assert_eq!(
        ok(&mut client, json!({"op":"commit","session":"plan"}))["revision"],
        2
    );
}
