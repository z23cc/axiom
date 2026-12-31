//! A declaration migration and all its caller edits form one private change.
use axiom::ai::semantic::protocol::Sessions;
use serde_json::{Value, json};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn symbol(cli: &mut Sessions, name: &str) -> Value {
    ok(cli, json!({"op":"symbol","session":"a","name":name}))
}

fn project() -> Sessions {
    let mut cli = Sessions::default();
    let files = json!({
        "main.ax":"module app
import pricing as p;
fn total() -> u64 { p::fee() }
fn spare() -> u64 { 3 }
",
        "pricing.ax":"module rates
pub fn fee() -> u64 { 10 }
pub fn local() -> u64 { fee() }
pub fn existing(n: u64) -> u64 { n }
"
    });
    ok(
        &mut cli,
        json!({"op":"open","entry":"main.ax","files":files}),
    );
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    cli
}

fn migration(id: &Value, target: &str) -> Value {
    json!({
        "op":"migrate_fn","session":"a","name":"rates::fee","symbol_id":id,
        "code":format!("pub fn {target}(n: u64) -> u64 {{ n }}"),
        "callers":[
            {"fn_name":"app::total","code":format!("{{ p::{target}(11) }}")},
            {"fn_name":"rates::local","code":format!("{{ {target}(12) }}")}
        ]
    })
}

fn assert_unchanged(cli: &mut Sessions, request: Value, code: &str) {
    let read = json!({"op":"read","session":"a"});
    let symbols = json!({"op":"symbols","session":"a"});
    let draft = ok(cli, read.clone());
    let names = ok(cli, symbols.clone());
    let checkpoint = ok(cli, json!({"op":"checkpoint"}));
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], false, "{request} returned {reply}");
    assert_eq!(reply["error"]["code"], code, "{request} returned {reply}");
    assert_eq!(ok(cli, read), draft);
    assert_eq!(ok(cli, symbols), names);
    assert_eq!(ok(cli, json!({"op":"checkpoint"})), checkpoint);
}

