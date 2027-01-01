//! Verify the capacity expression independently of running a potentially huge loop.
use crate::engines;
use crate::support::changed;

use axiom::ast::{Expr, Item, Module, Stmt};
use axiom::runtime::{Interpreter, Value};
use axiom::{fmt::format_module, mono::specialize_module, parser::parse_module};

fn specialize(source: &str, expected: usize) -> Module {
    let mut module = parse_module(source).unwrap();
    let stats = specialize_module(&mut module);
    assert_eq!(
        stats.vector_fills_presized,
        expected,
        "{}",
        format_module(&module)
    );
    module
}

// Return exactly the argument that the optimizer passes to a constructor,
// including its guards. This avoids large allocations and overflowing loops.
fn capacity(mut module: Module, vector: &str) -> Module {
    let f = module
        .items
        .iter_mut()
        .find_map(|item| match item {
            Item::Fn(f) if f.name == "fill" => Some(f),
            _ => None,
        })
        .unwrap();
    let cap = f
        .body
        .stmts
        .iter()
        .find_map(|stmt| match stmt {
            Stmt::Let {
                name,
                value: Expr::MethodCall { method, args, .. },
                ..
            } if name == vector && method.starts_with("with_capacity") => {
                Some(args[0].expr.clone())
            }
            _ => None,
        })
        .expect("new constructor");
    f.body.stmts.clear();
    f.body.tail = Some(Box::new(cap));
    module
}

fn assert_capacity(module: &Module, n: u64, expected: u64) {
    let mut vm = Interpreter::new(module, 0);
    let result = vm.call_fn("fill", &mut [Value::U64(n)]).unwrap();
    assert_eq!(
        result,
        Value::U64(expected),
        "n={n}, {}",
        format_module(module)
    );
}

const STRIDE: &str = "module dynamic_fill
fn fill(n: u64) -> u64 {
    let mut v: Vec<u64> = [];
    let mut i: u64 = 7;
    while i < n { v.push(i); i += 3; }
    v.wrapping_sum() + v.len()
}";

#[test]
fn dynamic_stride_counts_partial_final_steps_and_guards_the_budget() {
    let m = capacity(specialize(STRIDE, 1), "v");
    for n in [
        0u64,
        1,
        6,
        7,
        8,
        55,
        56,
        57,
        58,
        59,
        1572999,
        1573000,
        1573001,
        7 + 3 * 1048576,
        8 + 3 * 1048576,
        u64::MAX,
    ] {
        let trips = n.saturating_sub(7u64).div_ceil(3);
        assert_capacity(
            &m,
            n,
            if (17..=1048576).contains(&trips) {
                trips
            } else {
                0
            },
        );
    }
    let source =
        format!("{STRIDE}\nfn main() -> u64 {{ fill(0) + fill(56) + fill(58) + fill(59) }}");
    engines::runs(&source, engines::ENGINES, "1691");
}

#[test]
fn repeated_pushes_and_mixed_destinations_share_one_byte_budget() {
    let src = "module reserve
        fn fill(n: u64) -> u64 {
            let mut a: Vec<u64> = [];
            let mut b: Vec<u8> = [];
            for i in 0..n { a.push(i); b.push(i); a.push(i); }
            a.len() + b.len()
        }";
    let m = specialize(src, 1);
    let a = capacity(m.clone(), "a");
    let b = capacity(m, "b");
    let max = (8 << 20) / 17;
    for (n, count_a, count_b) in [
        (0, 0, 0),
        (8, 0, 0),
        (9, 18, 0),
        (16, 32, 0),
        (17, 34, 17),
        (max, max * 2, max),
        (max + 1, 0, 0),
        (u64::MAX, 0, 0),
    ] {
        assert_capacity(&a, n, count_a);
        assert_capacity(&b, n, count_b);
    }
    let source = format!("{src}\nfn main() -> u64 {{ fill(0) + fill(10) + fill(100) }}");
    engines::runs(&source, engines::ENGINES, "330");
}

#[test]
fn near_unsigned_limit_only_reserve_when_last_increment_can_finish() {
    let start = u64::MAX - 100;
    let src = STRIDE.replace("= 7;", &format!("= {start};"));
    let m = capacity(specialize(&src, 1), "v");
    for (n, cap) in [
        (start, 0),
        (start + 49, 17),
        (u64::MAX - 1, 33),
        (u64::MAX, 0),
    ] {
        assert_capacity(&m, n, cap);
    }
    let src = STRIDE.replace("i += 3", "i = i + 1");
    let m = capacity(specialize(&src, 1), "v");
    for (n, cap) in [(7, 0), (23, 0), (24, 17), (u64::MAX, 0)] {
        assert_capacity(&m, n, cap);
    }
}

