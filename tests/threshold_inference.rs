use axiom::acp::analyze_source;
use axiom::infer_specs::infer_specs_source;
use axiom::smt::VerifyStatus;

const PREFIX: &str = "pure module sample
fn bounded(n: u64, cap: u64) -> u64
    ensures |r| { if n < cap { r == n } else { r == cap } }
{
    let mut i: u64 = 0;
    let mut a: u64 = 0;
    while i < n invariant { i <= n } {
        if i < cap { a += 1; }
        i += 1;
    }
    a
}";

fn newly_verified(source: &str) {
    let report = infer_specs_source(source).unwrap();
    assert_eq!((report.proven_before, report.proven_after), (0, 1));
    assert!(
        report
            .inferred
            .iter()
            .all(|c| c.kind == "invariant" && c.z3_proven)
    );
    let generated = report.annotated_source;
    assert!(generated.starts_with(source.split_once("i <= n }").unwrap().0));
    assert!(generated.contains("invariant { i <= n, "));
    let checked = analyze_source(&generated).unwrap();
    assert!(!checked.tier0.has_errors());
    assert_eq!(checked.tier1[0].status, VerifyStatus::Proven);
    let next = infer_specs_source(&generated).unwrap();
    assert!(next.inferred.is_empty());
    assert_eq!(next.annotated_source, generated);
}

#[test]
fn a_threshold_on_the_index_or_the_unit_count_is_inductive() {
    newly_verified(PREFIX);
    newly_verified(&PREFIX.replace("if i < cap", "if a < cap"));
}

#[test]
fn learned_template_does_not_certify_an_incorrect_specialization() {
    for source in [
        PREFIX.replace("r == cap", "r == n"),
        PREFIX.replace("a += 1", "a += 2"),
        PREFIX.replace("i += 1", "i += 0"),
        PREFIX.replace("i <= n", "i <= n, a == i"),
        PREFIX.replace("if i < cap", "if i <= cap"),
    ] {
        let r = infer_specs_source(&source).unwrap();
        assert_eq!(r.proven_after, 0);
        assert_eq!(r.annotated_source, source);
    }
}

const RATES: &str = "pure module sample
fn bounded(n: u64, cap: u64, start: u64) -> u64
    requires { n <= (U64.MAX - start) / 5 }
    ensures |r| { if n < cap { r == start + n * 2 } else { r == start + cap * 2 + (n - cap) * 5 } }
{
    let mut i: u64 = 0;
    let mut a: u64 = start;
    while i < n invariant { i <= n } {
        if i < cap { a += 2; } else { a += 5; }
        i += 1;
    }
    a
}";

#[test]
fn changing_rates_need_only_an_input_bound_not_a_threshold_bound() {
    newly_verified(RATES);
    newly_verified(
        &RATES
            .replace("* 2", "* 5")
            .replace(") * 5 }", ") * 2 }")
            .replace("a += 2; } else { a += 5;", "a += 5; } else { a += 2;"),
    );
}

#[test]
fn a_wrong_second_rate_or_an_insufficient_bound_prevents_publication() {
    for source in [
        RATES.replace("a += 5;", "a += 4;"),
        RATES.replace(" / 5 }", " / 2 }"),
        RATES.replace("a += 5;", "a += 5; a += 1;"),
    ] {
        let r = infer_specs_source(&source).unwrap();
        assert_eq!(r.proven_after, 0);
        assert_eq!(r.annotated_source, source);
    }
}
