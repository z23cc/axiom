use std::{sync::Barrier, thread};

use axiom::ai::semantic::{CommitError, Snapshot, Transaction, Workspace};
use axiom::patch::PatchOp;
use axiom::sha256::sha256_hex;

const SOURCE: &str = "module demo
fn left() -> u64 { 10 }
// Keep this comment between edits.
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

fn assert_head(workspace: &Workspace, expected: &Snapshot) {
    let head = workspace.snapshot();
    assert_eq!(head.revision(), expected.revision());
    assert_eq!(head.source(), expected.source());
    for name in ["left", "right"] {
        assert_eq!(head.version(name), expected.version(name));
    }
}

#[test]
fn concurrent_disjoint_commits_preserve_both_edits_in_revision_order() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let left = edit(&workspace, "left", "{ 1111 }");
    let right = edit(&workspace, "right", "{ 22 }");
    assert_eq!((left.base_revision(), right.base_revision()), (0, 0));

    let start = Barrier::new(2);
    let (a, b) = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            start.wait();
            workspace.commit(left).unwrap()
        });
        start.wait();
        let b = workspace.commit(right).unwrap();
        (worker.join().unwrap(), b)
    });

    let (first, last, changed, other, before, after) = if a.revision() == 1 {
        (&a, &b, "left", "right", "10", "1111")
    } else {
        (&b, &a, "right", "left", "20", "22")
    };
    assert_eq!(first.revision(), 1);
    assert_eq!(first.source(), SOURCE.replace(before, after));
    assert_eq!(first.version(changed), Some(1));
    assert_eq!(first.version(other), Some(0));
    assert_eq!(last.revision(), 2);
    assert_eq!(
        last.source(),
        SOURCE.replace("10", "1111").replace("20", "22")
    );
    assert_eq!(last.version(changed), Some(1));
    assert_eq!(last.version(other), Some(2));
    assert_head(&workspace, last);
}

#[test]
fn drafts_and_old_snapshots_are_isolated_and_drop_aborts() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let original = workspace.snapshot();
    assert_eq!(original.revision(), 0);
    assert_eq!(original.version("left"), Some(0));
    assert_eq!(original.version("missing"), None);
    let draft = edit(&workspace, "left", "{ 11 }");
    assert_eq!(draft.source(), SOURCE.replace("10", "11"));
    assert_head(&workspace, &original);

    let other = edit(&workspace, "right", "{ 21 }");
    assert_eq!(other.source(), SOURCE.replace("20", "21"));
    let committed = workspace.commit(other).unwrap();
    assert_eq!(committed.source(), SOURCE.replace("20", "21"));
    assert_eq!(draft.source(), SOURCE.replace("10", "11"));
    assert_eq!(draft.base_revision(), 0);
    drop(draft);
    assert_head(&workspace, &committed);
    assert_eq!(original.source(), SOURCE);
    assert_eq!(original.version("right"), Some(0));
}

#[test]
fn inline_digest_hashes_only_source_bytes_before_and_after_commit() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let original = workspace.snapshot();
    let edited = workspace
        .commit(edit(&workspace, "left", "{ 11 }"))
        .unwrap();
    assert_eq!(original.content_digest(), sha256_hex(SOURCE.as_bytes()));
    assert_eq!(
        edited.content_digest(),
        sha256_hex(edited.source().as_bytes())
    );
}

fn project_digest(main: &str, fee: &str) -> String {
    let mut bytes = vec![0xff];
    for field in ["main.ax", "fee.ax", fee, "main.ax", main] {
        bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
        bytes.extend_from_slice(field.as_bytes());
    }
    sha256_hex(&bytes)
}

