use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

fn ok(client: &mut Sessions, request: Value) -> Value {
    let reply = client.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn error(client: &mut Sessions, request: Value, code: &str) -> Value {
    let reply = client.handle(&request);
    assert_eq!(reply["ok"], false, "{request} returned {reply}");
    assert_eq!(reply["error"]["code"], code, "{request} returned {reply}");
    reply["error"].clone()
}

fn open() -> Sessions {
    let mut client = Sessions::default();
    ok(
        &mut client,
        json!({"op":"open","source":"module demo\nfn value() -> u64 { 0 }\n"}),
    );
    client
}

fn draft(client: &mut Sessions, code: &str) {
    ok(client, json!({"op":"begin","session":"a"}));
    ok(
        client,
        json!({"op":"patch","session":"a","kind":"replace_body",
                      "fn_name":"demo::value","code":code}),
    );
}

fn publish(client: &mut Sessions, code: &str) -> Value {
    draft(client, code);
    ok(client, json!({"op":"commit","session":"a"}))
}

fn restore(client: &mut Sessions) -> Sessions {
    let saved = ok(client, json!({"op":"checkpoint"}));
    let mut restored = Sessions::default();
    ok(
        &mut restored,
        json!({"op":"restore","checkpoint":saved["checkpoint"]}),
    );
    restored
}

fn assert_page(page: &Value, head: u64, floor: u64, since: u64, end: u64) {
    assert_eq!(page["head_revision"], head);
    assert_eq!(page["floor"], floor);
    assert_eq!(page["next_since"], end);
    assert_eq!(page["has_more"], end < head);
    let entries = page["entries"].as_array().unwrap();
    assert_eq!(entries.len() as u64, end - since);
    for (entry, revision) in entries.iter().zip(since + 1..=end) {
        assert_eq!(entry["revision"], revision);
    }
}

#[test]
fn same_text_and_aba_writes_keep_every_digest_link_across_pages() {
    let mut client = open();
    let base = ok(&mut client, json!({"op":"head"}));
    let same = publish(&mut client, "{ 0 }");
    let changed = publish(&mut client, "{ 1 }");
    let back = publish(&mut client, "{ 0 }");
    assert_eq!(same["digest"], base["digest"]);
    assert_ne!(changed["digest"], base["digest"]);
    assert_eq!(back["digest"], base["digest"]);

    let first = ok(&mut client, json!({"op":"history","limit":2}));
    assert_page(&first, 3, 0, 0, 2);
    let last = ok(
        &mut client,
        json!({"op":"history","since":first["next_since"],"limit":1}),
    );
    assert_page(&last, 3, 0, 2, 3);
    let empty = ok(
        &mut client,
        json!({"op":"history","since":last["next_since"]}),
    );
    assert_page(&empty, 3, 0, 3, 3);

    let entries = [
        &first["entries"][0],
        &first["entries"][1],
        &last["entries"][0],
    ];
    for (entry, pair) in entries
        .into_iter()
        .zip([base, same, changed, back].windows(2))
    {
        assert_eq!(entry["parent_digest"], pair[0]["digest"]);
        assert_eq!(entry["digest"], pair[1]["digest"]);
        let writes = entry["writes"].as_array().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0]["symbol"], "value");
        assert_eq!(writes[0]["path"], "main.ax");
        assert_eq!(writes[0]["action"], "write");
        assert!(writes[0]["symbol_id"].is_string());
    }
}

#[test]
fn previews_failed_commits_and_receipt_replays_never_append_history() {
    let mut client = open();
    let empty = ok(&mut client, json!({"op":"history"}));
    assert_page(&empty, 0, 0, 0, 0);
    let base = ok(&mut client, json!({"op":"head"}));
    draft(&mut client, "{ 1 }");
    let preview = ok(&mut client, json!({"op":"preview","session":"a"}));
    assert_eq!(ok(&mut client, json!({"op":"history"})), empty);
    error(
        &mut client,
        json!({"op":"commit","session":"a","expected_head":0,
                            "expected_digest":base["digest"]}),
        "digest_mismatch",
    );
    assert_eq!(ok(&mut client, json!({"op":"history"})), empty);

    draft(&mut client, "{ 1 }");
    let request = json!({"op":"commit","session":"a","commit_id":"once",
                         "expected_head":0,"expected_digest":preview["digest"]});
    ok(&mut client, request.clone());
    publish(&mut client, "{ 2 }");
    let published = ok(&mut client, json!({"op":"history"}));
    assert_page(&published, 2, 0, 0, 2);
    assert_eq!(published["entries"][0]["digest"], preview["digest"]);
    let mut restored = restore(&mut client);
    assert_eq!(ok(&mut restored, request)["replayed"], true);
    assert_eq!(ok(&mut restored, json!({"op":"history"})), published);
}