#[test]
fn static_positive_stride_uses_an_exact_literal_or_skips_the_rewrite() {
    for (end, step, cap) in [
        (56, 3, 17),
        (58, 3, 17),
        (59, 3, 18),
        (55, 3, 0),
        (45, 2, 19),
        (5, 2, 0),
        (60, 0, 0),
    ] {
        let src = STRIDE
            .replace("i < n", &format!("i < {end}"))
            .replace("i += 3", &format!("i = i + {step}"));
        let m = specialize(&src, usize::from(cap > 0));
        if cap > 0 {
            assert!(format_module(&m).contains(&format!("Vec.with_capacity({cap})")));
        }
    }
    let src = STRIDE
        .replace("= 7;", &format!("= {};", u64::MAX - 100))
        .replace("i < n", &format!("i < {}", u64::MAX));
    specialize(&src, 0);
}

#[test]
fn reject_uncertain_bounds_shadowing_effects_and_observation() {
    for source in [
        STRIDE.replace("n: u64", "mut n: u64"),
        STRIDE.replace("n: u64", "n: i64"),
        STRIDE.replace("i: u64", "i: i64"),
        STRIDE.replace("i < n", "i < i"),
        STRIDE.replace("i += 3", "i += 0"),
        STRIDE.replace("i += 3", "i += n"),
        STRIDE.replace("i += 3", "i = i +% 3"),
        STRIDE.replace("i += 3", "n -= 1; i += 3"),
        STRIDE.replace("i += 3", "i += 3; v.push(i)"),
        STRIDE.replace("v.push(i);", "if i == 10 { break; } v.push(i);"),
        STRIDE.replace("v.push(i);", "v.push(v.len());"),
        STRIDE.replace("let mut v", "let mut n = 50; let mut v"),
        STRIDE.replace("let mut v", "let n = n + 1; let mut v"),
        STRIDE
            .replace("let mut v", "for n in 0..10 { let mut v")
            .replace("v.wrapping_sum() + v.len()", "} 0"),
        format!("{STRIDE}\nfn observer() -> u64 {{ Arena.freed_bytes() }}"),
        format!("{STRIDE}\ntest \"observer\" {{ let x = Mem.live_allocs(); }}"),
    ] {
        specialize(&source, 0);
    }
}

#[test]
fn guarded_preallocation_keeps_per_iteration_arena_reclamation() {
    let src = "module scratch
        fn fill(n: u64) -> u64 {
            let mut sum = 0;
            arena {
                for k in 0..3 {
                    let mut v: Vec<u64> = [];
                    let mut i: u64 = 7;
                    while i < n { v.push(i); i += 3; }
                    sum += v.wrapping_sum() + v.len();
                }
            }
            sum
        }
        fn main() -> u64 { fill(56) }";
    let mut module = parse_module(src).unwrap();
    let stats = specialize_module(&mut module);
    assert_eq!(stats.vector_fills_presized, 1);
    assert_eq!(stats.auto_arenas_promoted, 1);
    engines::runs(src, engines::ENGINES, "1632");

    for guard in [
        "if n > 0 { sum += 1; n } else { 0 }",
        "if n > 0 { n } else { helper() }",
    ] {
        let src = changed(src, "= []", &format!("= Vec.with_capacity({guard})"));
        let mut module = parse_module(&format!("{src}\nfn helper() -> u64 {{ 0 }}")).unwrap();
        assert_eq!(specialize_module(&mut module).auto_arenas_promoted, 0);
    }
}

#[test]
fn unrelated_cache_capacity_does_not_observe_vector_growth() {
    let src = format!(
        "{STRIDE}\nfn main() -> u64 {{
            let kv = KvCache.new(8, 16);
            fill(56) + kv.capacity()
        }}"
    );
    let m = specialize(&src, 1);
    assert_capacity(&capacity(m, "v"), 56, 17);
}

#[test]
fn runtime_start_guards_distance_and_last_increment() {
    let window = include_str!("../bench/performance/window.ax");
    let src = window.split("fn main").next().unwrap();
    for stride in [1u64, 3, 19, u64::MAX / 17] {
        let source = src.replace("i += 3", &format!("i += {stride}"));
        let m = capacity(specialize(&source, 1), "v");
        let mut vm = Interpreter::new(&m, 0);
        for start in [0u64, 7, u64::MAX - 100, u64::MAX] {
            for end in [
                0,
                7,
                55,
                56,
                58,
                59,
                7 + 3 * 1048576,
                8 + 3 * 1048576,
                u64::MAX - 1,
                u64::MAX,
            ] {
                let trips = end.saturating_sub(start).div_ceil(stride);
                let expected =
                    if (17..=1048576).contains(&trips) && trips <= (u64::MAX - start) / stride {
                        trips
                    } else {
                        0
                    };
                let result = vm
                    .call_fn("fill", &mut [Value::U64(start), Value::U64(end)])
                    .unwrap();
                assert_eq!(result, Value::U64(expected), "{start}..{end} by {stride}");
            }
        }
    }
    let source = format!(
        "{src}\nfn main() -> u64 {{ fill(58, 7) + fill(7, 56) + fill(7, 58) + fill(7, 59) }}"
    );
    engines::runs(&source, engines::ENGINES, "1691");
    for rejected in [
        src.replace("first: u64", "mut first: u64"),
        src.replace("first: u64", "first: i64"),
        src.replace("= first;", "= first + 1;"),
        src.replace("let mut v", "let first = n; let mut v"),
    ] {
        specialize(&rejected, 0);
    }
}

