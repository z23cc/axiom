//! Cross-backend SSA integration tests moved from `axiom-ssa` unit tests to keep the workspace DAG acyclic.

use axiom::ast::{Item, TypeExpr};
use axiom::backend::{
    codegen_arm64, codegen_llvm, codegen_ssa_arm64, codegen_ssa_x86_64, codegen_x86_64,
};
use axiom::parser::parse_module;
use axiom::ssa::{SsaLowering, SsaOp, build_verified_ssa_fn_for_codegen, optimize_module_ssa};
use axiom::stdlib::parse_linked;
use axiom_ssa::backend::layout::{FullSsaRegCache, PhiCopyStep, plan_parallel_phi_moves};
use std::collections::BTreeSet;

fn llvm_ir(src: &str) -> String {
    let m = parse_module(src).expect("parse");
    codegen_llvm::emit_llvm_ir(&m, &BTreeSet::new())
        .expect("llvm ir")
        .0
}

#[test]
fn rewrites_non_escaping_strbuf_as_str_to_borrow() {
    let ir = llvm_ir(
        r#"module m
            fn main() -> u64 {
                let mut sb = StrBuf.new();
                sb.push_str("alpha");
                let mut m = Map<str, u64>.new();
                m["alpha"] = 7;
                sb.as_str().len() + m.get_or(sb.as_str(), 0)
            }"#,
    );
    assert!(
        ir.contains("call ptr @axiom_strbuf_borrow_str("),
        "expected borrow call in IR"
    );
    assert!(
        !ir.contains("call ptr @axiom_strbuf_as_str("),
        "unexpected owned copy in pure-borrow function"
    );
}

#[test]
fn keeps_owned_copy_for_escaping_or_self_aliasing_strbuf_as_str() {
    let ir = llvm_ir(
        r#"module m
            fn snap(sb: StrBuf) -> str { sb.as_str() }
            fn main() -> u64 {
                let mut sb = StrBuf.new();
                sb.push_str("ab");
                sb.push_str(sb.as_str());
                let kept = snap(sb);
                sb.clear();
                kept.len()
            }"#,
    );
    assert_eq!(
        ir.matches("call ptr @axiom_strbuf_as_str(").count(),
        2,
        "both return-escape and self-append must keep owned axiom_strbuf_as_str"
    );
}

#[test]
fn llvm_console_print_f64_uses_stack_buffered_helper() {
    let ir = llvm_ir(
        r#"module m
            fn main() -> u64 uses { Console } {
                Console.print("v", 1.5);
                0
            }"#,
    );
    assert!(
        ir.contains("call void @axiom_console_f64(double"),
        "expected stack-buffered axiom_console_f64 in IR"
    );
    assert!(
        !ir.contains("call ptr @axiom_f64_to_str("),
        "Console.print(f64) must not heap-allocate via axiom_f64_to_str"
    );
}

#[test]
fn full_ssa_reg_cache_and_loop_pinning_codegen() {
    let src = r#"
module m
struct Box2 { a: u64, b: u64 }
fn compute(x: u64, y: u64) -> u64 {
    let b = new Box2 { a: x, b: y };
    let t0 = b.a + 1;
    let t1 = t0 * 3;
    let t2 = t1 ^ 7;
    let t3 = t2 + b.b;
    let t4 = t3 * 5;
    let t5 = t4 + 11;
    let t6 = t5 ^ 13;
    let t7 = t6 + 17;
    let t8 = t7 * 9;
    t8 + 1
}
fn main() -> u64 { compute(10, 20) }
"#;
    let m = parse_linked(src).unwrap();
    let a64 = codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
    let x64 = codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
    assert!(
        a64.regalloc_reused_regs >= 5 && x64.regalloc_reused_regs >= 5,
        "expected intra-block Full-SSA register cache hits: arm64={} x86_64={}",
        a64.regalloc_reused_regs,
        x64.regalloc_reused_regs
    );

    let loop_src = r#"module pin_test
struct Acc { v: u64, bias: u64 }
fn run_loop(a: Acc, n: u64, stride: u64) -> u64 {
    let mut s: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        s = s + a.v + a.bias + stride + (n - i);
        if i % 2 == 0 {
            s = s + stride + n;
        }
        i += 1;
    }
    s
}
fn main() -> u64 {
    let a = new Acc { v: 3, bias: 7 };
    run_loop(a, 10, 5)
}
"#;
    let lm = parse_linked(loop_src).unwrap();
    let l_a64 = codegen_arm64::compile_to_arm64_jit_words(&lm).unwrap();
    let l_x64 = codegen_x86_64::compile_to_x86_64_jit_bytes(&lm).unwrap();
    assert!(
        l_a64.regalloc_reused_regs >= 5 && l_x64.regalloc_reused_regs >= 5,
        "expected cross-block pinned register hits in Full-SSA loop: arm64={} x86_64={}",
        l_a64.regalloc_reused_regs,
        l_x64.regalloc_reused_regs
    );
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = codegen_x86_64::jit_run_native(&lm).unwrap();
        assert_eq!(res.value, codegen_arm64::JitValue::U64(280));
    }
}

