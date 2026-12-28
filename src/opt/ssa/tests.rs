use super::*;
use crate::parser::parse_module;

fn lower(source: &str) -> SsaFn {
    let module = parse_module(source).unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let ssa = build_ssa_fn(f, &collect_fn_sigs(&module)).unwrap();
    ssa.verify_ssa().unwrap();
    ssa
}

#[test]
fn branch_merge_returns_a_phi_with_one_value_per_predecessor() {
    let ssa = lower(
        "module branches
        fn choose(flag: bool) -> u64 {
            let mut x: u64 = 0;
            if flag { x = 1; } else { x = 2; }
            x
        }",
    );
    let join = ssa.blocks.iter().find(|bb| bb.preds.len() == 2).unwrap();
    let phi = join.phis.iter().find(|p| p.var_name == "x").unwrap();
    assert!(matches!(join.term, Terminator::Return(Some(id)) if id == phi.id));
    assert_eq!(phi.incoming.len(), 2);
    assert_ne!(phi.incoming[0].1, phi.incoming[1].1);
    for pred in &join.preds {
        assert!(phi.incoming.iter().any(|(id, _)| id == pred));
    }
}

#[test]
fn constant_folding_preserves_the_value_returned() {
    let mut ssa = lower("module fold fn answer() -> u64 { 6 * 7 }");
    ssa.run_pipeline();
    ssa.verify_ssa().unwrap();
    let entry = &ssa.blocks[ssa.entry];
    let Terminator::Return(Some(id)) = entry.term else {
        panic!("expected return")
    };
    let value = entry.insts.iter().find(|inst| inst.id == id).unwrap();
    assert!(matches!(value.op, SsaOp::ConstInt(42)));
}

#[test]
fn verifier_rejects_undefined_return_values() {
    let mut ssa = lower("module invalid fn answer() -> u64 { 42 }");
    ssa.blocks[ssa.entry].term = Terminator::Return(Some(ssa.next_val));
    assert!(ssa.verify_ssa().unwrap_err().contains("undefined"));
}