#[test]
fn range_over_a_read_parameter_and_a_local_limit() {
    let src = "module slice
        fn fill(start: u64, size: u64) -> u64 {
            let end: u64 = size + 1;
            let mut v: Vec<u64> = [];
            for i in start..end { v.push(i); }
            v.len()
        }";
    specialize(src, 1);
    specialize(&src.replace("let end:", "let mut end:"), 0);
    let source = format!("{src}\nfn main() -> u64 {{ fill(7, 30) + fill(30, 7) }}");
    engines::runs(&source, engines::ENGINES, "24");
}

#[test]
fn literal_and_column_constructors_are_adjacent_to_the_fill() {
    for source in [
        "fn fill(n: u64) -> u64 {
            let mut v: Vec<u64> = [];
            for i in 0..n { v.push(i); }
            v[n - 1] + v.len()
        }",
        "struct P { x: u64, y: u64 }
        fn fill(n: u64) -> u64 {
            let mut v: Vec<P> = [];
            for i in 0..n { v.push(new P { x: i, y: i }); }
            v[n - 1].x + v[n - 1].y + v.len()
        }",
    ] {
        let module = specialize(source, 1);
        let (ir, ..) = axiom::codegen_llvm::emit_llvm_ir(&module, &Default::default()).unwrap();
        assert!(ir.contains("call ptr @axiom_vec_with_capacity"), "{ir}");
        assert!(!ir.contains("call ptr @axiom_vec_new"), "{ir}");
    }
}

#[test]
fn stride_capacity_proof_requires_space_for_every_push() {
    fn fill_ir(source: &str, presized: usize) -> String {
        let module = specialize(source, presized);
        let (ir, ..) = axiom::codegen_llvm::emit_llvm_ir(&module, &Default::default()).unwrap();
        ir.split_once("define i64 @axiom_fn_fill(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0
            .to_owned()
    }

    let twice = STRIDE
        .replace("i < n", "i < 56")
        .replace("v.push(i);", "v.push(i); v.push(i);");
    let exact = fill_ir(&twice, 1);
    assert!(!exact.contains("vpush_grow"), "{exact}");
    let short = fill_ir(&changed(&twice, "= []", "= Vec.with_capacity(33)"), 0);
    assert!(short.contains("vpush_grow"), "{short}");
    engines::runs(
        &format!("{twice}\nfn main() -> u64 {{ fill(0) }}"),
        engines::ENGINES,
        "1088",
    );

    let window = STRIDE
        .replace("n: u64", "first: u64, n: u64")
        .replace("= 7;", "= first;");
    let guarded = fill_ir(&window, 1);
    assert_eq!(guarded.matches("udiv i64").count(), 1, "{guarded}");
    let (guard, _) = guarded
        .split_once("call ptr @axiom_vec_with_capacity")
        .unwrap();
    assert!(!guard.contains("br i1"), "{guard}");
    assert!(guarded.contains("vpush_grow"), "{guarded}");
    let explicit = changed(&window, "= []", "= Vec.with_capacity(n - first)");
    let covered = fill_ir(&explicit, 0);
    assert!(!covered.contains("vpush_grow"), "{covered}");
    for unsafe_fill in [
        explicit.replace("i += 3", "i = i +% 3"),
        explicit.replace("v.push(i);", "v.push(i); v.push(i);"),
        explicit.replace("let mut i", "v.push(0); let mut i"),
    ] {
        let ir = fill_ir(&unsafe_fill, 0);
        assert!(ir.contains("vpush_grow"), "{ir}");
    }
}

#[test]
fn an_outer_continue_preserves_pushes_across_inner_loop_entries() {
    let source = "module reenter
        fn main() -> u64 {
            let mut v = Vec.with_capacity(6);
            let mut k = 0;
            while k < 4 {
                k += 1;
                if k == 2 { continue; }
                for i in 0..2 { v.push(i); }
            }
            v.len()
        }";
    engines::runs(source, engines::ENGINES, "6");
    let llvm = &["build", "--target", "native", "-o", "./prog", "--run"];
    engines::runs(source, &[llvm], "6");
}

#[test]
fn continue_in_an_if_initializer_advances_the_for_loop() {
    let source = "module loop_step
        fn probe(x: u64) -> u64 {
            let mut first = true;
            let mut remaining = 6 - x;
            for i in 0..4 {
                let step = if first { first = false; continue; } else { remaining -= 1; };
            }
            remaining
        }
        fn main() -> u64 { probe(3) }";
    engines::runs(source, engines::ENGINES, "0");
    let llvm = &["build", "--target", "native", "-o", "./prog", "--run"];
    engines::runs(source, &[llvm], "0");
}
