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

#[test]
fn expanded_inliner_handles_early_return_plain_struct_methods_and_while_predicates() {
    let src = r#"module inl_expand
type Port = u64 where self >= 1 && self <= 65535
struct Vec2 { x: u64, y: u64 }
fn is_small(n: u64) -> bool { n < 10 }
fn safe_next_port(p: Port) -> Port {
    if p < 65535 { return p + 1; }
    1
}
fn vec2_dot(a: Vec2, b: Vec2) -> u64 { a.x * b.x + a.y * b.y }
fn vec2_add(a: Vec2, b: Vec2) -> Vec2 { Vec2 { x: a.x + b.x, y: a.y + b.y } }
fn main() -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    let base = Vec2 { x: 2, y: 3 };
    while is_small(i) {
        let p = safe_next_port(65534 + (i % 2));
        let shifted = vec2_add(base, Vec2 { x: i, y: 1 });
        acc = acc + p + vec2_dot(shifted, base);
        i = i + 1;
    }
    acc
}
"#;
    let orig = parse_module(src).unwrap();
    let mut opt = orig.clone();
    let stats = optimize_module_ssa(&mut opt);
    assert!(
        stats.fns_inlined >= 4,
        "expected is_small, safe_next_port, vec2_add, and vec2_dot to inline, got {}",
        stats.fns_inlined
    );

    let mut i1 = crate::runtime::Interpreter::new(&orig, 0);
    let mut i2 = crate::runtime::Interpreter::new(&opt, 0);
    let expected = i1.call_fn("main", &mut []).unwrap();
    assert_eq!(i2.call_fn("main", &mut []).unwrap(), expected);

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = crate::codegen_x86_64::jit_run_native(&opt).unwrap();
        let crate::runtime::interpreter::Value::U64(v) = expected else {
            panic!("expected u64");
        };
        assert_eq!(res.value, crate::codegen_arm64::JitValue::U64(v));
    }
}
