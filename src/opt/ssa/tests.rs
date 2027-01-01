use super::*;
use crate::stdlib::parse_linked as parse_module;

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
fn i64_return_preserves_unsigned_if_shift() {
    let module = parse_module(
        "module m fn f() -> i64 ensures |r| { r == 1 } {
            (if false { 0 } else { 18446744073709551615 }) >> 63
        }",
    )
    .unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let mut ssa = SsaLowering::new(&module).promoted(f).unwrap();
    let join = ssa.blocks.iter().find(|bb| !bb.phis.is_empty()).unwrap();
    let phi = &join.phis[0];
    assert_eq!(phi.ty, SsaType::U64);
    assert!(join.insts.iter().any(|i| i.ty == SsaType::U64
        && matches!(i.op, SsaOp::BinOp { op: BinOp::Shr, lhs, .. } if lhs == phi.id)));

    ssa.run_pipeline();
    ssa.verify_ssa().unwrap();
    let result = ssa.blocks.iter().find_map(|bb| match bb.term {
        Terminator::Return(id) => id,
        _ => None,
    });
    assert!(instructions(&ssa).any(|i| Some(i.id) == result && matches!(i.op, SsaOp::ConstInt(1))));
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
type Port = u64 where self >= 1 && self <= 65535;
struct Vec2 { x: u64, y: u64 }
fn is_small(n: u64) -> bool { n < 10 }
fn safe_next_port(p: Port) -> Port {
    if p < 65535 { return p + 1; }
    1
}
fn vec2_dot(a: Vec2, b: Vec2) -> u64 { a.x * b.x + a.y * b.y }
fn vec2_add(a: Vec2, b: Vec2) -> Vec2 { new Vec2 { x: a.x + b.x, y: a.y + b.y } }
fn main() -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    let base = new Vec2 { x: 2, y: 3 };
    while is_small(i) {
        let p = safe_next_port(65534 + (i % 2));
        let shifted = vec2_add(base, new Vec2 { x: i, y: 1 });
        acc = acc + p + vec2_dot(shifted, base);
        i += 1;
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

fn optimized(source: &str) -> SsaFn {
    let mut ssa = lower(source);
    ssa.run_pipeline();
    ssa.verify_ssa().unwrap();
    ssa
}

fn instructions(f: &SsaFn) -> impl Iterator<Item = &SsaInst> {
    f.blocks.iter().flat_map(|bb| &bb.insts)
}

#[test]
fn reentered_fill_requires_a_clear_on_every_entry_for_direct_stores() {
    for (reset, direct) in [
        ("", false),
        ("if r == 0 { v.clear(); }", false),
        ("v.clear();", true),
    ] {
        let module = parse_module(&format!(
            "module reenter
            fn fill() -> u64 {{
                let mut v = Vec.with_capacity(64);
                let mut total = 0;
                for r in 0..4 {{
                    {reset}
                    for i in 0..64 {{ v.push(i +% r); }}
                    total +%= v.wrapping_sum();
                }}
                total
            }}"
        ))
        .unwrap();
        let Item::Fn(f) = &module.items[0] else {
            panic!("expected function")
        };
        let (ssa, _) = SsaLowering::new(&module).lower_full(f, &mut 0).unwrap();
        ssa.verify_ssa().unwrap();
        let has_method = |name: &str| {
            instructions(&ssa)
                .any(|i| matches!(&i.op, SsaOp::MethodCall { method, .. } if method == name))
        };
        let stored = instructions(&ssa).any(|i| {
            matches!(
                i.op,
                SsaOp::VecSet {
                    unchecked: true,
                    ..
                }
            )
        });
        assert_eq!(stored, direct, "{reset:?}\n{}", ssa.dump());
        assert_eq!(has_method("__set_len"), direct, "{}", ssa.dump());
        assert_eq!(has_method("push"), !direct, "{}", ssa.dump());
    }
}

fn lower_first(source: &str) -> SsaFn {
    let mut module = parse_module(source).unwrap();
    crate::mono::specialize_module(&mut module);
    crate::opt::drop_pass::insert_deterministic_drops(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let (ssa, _) = SsaLowering::new(&module).lower_full(f, &mut 0).unwrap();
    ssa.verify_ssa().unwrap();
    ssa
}

#[test]
fn fuse_vec_sum_accumulates_the_stored_value_from_zero_on_each_fill() {
    fn effects(f: &SsaFn) -> Vec<(BlockId, String, Vec<ValueId>)> {
        let mut ops = Vec::new();
        for b in &f.blocks {
            for i in &b.insts {
                let name = match &i.op {
                    SsaOp::RuntimeCall { callee, .. } if callee != "axiom_vec_sum" => {
                        callee.as_str()
                    }
                    SsaOp::BinOp { op: BinOp::Div, .. } => "division",
                    _ => continue,
                };
                ops.push((b.id, name.to_owned(), i.op.operands()));
            }
        }
        ops
    }

    let reused = "module reused
        fn fill(n: u64, d: u64) -> u64 {
            let mut v = Vec.with_capacity(n);
            let mut total = 0;
            for r in 0..4 {
                v.clear();
                for i in 0..n { v.push((i +% r) / (i -% d)); }
                total +%= v.wrapping_sum();
            }
            total
        }";
    for source in [
        include_str!("../../../bench/performance/mod_fill.ax"),
        reused,
    ] {
        let mut ssa = lower_first(source);
        let (index, element) = instructions(&ssa)
            .find_map(|i| match i.op {
                SsaOp::VecSet {
                    idx,
                    val,
                    unchecked: true,
                    ..
                } => Some((idx, val)),
                _ => None,
            })
            .expect("expected a capacity-proven fill");
        let header = ssa
            .blocks
            .iter()
            .find(|b| b.phis.iter().any(|p| p.id == index))
            .unwrap()
            .id;
        let before = effects(&ssa);
        let has = |name: &str| before.iter().any(|(_, op, _)| op == name);
        assert!(has("axiom_vec_with_capacity") && has("axiom_vec_drop"));
        if source == reused {
            assert!(has("axiom_vec_clear") && has("division"));
        }
        assert_eq!(ssa.fuse_vec_sum(), 1, "{}", ssa.dump());
        ssa.verify_ssa().unwrap();
        assert_eq!(ssa.fuse_vec_sum(), 0);
        assert_eq!(effects(&ssa), before);
        assert!(
            !instructions(&ssa).any(|i| match &i.op {
                SsaOp::VecSet { .. } => true,
                SsaOp::MethodCall { method, .. } => method == "__set_len",
                SsaOp::RuntimeCall { callee, .. } => callee == "axiom_vec_sum",
                _ => false,
            }),
            "{}",
            ssa.dump()
        );

        // Follow the live recurrence even if the old sum result became a copy.
        ssa.run_copy_prop_and_dce();
        ssa.verify_ssa().unwrap();
        let acc = ssa.blocks[header]
            .phis
            .iter()
            .find(|p| p.id != index)
            .unwrap();
        assert_eq!(acc.ty, SsaType::U64);
        assert_eq!(acc.incoming.len(), 2);
        for &(pred, value) in &acc.incoming {
            let def = instructions(&ssa).find(|i| i.id == value).unwrap();
            if ssa.dominates(header, pred) {
                assert!(
                    matches!(def.op, SsaOp::BinOp { op: BinOp::WrapAdd, lhs, rhs }
                    if (lhs, rhs) == (acc.id, element) || (rhs, lhs) == (acc.id, element))
                );
            } else {
                assert!(matches!(def.op, SsaOp::ConstInt(0)));
            }
        }
        let Terminator::Branch { else_bb, .. } = ssa.blocks[header].term else {
            panic!("missing fill exit")
        };
        assert!(ssa.blocks[else_bb].insts.iter().any(|i| matches!(i.op,
            SsaOp::BinOp { op: BinOp::WrapAdd, lhs, rhs } if lhs == acc.id || rhs == acc.id)));
    }
}

#[test]
fn fuse_vec_sum_runs_in_direct_codegen() {
    let mut module = parse_module(
        "module direct
        fn fill() -> u64 {
            let mut v = Vec.with_capacity(64);
            for i in 0..64 { v.push(18446744073709551615 -% i); }
            v.wrapping_sum()
        }",
    )
    .unwrap();
    crate::opt::drop_pass::insert_deterministic_drops(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let ssa = SsaLowering::new(&module).for_codegen(f).unwrap();
    ssa.verify_ssa().unwrap();
    let calls: Vec<_> = instructions(&ssa)
        .filter_map(|i| match &i.op {
            SsaOp::MethodCall {
                receiver_name,
                method,
                ..
            } => Some((receiver_name.as_str(), method.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        [("Vec", "with_capacity"), ("v", "__drop")],
        "{}",
        ssa.dump()
    );
    assert!(!instructions(&ssa).any(|i| matches!(i.op, SsaOp::VecSet { .. })));
}

#[test]
fn fuse_vec_sum_rejects_unproven_fills_and_other_vector_uses() {
    for (capacity, push, tail) in [
        (7, "v.push(i);", "v.wrapping_sum()"),
        (8, "if i != 3 { v.push(i); }", "v.wrapping_sum()"),
        (8, "v.push(i);", "v.set(0, 42); v.wrapping_sum()"),
        (8, "v.push(i);", "v.wrapping_sum() +% v[0]"),
        (8, "v.push(i);", "v.wrapping_sum() +% v.len()"),
        (8, "v.push(i);", "v.wrapping_sum() +% v.wrapping_sum()"),
        (
            8,
            "v.push(i);",
            "let s = v.wrapping_sum(); let alias = v; s +% observe(alias)",
        ),
    ] {
        let mut ssa = lower_first(&format!(
            "module rejected
            fn fill() -> u64 {{
                let mut v = Vec.with_capacity({capacity});
                for i in 0..8 {{ {push} }}
                {tail}
            }}
            fn observe(x: Vec<u64>) -> u64 {{ x[0] }}"
        ));
        let before = ssa.dump();
        assert_eq!(ssa.fuse_vec_sum(), 0, "{before}");
        ssa.verify_ssa().unwrap();
        assert_eq!(ssa.dump(), before);
    }
}

#[test]
fn gvn_shares_permutations_without_materializing_another_tree() {
    for ty in ["i64", "u64"] {
        for op in ["+%", "*%", "|", "&", "^"] {
            let src = format!(
                "module assoc
                 fn f(x: {ty}, y: {ty}, z: {ty}) -> {ty} {{
                     let a = (x {op} y) {op} z;
                     let b = y {op} (z {op} x);
                     a ^ b
                 }}"
            );
            let f = optimized(&src);
            let Terminator::Return(Some(v)) = f.blocks[f.entry].term else {
                panic!()
            };
            let inst = instructions(&f).find(|i| i.id == v).unwrap();
            assert!(matches!(inst.op, SsaOp::ConstInt(0)), "{src}: {}", f.dump());
            assert_eq!(inst.ty, f.ret_ty);
            assert!(!instructions(&f).any(|i| matches!(i.op, SsaOp::BinOp { .. })));
        }
    }
}

#[test]
fn gvn_uses_the_original_definition_for_inverse_and_absorption_laws() {
    for expr in [
        "(x +% y) -% y",
        "(y +% x) -% y",
        "y +% (x -% y)",
        "(y ^ x) ^ y",
        "(y | x) & x",
        "x | (x & y)",
        "(x | 0) << 64",
        "(x / 1) ^ (y % 1)",
    ] {
        let src = format!("module inverse fn f(x: u64, y: u64) -> u64 {{ {expr} }}");
        let module = parse_module(&src).unwrap();
        let Item::Fn(f) = &module.items[0] else {
            panic!()
        };
        let (mut full, _) = SsaLowering::new(&module).lower_full(f, &mut 0).unwrap();
        full.run_full_ssa_pipeline();
        for ssa in [optimized(&src), full] {
            ssa.verify_ssa().unwrap();
            assert!(
                matches!(ssa.blocks[ssa.entry].term,
                Terminator::Return(Some(v)) if v == ssa.params[0].2),
                "{src}: {}",
                ssa.dump()
            );
        }
    }
}

#[test]
fn gvn_never_reassociates_checked_arithmetic_or_floats() {
    for (ty, op) in [("u64", "*"), ("i64", "+"), ("f64", "+")] {
        let f = optimized(&format!(
            "module sensitive fn f(x: {ty}, y: {ty}, z: {ty}) -> {ty} {{
                let a = (x {op} y) {op} z;
                let b = y {op} (z {op} x);
                a - b
            }}"
        ));
        assert_eq!(
            instructions(&f)
                .filter(|i| matches!(i.op, SsaOp::BinOp { .. }))
                .count(),
            5,
            "{}",
            f.dump()
        );
    }
    let f = optimized("module floats fn f(x: f64, y: f64) -> f64 { (x+y) - (y+x) }");
    assert_eq!(
        instructions(&f)
            .filter(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Add, .. }))
            .count(),
        2
    );
}

#[test]
fn gvn_respects_branch_scopes_vector_mutations_and_traps() {
    let f = optimized(
        "module scope
        fn f(q: bool, x: u64, y: u64, z: u64) -> u64 {
            let mut r = 0;
            if q { r = (x +% y) +% z; } else { r = x +% (z +% y); }
            r
        }",
    );
    assert_eq!(
        instructions(&f)
            .filter(|i| matches!(i.op, SsaOp::BinOp { .. }))
            .count(),
        4
    );
    let f = optimized(
        "module mutable
        fn f() -> u64 {
            let mut v = Vec.new();
            let before = v.len();
            v.push(5);
            before ^ v.len()
        }",
    );
    assert_eq!(
        instructions(&f)
            .filter(|i| matches!(i.op, SsaOp::VecLen { .. }))
            .count(),
        2
    );
    let f = optimized(
        "module traps
        fn f(x: u64, v: Vec<u64>) -> u64 {
            let a = (x + 1) & 0;
            let b = (1 / x) & 0;
            let c = v[10] & 0;
            let d = may_fail(x) & 0;
            a +% b +% c +% d
        }
        fn may_fail(x: u64) -> u64 { 1 / x }",
    );
    assert!(instructions(&f).any(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Add, .. })));
    assert!(instructions(&f).any(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Div, .. })));
    assert!(instructions(&f).any(|i| matches!(
        i.op,
        SsaOp::VecGet {
            unchecked: false,
            ..
        }
    )));
    assert!(instructions(&f).any(|i| matches!(i.op, SsaOp::Call { pure: false, .. })));
}

