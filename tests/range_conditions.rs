//! `(a..b).all(|k| …)` and `.any(|k| …)` over any range, with several vectors and calculations.

use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

fn status(function: &str) -> VerifyStatus {
    let report = analyze_source(&format!("pure module ranges\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    let f = report.tier1.into_iter().find(|f| f.fn_name == "f");
    f.unwrap().status
}

fn proven(function: &str) {
    assert_eq!(status(function), VerifyStatus::Proven, "{function}");
}

fn refused(function: &str) {
    assert_ne!(status(function), VerifyStatus::Proven, "{function}");
}

/// A loop that pushes `item` for each index below `end`.
fn build(requires: &str, ensures: &str, kept: &str, end: &str, item: &str) -> String {
    format!(
        "fn f(v: Vec<u64>, d: u64) -> Vec<u64>
            requires {{ {requires} }}
            ensures |r| {{ r.len() == v.len(), {ensures} }}
        {{
            let mut out: Vec<u64> = [];
            let mut i: u64 = 0;
            while i < {end}
                invariant {{ out.len() == i, i <= v.len(), {kept} }}
                decreases {{ v.len() - i }}
            {{
                out.push({item});
                i += 1;
            }}
            out
        }}"
    )
}

#[test]
fn a_new_vector_is_a_function_of_another() {
    let fits = "(0..v.len()).all(|k| v[k] <= 18446744073709551615 - d)";
    let sum = "(0..r.len()).all(|k| r[k] == v[k] + d)";
    let kept = "(0..i).all(|k| out[k] == v[k] + d)";
    proven(&build(fits, sum, kept, "v.len()", "v[i] + d"));
    refused(&build(fits, sum, kept, "v.len()", "v[i]"));
    // The sum in the contract can overflow.
    refused(&build("true", sum, kept, "v.len()", "v[i] + d"));

    let back = "(0..r.len()).all(|k| r[k] == v[v.len() - 1 - k])";
    let kept = "(0..i).all(|k| out[k] == v[v.len() - 1 - k])";
    let item = "v[v.len() - 1 - i]";
    proven(&build("true", back, kept, "v.len()", item));
    refused(&build("true", back, kept, "v.len()", "v[i]"));
}

#[test]
fn a_range_can_end_at_a_variable() {
    let source = |stop: &str| {
        format!(
            "fn f(a: Vec<u64>, b: Vec<u64>) -> u64
                ensures |r| {{
                    r <= a.len(), r <= b.len(), (0..r).all(|k| a[k] == b[k]),
                    r == a.len() || (r == b.len() || a[r] != b[r])
                }}
            {{
                let mut i: u64 = 0;
                while i < a.len() && (i < b.len() && {stop})
                    invariant {{ i <= a.len(), i <= b.len(), (0..i).all(|k| a[k] == b[k]) }}
                    decreases {{ a.len() - i }}
                {{ i += 1; }}
                i
            }}"
        )
    };
    proven(&source("a[i] == b[i]"));
    refused(&source("a[i] != b[i]"));
    proven(
        "fn f(v: Vec<u64>, from: u64, to: u64) -> bool
            requires { from < to, to <= v.len(), (from..to).all(|k| v[k] == 7) }
            ensures |r| { r } { v[from] == 7 && v[to - 1] == 7 }",
    );
    // Nothing is known about the index after the range or the one before it.
    for at in ["to", "from - 1"] {
        refused(&format!(
            "fn f(v: Vec<u64>, from: u64, to: u64) -> bool
                requires {{ from > 0, from < to, to < v.len(), (from..to).all(|k| v[k] == 7) }}
                ensures |r| {{ r }} {{ v[{at}] == 7 }}"
        ));
    }
}

/// A condition that can fault proves nothing, also where its value would be true.
#[test]
fn each_step_of_the_condition_must_be_safe() {
    for condition in [
        "(0..n).all(|k| v[k] == v[k])",
        "(0..v.len()).all(|k| w[k] == w[k])",
        "(0..v.len()).all(|k| v[k + 1] == v[k + 1])",
        "(0..v.len()).all(|k| v[n] == v[n])",
        "(0..v.len()).all(|k| v[k] + n == v[k] + n)",
        "(0..v.len()).all(|k| v[k] * n == v[k] * n)",
        "(0..v.len()).all(|k| v[k] - n == v[k] - n)",
        "(0..v.len()).all(|k| v[k] / n == v[k] / n)",
        "(0..v.len()).all(|k| v[k] % n == v[k] % n)",
        "(0..v.len()).any(|k| v[k + 1] == 0) || true",
    ] {
        refused(&format!(
            "fn f(v: Vec<u64>, w: Vec<u64>, n: u64) -> bool ensures |r| {{ r }} {{ {condition} }}"
        ));
    }
    proven(
        "fn f(v: Vec<u64>, n: u64) -> bool requires { n > 0 } ensures |r| { r }
         { (0..v.len()).all(|k| v[k] % n < n && v[k] / n <= v[k]) }",
    );
}

/// The condition of an empty range never ran, so it says nothing about its operands.
#[test]
fn an_empty_range_gives_no_fact() {
    refused(
        "fn f(v: Vec<u64>, n: u64, at: u64) -> bool
            requires { (0..n).all(|k| v[k] <= v[at]) }
            ensures |r| { r } { at < v.len() }",
    );
    refused(
        "fn f(v: Vec<u64>, n: u64) -> bool
            requires { n <= v.len(), (0..n).all(|k| v[k] == 1) }
            ensures |r| { r } { n > 0 }",
    );
}

#[test]
fn any_runs_up_to_its_first_match() {
    let source = |first: u64| {
        format!(
            "fn f(v: Vec<u64>, w: Vec<u64>) -> bool
                requires {{ v.len() == 2, w.len() == 1, w[0] == {first} }}
                ensures |r| {{ r }} {{ (0..v.len()).any(|k| w[k] == 0) }}"
        )
    };
    proven(&source(0));
    refused(&source(1));
}
