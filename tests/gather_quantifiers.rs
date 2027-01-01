use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

const BOUNDS: &str = "Range.new(0, ids.len()).all(|i| ids[i] < v.len())";
const ORDER: &str = "Range.new(1, ids.len()).all(|i| v[ids[i - 1]] <= v[ids[i]])";

fn status(requires: &str, claim: &str) -> VerifyStatus {
    let source = format!(
        "pure module gather
         fn f(v: Vec<u64>, ids: Vec<u64>, k: u64) -> bool
             requires {{ {requires} }}
             ensures |r| {{ r }}
         {{ {claim} }}"
    );
    let report = analyze_source(&source).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{source}: {:?}",
        report.tier0.diagnostics
    );
    assert_eq!(report.tier1.len(), 1);
    report.tier1.into_iter().next().unwrap().status
}

#[test]
fn gathered_order_implies_each_valid_adjacent_comparison() {
    let ordered = format!("{BOUNDS}, {ORDER}");
    assert_eq!(
        status(
            &format!("{ordered}, k > 0, k < ids.len()"),
            "v[ids[k - 1]] <= v[ids[k]]",
        ),
        VerifyStatus::Proven
    );
    assert_eq!(
        status(
            &ordered,
            "Range.new(1, ids.len()).all(|j| !(v[ids[j - 1]] > v[ids[j]]) &&
                (v[ids[j - 1]] < v[ids[j]] || v[ids[j - 1]] == v[ids[j]]))",
        ),
        VerifyStatus::Proven
    );
}

#[test]
fn empty_and_singleton_indices_need_no_adjacent_read() {
    for shape in ["ids.len() == 0, v.len() == 0", "ids.len() == 1"] {
        assert_eq!(
            status(&format!("{BOUNDS}, {shape}"), ORDER),
            VerifyStatus::Proven
        );
    }
}

#[test]
fn the_lambda_index_shadows_the_outer_parameter() {
    let claim = "Range.new(0, ids.len()).all(|k| v[ids[k]] == k)";
    let shape = format!("{BOUNDS}, k == 7, ids.len() == 1, ids[0] == 0, v.len() == 1");
    assert_eq!(
        status(&format!("{shape}, v[0] == 0"), claim),
        VerifyStatus::Proven
    );
    assert_ne!(
        status(&format!("{shape}, v[0] == 7"), claim),
        VerifyStatus::Proven
    );
}

#[test]
fn sorted_values_can_be_gathered_in_the_wrong_order() {
    let reversed = format!(
        "{BOUNDS}, ids.len() == 2, v.len() == 2,
         ids[0] == 1, ids[1] == 0, v[0] == 0, v[1] == 1"
    );
    assert_ne!(status(&reversed, ORDER), VerifyStatus::Proven);
}

#[test]
fn reflexive_equality_cannot_hide_unsafe_reads() {
    assert_ne!(
        status(
            "ids.len() == 1, v.len() == 0",
            "Range.new(0, ids.len()).all(|i| v[ids[i]] == v[ids[i]])",
        ),
        VerifyStatus::Proven
    );
    for offset in ["i - 1", "i + 1"] {
        let claim =
            format!("Range.new(0, ids.len()).all(|i| v[ids[{offset}]] == v[ids[{offset}]])");
        assert_ne!(
            status(&format!("{BOUNDS}, ids.len() == 1"), &claim),
            VerifyStatus::Proven,
            "{offset}"
        );
    }
}

#[test]
fn any_may_short_circuit_before_the_out_of_bounds_read() {
    // A zero at the first index returns true. A one reaches the invalid second index.
    for (first, expected) in [(0, VerifyStatus::Proven), (1, VerifyStatus::ProofFailed)] {
        let shape =
            format!("ids.len() == 2, v.len() == 1, ids[0] == 0, ids[1] == 1, v[0] == {first}");
        assert_eq!(
            status(&shape, "Range.new(0, ids.len()).any(|i| v[ids[i]] == 0)"),
            expected
        );
    }
}

#[test]
fn gather_requires_prior_bounds_and_respects_short_circuiting() {
    assert_ne!(
        status(
            &format!("{ORDER}, k > 0, k < ids.len()"),
            "v[ids[k - 1]] <= v[ids[k]]"
        ),
        VerifyStatus::Proven
    );
    let guarded = "Range.new(0, ids.len()).all(|i| ids[i] >= v.len() || v[ids[i]] == v[ids[i]])";
    assert_eq!(status("ids.len() > 0", guarded), VerifyStatus::Proven);
    let stops = "!Range.new(0, ids.len()).all(|i| v[ids[i]] == 0)";
    let shape = "ids.len() == 2, v.len() == 1, ids[0] == 0, ids[1] == 1";
    assert_eq!(
        status(&format!("{shape}, v[0] == 1"), stops),
        VerifyStatus::Proven
    );
    assert_ne!(
        status(&format!("{shape}, v[0] == 0"), stops),
        VerifyStatus::Proven
    );
}