#[test]
fn full_ssa_mem2reg_pipeline_parallel_phi_swap_and_loop_pinning() {
    let chain = plan_parallel_phi_moves(vec![(2, 1, 0), (3, 2, 0)]);
    assert_eq!(
        chain,
        vec![
            PhiCopyStep::Move {
                src: 2,
                dst: 1,
                word: 0
            },
            PhiCopyStep::Move {
                src: 3,
                dst: 2,
                word: 0
            },
        ]
    );
    let swap = plan_parallel_phi_moves(vec![(1, 2, 0), (2, 1, 0)]);
    assert_eq!(swap.len(), 3);
    assert!(matches!(swap[0], PhiCopyStep::SaveScratch { .. }));
    assert!(matches!(swap[1], PhiCopyStep::Move { .. }));
    assert!(matches!(swap[2], PhiCopyStep::StoreScratch { .. }));

    let src = r#"module full_ssa_opt_test
struct Cfg { base: u64, scale: u64 }
fn fib_swap(cfg: Cfg, n: u64) -> u64 {
    let mut a: u64 = 0;
    let mut b: u64 = 1;
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n {
        let inv = (cfg.base + 3) * (cfg.scale + 1);
        let dup = (cfg.base + 3) * (cfg.scale + 1);
        let tmp = a;
        a = b;
        b = tmp + b;
        acc = acc + a + inv - dup;
        i += 1;
    }
    acc + b
}
fn main() -> u64 {
    let c = new Cfg { base: 4, scale: 2 };
    fib_swap(c, 10)
}
"#;
    let m = parse_linked(src).unwrap();
    let lowering = SsaLowering::new(&m);
    let f = m
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if f.name == "fib_swap" => Some(f),
            _ => None,
        })
        .unwrap();
    let (ssa, _) = lowering.lower_full(f, &mut 0).unwrap();
    let phi_count: usize = ssa.blocks.iter().map(|b| b.phis.len()).sum();
    assert!(
        phi_count >= 3,
        "expected multi-store scalar loop allocas promoted to Phis, got {phi_count}"
    );
    let remaining_scalar_allocas = ssa
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| {
            matches!(
                i.op,
                SsaOp::Alloca(TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool)
            )
        })
        .count();
    assert_eq!(
        remaining_scalar_allocas, 0,
        "all non-escaping scalar loop allocas should be promoted"
    );
    assert!(
        ssa.stats.gvn_eliminated > 0 || ssa.stats.licm_hoisted > 0,
        "expected Full-SSA GVN/LICM optimizations on loop invariants, stats={:?}",
        ssa.stats
    );

    let (ir, _, _, _) = codegen_llvm::emit_llvm_ir(&m, &BTreeSet::new()).unwrap();
    assert!(
        ir.contains(" = phi i64 "),
        "expected LLVM Full-SSA IR to contain promoted phi nodes:\n{ir}"
    );

    let mut interp = axiom::runtime::Interpreter::new(&m, 0);
    let iv = interp.call_fn("main", &mut []).unwrap();
    assert_eq!(iv, axiom::runtime::interpreter::Value::U64(232));

    let _x64 = codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = codegen_x86_64::jit_run_native(&m).unwrap();
        assert_eq!(res.value, codegen_arm64::JitValue::U64(232));
    }

    let fused_src = r#"module fused_imm_test
