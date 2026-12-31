use axiom::ai::semantic::{CommitError, Transaction, Workspace};
use axiom::patch::PatchOp;

const SOURCE: &str = "module demo
fn total() -> u64 { let x: u64 = ?a; let y: u64 = ?b; let z: u64 = ?c; x + y + z }
";

fn fill(ws: &Workspace, hole: &str, code: &str) -> Transaction {
    let mut tx = ws.begin();
    tx.patch(PatchOp::FillHole {
        fn_name: "demo::total".into(),
        hole_id: hole.into(),
        expr_src: code.into(),
    })
    .unwrap();
    tx
}

fn conflict(ws: &Workspace, mut tx: Transaction) {
    let before = ws.checkpoint();
    let expected = CommitError::Conflict {
        symbol: "total".into(),
    };
    assert_eq!(ws.preview(&tx).unwrap_err(), expected);
    assert_eq!(ws.rebase(&mut tx).unwrap_err(), expected);
    assert_eq!(ws.commit(tx).unwrap_err(), expected);
    assert_eq!(ws.checkpoint(), before);
}

#[test]
fn distinct_named_holes_survive_multiple_commits_and_rebase() {
    let ws = Workspace::new(SOURCE.into()).unwrap();
    let mut a = fill(&ws, "a", "10");
    let b = fill(&ws, "b", "20");
    let c = fill(&ws, "c", "30");
    ws.commit(b).unwrap();
    ws.rebase(&mut a).unwrap();
    assert!(a.source().contains("?c"));
    ws.commit(c).unwrap();
    let candidate = ws.preview(&a).unwrap();
    let result = ws.commit_if_head(a, 2).unwrap();
    assert_eq!(result.version("total"), Some(3));
    assert_eq!(candidate.content_digest(), result.content_digest());
    assert_eq!(
        result.source(),
        SOURCE
            .replace("?a", "10")
            .replace("?b", "20")
            .replace("?c", "30")
    );
}

#[test]
fn same_hole_and_observed_function_still_conflict() {
    let ws = Workspace::new(SOURCE.into()).unwrap();
    let a = fill(&ws, "a", "12");
    let mut b = fill(&ws, "b", "23");
    b.observe("total").unwrap();
    let mut c = fill(&ws, "c", "34");
    c.observe_transitive("total").unwrap();
    ws.commit(fill(&ws, "a", "1")).unwrap();
    for tx in [a, b, c] {
        conflict(&ws, tx);
    }
}

#[test]
fn identical_body_replacement_is_a_barrier_even_after_a_later_fill() {
    let ws = Workspace::new(SOURCE.into()).unwrap();
    let a = fill(&ws, "a", "12");
    let mut replace = ws.begin();
    replace
        .patch(PatchOp::ReplaceBody {
            fn_name: "total".into(),
            body_src: SOURCE[SOURCE.find('{').unwrap()..].trim().into(),
        })
        .unwrap();
    assert_eq!(ws.commit(replace).unwrap().source(), SOURCE);
    ws.commit(fill(&ws, "b", "2")).unwrap();
    conflict(&ws, a);
}

#[test]
fn ambiguous_targets_and_wildcards_never_enable_relaxed_replay() {
    for (src, name) in [
        (SOURCE.to_owned(), "*"),
        (SOURCE.replace("?b", "?a"), "a"),
        (SOURCE.replace("?a", "?hole_1"), "hole_1"),
    ] {
        for reverse in [true, false] {
            let ws = Workspace::new(src.clone()).unwrap();
            let a = fill(&ws, name, "1");
            let c = fill(&ws, "c", "3");
            let (first, last) = if reverse { (c, a) } else { (a, c) };
            ws.commit(first).unwrap();
            conflict(&ws, last);
        }
    }
}

#[test]
fn two_edits_in_one_draft_merge_in_an_imported_function_and_restore() {
    let entry = "module app\nimport math as m;\nfn use_it() -> u64 { m::total() }\n";
    let dependency = SOURCE.replace("fn total", "pub fn total");
    let ws = Workspace::from_files(
        "main.ax".into(),
        [
            ("main.ax".into(), entry.into()),
            ("math.ax".into(), dependency.clone()),
        ]
        .into(),
    )
    .unwrap();
    let mut a = fill(&ws, "a", "4");
    a.patch(PatchOp::FillHole {
        fn_name: "demo::total".into(),
        hole_id: "b".into(),
        expr_src: "5".into(),
    })
    .unwrap();
    let b = fill(&ws, "c", "6");
    ws.commit(b).unwrap();
    let candidate = ws.preview(&a).unwrap();
    let committed = ws.commit_if_head(a, 1).unwrap();
    assert_eq!(candidate.content_digest(), committed.content_digest());
    assert_eq!(
        committed.files()["math.ax"],
        dependency
            .replace("?a", "4")
            .replace("?b", "5")
            .replace("?c", "6")
    );
    let restored = Workspace::restore(ws.checkpoint()).unwrap();
    assert_eq!(restored.snapshot().version("demo::total"), Some(2));
    assert_eq!(restored.snapshot().files(), committed.files());
}
