use axiom::ai::semantic::{CommitError, Transaction, Workspace};
use axiom::patch::PatchOp;

const VECTOR: &str = "module demo
fn sum() -> u64 { let xs: Vec<u64> = [?a, ?b]; 0 }
";

const MIXED: &str = "module demo
fn sum() -> u64 { let a: u64 = ?a; let b: u64 = ?b; let c: u64 = ?; a + b + c }
";

fn fill_op(id: &str, code: &str) -> PatchOp {
    PatchOp::FillHole {
        fn_name: "sum".into(),
        hole_id: id.into(),
        expr_src: code.into(),
    }
}

fn fill(ws: &Workspace, id: &str, code: &str) -> Transaction {
    let mut tx = ws.begin();
    tx.patch(fill_op(id, code)).unwrap();
    tx
}

#[test]
fn independent_vector_elements_merge_in_either_order() {
    for first_is_a in [true, false] {
        let ws = Workspace::new(VECTOR.into()).unwrap();
        let a = fill(&ws, "a", "10");
        let b = fill(&ws, "b", "20");
        assert_eq!(a.source(), VECTOR.replace("?a", "10"));
        assert_eq!(b.source(), VECTOR.replace("?b", "20"));
        let (first, second) = if first_is_a { (a, b) } else { (b, a) };
        ws.commit(first).unwrap();
        let merged = ws.commit(second).unwrap();
        assert_eq!(merged.source(), VECTOR.replace("[?a, ?b]", "[10, 20]"));
        assert_eq!(merged.version("sum"), Some(2));
    }
}

#[test]
fn named_fills_preserve_the_anonymous_hole_as_its_ordinal_changes() {
    let ws = Workspace::new(MIXED.into()).unwrap();
    let a = fill(&ws, "a", "10");
    let mut b = fill(&ws, "b", "20");
    let first = ws.commit(a).unwrap();
    assert_eq!(first.source(), MIXED.replace("?a", "10"));
    assert_eq!(
        fill(&ws, "hole_2", "30").source(),
        first.source().replace("?;", "30;")
    );

    let expected = MIXED.replace("?a", "10").replace("?b", "20");
    ws.rebase(&mut b).unwrap();
    assert_eq!(b.source(), expected);
    assert_eq!(ws.commit(b).unwrap().source(), expected);
    let complete = ws.commit(fill(&ws, "hole_1", "30")).unwrap();
    assert_eq!(complete.source(), expected.replace("?;", "30;"));
    assert_eq!(complete.version("sum"), Some(3));
}

#[test]
fn ordinal_and_wildcard_fills_conflict_with_disjoint_named_fills_in_either_order() {
    for (id, target) in [("hole_3", "?;"), ("*", "?a;")] {
        for strict_first in [true, false] {
            let ws = Workspace::new(MIXED.into()).unwrap();
            let strict = fill(&ws, id, "30");
            assert_eq!(strict.source(), MIXED.replace(target, "30;"));
            let named = fill(&ws, "b", "20");
            let (first, stale) = if strict_first {
                (strict, named)
            } else {
                (named, strict)
            };
            ws.commit(first).unwrap();
            let head = ws.checkpoint();
            assert_eq!(
                ws.commit(stale).unwrap_err(),
                CommitError::Conflict {
                    symbol: "sum".into()
                },
                "{id}, strict first: {strict_first}"
            );
            assert_eq!(ws.checkpoint(), head);
        }
    }
}

#[test]
fn hole_renumbering_does_not_allow_new_holes() {
    for source in [VECTOR, MIXED] {
        let ws = Workspace::new(source.into()).unwrap();
        let mut tx = ws.begin();
        for code in ["?extra", "?", "?b", "1 + ?extra"] {
            assert!(tx.patch(fill_op("a", code)).is_err(), "{source}: {code}");
            assert_eq!(tx.source(), source);
        }
        tx.patch(fill_op("a", "10")).unwrap();
        assert_eq!(ws.commit(tx).unwrap().source(), source.replace("?a", "10"));
    }

    // Both bodies have fewer holes overall, but introduce a new name or a second anonymous hole.
    let ws = Workspace::new(MIXED.into()).unwrap();
    for hole in ["?extra", "?"] {
        let mut tx = ws.begin();
        let body = format!("{{ let a: u64 = {hole}; let b: u64 = 20; let c: u64 = ?; a + b + c }}");
        assert!(
            tx.patch(PatchOp::ReplaceBody {
                fn_name: "sum".into(),
                body_src: body
            })
            .is_err()
        );
        assert_eq!(tx.source(), MIXED);
    }
}

