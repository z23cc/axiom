use crate::support::changed;
use axiom::acp::analyze_source;
use axiom::infer_specs::infer_specs_source;
use axiom::smt::VerifyStatus;

const LOOPS: &str = "module loops
fn converge(n: u64, low: u64) -> u64
requires { low <= n }
ensures |r| { r == low }
{
    let mut i: u64 = 0;
    while i < n { i += 1; }
    while i > low { i -= 1; }
    i
}";

#[test]
fn sequential_loops_need_both_exit_bounds() {
    let result = infer_specs_source(LOOPS).unwrap();
    assert_eq!((result.proven_before, result.proven_after), (0, 1));
    let bounds: Vec<_> = result
        .inferred
        .iter()
        .filter(|c| c.kind == "invariant")
        .map(|c| c.clause.as_str())
        .collect();
    assert_eq!(bounds, ["i <= n", "i >= low"]);
    let report = analyze_source(&result.annotated_source).unwrap();
    assert!(!report.tier0.has_errors());
    assert_eq!(report.tier1[0].status, VerifyStatus::Proven);
    assert_eq!(
        infer_specs_source(&result.annotated_source)
            .unwrap()
            .annotated_source,
        result.annotated_source
    );
}

#[test]
fn overshooting_a_bound_must_not_publish_unproved_candidates() {
    let result = infer_specs_source(&LOOPS.replace("i -= 1", "i -= 2")).unwrap();
    assert_eq!(result.proven_after, 0);
    assert!(!result.annotated_source.contains("invariant"));
}

const OFFSETS: &str = "module offsets
fn end_offset(start: u64, count: u64) -> u64
    requires { count <= (U64.MAX - start) / 8 }
    ensures |end| { end == start + count * 8 }
{
    let mut pos: u64 = start;
    let mut i: u64 = 0;
    while i < count {
        pos += 8;
        i += 1;
    }
    pos
}";

const REVERSE: &str = "module reverse
fn scanned(start: u64, count: u64, low: u64) -> u64
    requires { low <= count, count <= (U64.MAX - start) / 8 }
    ensures |end| { end == start + (count - low) * 8 }
{
    let mut pos: u64 = start;
    let mut remaining: u64 = count;
    while remaining > low {
        pos += 8;
        remaining -= 1;
    }
    pos
}";

#[test]
fn record_offsets_need_the_counter_and_the_position_together() {
    for (source, guard, bound) in [
        (OFFSETS, "while i < count", "i <= count"),
        (REVERSE, "while remaining > low", "remaining >= low"),
    ] {
        let only_bound = source.replace(guard, &format!("{guard} invariant {{ {bound} }}"));
        let baseline = analyze_source(&only_bound).unwrap();
        assert!(!baseline.tier0.has_errors());
        assert_eq!(baseline.tier1[0].status, VerifyStatus::ProofFailed);

        let result = infer_specs_source(source).unwrap();
        assert_eq!((result.proven_before, result.proven_after), (0, 1));
        assert_eq!(result.inferred.len(), 2, "{result:?}");
        assert!(
            result
                .inferred
                .iter()
                .all(|c| c.kind == "invariant" && c.z3_proven)
        );
        assert_eq!(result.inferred[0].clause, bound);
        assert!(result.inferred[1].clause.starts_with("pos == "));
        let annotated = &result.annotated_source;
        assert_eq!(
            source.split_once(guard).unwrap().0,
            annotated.split_once(guard).unwrap().0
        );
        let report = analyze_source(annotated).unwrap();
        assert!(!report.tier0.has_errors());
        assert_eq!(report.tier1[0].status, VerifyStatus::Proven);
        let again = infer_specs_source(annotated).unwrap();
        assert!(again.inferred.is_empty());
        assert_eq!(&again.annotated_source, annotated);
    }
}

#[test]
fn invalid_record_strides_and_overflow_publish_no_partial_result() {
    for source in [
        OFFSETS.replace("pos += 8", "pos += 7"),
        OFFSETS.replace("i += 1", "i += 2"),
        OFFSETS
            .replace("pos += 8", "pos += 0")
            .replace("i += 1", "i += 0"),
        OFFSETS.replace("count <= (U64.MAX - start) / 8", "count <= 1000"),
        OFFSETS.replace("i < count", "i < count invariant { i < count }"),
    ] {
        let result = infer_specs_source(&source).unwrap();
        assert_eq!(result.proven_after, 0, "{source}");
        assert!(result.inferred.is_empty(), "{result:?}");
        assert_eq!(result.annotated_source, source);
    }
}

fn with_bound(source: &str) -> String {
    source.replace("i < count {", "i < count invariant { i <= count } {")
}

// The end of the last record equals the end of the scan. This expression
// cannot be evaluated at loop entry, when there is no previous record.
fn with_exit_equalities(n: usize) -> String {
    let mut posts = String::new();
    for k in 1..=n {
        posts.push_str(&format!("end == start + (count - {k}) * 8 + {}, ", k * 8));
    }
    posts.push_str("end == start + count * 8");
    OFFSETS
        .replace("count <= (", "count >= 8, count <= (")
        .replace("end == start + count * 8", &posts)
}

