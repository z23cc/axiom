use crate::support::changed;
use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

fn check(function: &str, expected: VerifyStatus) {
    let report = analyze_source(&format!("pure module push_counts\n{function}")).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let is_it = |name: &str| function.starts_with(&format!("fn {name}("));
    let proof = (report.tier1.iter())
        .find(|proof| is_it(&proof.fn_name))
        .expect("a result for the function");
    assert_eq!(proof.status, expected, "{function}\n{proof:?}");
}

#[test]
fn an_arbitrary_key_appears_once_in_the_initialized_prefix() {
    let build = "fn build(v: Vec<u64>, key: u64) -> Vec<u64>
        ensures |r| { r.len() == v.len(),
            r.filter(|x| x == key).count() == (if key < v.len() { 1 } else { 0 }) }
    {
        let mut ids: Vec<u64> = [];
        let mut next: u64 = 0;
        while next < v.len()
            invariant { next <= v.len(), ids.len() == next,
                ids.filter(|x| x == key).count() == (if key < next { 1 } else { 0 }) }
            decreases { v.len() - next }
        {
            ids.push(next);
            next += 1;
        }
        ids
    }";
    check(build, VerifyStatus::Proven);
    check(
        &build.replace("ids.push(next)", "ids.push(0)"),
        VerifyStatus::FallbackSim,
    );
}

#[test]
fn append_reuses_the_old_count_across_shortened_lengths() {
    // Enough pushes for Symbols::short to name the length expression.
    let pushes = "v.push(key);\n".repeat(36);
    let append = format!(
        "fn append(take v: Vec<u64>, key: u64) -> Vec<u64>
            requires {{ v.len() <= 100 }}
            ensures |r| {{ r.filter(|x| x == key).count() ==
                old(v.filter(|x| x == key).count()) + 36 }}
        {{ {pushes} v }}"
    );
    check(&append, VerifyStatus::Proven);
}

#[test]
fn overwriting_the_appended_slot_counts_only_its_last_value() {
    let append = "fn append(take v: Vec<u64>, key: u64) -> Vec<u64>
        requires { v.len() <= 100 }
        ensures |r| { r.filter(|x| x == key).count() ==
            old(v.filter(|x| x == key).count()) + 1 }
    {
        let n = v.len();
        v.push(0);
        v[n] = key;
        v
    }";
    check(append, VerifyStatus::Proven);
    let broken = changed(append, "v[n] = key;", "");
    let source = format!("pure module push_counts\n{broken}");
    let report = analyze_source(&source).unwrap();
    assert!(!report.tier0.has_errors());
    let proof = &report.tier1[0];
    assert_eq!(proof.status, VerifyStatus::ProofFailed);
    let witness = proof.counterexample.as_ref().unwrap();
    assert_eq!(witness.fault, "postcondition_violated");
    assert_eq!(witness.values["v.len"], "0");
    let key = witness.values["key"].parse::<u64>().unwrap();
    assert_ne!(key, 0);
    let replay = format!(
        "{source}\nfn replay() -> u64 {{ let mut v: Vec<u64> = Vec.new(); append(take v, {key}); 0 }}"
    );
    let module = axiom::parser::parse_module(&replay).unwrap();
    assert!(matches!(
        axiom::runtime::Interpreter::new(&module, 0).call_fn("replay", &mut []),
        Err(axiom::runtime::RuntimeFault::EnsuresViolated(_))
    ));
    check(
        &changed(append, "v[n] =", "v[n + 1] ="),
        VerifyStatus::ProofFailed,
    );
}

#[test]
fn empty_and_popped_slots_do_not_contribute() {
    let clear = "fn count(take v: Vec<u64>) -> u64
        ensures |r| { r == 1 }
    {
        v.clear();
        v.push(0);
        v.filter(|x| x == 0).count()
    }";
    check(clear, VerifyStatus::Proven);
    let count = "fn count() -> u64
        ensures |r| { r == 1 }
    {
        let mut v: Vec<u64> = [];
        v.push(0);
        v.push(0);
        v.pop();
        v.filter(|x| x == 0).count()
    }";
    check(count, VerifyStatus::Proven);
    check(
        &count.replace("r == 1", "r == 2"),
        VerifyStatus::ProofFailed,
    );
}
