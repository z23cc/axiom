use crate::support;

use axiom::synth::{DiffStatus, FnDiffResult, diff_verify_modules, synth_from_spec};

fn compare(sig: &str, before: &str, after: &str) -> FnDiffResult {
    let source = |body: &str| format!("module m\nfn f{sig} {{ {body} }}");
    diff_verify_modules(&source(before), &source(after))
        .unwrap()
        .functions
        .remove(0)
}

#[test]
fn signed_division_truncates_toward_zero_and_remainder_has_dividend_sign() {
    let signed = "(x: i64) -> i64";
    let r = compare(signed, "x / 2", "x >> 1");
    assert_eq!(r.status, DiffStatus::Divergent, "{r:?}");
    let n = r.counterexample["x"].parse::<i64>().unwrap();
    assert_ne!(n / 2, n >> 1);
    assert_eq!(
        compare(signed, "x % 2", "x & 1").status,
        DiffStatus::Divergent
    );
    assert_eq!(
        compare("(x: i64) -> i64 requires { x >= 0 }", "x / 2", "x >> 1").status,
        DiffStatus::Equivalent
    );
    assert_eq!(
        compare("(x: u64) -> u64", "x / 2", "x >> 1").status,
        DiffStatus::Equivalent
    );
}

#[test]
fn a_negation_stops_where_the_difference_does() {
    let signed = "(x: i64) -> i64";
    assert_eq!(
        compare(signed, "-x", "0 - x").status,
        DiffStatus::Equivalent
    );
    let r = compare(signed, "-x", "0 -% x");
    assert_eq!(r.status, DiffStatus::Divergent, "{r:?}");
    assert_eq!(r.counterexample["x"], i64::MIN.to_string());
    assert_eq!(r.counterexample["old_result"], "overflow");
    assert_eq!(
        compare(signed, "-5", "0 -% 5").status,
        DiffStatus::Equivalent
    );
}

#[test]
fn equivalence_observes_intermediate_faults_and_short_circuiting() {
    let sig = "(x: u64) -> u64";
    for expr in [
        "(x + 1) - 1",
        "let ignored = x + 1; x",
        "let mut y = x; y += 1; x",
    ] {
        let r = compare(sig, expr, "x");
        assert_eq!(r.status, DiffStatus::Divergent, "{r:?}");
        assert_eq!(r.counterexample["x"], u64::MAX.to_string());
        assert_eq!(r.counterexample["old_result"], "overflow");
    }
    assert_eq!(compare(sig, "x / x", "1").status, DiffStatus::Divergent);
    for (before, after) in [
        ("(x +% 1) -% 1", "x"),
        ("x *% 8", "x << 3"),
        ("x << 3", "x << (x - x + 3)"),
        ("if x == 0 { 1 } else { x / x }", "1"),
    ] {
        let r = compare(sig, before, after);
        assert_eq!(r.status, DiffStatus::Equivalent, "{r:?}");
    }
    assert_eq!(
        compare("(x: u64) -> bool", "x == 0 || x / x == 1", "true").status,
        DiffStatus::Equivalent
    );
    assert_eq!(
        compare("(x: i64) -> i64", "x + 1", "x +% 1").status,
        DiffStatus::Divergent
    );
}

#[test]
fn triangular_summary_needs_a_bound_and_a_zero_case() {
    let body = "let mut a: u64 = 0; let mut i: u64 = 0; while i < n { a += i; i += 1; } a";
    let formula = "(n * (n - 1)) / 2";
    let sig = "(n: u64) -> u64 requires { n < 10000 }";
    let r = compare(sig, body, formula);
    assert_eq!(r.status, DiffStatus::Divergent, "{r:?}");
    assert_eq!(r.counterexample["n"], "0");
    assert_eq!(r.counterexample["new_result"], "underflow");
    assert_eq!(
        compare("(n: u64) -> u64", body, formula).status,
        DiffStatus::Unchecked
    );
}

#[test]
fn empty_domains_and_unsupported_constructs_do_not_prove_equivalence() {
    for (sig, body) in [
        ("(x: u64) -> u64 requires { x == 0, x > 0 }", "x"),
        ("(x: f64) -> f64", "x"),
        (
            "(x: u64) -> u64",
            "let mut i = 0; while i < x { i += 1; } i",
        ),
    ] {
        assert_eq!(compare(sig, body, body).status, DiffStatus::Unchecked);
    }
    let r = diff_verify_modules(
        "module m\nfn f(x: u64) -> u64 { x }",
        "module m\nfn f(x: u64) -> u64 requires { x > 0 } { x }",
    )
    .unwrap();
    assert_eq!(r.functions[0].status, DiffStatus::ContractWeakened);
}

