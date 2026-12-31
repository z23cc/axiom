use axiom::{
    acp::analyze_source,
    parser::parse_module,
    runtime::{Interpreter, RuntimeFault, Value},
    smt::VerifyStatus,
};

#[derive(serde::Deserialize)]
struct Pair {
    body: String,
    claim: String,
    wrong: String,
    witness: [u64; 2],
}

fn check_pairs(data: &str, count: usize) {
    let rows: Vec<Pair> = serde_json::from_str(data).unwrap();
    assert_eq!(rows.len(), count);
    for row in rows {
        for (claim, valid) in [(&row.claim, true), (&row.wrong, false)] {
            let src = format!(
                "module m\nfn apply(x: u64, y: u64) -> u64 requires {{ x <= 15, y <= 15 }} ensures |r| {{ {claim} }} {{ {} }}",
                row.body
            );
            let report = analyze_source(&src).unwrap();
            assert!(
                !report.tier0.has_errors(),
                "{src}: {:?}",
                report.tier0.diagnostics
            );
            let [proof] = report.tier1.as_slice() else {
                panic!("{src}")
            };
            let module = parse_module(&src).unwrap();
            if valid {
                let mut vm = Interpreter::new(&module, 0);
                let mut run = |x, y| vm.call_fn("apply", &mut [Value::U64(x), Value::U64(y)]);
                assert_eq!(proof.status, VerifyStatus::Proven, "{src}: {proof:?}");
                assert!(proof.obligations_checked > 0);
                assert_eq!(proof.obligations_proven, proof.obligations_checked);
                for x in 0..16 {
                    for y in 0..16 {
                        assert!(matches!(run(x, y), Ok(Value::U64(_))), "{src}: {x},{y}");
                    }
                }
            } else {
                assert_eq!(proof.status, VerifyStatus::ProofFailed, "{src}: {proof:?}");
                assert_eq!(
                    proof.counterexample.as_ref().unwrap().fault,
                    "postcondition_violated"
                );
                let model = &proof.counterexample.as_ref().unwrap().values;
                let solver = [
                    model["x"].parse::<u64>().unwrap(),
                    model["y"].parse::<u64>().unwrap(),
                ];
                for [x, y] in [row.witness, solver] {
                    assert!(x <= 15 && y <= 15, "{src}: {x},{y}");
                    let result = Interpreter::new(&module, 0)
                        .call_fn("apply", &mut [Value::U64(x), Value::U64(y)]);
                    assert!(
                        matches!(result, Err(RuntimeFault::EnsuresViolated(_))),
                        "{src}: {x},{y}: {result:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn captured_words() {
    check_pairs(include_str!("../bench/syntax/captures.json"), 32);
}
#[test]
fn symbolic_range_guards() {
    check_pairs(include_str!("../bench/syntax/guards.json"), 32);
}

#[test]
fn long_continues() {
    check_pairs(include_str!("../bench/syntax/long_continues.json"), 96);
}
