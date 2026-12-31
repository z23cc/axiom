use axiom::ai::semantic::{CommitError, Transaction, Workspace};
use axiom::patch::PatchOp;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const SOURCE: &str = "module demo
fn spare() -> u64 { 30 }
fn left() -> u64 { 10 }
fn right() -> u64 { 20 }
";

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

fn edit(workspace: &Workspace, name: &str, body: &str) -> Transaction {
    let mut tx = workspace.begin();
    tx.patch(replace(name, body)).unwrap();
    tx
}

fn publish(workspace: &Workspace, name: &str, body: &str) {
    workspace.commit(edit(workspace, name, body)).unwrap();
}

fn failed_rebase(workspace: &Workspace, tx: &mut Transaction) -> CommitError {
    let head = workspace.checkpoint();
    let base = tx.base_revision();
    let files = tx.files().clone();
    let hits = tx.cache_hits();
    let error = workspace.rebase(tx).unwrap_err();
    assert_eq!(workspace.checkpoint(), head);
    assert_eq!(tx.base_revision(), base);
    assert_eq!(tx.files(), &files);
    assert_eq!(tx.cache_hits(), hits);
    error
}

#[test]
fn repeated_rebases_keep_all_edits_private_until_commit() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let mut tx = edit(&workspace, "left", "{ 11 }");
    publish(&workspace, "spare", "{ 3000 }");
    let head = workspace.checkpoint();
    workspace.rebase(&mut tx).unwrap();
    assert_eq!(tx.base_revision(), 1);
    assert_eq!(
        tx.source(),
        SOURCE.replace("30", "3000").replace("10", "11")
    );
    assert_eq!(workspace.checkpoint(), head);

    tx.patch(replace("right", "{ 21 }")).unwrap();
    assert_eq!(tx.cache_hits(), 2);
    publish(&workspace, "spare", "{ 32 }");
    let head = workspace.checkpoint();
    let merged = SOURCE
        .replace("30", "32")
        .replace("10", "11")
        .replace("20", "21");
    workspace.rebase(&mut tx).unwrap();
    assert_eq!(tx.base_revision(), 2);
    assert_eq!(tx.source(), merged);
    // Replaying both edits against the new head can reuse only spare.
    assert_eq!(tx.cache_hits(), 1);
    assert_eq!(workspace.checkpoint(), head);

    // A later advance forces commit to replay the retained log once more.
    publish(&workspace, "spare", "{ 33 }");
    let result = workspace.commit(tx).unwrap();
    assert_eq!(result.revision(), 4);
    assert_eq!(result.source(), merged.replace("32", "33"));
    assert_eq!(result.version("spare"), Some(3));
    assert_eq!(result.version("left"), Some(4));
    assert_eq!(result.version("right"), Some(4));
}

#[test]
fn rebases_retain_observations_and_writes_even_across_aba() {
    for name in ["left", "right"] {
        let workspace = Workspace::new(SOURCE.into()).unwrap();
        let mut tx = edit(&workspace, "left", "{ 11 }");
        tx.observe("right").unwrap();
        for body in ["{ 31 }", "{ 32 }"] {
            publish(&workspace, "spare", body);
            workspace.rebase(&mut tx).unwrap();
        }
        let base = workspace.snapshot();
        publish(&workspace, name, "{ 99 }");
        publish(
            &workspace,
            name,
            if name == "left" { "{ 10 }" } else { "{ 20 }" },
        );
        assert_eq!(workspace.snapshot().source(), base.source());
        let conflict = CommitError::Conflict {
            symbol: name.into(),
        };
        assert_eq!(failed_rebase(&workspace, &mut tx), conflict);
        assert_eq!(workspace.commit(tx).unwrap_err(), conflict);
    }
}

#[test]
fn failed_combined_verification_preserves_the_draft_for_retry() {
    let source = "module demo
fn left() -> u64 { 0 }
fn right() -> u64 { 0 }
fn total() -> u64 ensures |r| { r <= 1 } { left() + right() }
";
    let workspace = Workspace::new(source.into()).unwrap();
    let mut tx = edit(&workspace, "right", "{ 1 }");
    let draft = tx.source().to_owned();
    publish(&workspace, "left", "{ 1 }");
    assert!(matches!(
        failed_rebase(&workspace, &mut tx),
        CommitError::Rejected(_)
    ));

    publish(&workspace, "left", "{ 0 }");
    workspace.rebase(&mut tx).unwrap();
    assert_eq!(tx.base_revision(), 2);
    assert_eq!(tx.source(), draft);
    assert_eq!(workspace.commit(tx).unwrap().source(), draft);
}

#[test]
fn empty_and_foreign_rebases_leave_the_transaction_usable_by_its_owner() {
    let owner = Workspace::new(SOURCE.into()).unwrap();
    let other = Workspace::new(SOURCE.into()).unwrap();
    let mut tx = owner.begin();
    publish(&owner, "spare", "{ 31 }");
    assert_eq!(failed_rebase(&owner, &mut tx), CommitError::Empty);
    tx.patch(replace("left", "{ 11 }")).unwrap();
    let head = owner.checkpoint();
    assert_eq!(failed_rebase(&other, &mut tx), CommitError::Foreign);
    assert_eq!(owner.checkpoint(), head);
    owner.rebase(&mut tx).unwrap();
    assert_eq!(tx.source(), SOURCE.replace("30", "31").replace("10", "11"));
}

#[test]
fn sessions_rebase_returns_the_updated_read_view_and_never_consumes_the_session() {
    let requests = [
        json!({"op":"open","source":SOURCE}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"rebase","session":"a"}),
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"left","code":"{ 11 }"}),
        json!({"op":"begin","session":"b"}),
        json!({"op":"patch","session":"b","kind":"replace_body","fn_name":"right","code":"{ 21 }"}),
        json!({"op":"commit","session":"b"}),
        json!({"op":"rebase","session":"a"}),
        json!({"op":"read","session":"a"}),
        json!({"op":"head"}),
        json!({"op":"begin","session":"b"}),
        json!({"op":"patch","session":"b","kind":"replace_body","fn_name":"left","code":"{ 12 }"}),
        json!({"op":"commit","session":"b"}),
        json!({"op":"rebase","session":"a"}),
        json!({"op":"read","session":"a"}),
        json!({"op":"abort","session":"a"}),
        json!({"op":"head"}),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in &requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.len());
    for (i, reply) in replies.iter().enumerate() {
        assert_eq!(
            reply["ok"],
            !matches!(i, 2 | 13),
            "{} returned {reply}",
            requests[i]
        );
    }
    assert_eq!(replies[2]["error"]["code"], "empty");
    let published = SOURCE.replace("20", "21");
    let merged = published.replace("10", "11");
    let mut view = json!({"ok":true,"base_revision":1,"source":merged,"files":{"main.ax":merged}});
    assert_eq!(replies[8], view);
    view["cache_hits"] = json!(2);
    assert_eq!(replies[7], view);
    assert_eq!(replies[9]["revision"], 1);
    assert_eq!(replies[9]["source"], published);
    assert_eq!(replies[13]["error"]["code"], "conflict");
    assert_eq!(replies[13]["error"]["symbol"], "left");
    assert_eq!(replies[14], replies[8]);
    assert_eq!(replies[16]["revision"], 2);
    assert_eq!(replies[16]["source"], published.replace("10", "12"));
}
