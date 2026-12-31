use axiom::ai::semantic::{CommitError, Workspace};
use axiom::patch::PatchOp;
use std::collections::BTreeMap;

fn add(src: &str) -> PatchOp {
    PatchOp::AddTest {
        test_src: src.into(),
    }
}

fn replace(name: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: "{ 2 }".into(),
    }
}

#[test]
fn entry_test_replays_over_an_imported_write_without_claiming_any_function() {
    let entry = "module app\nimport lib;\nfn amount() -> u64 { lib::amount() }\n";
    let lib = "module lib\npub fn amount() -> u64 { 1 }\ntest \"existing\" { assert(true); }\n";
    let files = BTreeMap::from([
        ("app.ax".into(), entry.into()),
        ("lib.ax".into(), lib.into()),
    ]);
    let ws = Workspace::from_files("app.ax".into(), files).unwrap();
    let mut tx = ws.begin();
    assert!(
        tx.patch(add(r#"test "existing" { assert(true); }"#))
            .unwrap_err()
            .contains("duplicate test")
    );
    let test = r#"test "amount" { assert_eq(lib::amount(), 2); }"#;
    tx.patch(add(test)).unwrap();
    assert_eq!(tx.files()["lib.ax"], lib);
    assert_eq!(ws.snapshot().source(), entry);

    let mut other = ws.begin();
    other.patch(replace("lib::amount")).unwrap();
    let first = ws.commit(other).unwrap();
    let preview = ws.preview(&tx).unwrap();
    assert!(preview.source().contains(test));
    assert_eq!(preview.files()["lib.ax"], first.files()["lib.ax"]);
    assert_ne!(preview.content_digest(), first.content_digest());
    assert_eq!(preview.version("amount"), Some(0));
    assert_eq!(preview.version("lib::amount"), Some(1));
    assert!(preview.changes_since(1).unwrap().is_empty());

    let published = ws.commit(tx).unwrap();
    assert_eq!(published.content_digest(), preview.content_digest());
    let restored = Workspace::restore(ws.checkpoint()).unwrap();
    let head = restored.snapshot();
    assert_eq!(head.revision(), 2);
    assert_eq!(head.files(), published.files());
    assert_eq!(
        head.changes_since(0).unwrap(),
        first.changes_since(0).unwrap()
    );
    assert_eq!(restored.checkpoint(), ws.checkpoint());
}

#[test]
fn invalid_test_edits_do_not_pollute_a_mixed_draft_or_its_replay() {
    let ws = Workspace::new("fn f() -> u64 { 1 }".into()).unwrap();
    let mut tx = ws.begin();
    tx.patch(replace("f")).unwrap();
    let test = r#"test "check f" { assert_eq(f(), 2); }"#;
    tx.patch(add(test)).unwrap();
    let prior = tx.source().to_owned();
    for op in [
        add(test),
        add("fn hidden() -> u64 { 0 }"),
        add(r#"test "bad" { assert(unknown()); }"#),
        add(r#"test "extra" {} fn hidden() -> u64 { 0 }"#),
        PatchOp::Batch(vec![add(r#"test "batch" {}"#)]),
        PatchOp::AddFn {
            fn_src: "fn g() -> u64 { 1 }".into(),
        },
        PatchOp::AddGuard {
            fn_name: "f".into(),
            cond_src: "true".into(),
            return_expr_src: "0".into(),
        },
    ] {
        assert!(tx.patch(op).is_err());
        assert_eq!(tx.source(), prior);
    }
    assert!(tx.observe("check f").is_err());
    let mut other = ws.begin();
    other
        .patch(add(r#"test "parallel" { assert(true); }"#))
        .unwrap();
    ws.commit(other).unwrap();
    ws.rebase(&mut tx).unwrap();
    let head = ws.commit(tx).unwrap();
    assert!(head.source().contains(test));
    assert!(head.source().contains("parallel"));
    assert_eq!(head.version("f"), Some(2));
    assert_eq!(head.changes_since(0).unwrap().len(), 1);
    assert!(ws.checkpoint()["payload"].get("test_revision").is_none());
    assert_eq!(
        Workspace::restore(ws.checkpoint())
            .unwrap()
            .snapshot()
            .source(),
        head.source()
    );
}

#[test]
fn competing_appends_with_the_same_name_reject_the_stale_draft() {
    let ws = Workspace::new("module demo\n".into()).unwrap();
    let mut a = ws.begin();
    let mut b = ws.begin();
    a.patch(add(r#"test "same" { assert(true); }"#)).unwrap();
    b.patch(add(r#"test "same" { assert_eq(1, 1); }"#)).unwrap();
    let draft = b.source().to_owned();
    let first = ws.commit(a).unwrap();
    assert!(matches!(ws.preview(&b), Err(CommitError::Rejected(_))));
    assert!(matches!(ws.rebase(&mut b), Err(CommitError::Rejected(_))));
    assert_eq!(b.source(), draft);
    assert_eq!(b.base_revision(), 0);
    assert!(
        matches!(ws.commit(b), Err(CommitError::Rejected(msg)) if msg.contains("duplicate test"))
    );
    assert_eq!(ws.snapshot().revision(), 1);
    let restored = Workspace::restore(ws.checkpoint()).unwrap().snapshot();
    assert_eq!(restored.source(), first.source());
    assert_eq!(restored.version("same"), None);
    assert!(restored.changes_since(0).unwrap().is_empty());
}

#[test]
fn test_only_publication_restores_its_receipt_and_no_function_writes() {
    use axiom::ai::semantic::protocol::Sessions;
    use serde_json::json;
    let mut client = Sessions::default();
    for request in [
        json!({"op":"open","source":"module app\nfn f() -> u64 { 2 }"}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"add_test","session":"a","code":"test \"fee\" { assert(f() == 2); }"}),
    ] {
        let reply = client.handle(&request);
        assert_eq!(reply["ok"], true, "{reply}");
    }
    let preview = client.handle(&json!({"op":"preview","session":"a"}));
    let commit = json!({"op":"commit","session":"a","commit_id":"test-1","expected_head":0,"expected_digest":preview["digest"]});
    assert_eq!(client.handle(&commit)["revision"], 1);
    let checkpoint = client.handle(&json!({"op":"checkpoint"}));
    let mut restored = Sessions::default();
    assert_eq!(
        restored.handle(&json!({"op":"restore","checkpoint":checkpoint["checkpoint"]}))["revision"],
        1
    );
    assert_eq!(restored.handle(&commit)["replayed"], true);
    assert_eq!(
        restored.handle(&json!({"op":"changes","since":0}))["changes"],
        json!([])
    );
}