#[test]
fn commits_share_untouched_files_and_isolate_edits_between_snapshots() {
    let main = "module app\nimport fee as f;\nfn total() -> u64 { f::value() + 1 }\n";
    let fee = "module fee\npub fn value() -> u64 { 10 }\n";
    let files = [
        ("main.ax".into(), main.into()),
        ("fee.ax".into(), fee.into()),
    ]
    .into();
    let workspace = Workspace::from_files("main.ax".into(), files).unwrap();
    let original = workspace.snapshot();
    let first = workspace
        .commit(edit(&workspace, "total", "{ f::value() + 2 }"))
        .unwrap();
    let mut draft = edit(&workspace, "fee::value", "{ 20 }");
    let error = draft
        .patch(replace("fee::value", "{ missing_fee() }"))
        .unwrap_err();
    assert!(error.contains("Tier 0 safety error"), "{error}");
    let second = workspace.commit(draft).unwrap();

    let original_fee: &str = &original.files()["fee.ax"];
    let first_fee: &str = &first.files()["fee.ax"];
    let second_fee: &str = &second.files()["fee.ax"];
    assert_eq!(original.source(), main);
    assert_eq!(original_fee, fee);
    assert_eq!(first.source(), main.replace("+ 1", "+ 2"));
    assert_eq!(first_fee, fee);
    assert_eq!(second.source(), first.source());
    assert_eq!(second_fee, fee.replace("10", "20"));
    assert_eq!(original.content_digest(), project_digest(main, fee));
    assert_eq!(first.content_digest(), project_digest(first.source(), fee));
    assert_eq!(
        second.content_digest(),
        project_digest(second.source(), second_fee)
    );
    assert!(std::ptr::eq(original_fee, first_fee));
    assert!(std::ptr::eq(first.source(), second.source()));
}

#[test]
fn overlapping_write_conflicts_without_publishing_other_edits() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let mut stale = edit(&workspace, "left", "{ 11 }");
    stale.patch(replace("right", "{ 21 }")).unwrap();
    let winner = workspace
        .commit(edit(&workspace, "right", "{ 22 }"))
        .unwrap();
    assert!(matches!(
        workspace.commit(stale),
        Err(CommitError::Conflict { symbol }) if symbol == "right"
    ));
    assert_head(&workspace, &winner);
}

#[test]
fn observed_read_conflicts_even_when_writes_are_disjoint() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let mut stale = workspace.begin();
    stale.observe("left").unwrap();
    stale.patch(replace("right", "{ 21 }")).unwrap();
    let winner = workspace
        .commit(edit(&workspace, "left", "{ 11 }"))
        .unwrap();
    assert!(matches!(
        workspace.commit(stale),
        Err(CommitError::Conflict { symbol }) if symbol == "left"
    ));
    assert_head(&workspace, &winner);
}

#[test]
fn restoring_the_original_text_does_not_clear_a_write_conflict() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let stale = edit(&workspace, "left", "{ 12 }");
    workspace
        .commit(edit(&workspace, "left", "{ 11 }"))
        .unwrap();
    let restored = workspace
        .commit(edit(&workspace, "left", "{ 10 }"))
        .unwrap();
    assert_eq!(restored.source(), SOURCE);
    assert_eq!(restored.version("left"), Some(2));
    assert!(matches!(
        workspace.commit(stale),
        Err(CommitError::Conflict { symbol }) if symbol == "left"
    ));
    assert_head(&workspace, &restored);
}

#[test]
fn invalid_and_unsupported_patches_leave_the_previous_draft_intact() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let mut tx = edit(&workspace, "left", "{ 11 }");
    let expected = tx.source().to_owned();
    for op in [
        replace("right", "{ true }"),
        replace("missing", "{ 12 }"),
        PatchOp::AddFn {
            fn_src: "fn extra() -> u64 { 1 }".into(),
        },
        PatchOp::Batch(Vec::new()),
    ] {
        assert!(tx.patch(op).is_err());
        assert_eq!(tx.source(), expected);
    }
    let result = workspace.commit(tx).unwrap();
    assert_eq!(result.source(), expected);
    assert_eq!(result.version("right"), Some(0));
}

#[test]
fn empty_and_foreign_transactions_leave_both_workspaces_unchanged() {
    let a = Workspace::new(SOURCE.into()).unwrap();
    let b = Workspace::new(SOURCE.into()).unwrap();
    let original = a.snapshot();
    assert!(matches!(a.commit(a.begin()), Err(CommitError::Empty)));
    let foreign = edit(&a, "left", "{ 12 }");
    assert!(matches!(b.commit(foreign), Err(CommitError::Foreign)));
    assert_head(&a, &original);
    assert_head(&b, &original);
}