#[test]
fn a_module_is_equivalent_only_if_all_that_it_had_is_there_and_equal() {
    let old = "module m
struct A { x: u64 }
impl A { fn twice(x: u64) -> u64 { x *% 2 } }
fn keep(x: u64) -> u64 { x }
fn gone(x: u64) -> u64 { x +% 1 }";
    for (from, to) in [
        ("module", "module"),
        ("x *% 2", "x << 1"),
        ("fn gone", "fn more() { }\nfn gone"),
    ] {
        let r = diff_verify_modules(old, &old.replacen(from, to, 1)).unwrap();
        assert!(r.all_equivalent, "{from} -> {to}: {r:?}");
    }
    // The solver cannot compare a method with `self`, so nobody knows whether it is the same.
    let own = old.replace("*% 2 }", "*% 2 } fn own(self) -> u64 { self.x }");
    let mut faults = Vec::new();
    // Every version differs from the old one in one thing, and the report has to name it.
    for (old, from, to, name) in [
        (old, "x *% 2", "x *% 3", "A.twice"),
        (old, "fn twice(x: u64) -> u64 { x *% 2 }", "", "A.twice"),
        (old, "fn gone(x: u64) -> u64 { x +% 1 }", "", "gone"),
        (old, "fn gone(", "fn renamed(", "gone"),
        (old, "{ x: u64 }", "{ x: i64 }", "struct A"),
        (&own, "self.x }", "7 }", "A.own"),
    ] {
        let new = old.replacen(from, to, 1);
        assert_ne!(new, old);
        let r = diff_verify_modules(old, &new).unwrap();
        let mut rows = r.functions.iter().filter(|f| f.fn_name == name);
        let named = rows.any(|f| f.status != DiffStatus::Equivalent);
        if r.all_equivalent || !named {
            faults.push(format!("{from} -> {to}: {r:?}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn diff_verify_reports_a_modifier_that_only_one_version_has() {
    let plain = "module m\nfn f(x: u64) -> u64 { x }\nfn g(x: u64) -> u64 { x }\n";
    let mut faults = Vec::new();
    for word in [
        "pub",
        "@server",
        "@client",
        "@edge",
        "@gpu",
        "@memo",
        "reactive",
        "@fast_math",
    ] {
        let marked = plain.replace("fn f", &format!("{word} fn f"));
        for (old, new, exit) in [
            (plain, &*marked, 2),
            (&marked, plain, 2),
            (&marked, &marked, 0),
        ] {
            let args = ["diff-verify", "new.ax", "--json"];
            let (status, out, err) = support::outcome(old, &[("new.ax", new)], &args);
            let report: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
            let name = format!("{word} fn f");
            let rows = report["functions"].as_array();
            let named = rows.is_some_and(|rows| rows.iter().any(|row| row["fn"] == *name));
            if status.code() != Some(exit) || named != (exit == 2) {
                faults.push(format!("{old}->\n{new}{status}\n{out}{err}"));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn a_comparison_without_a_common_function_or_with_swapped_methods_shows_nothing() {
    let one = "module m\nfn f(x: u64) -> u64 { x }";
    let methods = "module m
struct A { x: u64 }
trait Up { fn go(x: u64) -> u64; }
trait Down { fn go(x: u64) -> u64; }
impl Up for A { fn go(x: u64) -> u64 { x +% 1 } }
impl Down for A { fn go(x: u64) -> u64 { x -% 1 } }";
    let swapped = methods
        .replace("impl Up", "impl Other")
        .replace("impl Down", "impl Up")
        .replace("impl Other", "impl Down");
    let mut faults = Vec::new();
    for (old, new, equivalent) in [
        (one, one, true),
        ("module m", one, false),
        (methods, methods, true),
        (methods, &swapped, false),
    ] {
        let r = diff_verify_modules(old, new).unwrap();
        if r.all_equivalent != equivalent {
            faults.push(format!("{old}\n->\n{new}: {r:?}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn synthesis_rejects_absent_and_unchecked_proofs() {
    for source in [
        "module m",
        "module m\nfn identity(x: u64) -> u64 { x }",
        "module m\nfn identity(x: u64) -> u64 requires { x > 0 } { x }",
        "module m\nfn p(x: u64) -> u64 ensures |r| { r == x } { x }\nfn q(x: u64) -> u64 { x }",
    ] {
        let report = synth_from_spec(source).unwrap();
        assert!(!report.fully_proven, "{report:?}");
    }
    let report = synth_from_spec(
        "module m\nfn p(x: u64) -> u64 ensures |r| { r == x } { x }\nfn empty() -> u64 { ?synth }",
    )
    .unwrap();
    assert!(!report.fully_proven, "{report:?}");
    assert!(report.synthesized_source.contains("?synth"), "{report:?}");
    assert!(report.synthesized_fns.is_empty(), "{report:?}");
}

#[test]
fn superopt_distinguishes_source_proofs_from_benchmark_agreement() {
    use axiom::superopt::{render_superopt_human, render_superopt_json, superoptimize_source};
    for (body, expected) in [
        ("x +% 1", DiffStatus::Equivalent),
        (
            "let unused = 1; let mut r = 0; if x <= 5 && 5 - x > 2 { r = 1; } r",
            DiffStatus::Equivalent,
        ),
        (
            "let unused = 1; let mut r = 0; if x > 5 || 5 - x > 2 { r = 1; } r",
            DiffStatus::Equivalent,
        ),
        (
            "let mut i: u64 = 0; while i < x { i += 1; } i",
            DiffStatus::Unchecked,
        ),
    ] {
        let report =
            superoptimize_source(&format!("module m\nfn f(x: u64) -> u64 {{ {body} }}")).unwrap();
        let f = &report.functions[0];
        assert_eq!(f.source_status, expected);
        assert_eq!(f.z3_proven_equivalent, expected == DiffStatus::Equivalent);
        assert_eq!(f.optimized_source.is_empty(), !f.z3_proven_equivalent);
        assert_eq!(report.all_z3_proven, f.z3_proven_equivalent);
        assert!(f.candidates.iter().all(|c| !c.z3_proven_equivalent));
        let json: serde_json::Value = serde_json::from_str(&render_superopt_json(&report)).unwrap();
        assert_eq!(json["functions"][0]["winner_basis"], "measured");
        assert_eq!(json["functions"][0]["proof_scope"], "source");
        assert_eq!(json["functions"][0]["source_status"], expected.as_str());
        assert!(render_superopt_human(&report).contains("fastest measured"));
    }
}