#[test]
fn migration_updates_cross_module_callers_and_records_one_publication() {
    let mut cli = project();
    let original = ok(&mut cli, json!({"op":"head"}));
    let old = symbol(&mut cli, "rates::fee");
    let local = symbol(&mut cli, "rates::local");
    let total = symbol(&mut cli, "total");
    let request = migration(&old["symbol_id"], "charge");
    let reply = ok(&mut cli, request.clone());
    assert!(reply["cache_hits"].is_u64(), "{reply}");
    let names = ok(&mut cli, json!({"op":"symbols","session":"a"}));
    assert_eq!(
        names["symbols"],
        json!([
            "rates::charge",
            "rates::existing",
            "rates::local",
            "spare",
            "total"
        ])
    );
    assert_eq!(symbol(&mut cli, "rates::charge")["code"], request["code"]);
    assert_eq!(
        symbol(&mut cli, "rates::local")["code"],
        "pub fn local() -> u64 { charge(12) }"
    );
    assert_eq!(
        symbol(&mut cli, "total")["code"],
        "fn total() -> u64 { p::charge(11) }"
    );
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    assert_eq!(preview["head_revision"], 0);
    assert_eq!(ok(&mut cli, json!({"op":"head"})), original);
    let committed = ok(
        &mut cli,
        json!({
            "op":"commit","session":"a","expected_head":0,"expected_digest":preview["digest"]
        }),
    );
    assert_eq!(committed["revision"], 1);
    assert_eq!(committed["digest"], preview["digest"]);
    let head = ok(&mut cli, json!({"op":"head","name":"spare"}));
    assert_eq!(head["files"], preview["files"]);
    assert_eq!(head["version"], 0);

    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let new = symbol(&mut cli, "rates::charge");
    assert_eq!(new["path"], "pricing.ax");
    assert_eq!(new["version"], 1);
    assert!(new["symbol_id"].is_string());
    assert_ne!(new["symbol_id"], old["symbol_id"]);
    let history = ok(&mut cli, json!({"op":"history"}));
    let entries = history["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["parent_digest"], original["digest"]);
    assert_eq!(entries[0]["digest"], committed["digest"]);
    assert_eq!(
        entries[0]["writes"],
        json!([
            {"symbol":"rates::charge","action":"add","path":"pricing.ax","symbol_id":new["symbol_id"]},
            {"symbol":"rates::fee","action":"remove","path":"pricing.ax","symbol_id":old["symbol_id"]},
            {"symbol":"rates::local","action":"write","path":"pricing.ax","symbol_id":local["symbol_id"]},
            {"symbol":"total","action":"write","path":"main.ax","symbol_id":total["symbol_id"]}
        ])
    );
}

#[test]
fn invalid_identity_name_collision_and_missing_caller_are_atomic_and_retryable() {
    let mut cli = project();
    let old = symbol(&mut cli, "rates::fee");
    let id = &old["symbol_id"];
    let other = symbol(&mut cli, "rates::local");
    let valid = migration(id, "charge");
    let mut incomplete = valid.clone();
    incomplete["callers"].as_array_mut().unwrap().pop();
    for request in [
        migration(&other["symbol_id"], "charge"),
        migration(id, "fee"),
        migration(id, "existing"),
        incomplete,
    ] {
        assert_unchanged(&mut cli, request, "rejected");
    }
    ok(&mut cli, valid);
    ok(&mut cli, json!({"op":"commit","session":"a"}));
}

#[test]
fn unreferenced_function_requires_an_explicit_empty_caller_list() {
    let mut cli = project();
    let old = symbol(&mut cli, "app::spare");
    let mut request = json!({
        "op":"migrate_fn","session":"a","name":"spare","symbol_id":old["symbol_id"],
        "code":"fn unused(n: u64) -> u64 { n }"
    });
    assert_unchanged(&mut cli, request.clone(), "invalid_request");
    request["callers"] = json!([]);
    ok(&mut cli, request);
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let head = ok(&mut cli, json!({"op":"head","name":"unused"}));
    assert_eq!(head["version"], 1);
    assert!(!head["source"].as_str().unwrap().contains("fn spare("));
}

#[test]
fn a_prior_edit_blocks_migration_but_remains_committable() {
    let mut cli = project();
    let old = symbol(&mut cli, "rates::fee");
    ok(
        &mut cli,
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"spare","code":"{ 4 }"}),
    );
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    assert_unchanged(&mut cli, migration(&old["symbol_id"], "charge"), "rejected");
    let committed = ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(committed["digest"], preview["digest"]);
}

#[test]
fn stale_migration_conflicts_even_after_an_unrelated_body_write() {
    let mut cli = project();
    let old = symbol(&mut cli, "rates::fee");
    ok(&mut cli, migration(&old["symbol_id"], "charge"));
    ok(&mut cli, json!({"op":"begin","session":"b"}));
    ok(
        &mut cli,
        json!({"op":"patch","session":"b","kind":"replace_body","fn_name":"spare","code":"{ 4 }"}),
    );
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    let head = ok(&mut cli, json!({"op":"checkpoint"}));
    for op in ["preview", "rebase"] {
        assert_unchanged(&mut cli, json!({"op":op,"session":"a"}), "conflict");
    }
    let reply = cli.handle(&json!({"op":"commit","session":"a"}));
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "conflict", "{reply}");
    assert_eq!(ok(&mut cli, json!({"op":"checkpoint"})), head);
}

#[test]
fn an_equivalent_rename_cannot_change_a_helper_used_in_a_contract() {
    let mut cli = Sessions::default();
    let source = "module app
fn fee() -> u64 { 10 }
fn limit() -> u64 { fee() }
fn total() -> u64 ensures |r| { r <= limit() } { 10 }
";
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let old = symbol(&mut cli, "fee");
    // All calls resolve after the rename, but the contract pins limit's implementation.
    let request = json!({
        "op":"migrate_fn","session":"a","name":"fee","symbol_id":old["symbol_id"],
        "code":"fn charge() -> u64 { 10 }",
        "callers":[{"fn_name":"limit","code":"{ charge() }"}]
    });
    assert_unchanged(&mut cli, request, "rejected");
}