#[test]
fn one_entry_per_batch_keeps_removed_function_ids_and_test_paths() {
    let mut client = Sessions::default();
    ok(
        &mut client,
        json!({"op":"open","entry":"main.ax","files":{
            "main.ax":"module app\nimport pricing as p;\nfn total() -> u64 { p::fee() }\n",
            "pricing.ax":"module rates\npub fn fee() -> u64 { 10 }\n"
        }}),
    );
    ok(&mut client, json!({"op":"begin","session":"a"}));
    ok(
        &mut client,
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"app::total","code":"{ p::charge() }"},
            {"kind":"add_test","path":"pricing.ax","test_name":"charge works",
             "code":r#"test "charge works" { assert_eq(charge(), 12); }"#},
            {"kind":"add_fn","fn_name":"rates::charge","code":"pub fn charge() -> u64 { 12 }"}
        ]}),
    );
    ok(&mut client, json!({"op":"commit","session":"a"}));
    ok(&mut client, json!({"op":"begin","session":"a"}));
    ok(
        &mut client,
        json!({"op":"batch","session":"a","edits":[
            {"kind":"remove_test","path":"pricing.ax","test_name":"charge works"},
            {"kind":"remove_fn","fn_name":"rates::charge"},
            {"fn_name":"total","code":"{ p::fee() }"}
        ]}),
    );
    ok(&mut client, json!({"op":"commit","session":"a"}));

    let page = ok(&mut client, json!({"op":"history"}));
    assert_page(&page, 2, 0, 0, 2);
    let entries = &page["entries"];
    let id = &entries[0]["writes"][0]["symbol_id"];
    assert!(id.is_string());
    for (index, action) in ["add", "remove"].into_iter().enumerate() {
        let writes = &entries[index]["writes"];
        assert!(writes[2]["symbol_id"].is_string());
        assert_eq!(
            *writes,
            json!([
                {"symbol":"rates::charge","action":action,"path":"pricing.ax","symbol_id":id},
                {"symbol":"test:10:pricing.ax:charge works","action":action,"path":"pricing.ax","symbol_id":null},
                {"symbol":"total","action":"write","path":"main.ax","symbol_id":writes[2]["symbol_id"]}
            ])
        );
    }
    let mut restored = restore(&mut client);
    assert_eq!(ok(&mut restored, json!({"op":"history"})), page);
}

#[test]
fn adding_only_a_test_records_a_write_without_a_function_id() {
    let mut client = open();
    ok(&mut client, json!({"op":"begin","session":"a"}));
    ok(
        &mut client,
        json!({"op":"add_test","session":"a","code":r#"test "zero" { assert_eq(value(), 0); }"#}),
    );
    ok(&mut client, json!({"op":"commit","session":"a"}));
    let page = ok(&mut client, json!({"op":"history"}));
    assert_page(&page, 1, 0, 0, 1);
    assert_eq!(
        page["entries"][0]["writes"],
        json!([{"symbol":"test:7:main.ax:zero","path":"main.ax","action":"add","symbol_id":null}])
    );
}

#[test]
fn invalid_history_bounds_do_not_advance_the_head() {
    let mut client = open();
    for limit in [0, 129, -1] {
        error(
            &mut client,
            json!({"op":"history","limit":limit}),
            "invalid_request",
        );
    }
    error(
        &mut client,
        json!({"op":"history","since":1}),
        "invalid_revision",
    );
    assert_page(&ok(&mut client, json!({"op":"history"})), 0, 0, 0, 0);
}

#[test]
fn pruning_retains_128_revisions_and_resumes_from_the_floor_after_restore() {
    let mut client = open();
    let oldest_parent = publish(&mut client, "{ 1 }");
    for _ in 2..=128 {
        publish(&mut client, "{ 0 }");
    }
    let full = ok(&mut client, json!({"op":"history","since":0,"limit":128}));
    assert_page(&full, 128, 0, 0, 128);
    publish(&mut client, "{ 2 }");
    let err = error(
        &mut client,
        json!({"op":"history","since":0}),
        "history_pruned",
    );
    assert_eq!(err["floor"], 1);
    let default_page = ok(&mut client, json!({"op":"history"}));
    assert_page(&default_page, 129, 1, 1, 33);
    let retained = ok(&mut client, json!({"op":"history","since":1,"limit":128}));
    assert_page(&retained, 129, 1, 1, 129);
    assert_eq!(
        retained["entries"][0]["parent_digest"],
        oldest_parent["digest"]
    );

    let mut restored = restore(&mut client);
    assert_eq!(
        ok(&mut restored, json!({"op":"history","limit":128})),
        retained
    );
    let next = publish(&mut restored, "{ 3 }");
    let tail = ok(&mut restored, json!({"op":"history","since":129}));
    assert_page(&tail, 130, 2, 129, 130);
    assert_eq!(
        tail["entries"][0]["parent_digest"],
        retained["entries"][127]["digest"]
    );
    assert_eq!(tail["entries"][0]["digest"], next["digest"]);
}

#[test]
fn equivalent_positional_arrays_are_not_checkpoint_objects() {
    let mut client = open();
    publish(&mut client, "{ 1 }");
    let saved = ok(&mut client, json!({"op":"checkpoint"}));
    for replace_record in [true, false] {
        let mut checkpoint = saved["checkpoint"].clone();
        let record = &mut checkpoint["payload"]["history"][0];
        if replace_record {
            *record = json!([
                record["revision"],
                record["parent_digest"],
                record["digest"],
                record["writes"]
            ]);
        } else {
            let write = &mut record["writes"][0];
            *write = json!([
                write["symbol"],
                write["path"],
                write["action"],
                write["symbol_id"]
            ]);
        }
        error(
            &mut Sessions::default(),
            json!({"op":"restore","checkpoint":checkpoint}),
            "invalid_checkpoint",
        );
    }
}
