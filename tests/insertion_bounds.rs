use axiom::acp::analyze_source;
use axiom::infer_specs::infer_specs_source;
use axiom::smt::VerifyStatus::Proven;

const SOURCE: &str = include_str!("../examples/insertion_check/sort.ax");

#[test]
fn inner_and_outer_length_facts_are_published_together() {
    for with_measures in [false, true] {
        let source = if with_measures {
            SOURCE
                .replace(
                    "v.len() {",
                    "v.len() invariant { i <= v.len() } decreases { v.len() - i } {",
                )
                .replace("> v.get(j) {", "> v.get(j) decreases { j } {")
        } else {
            SOURCE.into()
        };
        let report = infer_specs_source(&source).unwrap();
        assert_eq!((report.proven_before, report.proven_after), (0, 1));
        assert!(
            report
                .inferred
                .iter()
                .all(|fact| fact.kind == "invariant" && fact.z3_proven)
        );
        let annotated = report.annotated_source;
        assert_eq!(
            annotated.matches("decreases").count(),
            if with_measures { 2 } else { 0 }
        );
        assert_eq!(annotated.matches("old(").count(), 2);
        let verified = analyze_source(&annotated).unwrap();
        assert!(!verified.tier0.has_errors());
        assert_eq!(verified.tier1[0].status, Proven);
        let again = infer_specs_source(&annotated).unwrap();
        assert!(again.inferred.is_empty());
        assert_eq!(again.annotated_source, annotated);
    }
}

#[test]
fn unsafe_reads_and_nonprogress_do_not_get_partial_summaries() {
    for source in [
        SOURCE.replace("j -= 1", "j -= 0"),
        SOURCE.replace("i += 1", "i += 0"),
        SOURCE.replace("v.set(j, t);", "v.set(j, t); v.push(t);"),
        SOURCE.replace("v.set(j, t);", "v.set(j + 1, t);"),
        SOURCE.replace("> v.get(j) {", "> v.get(j) decreases { i } {"),
    ] {
        let report = infer_specs_source(&source).unwrap();
        assert!(report.inferred.is_empty(), "{source}");
        assert_eq!(report.annotated_source, source);
    }
}
