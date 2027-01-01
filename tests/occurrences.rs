use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

const SWAP: &str = "fn f(take v: Vec<u64>, i: u64, j: u64, key: u64) -> Vec<u64>
    requires { i < v.len(), j < v.len() }
    ensures |r| { r.filter(|x| x == key).count() == old(v.filter(|x| x == key).count()) }
{
    let t = v[i];
    v[i] = v[j];
    v[j] = t;
    v
}";

const COUNT: &str = "fn f(v: Vec<u64>, key: u64) -> u64
    ensures |r| { r <= v.len() }
{ v.filter(|x| x == key).count() }";

fn status(function: &str) -> VerifyStatus {
    let report = analyze_source(&format!("pure module occurrences\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    // `pop` brings functions of the library.
    let is_it = |name: &str| function.starts_with(&format!("fn {name}("));
    let proof = (report.tier1.into_iter()).find(|proof| is_it(&proof.fn_name));
    proof.expect("a result for the function").status
}

#[test]
fn fixed_swap_preserves_a_literal_count() {
    let fixed = "fn f(take v: Vec<u64>) -> Vec<u64>
    requires { v.len() >= 2 }
    ensures |r| { r.filter(|x| x == 18446744073709551615).count() == old(v.filter(|x| x == 18446744073709551615).count()) }
{
    let t = v[0];
    v[0] = v[1];
    v[1] = t;
    v
}";
    assert_eq!(status(fixed), VerifyStatus::Proven);
}

#[test]
fn arbitrary_swaps_preserve_counts_even_when_indices_coincide() {
    assert_eq!(status(SWAP), VerifyStatus::Proven);
    let twice = "fn f(take v: Vec<u64>, i: u64, j: u64, k: u64, key: u64) -> Vec<u64>
    requires { i < v.len(), j < v.len(), k < v.len() }
    ensures |r| { r.filter(|x| x == key).count() == old(v.filter(|x| x == key).count()) }
{
    let t = v[i];
    v[i] = v[j];
    v[j] = t;
    let u = v[j];
    v[j] = v[k];
    v[k] = u;
    v
}";
    assert_eq!(status(twice), VerifyStatus::Proven);
}

#[test]
fn counts_are_bounded_and_zero_on_empty_vectors() {
    assert_eq!(status(COUNT), VerifyStatus::Proven);
    let empty = "fn f(v: Vec<u64>, key: u64) -> u64
    requires { v.len() == 0 }
    ensures |r| { r == 0 }
{ v.filter(|x| x == key).count() }";
    assert_eq!(status(empty), VerifyStatus::Proven);
    let impossible = COUNT.replace("r <= v.len()", "r > v.len()");
    assert_ne!(status(&impossible), VerifyStatus::Proven);
}

#[test]
fn copying_one_value_over_another_breaks_the_old_count() {
    let copy = SWAP.replace("v[i] = v[j];", "v[i] = t;");
    assert_ne!(status(&copy), VerifyStatus::Proven);
}

#[test]
fn unsupported_filters_do_not_inherit_the_equality_proof() {
    for predicate in ["x != key", "x > key", "x == key + 0", "x == x"] {
        let variant = SWAP.replace("x == key", predicate);
        assert_ne!(status(&variant), VerifyStatus::Proven, "{predicate}");
    }
}

#[test]
fn literal_counts_ignore_popped_slots_and_detect_lost_duplicates() {
    let f = "fn f() -> u64 ensures |r| { r == 2 } {
        let mut v = [7,0,7,7];
        v.pop();
        v.filter(|x| 7 == x).count()
    }";
    assert_eq!(status(f), VerifyStatus::Proven);
    let broken = f.replace("v.pop();", "v.pop(); v.set(0, 0);");
    assert_eq!(status(&broken), VerifyStatus::ProofFailed);
    let stale = f.replace("r == 2", "r == 3");
    assert_eq!(status(&stale), VerifyStatus::ProofFailed);
}

#[test]
fn unknown_counts_cannot_disappear_from_entry_conditions() {
    let source = "fn f(v: Vec<u64>, key: u64) -> u64
        requires { v.filter(|x| x == key).count() > v.len() }
        ensures |r| { r == 1 } { 1 }";
    assert_ne!(status(source), VerifyStatus::Proven);
}

#[test]
fn empty_prefix_is_only_a_refutation_search() {
    let strict = COUNT.replace("r <= v.len()", "r < v.len()");
    assert_eq!(status(&strict), VerifyStatus::ProofFailed);
    let nonempty = strict.replace("ensures", "requires { v.len() > 0 } ensures");
    assert_eq!(status(&nonempty), VerifyStatus::FallbackSim);
    // Satisfied on the empty vector, false on [key].
    assert_eq!(
        status(&COUNT.replace("r <= v.len()", "r == 0")),
        VerifyStatus::FallbackSim
    );

    let src = format!(
        "pure module occurrences\n{strict}\nfn replay() -> u64 {{ let mut v: Vec<u64> = []; v.push(1); v.clear(); f(v,0) }}"
    );
    let report = analyze_source(&src).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let module = axiom::parser::parse_module(&src).unwrap();
    assert!(matches!(
        axiom::runtime::Interpreter::new(&module, 0).call_fn("replay", &mut []),
        Err(axiom::runtime::RuntimeFault::EnsuresViolated(_))
    ));
}