#[test]
fn gvn_reconstructed_code_preserves_results_and_first_faults() {
    use crate::runtime::{Interpreter, Value};
    let module = parse_module(
        "module gvn
        fn wrapped(x: u64, y: u64, z: u64) -> u64 {
            let a = (x +% y) +% z;
            let b = y +% (z +% x);
            (a ^ b) +% ((x +% y) -% y) +% (y | (z & y))
        }
        fn checked(x: u64, y: u64, z: u64) -> u64 {
            let a = (x * y) * z;
            let b = x * (y * z);
            (a ^ b) | ((x - y) & 0) | ((1 / z) & 0)
        }",
    )
    .unwrap();
    let mut output = module.clone();
    assert_eq!(optimize_module_ssa(&mut output).functions_rewritten, 2);
    let mut before = Interpreter::new(&module, 0);
    let mut after = Interpreter::new(&output, 0);
    let values = [0, 1, 2, 1 << 63, u64::MAX];
    for name in ["wrapped", "checked"] {
        for x in values {
            for y in values {
                for z in values {
                    let args = [x, y, z].map(Value::U64);
                    let old = before
                        .call_fn(name, &mut args.clone())
                        .map_err(|e| std::mem::discriminant(&e));
                    let new = after
                        .call_fn(name, &mut args.clone())
                        .map_err(|e| std::mem::discriminant(&e));
                    assert_eq!(old, new, "{name}({x}, {y}, {z})");
                }
            }
        }
    }
}