struct Bounds { lo: i64, hi: i64 }
fn signed_loop(b: Bounds, limit: i64) -> i64 {
    let mut i: i64 = -20;
    let mut acc: i64 = 0;
    while i < limit {
        if i < -5 {
            acc += (i + 10);
        } else if i >= 5 {
            acc += (i - 3);
        } else {
            acc = acc + b.lo + b.hi;
        }
        i += 1;
    }
    acc
}
fn main() -> i64 {
    let b = new Bounds { lo: -2, hi: 7 };
    signed_loop(b, 15)
}
"#;
    let fm = parse_linked(fused_src).unwrap();
    let mut finterp = axiom::runtime::Interpreter::new(&fm, 0);
    let expected = finterp.call_fn("main", &mut []).unwrap();
    let a64_fused = codegen_arm64::compile_to_arm64_jit_words(&fm).unwrap();
    let x64_fused = codegen_x86_64::compile_to_x86_64_jit_bytes(&fm).unwrap();
    assert!(
        a64_fused.words.len() < 160 && x64_fused.bytes.len() < 700,
        "expected compact fused cmp+branch + immediate + zero-write-through codegen: arm64={} words, x86_64={} bytes",
        a64_fused.words.len(),
        x64_fused.bytes.len()
    );
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = codegen_x86_64::jit_run_native(&fm).unwrap();
        let axiom::runtime::interpreter::Value::I64(exp_i) = expected else {
            panic!("expected i64, got {expected:?}");
        };
        assert_eq!(res.value, codegen_arm64::JitValue::I64(exp_i));
    }

    let sr_src = r#"module full_ssa_sr_fp
struct Scale { mul: u64, bias: f64, tag: str }
fn vec_bounds_and_select(s: Scale, x: u64, neg: i64) -> u64 {
    let mut v: Vec<u64> = [];
    v.push(x * 8);
    v.push((x + 15) / 4);
    v.push((x + 7) % 16);
    v.push((x << 2) ^ (x >> 1));
    let mut i: u64 = 0;
    let mut sum: u64 = 0;
    while i < v.len() {
        let cur = v[i];
        let pick = if (cur & 1) == 0 { cur +% 3 } else { cur ^ 5 };
        sum += pick;
        i += 1;
    }
    let sd: i64 = (neg / 2) + (neg % 2);
    let f1: f64 = s.bias * 2.5 + 1.25;
    let f2: f64 = (f1 * f1) - (f1 / 2.0);
    let fp_bonus: u64 = if f2 > 10.0 { 100 } else { 0 };
    if sd == -3 { sum + fp_bonus + s.mul + Str.len(s.tag) } else { 0 }
}
fn main() -> u64 {
    let s = new Scale { mul: 7, bias: 3.0, tag: "ok" };
    vec_bounds_and_select(s, 13, -5)
}
"#;
    let sm = parse_linked(sr_src).unwrap();
    let slow = SsaLowering::new(&sm);
    let sf = sm
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if f.name == "vec_bounds_and_select" => Some(f),
            _ => None,
        })
        .unwrap();
    let (sssa, _) = slow.lower_full(sf, &mut 0).unwrap();
    assert!(
        sssa.stats.bounds_elided >= 1,
        "expected Full-SSA bounds elision on `v.get(i)`, stats={:?}\n{}",
        sssa.stats,
        sssa.dump()
    );
    let has_select = sssa
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .any(|i| matches!(i.op, SsaOp::Select { .. }));
    assert!(
        has_select,
        "expected Full-SSA branchless `Select` from diamond if-conversion"
    );
    let (sir, _, _, _) = codegen_llvm::emit_llvm_ir(&sm, &BTreeSet::new()).unwrap();
    assert!(
        sir.contains(" = select i1 "),
        "expected LLVM Full-SSA `select i1` instruction:\n{sir}"
    );

    let mut sinterp = axiom::runtime::Interpreter::new(&sm, 0);
    let sexp = sinterp.call_fn("main", &mut []).unwrap();
    let _sa64 = codegen_arm64::compile_to_arm64_jit_words(&sm).unwrap();
    let _sx64 = codegen_x86_64::compile_to_x86_64_jit_bytes(&sm).unwrap();
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = codegen_x86_64::jit_run_native(&sm).unwrap();
        let axiom::runtime::interpreter::Value::U64(ev) = sexp else {
            panic!("expected u64");
        };
        assert_eq!(res.value, codegen_arm64::JitValue::U64(ev));
    }
}

