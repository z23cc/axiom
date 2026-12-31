use axiom::ai::semantic::{CommitError, Workspace};
use axiom::patch::PatchOp;
use std::collections::BTreeMap;

fn add(src: &str) -> PatchOp {
    PatchOp::AddFn { fn_src: src.into() }
}

fn replace(name: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: "{ 2 }".into(),
    }
}

fn workspace() -> Workspace {
    let files = BTreeMap::from([
        (
            "app.ax".into(),
            "module app\nimport prices as p;\nstruct Point { x: u64 }\nfn total() -> u64 { p::amount() }\n".into(),
        ),
        ("prices.ax".into(), "module rates\npub fn amount() -> u64 { 1 }\n".into()),
    ]);
    Workspace::from_files("app.ax".into(), files).unwrap()
}

#[test]
fn entry_append_reindexes_by_name_and_survives_restore() {
    let ws = workspace();
    let mut first = ws.begin();
    first.patch(replace("rates::amount")).unwrap();
    let old = ws.commit(first).unwrap();
    let mut tx = ws.begin();
    let source = "pub fn adjusted() -> u64 { p::amount() }";
    tx.patch(add(source)).unwrap();
    assert_eq!(tx.files()["prices.ax"], old.files()["prices.ax"]);
    assert!(tx.source().contains(source));
    assert_eq!(ws.snapshot().version("adjusted"), None);
    let preview = ws.preview(&tx).unwrap();
    assert_eq!(preview.version("app::adjusted"), Some(2));
    assert_eq!(preview.version("rates::amount"), Some(1));
    assert_eq!(preview.version("total"), Some(0));
    let changes = preview.changes_since(1).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].symbol, "adjusted");
    assert_eq!(changes[0].path, "app.ax");
    let published = ws.commit(tx).unwrap();
    assert_eq!(published.content_digest(), preview.content_digest());
    let restored = Workspace::restore(ws.checkpoint()).unwrap();
    assert_eq!(restored.checkpoint(), ws.checkpoint());
    let mut next = restored.begin();
    next.patch(replace("app::adjusted")).unwrap();
    let edited = restored.commit(next).unwrap();
    assert_eq!(edited.version("adjusted"), Some(3));
    assert_eq!(edited.version("rates::amount"), Some(1));
}

#[test]
fn rejected_declarations_leave_the_transaction_empty_and_additions_are_exclusive() {
    let ws = workspace();
    let mut tx = ws.begin();
    for src in [
        "fn total() -> u64 { 0 }",
        "fn Point() -> u64 { 0 }",
        "fn amount() -> u64 { 0 }",
        "fn f() -> u64 { ?answer }",
        "fn f() -> u64 { true }",
        "fn f() -> u64 ensures |r| { r == 1 } { 0 }",
        "fn f() -> u64 { 0 } fn g() -> u64 { 0 }",
        "import other;\nfn f() -> u64 { 0 }",
    ] {
        assert!(tx.patch(add(src)).is_err(), "{src}");
        assert!(matches!(ws.preview(&tx), Err(CommitError::Empty)));
    }
    tx.patch(add("fn f() -> u64 { 0 }")).unwrap();
    let draft = tx.source().to_owned();
    for op in [
        replace("total"),
        add("fn g() -> u64 { 0 }"),
        PatchOp::AddTest {
            test_src: "test \"extra\" {}".into(),
        },
        PatchOp::Batch(vec![replace("rates::amount")]),
    ] {
        assert!(tx.patch(op).is_err());
        assert_eq!(tx.source(), draft);
    }
    let result = ws.commit(tx).unwrap();
    assert_eq!(result.source(), draft);
    assert_eq!(result.version("f"), Some(1));
    assert_eq!(result.version("total"), Some(0));
}

#[test]
fn a_new_definition_cannot_retarget_an_existing_contract() {
    let files = BTreeMap::from([
        (
            "app.ax".into(),
            "module app\nimport lib;\nfn value() -> u64 ensures |r| { r <= limit() } { 1 }".into(),
        ),
        (
            "lib.ax".into(),
            "module lib\npub fn limit() -> u64 { 1 }".into(),
        ),
    ]);
    let ws = Workspace::from_files("app.ax".into(), files).unwrap();
    let mut tx = ws.begin();
    // The weaker contract would still prove.
    assert!(tx.patch(add("fn limit() -> u64 { 2 }")).is_err());
    assert!(matches!(ws.commit(tx), Err(CommitError::Empty)));
    assert_eq!(ws.snapshot().revision(), 0);
}

#[test]
fn neither_side_can_replay_across_a_namespace_change() {
    for add_first in [true, false] {
        let ws = Workspace::new("module app\nfn f() -> u64 { 1 }".into()).unwrap();
        let mut append = ws.begin();
        append.patch(add("fn g() -> u64 { 0 }")).unwrap();
        let mut edit = ws.begin();
        edit.patch(replace("f")).unwrap();
        let (winner, mut stale) = if add_first {
            (append, edit)
        } else {
            (edit, append)
        };
        let head = ws.commit(winner).unwrap();
        let draft = stale.source().to_owned();
        let expected = CommitError::StaleHead {
            expected: 0,
            actual: 1,
        };
        assert_eq!(ws.preview(&stale).unwrap_err(), expected);
        assert_eq!(ws.rebase(&mut stale).unwrap_err(), expected);
        assert_eq!(stale.source(), draft);
        assert_eq!(stale.base_revision(), 0);
        assert_eq!(ws.commit(stale).unwrap_err(), expected);
        assert_eq!(ws.snapshot().content_digest(), head.content_digest());
    }
}

#[test]
fn appending_a_function_preserves_prior_receipts_and_exposes_the_draft() {
    use axiom::ai::semantic::protocol::Sessions;
    use serde_json::json;
    let mut client = Sessions::default();
    let mut call = |q| {
        let r = client.handle(&q);
        assert_eq!(r["ok"], true, "{q} returned {r}");
        r
    };
    call(json!({"op":"open","source":"module demo\nfn f() -> u64 { 1 }"}));
    call(json!({"op":"begin","session":"a"}));
    call(json!({"op":"add_test","session":"a","code":"test \"fee\" { assert(f() == 1); }"}));
    let preview = call(json!({"op":"preview","session":"a"}));
    call(
        json!({"op":"commit","session":"a","commit_id":"first","expected_head":0,"expected_digest":preview["digest"]}),
    );
    call(json!({"op":"begin","session":"a"}));
    let code = "fn g() -> u64 { f() }";
    call(json!({"op":"add_fn","session":"a","code":code}));
    assert_eq!(
        call(json!({"op":"symbols","session":"a"}))["symbols"],
        json!(["f", "g"])
    );
    let symbol = call(json!({"op":"symbol","name":"demo::g","session":"a"}));
    assert_eq!(symbol["code"], code);
    assert!(symbol["version"].is_null());
    assert_eq!(
        call(json!({"op":"observe_transitive","session":"a","name":"g"}))["observed"],
        json!(["f", "g"])
    );
    call(json!({"op":"commit","session":"a"}));
    let checkpoint = call(json!({"op":"checkpoint"}));
    let mut client = Sessions::default();
    assert_eq!(
        client.handle(&json!({"op":"restore","checkpoint":checkpoint["checkpoint"]}))["revision"],
        2
    );
    assert_eq!(
        client.handle(&json!({"op":"receipt","commit_id":"first"}))["revision"],
        1
    );
}
