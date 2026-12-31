use axiom::ai::semantic::{CommitError, Workspace};
use axiom::patch::PatchOp;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

const LEFT: &str = "alpha::amount";
const RIGHT: &str = "beta::amount";

fn files(left: u64, right: u64, spare: u64) -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "main.ax".into(),
            format!(
                "module app
import alpha;
import beta;
fn total() -> u64 ensures |r| {{ r == 3 }} {{ alpha::amount() + beta::amount() }}
fn spare() -> u64 {{ {spare} }}
"
            ),
        ),
        (
            "alpha.ax".into(),
            format!("module alpha\npub fn amount() -> u64 {{ {left} }}\n"),
        ),
        (
            "beta.ax".into(),
            format!("module beta\npub fn amount() -> u64 {{ {right} }}\n"),
        ),
    ])
}

fn workspace() -> Workspace {
    Workspace::from_files("main.ax".into(), files(1, 2, 7)).unwrap()
}

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

fn swap() -> PatchOp {
    PatchOp::Batch(vec![replace(LEFT, "{ 2 }"), replace(RIGHT, "{ 1 }")])
}

#[test]
fn only_the_combined_swap_preserves_the_callers_sum() {
    let workspace = workspace();
    let mut tx = workspace.begin();
    for edit in [replace(LEFT, "{ 2 }"), replace(RIGHT, "{ 1 }")] {
        assert!(tx.patch(edit).is_err());
        assert_eq!(tx.files(), &files(1, 2, 7));
    }
    tx.patch(swap()).unwrap();
    // Only spare is reusable. Neither failed attempt may warm the draft cache.
    assert_eq!(tx.cache_hits(), 1);
    assert_eq!(tx.files(), &files(2, 1, 7));
    assert_eq!(workspace.snapshot().files(), &files(1, 2, 7));

    let head = workspace.commit(tx).unwrap();
    assert_eq!(head.files(), &files(2, 1, 7));
    assert_eq!(head.revision(), 1);
    assert_eq!(head.version(LEFT), Some(1));
    assert_eq!(head.version(RIGHT), Some(1));
    assert_eq!(head.version("total"), Some(0));
}

#[test]
fn rejected_batch_leaves_no_draft_changes_writes_or_replay_steps() {
    let workspace = workspace();
    let mut tx = workspace.begin();
    tx.patch(PatchOp::Batch(vec![replace("spare", "{ 8 }")]))
        .unwrap();
    let hits = tx.cache_hits();
    assert!(hits > 0);

    for last in [
        replace(RIGHT, "{ 3 }"),
        replace(RIGHT, "{ true }"),
        replace("missing", "{ 2 }"),
    ] {
        let batch = PatchOp::Batch(vec![replace(LEFT, "{ 0 + 1 }"), last]);
        assert!(tx.patch(batch).is_err());
        assert_eq!(tx.files(), &files(1, 2, 8));
        assert_eq!(tx.cache_hits(), hits);
    }

    let mut concurrent = workspace.begin();
    concurrent.patch(swap()).unwrap();
    workspace.commit(concurrent).unwrap();
    let head = workspace.commit(tx).unwrap();
    assert_eq!(head.files(), &files(2, 1, 8));
    assert_eq!(head.version(LEFT), Some(1));
    assert_eq!(head.version(RIGHT), Some(1));
    assert_eq!(head.version("spare"), Some(2));
}

#[test]
fn stale_swap_replays_together_and_rechecks_the_current_caller() {
    for (name, body) in [("spare", "{ 8 }"), ("total", "{ alpha::amount() + 2 }")] {
        let workspace = workspace();
        let mut stale = workspace.begin();
        stale.patch(swap()).unwrap();
        let mut concurrent = workspace.begin();
        concurrent.patch(replace(name, body)).unwrap();
        let winner = workspace.commit(concurrent).unwrap();

        if name == "spare" {
            let head = workspace.commit(stale).unwrap();
            assert_eq!(head.files(), &files(2, 1, 8));
            assert_eq!(head.version("spare"), Some(1));
            assert_eq!(head.version(LEFT), Some(2));
            assert_eq!(head.version(RIGHT), Some(2));
        } else {
            assert!(matches!(
                workspace.commit(stale),
                Err(CommitError::Rejected(_))
            ));
            assert_eq!(workspace.snapshot().files(), winner.files());
            assert_eq!(workspace.snapshot().revision(), 1);
        }
    }
}

