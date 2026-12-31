use std::io::Write;
use std::process::{Command, Stdio};
use std::{sync::Barrier, thread};

use axiom::ai::semantic::{CommitError, Snapshot, Transaction, Workspace};
use axiom::patch::PatchOp;
use serde_json::{json, Value};

const SOURCE: &str = "module demo
fn left() -> u64 { 10 }
fn right() -> u64 { 20 }
";

fn edit(workspace: &Workspace, name: &str, body: &str) -> Transaction {
    let mut tx = workspace.begin();
    tx.patch(PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    })
    .unwrap();
    tx
}

fn assert_snapshot(actual: &Snapshot, expected: &Snapshot) {
    assert_eq!(actual.revision(), expected.revision());
    assert_eq!(actual.entry(), expected.entry());
    assert_eq!(actual.files(), expected.files());
    assert_eq!(actual.content_digest(), expected.content_digest());
    for name in ["left", "right"] {
        assert_eq!(actual.version(name), expected.version(name));
    }
}

#[test]
fn preview_replays_privately_and_conditional_commit_publishes_the_reviewed_combination() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let base = workspace.snapshot();
    let tx = edit(&workspace, "right", "{ 22 }");
    let first = workspace.preview(&tx).unwrap();
    assert_eq!(first.revision(), 1);
    assert_eq!(first.source(), SOURCE.replace("20", "22"));
    assert_ne!(first.content_digest(), base.content_digest());
    assert_snapshot(&workspace.snapshot(), &base);

    let head = workspace
        .commit(edit(&workspace, "left", "{ 1111 }"))
        .unwrap();
    let candidate = workspace.preview(&tx).unwrap();
    assert_eq!(candidate.revision(), head.revision() + 1);
    assert_eq!(
        candidate.source(),
        SOURCE.replace("10", "1111").replace("20", "22")
    );
    assert_eq!(candidate.version("left"), Some(1));
    assert_eq!(candidate.version("right"), Some(2));
    assert_ne!(candidate.content_digest(), head.content_digest());
    assert_snapshot(&workspace.preview(&tx).unwrap(), &candidate);
    assert_snapshot(&workspace.snapshot(), &head);
    assert_eq!(tx.base_revision(), 0);
    assert_eq!(tx.files(), first.files());

    let published = workspace.commit_if_head(tx, head.revision()).unwrap();
    assert_snapshot(&published, &candidate);
    assert_snapshot(&workspace.snapshot(), &candidate);
}

#[test]
fn unrelated_publish_invalidates_review_but_ordinary_commit_still_replays() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let reviewed = edit(&workspace, "right", "{ 22 }");
    let ordinary = edit(&workspace, "right", "{ 22 }");
    let expected = workspace.preview(&reviewed).unwrap().revision() - 1;
    let head = workspace
        .commit(edit(&workspace, "left", "{ 11 }"))
        .unwrap();
    assert_eq!(
        workspace.commit_if_head(reviewed, expected).unwrap_err(),
        CommitError::StaleHead {
            expected: 0,
            actual: 1
        }
    );
    assert_snapshot(&workspace.snapshot(), &head);
    let candidate = workspace.preview(&ordinary).unwrap();
    assert_snapshot(&workspace.commit(ordinary).unwrap(), &candidate);
    assert_eq!(
        candidate.source(),
        SOURCE.replace("10", "11").replace("20", "22")
    );
}

#[test]
fn preview_reports_conflicts_without_changing_the_head_or_drafts() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let writer = edit(&workspace, "left", "{ 12 }");
    let mut reader = edit(&workspace, "right", "{ 22 }");
    reader.observe("left").unwrap();
    let head = workspace
        .commit(edit(&workspace, "left", "{ 11 }"))
        .unwrap();
    for tx in [writer, reader] {
        let draft = tx.files().clone();
        let conflict = CommitError::Conflict {
            symbol: "left".into(),
        };
        assert_eq!(workspace.preview(&tx).unwrap_err(), conflict);
        assert_eq!(tx.files(), &draft);
        assert_eq!(
            workspace.commit_if_head(tx, head.revision()).unwrap_err(),
            conflict
        );
        assert_snapshot(&workspace.snapshot(), &head);
    }
}

#[test]
fn preview_rechecks_the_callers_contract_on_replay() {
    let source = "module demo
fn left() -> u64 { 0 }
fn right() -> u64 { 0 }
fn total() -> u64 ensures |r| { r <= 1 } { left() + right() }
";
    let workspace = Workspace::new(source.into()).unwrap();
    let tx = edit(&workspace, "right", "{ 1 }");
    let draft = tx.files().clone();
    let head = workspace.commit(edit(&workspace, "left", "{ 1 }")).unwrap();
    assert!(matches!(
        workspace.preview(&tx),
        Err(CommitError::Rejected(_))
    ));
    assert_eq!(tx.files(), &draft);
    assert_snapshot(&workspace.snapshot(), &head);
    assert!(matches!(
        workspace.commit_if_head(tx, head.revision()),
        Err(CommitError::Rejected(_))
    ));
    assert_snapshot(&workspace.snapshot(), &head);
}

