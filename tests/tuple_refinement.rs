use axiom::ast::Module;
use axiom::fmt::{format_module, same_program};
use axiom::parser::parse_module;
use axiom::smt::{verify_module, VerifyStatus};

fn outcome(module: &Module) -> (VerifyStatus, Option<String>) {
    let proof = verify_module(module)
        .into_iter()
        .find(|v| v.fn_name == "main")
        .expect("missing SMT result for main");
    (proof.status, proof.counterexample.map(|c| c.fault))
}

#[test]
fn tuple_binding_preserves_u8_refinement_on_compound_assignment() {
    for (initial, expected) in [
        (255, VerifyStatus::ProofFailed),
        (254, VerifyStatus::Proven),
    ] {
        let direct = format!("module m\nfn main()->u64{{let mut x:u8={initial};x+=1;x}}\n");
        let baseline = outcome(&parse_module(&direct).unwrap());
        assert_eq!(baseline.0, expected, "{direct}");
        assert_eq!(
            baseline.1.is_some(),
            expected == VerifyStatus::ProofFailed,
            "{direct}"
        );

        let source =
            format!("module m\nfn main()->u64{{let (mut x,_):(u8,u64)=({initial},0);x+=1;x}}\n");
        let original = parse_module(&source).unwrap();
        assert_eq!(outcome(&original), baseline, "{source}");

        let printed = format_module(&original);
        let reparsed = parse_module(&printed).unwrap_or_else(|err| panic!("{printed}\n{err:?}"));
        assert!(same_program(&original, &reparsed), "{source}\n{printed}");
        assert_eq!(outcome(&reparsed), baseline, "{printed}");
    }
}