#[test]
fn either_overlapping_write_blocks_the_entire_swap() {
    for (name, body) in [(LEFT, "{ 0 + 1 }"), (RIGHT, "{ 1 + 1 }")] {
        let workspace = workspace();
        let mut stale = workspace.begin();
        stale.patch(swap()).unwrap();
        let mut concurrent = workspace.begin();
        concurrent.patch(replace(name, body)).unwrap();
        let winner = workspace.commit(concurrent).unwrap();
        assert!(
            matches!(workspace.commit(stale), Err(CommitError::Conflict { symbol }) if symbol == name)
        );
        assert_eq!(workspace.snapshot().files(), winner.files());
        assert_eq!(workspace.snapshot().revision(), 1);
    }
}

#[test]
fn batches_require_distinct_canonical_targets_and_only_body_replacements() {
    let source = "module app\nfn left() -> u64 { 1 }\nfn right() -> u64 { ?answer }\n";
    let workspace = Workspace::new(source.into()).unwrap();
    let mut tx = workspace.begin();
    let first = replace("left", "{ 2 }");
    for edits in [
        vec![],
        vec![first.clone(), replace("left", "{ 3 }")],
        vec![first.clone(), replace("app::left", "{ 3 }")],
        vec![
            first.clone(),
            PatchOp::Batch(vec![replace("right", "{ 3 }")]),
        ],
        vec![
            first.clone(),
            PatchOp::FillHole {
                fn_name: "right".into(),
                hole_id: "answer".into(),
                expr_src: "3".into(),
            },
        ],
        vec![
            first,
            PatchOp::AddFn {
                fn_src: "fn extra() -> u64 { 3 }".into(),
            },
        ],
    ] {
        assert!(tx.patch(PatchOp::Batch(edits)).is_err());
        assert_eq!(tx.source(), source);
    }
    assert!(matches!(workspace.commit(tx), Err(CommitError::Empty)));
}

#[test]
fn sessions_keep_the_successful_batch_private_and_recover_from_rejection() {
    let source = "module app
fn left() -> u64 { 1 }
fn right() -> u64 { 2 }
fn total() -> u64 ensures |r| { r == 3 } { left() + right() }
fn spare() -> u64 { 7 }
";
    let swapped = source
        .replace("left() -> u64 { 1 }", "left() -> u64 { 2 }")
        .replace("right() -> u64 { 2 }", "right() -> u64 { 1 }");
    let requests = [
        json!({"op":"open","source":source}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"app::left","code":"{ 2 }"},{"fn_name":"right","code":"{ 1 }"}
        ]}),
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"spare","code":"{ 8 }"},{"fn_name":"right","code":"{ 9 }"}
        ]}),
        json!({"op":"read","session":"a"}),
        json!({"op":"head"}),
        json!({"op":"commit","session":"a"}),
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
    for (index, reply) in replies.iter().enumerate() {
        assert_eq!(
            reply["ok"],
            index != 3,
            "{} returned {reply}",
            requests[index]
        );
    }
    assert_eq!(replies[2]["cache_hits"], 1);
    assert_eq!(replies[3]["error"]["code"], "rejected");
    assert_eq!(replies[4]["source"], swapped);
    assert_eq!(replies[5]["source"], source);
    assert_eq!(replies[7]["revision"], 1);
    assert_eq!(replies[7]["source"], swapped);
}

#[test]
fn repeated_targets_across_batches_replay_in_order_on_a_new_head() {
    let ws = Workspace::new(
        "module app\nfn a() -> u64 { 0 }\nfn b() -> u64 { 0 }\nfn spare() -> u64 { 0 }\n".into(),
    )
    .unwrap();
    let mut pending = ws.begin();
    let mut concurrent = ws.begin();
    pending
        .patch(PatchOp::Batch(vec![
            replace("b", "{ 1 }"),
            replace("a", "{ 2 }"),
        ]))
        .unwrap();
    pending.patch(replace("b", "{ 3 }")).unwrap();
    concurrent.patch(replace("spare", "{ 4 }")).unwrap();
    ws.commit(concurrent).unwrap();
    let preview = ws.preview(&pending).unwrap();
    assert_eq!(
        preview.source(),
        "module app\nfn a() -> u64 { 2 }\nfn b() -> u64 { 3 }\nfn spare() -> u64 { 4 }\n"
    );
    let published = ws.commit(pending).unwrap();
    assert_eq!(preview.content_digest(), published.content_digest());
}