#[test]
fn dce_drops_only_finite_trap_free_call_chains() {
    let f = optimized(
        "module purity
        fn f(x: u64) -> u64 {
            let a = safe(x);
            let b = risky(x);
            let c = cycle(x);
            let d = loop_forever(x);
            let e = guarded(x);
            let g = update(x);
            7
        }
        fn safe(x: u64) -> u64 { wrap(x) ^ wrap(x) }
        fn wrap(x: u64) -> u64 { x +% 1 }
        fn risky(x: u64) -> u64 { checked(x) }
        fn checked(x: u64) -> u64 { x + 1 }
        fn cycle(x: u64) -> u64 { cycle(x) }
        fn loop_forever(x: u64) -> u64 { while true {} x }
        fn guarded(x: u64) -> u64 requires { x > 0 } { x }
        fn update(x: u64) -> u64 { let mut a = x; a += 1; a }",
    );
    let kept: Vec<_> = instructions(&f)
        .filter_map(|i| match &i.op {
            SsaOp::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kept,
        ["risky", "cycle", "loop_forever", "guarded", "update"]
    );
}

#[test]
fn gvn_only_shares_total_unsigned_constant_divisions() {
    for (divisor, expected) in [("3", 1), ("0", 2), ("y", 2)] {
        let mut ssa = lower(&format!(
            "module divisions fn f(x: u64, y: u64) -> u64 {{
                (x / {divisor}) +% (x / {divisor})
            }}"
        ));
        ssa.run_gvn();
        ssa.verify_ssa().unwrap();
        assert_eq!(
            instructions(&ssa)
                .filter(|i| matches!(i.op, SsaOp::BinOp { op: BinOp::Div, .. }))
                .count(),
            expected,
            "{divisor}"
        );
    }
}