#[test]
fn empty_and_foreign_previews_leave_both_workspaces_unchanged() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let other = Workspace::new(SOURCE.into()).unwrap();
    let base = workspace.snapshot();
    let tx = edit(&other, "right", "{ 22 }");
    assert_eq!(
        workspace.preview(&workspace.begin()).unwrap_err(),
        CommitError::Empty
    );
    assert_eq!(workspace.preview(&tx).unwrap_err(), CommitError::Foreign);
    assert_snapshot(&workspace.snapshot(), &base);
    assert_snapshot(&other.snapshot(), &base);
    assert_eq!(
        other.preview(&tx).unwrap().source(),
        SOURCE.replace("20", "22")
    );
}

#[test]
fn concurrent_conditional_commits_on_one_head_publish_exactly_one_preview() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let left = edit(&workspace, "left", "{ 11 }");
    let right = edit(&workspace, "right", "{ 22 }");
    let a = workspace.preview(&left).unwrap();
    let b = workspace.preview(&right).unwrap();
    let start = Barrier::new(2);
    let results = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            start.wait();
            workspace.commit_if_head(left, 0)
        });
        start.wait();
        let result = workspace.commit_if_head(right, 0);
        (worker.join().unwrap(), result)
    });
    let (winner, preview, loser) = match results {
        (Ok(snapshot), Err(err)) => (snapshot, a, err),
        (Err(err), Ok(snapshot)) => (snapshot, b, err),
        other => panic!("expected one winner, got {other:?}"),
    };
    assert_eq!(
        loser,
        CommitError::StaleHead {
            expected: 0,
            actual: 1
        }
    );
    assert_snapshot(&winner, &preview);
    assert_snapshot(&workspace.snapshot(), &preview);
}

#[test]
fn sessions_preview_preserves_the_draft_and_conditional_commit_consumes_it_even_on_stale_head() {
    let requests = [
        json!({"op":"open","source":SOURCE}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"begin","session":"b"}),
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"left","code":"{ 11 }"}),
        json!({"op":"patch","session":"b","kind":"replace_body","fn_name":"right","code":"{ 22 }"}),
        json!({"op":"preview","session":"b"}),
        json!({"op":"commit","session":"a","expected_head":0}),
        json!({"op":"preview","session":"b"}),
        json!({"op":"read","session":"b"}),
        json!({"op":"read","session":"a"}),
        json!({"op":"commit","session":"b","expected_head":0}),
        json!({"op":"read","session":"b"}),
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
            !matches!(i, 9..=11),
            "{} returned {reply}",
            requests[i]
        );
    }
    assert_eq!(replies[5]["head_revision"], 0);
    assert_eq!(replies[5]["revision"], 1);
    assert_eq!(replies[6]["revision"], 1);
    let preview = &replies[7];
    let draft = SOURCE.replace("20", "22");
    let merged = draft.replace("10", "11");
    assert_eq!(preview["head_revision"], 1);
    assert_eq!(preview["revision"], 2);
    assert_eq!(preview["entry"], "main.ax");
    assert_eq!(preview["source"], merged);
    assert_eq!(preview["files"], json!({"main.ax":merged}));
    assert_eq!(
        preview["digest"],
        Workspace::new(merged).unwrap().snapshot().content_digest()
    );
    assert_eq!(replies[8]["base_revision"], 0);
    assert_eq!(replies[8]["source"], draft);
    assert_eq!(replies[9]["error"]["code"], "unknown_session");
    assert_eq!(replies[10]["error"]["code"], "stale_head");
    assert_eq!(replies[11]["error"]["code"], "unknown_session");
    assert_eq!(replies[12]["revision"], 1);
    assert_eq!(replies[12]["source"], SOURCE.replace("10", "11"));
}

#[test]
fn malformed_revision_guards_cannot_publish_or_consume_the_draft() {
    let mut api = axiom::ai::semantic::protocol::Sessions::default();
    for request in [
        json!({"op":"open","source": SOURCE}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"left","code":"{ 11 }"}),
    ] {
        assert_eq!(api.handle(&request)["ok"], true);
    }
    for guard in [json!(null), json!(false), json!("0"), json!(-1), json!(1.5)] {
        let response = api.handle(&json!({"op":"commit","session":"a","expected_head":guard}));
        assert_eq!(response["error"]["code"], "invalid_request", "{response}");
    }
    let preview = api.handle(&json!({"op":"preview","session":"a"}));
    assert_eq!(preview["head_revision"], 0);
    let committed = api.handle(&json!({"op":"commit","session":"a","expected_head":0}));
    assert_eq!(committed["revision"], 1);
    assert_eq!(committed["digest"], preview["digest"]);
}