#[test]
fn sroa_middle_end_tco_and_global_interference_regalloc_work_end_to_end() {
    let src = r#"module sroa_tco_regalloc

struct Accum { sum: u64, cnt: u64, bias: u64 }

fn sroa_two_loops(n: u64) -> u64 {
    let mut a = new Accum { sum: 0, cnt: 0, bias: 3 };
    let mut i: u64 = 0;
    while i < n {
        a.sum = a.sum + i + a.bias;
        a.cnt += 1;
        i += 1;
    }
    let mut b = new Accum { sum: a.sum, cnt: 0, bias: 5 };
    let mut j: u64 = 0;
    while j < n {
        b.sum = b.sum + (j * 2) + b.bias;
        b.cnt += 1;
        j += 1;
    }
    b.sum + a.cnt + b.cnt
}

fn sum_vec_tail(v: Vec<u64>, idx: u64, acc: u64) -> u64 {
    if idx >= v.len() {
        return acc;
    }
    sum_vec_tail(v, idx + 1, acc + v[idx])
}

fn main() -> u64 {
    let mut v: Vec<u64> = [];
    let mut k: u64 = 1;
    while k <= 50 {
        v.push(k);
        k += 1;
    }
    sroa_two_loops(10) + sum_vec_tail(v, 0, 0)
}
"#;
    let m = parse_linked(src).unwrap();
    let lowering = SsaLowering::new(&m);

    let f_sroa = m
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if f.name == "sroa_two_loops" => Some(f),
            _ => None,
        })
        .unwrap();
    let (ssa_sroa, _) = lowering.lower_full(f_sroa, &mut 0).unwrap();
    let remaining_allocas = ssa_sroa
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| matches!(i.op, SsaOp::Alloca(_) | SsaOp::StructInit { .. }))
        .count();
    assert_eq!(
        remaining_allocas,
        0,
        "SROA + mem2reg should eliminate all local struct allocas & StructInits:\n{}",
        ssa_sroa.dump()
    );

    let mut vw = std::collections::HashMap::new();
    for (_, _, pid) in &ssa_sroa.params {
        vw.insert(*pid, 1usize);
    }
    for bb in &ssa_sroa.blocks {
        for phi in &bb.phis {
            vw.insert(phi.id, 1);
        }
        for inst in &bb.insts {
            vw.insert(inst.id, 1);
        }
    }
    let mut rc = FullSsaRegCache::new(&[19, 20, 21, 22, 23, 24, 25, 26, 27, 28]);
    let pinned_vals = rc.configure_function_pins(&ssa_sroa, &vw, 8);
    assert!(
        pinned_vals >= 8,
        "expected interference-graph RegAlloc to allocate >= 8 live values across disjoint loops, got {pinned_vals}"
    );

    let f_tco = m
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if f.name == "sum_vec_tail" => Some(f),
            _ => None,
        })
        .unwrap();
    let (ssa_tco, _) = lowering.lower_full(f_tco, &mut 0).unwrap();
    let remaining_self_calls = ssa_tco
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| matches!(&i.op, SsaOp::Call { callee, .. } if callee == "sum_vec_tail"))
        .count();
    assert_eq!(
        remaining_self_calls,
        0,
        "middle-end TCO should eliminate self-recursive tail call:\n{}",
        ssa_tco.dump()
    );
    assert_eq!(ssa_tco.entry, 0, "TCO must preserve entry block == 0");

    let mut interp = axiom::runtime::Interpreter::new(&m, 0);
    assert_eq!(
        interp.call_fn("main", &mut []).unwrap(),
        axiom::runtime::interpreter::Value::U64(1510)
    );
    let _x64 = codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
    let _a64 = codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
    let (ir, _, _, _) = codegen_llvm::emit_llvm_ir(&m, &BTreeSet::new()).unwrap();
    assert!(
        !ir.contains("call i64 @ax_sum_vec_tail("),
        "TCO in LLVM IR:\n{ir}"
    );
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = codegen_x86_64::jit_run_native(&m).unwrap();
        assert_eq!(res.value, codegen_arm64::JitValue::U64(1510));
    }
}