fn reduction_module(source: &str) -> Module {
    let mut module = parse_module(&format!("module m\n{source}")).unwrap();
    crate::mono::specialize_module(&mut module);
    module
}

fn lower_reductions(source: &str) -> (Option<SsaFn>, SsaFn) {
    let module = reduction_module(source);
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let lowering = SsaLowering::new(&module);
    let direct = lowering.for_codegen(f);
    let full = lowering.lower_full(f, &mut 0).unwrap().0;
    (direct, full)
}

fn check_reductions(source: &str, check: impl Fn(&[AffineReduction], &str)) {
    let (direct, full) = lower_reductions(source);
    for (path, ssa) in [("direct", direct.unwrap()), ("full", full)] {
        let hits: Vec<_> = ssa.affine_reductions().into_values().collect();
        check(&hits, &format!("{path}: {source}"));
    }
}

#[test]
fn affine_kernels_keep_the_right_lanes_and_scale_the_offset() {
    use LaneTest::*;
    use affine::LaneFilter;
    let filter = |bits, test, with, keeps_passing| {
        Some(LaneFilter {
            bits,
            test,
            with,
            keeps_passing,
        })
    };
    for (body, a, b, keeps, lanes) in [
        (
            "v.filter(|x| 8 < x).map(|x| (x +% 3) *% 5).fold(7, |a, y| a +% y)",
            5,
            15,
            Some(true),
            filter(None, Gt, 8, true),
        ),
        (
            "v.filter(|x| x % 2 == 0).map(|x| (x << 2) +% 5).fold(7, |a, y| a +% y)",
            4,
            5,
            Some(true),
            filter(None, Bits, 1, false),
        ),
        (
            "v.filter(|x| (x & 7) == 3).fold(7, |a, y| a +% y)",
            1,
            0,
            Some(true),
            filter(Some(7), Eq, 3, true),
        ),
        (
            "v.filter(|x| x < 20).map(|x| x * 3 + 1).fold(7, |a, y| a +% y)",
            3,
            1,
            Some(true),
            filter(None, Ge, 20, false),
        ),
        (
            "let mut acc = 7;
             for i in 0..v.len() {
                 let x = v[i];
                 if x < 8 {} else { acc = acc +% (x *% 5 +% 2); }
             }
             acc",
            5,
            2,
            Some(false),
            filter(None, Ge, 8, true),
        ),
        ("v.map(|x| x *% 5).fold(7, |a, y| a +% y)", 5, 0, None, None),
    ] {
        let source = format!("fn f(v: Vec<u64>) -> u64 {{ {body} }}");
        check_reductions(&source, |hits, case| {
            let [r] = hits else {
                panic!("{case}: {hits:?}")
            };
            let map = Affine { a, b };
            assert_eq!(r.map, map, "{case}");
            assert_eq!(r.guard.map(|g| g.keeps), keeps, "{case}");
            assert_eq!(
                r.kernel,
                Some(AffineKernel { filter: lanes, map }),
                "{case}"
            );
        });
    }
}