#[test]
fn replay_of_multiple_fills_keeps_the_remaining_anonymous_hole() {
    let src = format!("{MIXED}fn peer() -> u64 {{ 0 }}\n");
    let ws = Workspace::new(src.clone()).unwrap();
    let mut fills = fill(&ws, "a", "10");
    fills.patch(fill_op("b", "20")).unwrap();
    let mut peer = ws.begin();
    peer.patch(PatchOp::ReplaceBody {
        fn_name: "peer".into(),
        body_src: "{ 7 }".into(),
    })
    .unwrap();
    ws.commit(peer).unwrap();
    let merged = ws.commit(fills).unwrap();
    assert_eq!(
        merged.source(),
        src.replace("?a", "10")
            .replace("?b", "20")
            .replace("{ 0 }", "{ 7 }")
    );
}

#[test]
fn explicit_and_generated_ids_cannot_silently_retarget_a_fill() {
    for (left, right, id) in [("?", "?hole_1", "hole_1"), ("?hole_2", "?", "hole_2")] {
        let source = format!(
            "module demo\nfn sum() -> u64 {{ let a: u64 = {left}; let b: u64 = {right}; a + b }}\n"
        );
        let ws = Workspace::new(source.clone()).unwrap();
        let mut tx = ws.begin();
        assert!(
            tx.patch(fill_op(id, "10"))
                .unwrap_err()
                .contains("ambiguous")
        );
        assert_eq!(tx.source(), source);
        assert_eq!(ws.snapshot().revision(), 0);
    }
}

#[test]
fn unannotated_vector_uses_the_first_fill_to_infer_the_element_type() {
    let source = VECTOR.replace(": Vec<u64>", "");
    let ws = Workspace::new(source.clone()).unwrap();
    ws.commit(fill(&ws, "a", "10")).unwrap();
    let merged = ws.commit(fill(&ws, "b", "20")).unwrap();
    assert_eq!(merged.source(), source.replace("[?a, ?b]", "[10, 20]"));
}

#[test]
fn module_ordinals_select_the_reported_vector_hole_and_never_retarget() {
    let src = "module demo\nfn first() -> u64 { ?pre }\nfn sum() -> u64 { let xs = [0, ?, ?]; 0 }";
    let ws = Workspace::new(src.into()).unwrap();
    let tx = fill(&ws, "hole_2", "42");
    assert_eq!(tx.source(), src.replace("[0, ?, ?]", "[0, 42, ?]"));
    let mut other = ws.begin();
    other
        .patch(PatchOp::FillHole {
            fn_name: "first".into(),
            hole_id: "pre".into(),
            expr_src: "0".into(),
        })
        .unwrap();
    ws.commit(other).unwrap();
    assert!(matches!(ws.commit(tx), Err(CommitError::Conflict { .. })));
    let ws = Workspace::new(src.replace("?, ?]", "?, ?hole_2]")).unwrap();
    assert!(
        ws.begin()
            .patch(fill_op("hole_2", "42"))
            .unwrap_err()
            .contains("ambiguous")
    );
}

#[test]
fn a_mixed_log_replays_named_fills_without_reclassifying_anonymous_holes() {
    let src = format!("{MIXED}fn local() -> u64 {{ 0 }}\nfn other() -> u64 {{ 1 }}\n");
    let ws = Workspace::new(src.clone()).unwrap();
    let mut tx = fill(&ws, "a", "10");
    let replace = |name: &str| PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: "{ 123 }".into(),
    };
    tx.patch(replace("local")).unwrap();
    let mut peer = ws.begin();
    peer.patch(replace("other")).unwrap();
    ws.commit(peer).unwrap();
    let expected = src
        .replace("?a", "10")
        .replace("{ 0 }", "{ 123 }")
        .replace("{ 1 }", "{ 123 }");
    assert_eq!(ws.preview(&tx).unwrap().source(), expected);
    ws.rebase(&mut tx).unwrap();
    assert_eq!(ws.commit(tx).unwrap().source(), expected);
}