#[test]
fn supplement_handwritten_invariants_and_keep_every_postcondition() {
    let pair = with_exit_equalities(1);
    let annotated = with_bound(&pair).replace(
        "invariant { i <= count }",
        "invariant { i <= count } // caller supplied\n        decreases { count - i }",
    );
    for source in [with_bound(OFFSETS), pair, annotated] {
        let report = infer_specs_source(&source).unwrap();
        assert_eq!((report.proven_before, report.proven_after), (0, 1));
        let text = &report.annotated_source;
        assert_eq!(text.matches("i <= count").count(), 1);
        assert_eq!(
            text.matches("decreases").count(),
            source.matches("decreases").count()
        );
        let added: Vec<_> = report.inferred.iter().map(|c| c.clause.as_str()).collect();
        assert_eq!(
            added.len(),
            if source.contains("invariant") { 1 } else { 2 }
        );
        assert_eq!(added.last(), Some(&"pos == (start + (i * 8))"));
        let added = added.join(", ");
        if source.contains("invariant") {
            // The new fact goes behind the one of the program, and nothing else changes.
            assert_eq!(changed(text, &format!(", {added} }}"), " }"), source);
        } else {
            let prefix = source.split_once(" {\n        pos +=").unwrap().0;
            assert!(text.starts_with(prefix), "{text}");
        }
        let checked = analyze_source(text).unwrap();
        assert!(!checked.tier0.has_errors());
        assert_eq!(checked.tier1[0].status, VerifyStatus::Proven);
        let again = infer_specs_source(text).unwrap();
        assert!(again.inferred.is_empty());
        assert_eq!(again.annotated_source, *text);
    }
}

#[test]
fn screening_cannot_discard_a_false_postcondition_or_accept_a_stalled_loop() {
    let source = with_bound(&with_exit_equalities(1));
    for bad in [
        source.replace("* 8 + 8,", "* 8 + 7,"),
        source.replace("pos += 8", "pos += 7"),
        source
            .replace("pos += 8", "pos += 0")
            .replace("i += 1", "i += 0"),
        source.replace("count <= (U64.MAX - start) / 8", "count <= 1000"),
        source.replace("i <= count }", "i <= count } decreases { i }"),
    ] {
        let result = infer_specs_source(&bad).unwrap();
        assert_eq!(result.proven_after, 0, "{bad}");
        assert!(result.inferred.is_empty());
        assert_eq!(result.annotated_source, bad);
    }
}

#[test]
fn the_eighth_relation_is_tried_but_the_ninth_is_out_of_budget() {
    let last = infer_specs_source(&with_exit_equalities(7)).unwrap();
    assert_eq!(last.proven_after, 1);
    let source = with_exit_equalities(8);
    let skipped = infer_specs_source(&source).unwrap();
    assert!(skipped.inferred.is_empty());
    assert_eq!(skipped.annotated_source, source);
    let manual = source.replace(
        "i < count {",
        "i < count invariant { i <= count, pos == start + i * 8 } {",
    );
    assert_eq!(
        analyze_source(&manual).unwrap().tier1[0].status,
        VerifyStatus::Proven
    );
}

#[test]
fn remove_only_refuted_relations_and_keep_both_inductive_facts() {
    // At n=4 all three equations hold on exit. The first fails at entry
    // and the second fails after one step. Neither useful fact suffices alone.
    let source = "module paired
fn total(n: u64) -> u64
    requires { n == 4 }
    ensures |r| { r == n + 4, r == n * n / 2, r == n * 2 }
{
    let mut a: u64 = 0;
    let mut b: u64 = 0;
    let mut i: u64 = 0;
    while i < n invariant { i <= n } {
        a += 2;
        b += 3;
        i += 1;
    }
    a
}";
    for fact in ["a == i * 2", "b == i * 3"] {
        let alone = source.replace("i <= n", &format!("i <= n, {fact}"));
        assert_ne!(
            analyze_source(&alone).unwrap().tier1[0].status,
            VerifyStatus::Proven
        );
    }
    let result = infer_specs_source(source).unwrap();
    assert_eq!((result.proven_before, result.proven_after), (0, 1));
    let facts: Vec<_> = result.inferred.iter().map(|c| c.clause.as_str()).collect();
    assert_eq!(facts, ["a == (i * 2)", "b == (i * 3)"]);
    assert_eq!(
        result.annotated_source,
        source.replace("i <= n } {", "i <= n, a == (i * 2), b == (i * 3) } {")
    );
    let again = infer_specs_source(&result.annotated_source).unwrap();
    assert_eq!(again.annotated_source, result.annotated_source);
    assert!(again.inferred.is_empty());

    let wrong = source.replace("r == n + 4", "r == n + 5");
    let rejected = infer_specs_source(&wrong).unwrap();
    assert_eq!(rejected.annotated_source, wrong);
    assert_eq!(rejected.proven_after, 0);
}

#[test]
fn intermittent_update_is_not_an_unconditional_stride() {
    let source = "module records
fn total(start: u64, n: u64) -> u64
    requires { n <= (U64.MAX - start) / 10 }
    ensures |r| { r <= start + n * 10 }
{
    let mut a: u64 = start;
    let mut b: u64 = 0;
    let mut capped: u64 = 0;
    let mut i: u64 = 0;
    while i < n invariant { i <= n } {
        if capped < 10 { capped += 1; }
        a += 8;
        b += 2;
        i += 1;
    }
    a + b
}";
    let result = infer_specs_source(source).unwrap();
    assert_eq!((result.proven_before, result.proven_after), (0, 1));
    assert_eq!(result.inferred.len(), 2);
    assert!(!result.annotated_source.contains("capped =="));
    assert_eq!(
        analyze_source(&result.annotated_source).unwrap().tier1[0].status,
        VerifyStatus::Proven
    );
}