#[test]
fn an_affine_sum_can_have_a_filter_the_lanes_cannot_compute() {
    let no_kernel = |hits: &[AffineReduction], case: &str| {
        let [r] = hits else {
            panic!("{case}: {hits:?}")
        };
        assert_eq!(r.map, Affine { a: 3, b: 1 }, "{case}");
        assert_eq!(r.guard.map(|g| g.keeps), Some(true), "{case}");
        assert_eq!(r.kernel, None, "{case}");
    };
    let source = |guard| {
        format!(
            "fn f(v: Vec<u64>, k: u64) -> u64 {{
            v.filter(|x| {guard}).map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)
        }}"
        )
    };
    for guard in ["x % 3 == 0", "x < k"] {
        check_reductions(&source(guard), no_kernel);
    }
    // Comparing an unsigned vector element with a negative literal needs full SSA.
    let (_, full) = lower_reductions(&source("x < -1"));
    let hits: Vec<_> = full.affine_reductions().into_values().collect();
    no_kernel(&hits, "x < -1");
}

#[test]
fn affine_reductions_require_safe_integer_sums_and_independent_elements() {
    let none = |hits: &[AffineReduction], case: &str| assert!(hits.is_empty(), "{case}: {hits:?}");
    for source in [
        "fn f(v: Vec<u64>) -> u64 { v.map(|x| x * 5).fold(7, |a, y| a +% y) }",
        "fn f(v: Vec<u64>) -> u64 { v.fold(7, |a, y| a + y) }",
        "fn f(v: Vec<u64>) -> u64 { v.fold(7, |a, y| a ^ y) }",
        "fn f(v: Vec<u64>) -> f64 { v.fold(1.0, |a, y| a + 0.5) }",
        "fn f(v: Vec<u64>) -> u64 { v.map(|x| x *% x).fold(7, |a, y| a +% y) }",
    ] {
        check_reductions(source, none);
    }
    for body in [
        "acc = acc +% (x +% i);",
        "if acc < x { acc = acc +% x; }",
        "if acc +% x < 100 { acc = acc +% x; }",
        "let y = acc + x; acc = acc +% x;",
        "acc = acc +% x; n = n -% 1;",
    ] {
        let source = format!(
            "fn f(v: Vec<u64>) -> u64 {{
                let mut n = v.len();
                let mut acc = 7;
                let mut i = 0;
                while i < n {{ let x = v[i]; {body} i = i + 1; }}
                acc
            }}"
        );
        check_reductions(&source, none);
    }
}

