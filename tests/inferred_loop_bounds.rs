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
        pos = pos + 8;
        remaining -= 1;
    }
    return pos;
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
        assert!(result
            .inferred
            .iter()
            .all(|c| c.kind == "invariant" && c.z3_proven));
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
        OFFSETS.replace("i < count", "i < count invariant { i <= count }"),
    ] {
        let result = infer_specs_source(&source).unwrap();
        assert_eq!(result.proven_after, 0, "{source}");
        assert!(result.inferred.is_empty(), "{result:?}");
        assert_eq!(result.annotated_source, source);
    }
}