#[test]
fn reserved_constructor_is_rejected_at_open_and_during_migration() {
    let mut cli = Sessions::default();
    let source = "module app\nfn Some(x: u64) -> Option<u64> { None }\nfn value() -> Option<u64> { Some(1) }\n";
    let invalid = cli.handle(&json!({"op":"open","source":source}));
    assert_eq!(invalid["error"]["code"], "invalid_source", "{invalid}");
    assert!(
        invalid
            .to_string()
            .contains("reserved for the Option constructor"),
        "{invalid}"
    );

    ok(
        &mut cli,
        json!({"op":"open","source":source.replacen("fn Some(", "fn custom(", 1)}),
    );
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let id = symbol(&mut cli, "custom");
    let request = json!({"op":"migrate_fn","session":"a","name":"custom","symbol_id":id["symbol_id"],
        "code":"fn Some(x: u64) -> Option<u64> { None }","callers":[]});
    assert_unchanged(&mut cli, request, "rejected");
}

#[test]
fn guards_existing_promises_during_rename() {
    let mut cli = Sessions::default();
    let source = "module app\nfn fee() -> u64 ensures |r| { r == 10 } { 10 }\n";
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let old = symbol(&mut cli, "fee");
    let request = |code: &str| json!({"op":"migrate_fn","session":"a","name":"fee","symbol_id":old["symbol_id"],"code":code,"callers":[]});
    for code in [
        "fn charge() -> u64 { 10 }",
        "fn charge() -> u64 ensures |r| { r <= 10 } { 10 }",
    ] {
        assert_unchanged(&mut cli, request(code), "rejected");
    }
    ok(
        &mut cli,
        request("fn charge() -> u64 ensures |r| { r == 10 } { 10 }"),
    );
}

#[test]
fn guards_visibility_and_canonical_caller_set() {
    let mut cli = project();
    let old = symbol(&mut cli, "rates::fee");
    let mut request = migration(&old["symbol_id"], "charge");
    let mut hidden = request.clone();
    hidden["code"] = json!("fn charge(n: u64) -> u64 { n }");
    assert_unchanged(&mut cli, hidden, "rejected");
    request["callers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"fn_name":"total","code":"{ 1 }"}));
    assert_unchanged(&mut cli, request.clone(), "rejected");
    request["callers"][2] = json!({"kind":"remove_fn","fn_name":"spare"});
    assert_unchanged(&mut cli, request, "invalid_request");
}

#[test]
fn multiple_callers_preserve_local_comments_and_crlf_in_source_order() {
    let mut cli = Sessions::default();
    let source = "module app\r\nfn fee() -> u64 { 4 }\r\nfn z() -> u64 { // coût\r\n fee() }\r\nfn a() -> u64 { fee() }\r\n";
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let old = symbol(&mut cli, "fee");
    // Moving the comment to a different function would pass a file-wide
    // comment subsequence check even though the original body lost it.
    let mut request = json!({"op":"migrate_fn","name":"fee","session":"a","symbol_id":old["symbol_id"],
        "code":"fn charge() -> u64 { 4 }","callers":[
        {"fn_name":"z","code":"{ charge() }"},
        {"fn_name":"a","code":"{ // coût\n charge() }"}]});
    assert_unchanged(&mut cli, request.clone(), "rejected");
    request["callers"] = json!([
        {"fn_name":"a","code":"{ charge() }"},
        {"fn_name":"z","code":"{ // coût\n charge() }"}]);
    ok(&mut cli, request);
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    assert!(
        preview["source"]
            .as_str()
            .unwrap()
            .contains("fn z() -> u64 { // coût\r\n charge() }\r\nfn a() -> u64 { charge() }")
    );
}