fn llvm_reductions(body: &str) -> [SsaFn; 2] {
    let module = reduction_module(&format!("fn sum(v: Vec<u64>) -> u64 {{ {body} }}"));
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let lowering = SsaLowering::new(&module);
    let mut direct = lowering.promoted_optimized(f).unwrap();
    direct.if_convert_diamonds();
    direct.run_copy_prop_and_dce();
    direct.merge_linear_blocks();
    [direct, lowering.lower_full(f, &mut 0).unwrap().0]
}

#[test]
fn hoisting_counts_only_filtered_offsets_and_wraps_the_new_sums() {
    for (body, phis) in [
        (
            "v.filter(|x| x < 20).map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)",
            3,
        ),
        (
            "v.filter(|x| x < 20).map(|x| x * 3 + 1).fold(7, |a, y| a +% y)",
            3,
        ),
        (
            "v.filter(|x| x < 20).map(|x| x *% 5).fold(7, |a, y| a +% y)",
            2,
        ),
        ("v.map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y)", 2),
    ] {
        for mut ssa in llvm_reductions(body) {
            let reductions = ssa.affine_reductions();
            assert_eq!(reductions.len(), 1, "{body}");
            let r = reductions.values().next().unwrap();
            let first_new = ssa.next_val;
            ssa.hoist_affine_maps();
            ssa.verify_ssa().unwrap();

            assert_eq!(ssa.blocks[r.header].phis.len(), phis, "{body}");
            assert!(
                !ssa.blocks[r.body].insts.iter().any(|i| matches!(
                    i.op,
                    SsaOp::BinOp {
                        op: BinOp::Mul | BinOp::WrapMul,
                        ..
                    }
                )),
                "{body}"
            );
            let mut adds = 0;
            let mut products = 0;
            for inst in instructions(&ssa).filter(|i| i.id >= first_new) {
                let SsaOp::BinOp { op, .. } = inst.op else {
                    continue;
                };
                match op {
                    BinOp::WrapAdd => adds += 1,
                    BinOp::WrapMul => products += 1,
                    BinOp::WrapSub if r.guard.is_none() => {}
                    _ => panic!("{body}: unexpected {op:?}"),
                }
            }
            // One product for the elements and, if needed, one for the offset.
            let terms = 1 + usize::from(r.map.b != 0);
            assert_eq!(products, terms, "{body}");
            assert_eq!(adds, phis - 1 + terms, "{body}");
        }
    }
}

