use axiom::ai::semantic::{CommitError, Snapshot, Workspace};
use axiom::patch::PatchOp;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

const SOURCE: &str = "module demo
fn left() -> u64 { 0 }
fn right() -> u64 { 0 }
fn total() -> u64 ensures |r| { r <= 1 } { left() + right() }
";

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

fn assert_changes(snapshot: &Snapshot, since: u64, expected: &[(&str, &str, u64)]) {
    let writes = snapshot.changes_since(since).unwrap();
    let actual: Vec<(&str, &str, u64)> = writes
        .iter()
        .map(|w| (w.symbol.as_ref(), w.path.as_ref(), w.revision))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn changes_are_sorted_by_canonical_symbol_across_paths_and_revisions() {
    let files = BTreeMap::from([
        (
            "main.ax".into(),
            "module app
import deps::left as l;
import right;
fn total() -> u64 { l::amount() + right::amount() }
"
            .into(),
        ),
        (
            "deps/left.ax".into(),
            "module zeta\npub fn amount() -> u64 { 1 }\n".into(),
        ),
        (
            "right.ax".into(),
            "module beta\npub fn amount() -> u64 { 2 }\n".into(),
        ),
    ]);
    let workspace = Workspace::from_files("main.ax".into(), files).unwrap();
    let mut first = workspace.begin();
    assert!(first.patch(replace("l::amount", "{ 9 }")).is_err());
    first
        .patch(PatchOp::Batch(vec![
            replace("zeta::amount", "{ 4 }"),
            replace("app::total", "{ 6 }"),
        ]))
        .unwrap();
    workspace.commit(first).unwrap();

    let mut second = workspace.begin();
    second.patch(replace("beta::amount", "{ 5 }")).unwrap();
    let head = workspace.commit(second).unwrap();
    assert_changes(
        &head,
        0,
        &[
            ("beta::amount", "right.ax", 2),
            ("total", "main.ax", 1),
            ("zeta::amount", "deps/left.ax", 1),
        ],
    );
    assert_changes(&head, 1, &[("beta::amount", "right.ax", 2)]);
    assert_changes(&head, 2, &[]);
}

#[test]
fn repeated_and_restored_writes_survive_identical_content() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let base = workspace.snapshot();
    for (revision, name, body) in [
        (1, "demo::left", "{ 0 }"),
        (2, "left", "{ 1 }"),
        (3, "demo::left", "{ 0 }"),
    ] {
        let mut tx = workspace.begin();
        tx.observe("right").unwrap();
        tx.patch(replace(name, body)).unwrap();
        let head = workspace.commit(tx).unwrap();
        if revision != 2 {
            assert_eq!(head.content_digest(), base.content_digest());
        }
        let latest = [("left", "main.ax", revision)];
        assert_changes(&head, 0, &latest);
        assert_changes(&head, revision - 1, &latest);
    }
}

#[test]
fn preview_and_published_snapshots_keep_independent_writes_after_rejection() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let base = workspace.snapshot();
    let mut pending = workspace.begin();
    pending.patch(replace("right", "{ 1 }")).unwrap();
    let preview = workspace.preview(&pending).unwrap();
    assert_changes(&workspace.snapshot(), 0, &[]);

    let mut winner = workspace.begin();
    winner.patch(replace("left", "{ 1 }")).unwrap();
    assert!(winner.patch(replace("right", "{ 1 }")).is_err());
    let first = workspace.commit(winner).unwrap();
    assert!(matches!(
        workspace.commit(pending),
        Err(CommitError::Rejected(_))
    ));
    let published = workspace.snapshot();
    assert_eq!(published.revision(), 1);
    assert_changes(&published, 0, &[("left", "main.ax", 1)]);

    let mut next = workspace.begin();
    next.patch(replace("left", "{ 0 }")).unwrap();
    let head = workspace.commit(next).unwrap();
    assert_changes(&head, 1, &[("left", "main.ax", 2)]);
    assert_changes(&first, 0, &[("left", "main.ax", 1)]);
    assert_changes(&preview, 0, &[("right", "main.ax", 1)]);
    assert_changes(&base, 0, &[]);
    assert!(base.changes_since(1).is_err());
    assert!(first.changes_since(2).is_err());
    assert!(head.changes_since(u64::MAX).is_err());
}

#[test]
fn sessions_changes_reports_only_the_published_head_and_recovers_from_errors() {
    let requests = [
        json!({"op":"changes","since":0}),
        json!({"op":"open","source":SOURCE}),
        json!({"op":"head"}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"demo::left","code":"{ 1 }"}),
        json!({"op":"preview","session":"a"}),
        json!({"op":"changes","since":0}),
        json!({"op":"changes","since":1}),
        json!({"op":"changes"}),
        json!({"op":"changes","since":-1}),
        json!({"op":"commit","session":"a"}),
        json!({"op":"changes","since":0}),
        json!({"op":"changes","since":1}),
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
        let error = match i {
            0 => Some("not_open"),
            7 => Some("invalid_revision"),
            8 | 9 => Some("invalid_request"),
            _ => None,
        };
        assert_eq!(
            reply["ok"],
            error.is_none(),
            "{} returned {reply}",
            requests[i]
        );
        if let Some(code) = error {
            assert_eq!(reply["error"]["code"], code);
        }
    }
    assert_eq!(
        replies[6],
        json!({
            "ok":true, "revision":0, "digest":replies[2]["digest"], "changes":[]
        })
    );
    assert_eq!(
        replies[11],
        json!({
            "ok":true, "revision":1, "digest":replies[10]["digest"],
            "changes":[{"symbol":"left","path":"main.ax","revision":1}]
        })
    );
    assert_eq!(
        replies[12],
        json!({
            "ok":true, "revision":1, "digest":replies[10]["digest"], "changes":[]
        })
    );
}
