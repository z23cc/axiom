use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, RuntimeFault};

#[derive(serde::Deserialize)]
struct Case {
    name: String,
    source: String,
    valid: bool,
    replay: Option<String>,
}

#[test]
fn every_false_contract_has_a_concrete_distinguishing_input() {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../bench/syntax/contracts.json")).unwrap();
    assert_eq!(cases.len(), 64);
    for pair in cases.as_chunks::<2>().0 {
        assert!(pair[0].valid && !pair[1].valid);
        let call = pair[1].replay.as_ref().unwrap();
        for case in pair {
            let source = format!("{}\nfn replay() -> u64 {{ {call}; 1 }}", case.source);
            let report = axiom::acp::analyze_source(&source).unwrap();
            assert!(
                !report.tier0.has_errors(),
                "{source}: {:?}",
                report.tier0.diagnostics
            );
            let mut module = parse_module(&source).unwrap();
            // `v[i]` becomes a call here.
            specialize_module(&mut module);
            let result = Interpreter::new(&module, 0).call_fn("replay", &mut []);
            match result {
                Ok(axiom::runtime::Value::U64(1)) if case.valid => (),
                Err(RuntimeFault::EnsuresViolated(_)) if !case.valid => (),
                other => panic!("{}: {call}: {other:?}", case.name),
            }
        }
    }
}
