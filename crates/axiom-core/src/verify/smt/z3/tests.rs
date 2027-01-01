use super::*;

#[test]
fn unavailable_or_inconclusive_entry_checks_never_pass() {
    for reply in [
        Ok(z3_pool::Z3Reply {
            status: "unknown".into(),
            model_raw: String::new(),
        }),
        Ok(z3_pool::Z3Reply {
            status: "(error \"invalid assertion\")".into(),
            model_raw: String::new(),
        }),
        Err("z3 unavailable".into()),
    ] {
        let (status, note) = classify_preconditions(reply).unwrap_err();
        assert_eq!(status, VerifyStatus::FallbackSim);
        assert!(note.starts_with("PRECONDITION_UNKNOWN"));
    }
}

#[test]
fn changed_batches_reuse_only_proven_checks_in_the_same_context() {
    let cache = ProvenChecks::default();
    let checks = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let first = checks(&["a", "b", "c"]);
    cache
        .check("x", first.clone(), |_| {
            Some(checks(&["unsat", "sat", "unknown"]))
        })
        .unwrap();
    let second = checks(&["c", "a", "b", "new", "a"]);
    let answers = cache
        .check("x", second, |pending| {
            assert_eq!(pending, ["c", "b", "new"]);
            Some(checks(&["unknown", "sat", "unsat"]))
        })
        .unwrap();
    assert_eq!(answers, ["unknown", "unsat", "sat", "unsat", "unsat"]);
    assert_eq!(
        cache
            .check("x", checks(&["new", "a"]), |_| panic!())
            .unwrap(),
        ["unsat", "unsat"]
    );
    assert!(
        cache
            .check("y", first.clone(), |pending| {
                assert_eq!(pending, first);
                Some(checks(&["unsat"]))
            })
            .is_none()
    );
    assert!(
        cache
            .check("y", first.clone(), |pending| {
                assert_eq!(pending, first);
                None
            })
            .is_none()
    );
}