#[test]
fn hoisting_leaves_cheap_maps_and_possible_faults_alone() {
    for chain in [
        "filter(|x| x > 8)",
        "filter(|x| x > 8).map(|x| x +% 5)",
        "filter(|x| x > 8).map(|x| 1 -% x)",
        "map(|x| x)",
        "map(|x| x * 3 + 1)",
    ] {
        let body = format!("v.{chain}.fold(7, |a, y| a +% y)");
        for mut ssa in llvm_reductions(&body) {
            let before = ssa.dump();
            ssa.hoist_affine_maps();
            ssa.verify_ssa().unwrap();
            assert_eq!(ssa.dump(), before, "{body}");
        }
    }
}

#[test]
fn hoisting_rewrites_both_sums_when_one_seeds_the_next() {
    let body = "let first = v.filter(|x| x > 8).map(|x| x *% 3 +% 1).fold(7, |a, y| a +% y);
                v.filter(|x| x < 12).map(|x| x *% 5 +% 2).fold(first, |a, y| a +% y)";
    for mut ssa in llvm_reductions(body) {
        let reductions = ssa.affine_reductions();
        assert_eq!(reductions.len(), 2);
        ssa.hoist_affine_maps();
        ssa.verify_ssa().unwrap();
        for r in reductions.values() {
            assert_eq!(ssa.blocks[r.header].phis.len(), 3);
        }
    }
}