#[test]
fn filling_a_hole_and_replacing_a_body_publish_one_revision() {
    let source = SOURCE.replace("10", "?answer");
    let workspace = Workspace::new(source).unwrap();
    let mut tx = workspace.begin();
    tx.patch(PatchOp::FillHole {
        fn_name: "left".into(),
        hole_id: "answer".into(),
        expr_src: "42".into(),
    })
    .unwrap();
    tx.patch(replace("right", "{ 21 }")).unwrap();
    let result = workspace.commit(tx).unwrap();
    assert_eq!(result.revision(), 1);
    assert_eq!(result.version("left"), Some(1));
    assert_eq!(result.version("right"), Some(1));
    assert_eq!(
        result.source(),
        SOURCE.replace("10", "42").replace("20", "21")
    );
}

#[test]
fn commit_rechecks_an_untouched_callers_contract_on_the_merged_source() {
    let source = "module demo
fn left() -> u64 { 0 }
fn right() -> u64 { 0 }
fn total() -> u64 ensures |r| { r <= 1 } { left() + right() }
";
    let workspace = Workspace::new(source.into()).unwrap();
    let left = edit(&workspace, "left", "{ 1 }");
    let right = edit(&workspace, "right", "{ 1 }");
    let winner = workspace.commit(left).unwrap();
    assert!(matches!(
        workspace.commit(right),
        Err(CommitError::Rejected(_))
    ));
    assert_head(&workspace, &winner);
    assert_eq!(workspace.snapshot().version("total"), Some(0));
}

#[test]
fn racing_stale_writers_preserve_every_edit_and_respect_the_guard() {
    let mut source = String::from("module demo\n");
    for i in 0..9 {
        source.push_str(&format!("fn f{i}() -> u64 {{ 0 }}\n"));
    }
    let workspace = Workspace::new(source.clone()).unwrap();
    let drafts: Vec<_> = (1..9)
        .map(|i| edit(&workspace, &format!("f{i}"), "{ 1 }"))
        .collect();
    workspace.commit(edit(&workspace, "f0", "{ 1 }")).unwrap();

    let start = &Barrier::new(drafts.len());
    let ws = &workspace;
    thread::scope(|scope| {
        for (i, tx) in drafts.into_iter().enumerate() {
            scope.spawn(move || {
                start.wait();
                let published = if i == 0 {
                    match ws.commit_if_head(tx, 1) {
                        Ok(snapshot) => {
                            assert_eq!(snapshot.revision(), 2);
                            snapshot
                        }
                        Err(CommitError::StaleHead {
                            expected: 1,
                            actual,
                        }) if actual > 1 => ws.commit(edit(ws, "f1", "{ 1 }")).unwrap(),
                        other => panic!("unexpected guarded result: {:?}", other.err()),
                    }
                } else {
                    ws.commit(tx).unwrap()
                };
                assert_eq!(
                    published.source().matches("{ 1 }").count() as u64,
                    published.revision()
                );
            });
        }
    });
    let final_head = workspace.snapshot();
    assert_eq!(final_head.revision(), 9);
    assert_eq!(final_head.source(), source.replace("{ 0 }", "{ 1 }"));
}

#[test]
fn shadowed_pattern_keeps_the_last_valid_draft_and_allows_retry() {
    let ws = Workspace::new(
        "module app\nfn value(x: u64) -> Option<u64> { Some(x) }\nfn total(n: u64) -> u64 { n }\n"
            .into(),
    )
    .unwrap();
    let mut tx = edit(&ws, "total", "{ match n { let m => m } }");
    let preview = ws.preview(&tx).unwrap();
    let error = tx
        .patch(replace("total", "{ match n { let n => n } }"))
        .unwrap_err();
    assert!(error.contains("Tier 0"), "{error}");
    assert_eq!(ws.preview(&tx).unwrap().files(), preview.files());
    assert_eq!(ws.snapshot().revision(), 0);

    let body = "{ match value(n) { Some(v) => v, None => 0 } }";
    tx.patch(replace("total", body)).unwrap();
    let head = ws.commit(tx).unwrap();
    assert_eq!(head.revision(), 1);
    assert!(head.source().contains(body));
    Workspace::new(head.source().into()).unwrap();
}
