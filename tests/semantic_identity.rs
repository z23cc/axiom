use axiom::ai::semantic::{protocol::Sessions, Snapshot, Workspace};
use axiom::patch::PatchOp;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn id(snapshot: &Snapshot, name: &str) -> String {
    let id = snapshot
        .symbol_id(name)
        .unwrap_or_else(|| panic!("missing ID for {name}"));
    assert!(!id.is_empty());
    id
}

fn publish(workspace: &Workspace, op: PatchOp) -> Snapshot {
    let mut tx = workspace.begin();
    tx.patch(op).unwrap();
    workspace.commit(tx).unwrap()
}

#[test]
fn entry_aliases_share_an_id_but_identical_functions_in_distinct_modules_do_not() {
    let files = BTreeMap::from([
        ("main.ax".into(), "module app\nimport left as l;\nimport right as r;\nfn total() -> u64 { l::fee() + r::fee() }\n".into()),
        ("left.ax".into(), "module alpha\npub fn fee() -> u64 { 1 }\n".into()),
        ("right.ax".into(), "module beta\npub fn fee() -> u64 { 1 }\n".into()),
    ]);
    let workspace = Workspace::from_files("main.ax".into(), files).unwrap();
    let base = workspace.snapshot();
    let total = id(&base, "total");
    let left = id(&base, "alpha::fee");
    let right = id(&base, "beta::fee");
    assert_eq!(id(&base, "app::total"), total);
    assert_ne!(left, right);
    assert_ne!(left, total);
    assert_ne!(right, total);
    assert_eq!(base.symbol_id("missing"), None);
    assert_eq!(base.symbol_id("fee"), None);

    let edited = publish(
        &workspace,
        PatchOp::ReplaceBody {
            fn_name: "alpha::fee".into(),
            body_src: "{ 20 }".into(),
        },
    );
    let restored = Workspace::restore(workspace.checkpoint())
        .unwrap()
        .snapshot();
    for snapshot in [&edited, &restored] {
        assert_eq!(snapshot.version("alpha::fee"), Some(1));
        assert_eq!(id(snapshot, "alpha::fee"), left);
        assert_eq!(id(snapshot, "beta::fee"), right);
        assert_eq!(id(snapshot, "app::total"), total);
    }
}

#[test]
fn a_new_function_keeps_its_id_through_body_and_structural_edits_and_restore() {
    let workspace = Workspace::new("module demo\nfn keep() -> u64 { 0 }\n".into()).unwrap();
    let initial = workspace.snapshot();
    let keep = id(&initial, "keep");
    let added = publish(
        &workspace,
        PatchOp::AddFn {
            fn_src: "fn value() -> u64 { 1 }".into(),
        },
    );
    let value = id(&added, "value");
    assert_ne!(value, keep);
    assert_eq!(initial.symbol_id("value"), None);

    let edited = publish(
        &workspace,
        PatchOp::ReplaceBody {
            fn_name: "demo::value".into(),
            body_src: "{ 2 }".into(),
        },
    );
    let extended = publish(
        &workspace,
        PatchOp::AddFn {
            fn_src: "fn another() -> u64 { 3 }".into(),
        },
    );
    let restored = Workspace::restore(workspace.checkpoint())
        .unwrap()
        .snapshot();
    for snapshot in [&added, &edited, &extended, &restored] {
        assert_eq!(id(snapshot, "keep"), keep);
        assert_eq!(id(snapshot, "demo::value"), value);
    }
}

fn ok(client: &mut Sessions, request: Value) -> Value {
    let reply = client.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn symbol(client: &mut Sessions, session: &str, name: &str) -> Value {
    ok(
        client,
        json!({"op":"symbol", "session":session, "name":name}),
    )
}

fn checkpoint_snapshot(client: &mut Sessions) -> Snapshot {
    let reply = ok(client, json!({"op":"checkpoint"}));
    Workspace::restore(reply["checkpoint"].clone())
        .unwrap()
        .snapshot()
}

#[test]
fn removing_and_readding_the_same_declaration_changes_only_its_own_identity() {
    let mut client = Sessions::default();
    let code = "fn fee() -> u64 { 1 }";
    let source = format!("module demo\n{code}\nfn keep() -> u64 {{ 2 }}\n");
    ok(&mut client, json!({"op":"open", "source":source}));
    let original = checkpoint_snapshot(&mut client);
    let old_fee = id(&original, "fee");
    let keep = id(&original, "keep");
    ok(&mut client, json!({"op":"begin", "session":"reader"}));
    assert_eq!(
        symbol(&mut client, "reader", "demo::fee")["symbol_id"],
        old_fee
    );

    ok(&mut client, json!({"op":"begin", "session":"remove"}));
    ok(
        &mut client,
        json!({"op":"patch", "session":"remove", "kind":"remove_fn", "fn_name":"demo::fee"}),
    );
    ok(&mut client, json!({"op":"commit", "session":"remove"}));
    let removed = checkpoint_snapshot(&mut client);
    assert_eq!(removed.symbol_id("fee"), None);
    assert_eq!(id(&removed, "keep"), keep);

    ok(&mut client, json!({"op":"begin", "session":"add"}));
    ok(
        &mut client,
        json!({"op":"patch", "session":"add", "kind":"add_fn", "fn_name":"fee", "code":code}),
    );
    let draft = symbol(&mut client, "add", "demo::fee");
    assert_eq!(draft.get("symbol_id"), Some(&Value::Null));
    assert_eq!(symbol(&mut client, "add", "keep")["symbol_id"], keep);
    ok(&mut client, json!({"op":"commit", "session":"add"}));

    let readded = checkpoint_snapshot(&mut client);
    let new_fee = id(&readded, "fee");
    assert_ne!(new_fee, old_fee);
    assert_ne!(new_fee, keep);
    assert_eq!(id(&readded, "keep"), keep);
    assert_eq!(symbol(&mut client, "reader", "fee")["symbol_id"], old_fee);
    ok(&mut client, json!({"op":"begin", "session":"current"}));
    assert_eq!(symbol(&mut client, "current", "fee")["symbol_id"], new_fee);
}