#[test]
fn expanded_inliner_matches_native_jit() {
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
    let orig = parse_linked(src).unwrap();
    let mut opt = orig.clone();
    let _ = optimize_module_ssa(&mut opt);
    let mut i1 = axiom::runtime::Interpreter::new(&orig, 0);
    let expected = i1.call_fn("main", &mut []).unwrap();
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let res = codegen_x86_64::jit_run_native(&opt).unwrap();
        let axiom::runtime::interpreter::Value::U64(v) = expected else {
            panic!("expected u64");
        };
        assert_eq!(res.value, codegen_arm64::JitValue::U64(v));
    }
}

#[test]
fn aggregate_calls_and_runtime_use_all_three_ssa_emitters() {
    let mut module = parse_linked(
        r#"module ssa_abi
struct Pair { x: u64, y: u64, }
enum Maybe { None, Some { val: u64 }, }
fn score(p: Pair) -> u64 { p.x * 2 + p.y }
fn unwrap(m: Maybe) -> u64 {
    match m { Maybe.Some as v => v.val + 1, Maybe.None => 5, }
}
fn lookup(n: u64) -> u64 {
    let mut m = Map<u64, u64>.new();
    m[7] = n;
    let a = m[7];
    if m.has(7) { return a + 1; }
    0
}
fn main() -> u64 {
    let mut p = new Pair { x: 4, y: 6 };
    p.y += 8;
    let some = new Maybe.Some { val: 10 };
    score(p) + unwrap(some) + lookup(8)
}"#,
    )
    .unwrap();
    let arm = codegen_arm64::compile_to_arm64_jit_words(&module).unwrap();
    let x86 = codegen_x86_64::compile_to_x86_64_jit_bytes(&module).unwrap();
    assert_eq!((arm.ssa_direct_fns, x86.ssa_direct_fns), (4, 4));
    let (ir, _, _, _) = codegen_llvm::emit_llvm_ir(&module, &BTreeSet::new()).unwrap();
    assert_eq!(ir.matches("; SSA direct").count(), 4);
    for op in [
        "extractvalue %struct.Pair",
        "insertvalue %ts.Maybe",
        "phi i64",
        "call void @axiom_map_set",
        "call ptr @axiom_map_at",
    ] {
        assert!(ir.contains(op), "missing {op}");
    }
    axiom::mono::specialize_module(&mut module);
    let lookup = module
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if f.name == "lookup" => Some(f),
            _ => None,
        })
        .unwrap();
    let ssa = build_verified_ssa_fn_for_codegen(lookup, &module).unwrap();
    assert!(
        ssa.blocks.iter().flat_map(|b| &b.insts).any(
            |i| matches!(&i.op, SsaOp::RuntimeCall { callee, .. } if callee == "axiom_map_set")
        )
    );
    assert!(codegen_ssa_arm64::emit_ssa_fn_arm64(&ssa).is_none());
    assert!(codegen_ssa_x86_64::emit_ssa_fn_x86_64(&ssa).is_none());
}