#[test]
fn a_key_is_looked_up_again_only_after_a_change() {
    for (body, lookups, sets) in [
        ("m.get_or(k, 5)", 1, 1),
        ("m[k]", 1, 1),
        ("if m.has(k) { m[k] } else { 0 }", 1, 1),
        (
            "let a = m.get_or(k, 5); let b = m.get_or(k, 6); a +% b",
            1,
            1,
        ),
        ("if m.has(k) { m.remove(k); } m.get_or(k, 0)", 2, 1),
        ("let a = m.get_or(k, 5); m[k +% 1] = 2; a +% m[k]", 2, 2),
        ("let a = m[k] / n; (a % n) +% m[k]", 1, 1),
        ("m[k] += n; m[k] /= n; m[k]", 1, 1),
        ("let a = m.get_or(k, 5); m[k] = a +% 1; a", 1, 2),
        ("let a = m[k]; m.remove(k); m[k] = a; a", 1, 2),
        ("m.get_or(k, 0) +% m.get_or(k +% 1, 0)", 2, 1),
    ] {
        for key in ["u64", "str"] {
            let body = if key == "str" {
                body.replace("k +% 1", "\"b\"")
            } else {
                body.to_owned()
            };
            let source = format!(
                "module m fn f(n: u64, k: {key}) -> u64 {{ let mut m = Map<{key}, u64>.new(); m[k] = n; {body} }}"
            );
            let mut ssa = lower_first(&source);
            ssa.run_full_ssa_pipeline();
            ssa.verify_ssa().unwrap();
            let calls = |name: &str| {
                instructions(&ssa)
                    .filter(|i| matches!(&i.op, SsaOp::RuntimeCall { callee, .. } if callee.ends_with(name)))
                    .count()
            };
            let found = (calls("map_at"), calls("map_set"));
            assert_eq!(found, (lookups, sets), "{source}\n{}", ssa.dump());
        }
    }
}

#[test]
fn the_direct_backends_lower_small_functions_on_enums_in_place() {
    for (main, calls) in [
        ("find(n, 1).unwrap_or(n)", 0),
        ("match find(n, 1) { Some(x) => x, None => 7 }", 0),
        (
            "let mut t = 0; for i in 0..n { t +%= find(i, n).unwrap_or(t); } t",
            0,
        ),
        ("plain(n)", 1),
        ("down(n).unwrap_or(1)", 1),
    ] {
        let source = format!(
            "module m fn main(n: u64) -> u64 {{ {main} }}
             fn find(a: u64, b: u64) -> Option<u64> {{ if a < b {{ return None; }} if a == 5 {{ return None; }} Some(a -% b) }}
             fn plain(n: u64) -> u64 {{ let mut i = n; while i > 9 {{ i /= 2; }} i }}
             fn down(n: u64) -> Option<u64> {{ if n == 0 {{ None }} else {{ down(n - 1) }} }}"
        );
        let mut module = parse_module(&source).unwrap();
        crate::mono::specialize_module(&mut module);
        let main = module.items.iter().find_map(|item| match item {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        });
        let lowering = SsaLowering::new(&module);
        let (ssa, _, _) = lowering.lower_full_fast(main.unwrap(), &mut 0).unwrap();
        ssa.verify_ssa().unwrap();
        let count = |test: fn(&SsaOp) -> bool| instructions(&ssa).filter(|i| test(&i.op)).count();
        let found = count(|op| matches!(op, SsaOp::Call { .. }));
        assert_eq!(found, calls, "{source}\n{}", ssa.dump());
        if calls == 0 {
            let in_memory = count(|op| {
                matches!(
                    op,
                    SsaOp::Alloca(_) | SsaOp::VariantInit { .. } | SsaOp::VariantTag { .. }
                )
            });
            assert_eq!(in_memory, 0, "{source}\n{}", ssa.dump());
        }
    }
}
