//! A reused buffer must still behave like a fresh vector on every iteration.
use crate::engines;
use crate::support::changed;

use axiom::{fmt::format_module, mono::specialize_module, parser::parse_module};

fn assert_clears(source: &str, expected: usize) -> usize {
    let mut module = parse_module(source).unwrap();
    let stats = specialize_module(&mut module);
    let text = format_module(&module);
    assert_eq!(text.matches(".clear()").count(), expected, "{text}");
    stats.auto_arenas_promoted
}

const FILL: &str = "module scratch
    fn main() -> u64 {
        let mut total = 0;
        for k in 0..4 {
            let mut v: Vec<u64> = [];
            v.push(k);
            total += v.len();
        }
        total
    }";

#[test]
fn local_vector_starts_empty_on_each_iteration() {
    assert_clears(FILL, 1);
    engines::runs(FILL, engines::ENGINES, "4");
}

#[test]
fn nested_fill_allocates_once_and_clears_before_each_inner_loop() {
    let source = "module churn
        fn main() -> u64 {
            let mut result: u64 = 0;
            for r in 0..500 {
                let mut v = Vec.with_capacity(1000000);
                for i in 0..1000000 { v.push((i *% 17 +% r) % 997); }
                result +%= v.wrapping_sum();
            }
            result
        }";
    let mut module = parse_module(source).unwrap();
    specialize_module(&mut module);
    let text = format_module(&module);
    let mut rest = text.as_str();
    for marker in [
        "Vec.with_capacity(1000000)",
        "for ",
        ".clear()",
        "for ",
        ".__drop()",
    ] {
        rest = rest
            .split_once(marker)
            .unwrap_or_else(|| panic!("expected {marker:?} next in:\n{text}"))
            .1;
    }

    let small = source.replace("0..500", "0..4").replace("1000000", "64");
    engines::runs(&small, engines::ENGINES, "117532");
}

#[test]
fn arena_loop_reuses_the_grown_buffer_and_preserves_promotion_count() {
    let source = "module scratch
        fn main() -> u64 {
            let mut total = 0;
            let mut iter = 0;
            arena {
                while iter < 32 {
                    let mut v = Vec.with_capacity(1);
                    v.push(iter);
                    v.push(iter + 1);
                    total += v[0] + v.len();
                    iter += 1;
                }
            }
            total
        }";
    assert_eq!(assert_clears(source, 1), 1);
    engines::runs(source, engines::ENGINES, "560");
}

#[test]
fn zero_iterations_never_request_the_unallocatable_capacity() {
    let source = changed(
        &changed(FILL, "0..4", "0..0"),
        "= []",
        "= Vec.with_capacity(18446744073709551615)",
    );
    engines::runs(&source, engines::ENGINES, "0");
}

#[test]
fn a_vector_saved_for_the_next_iteration_keeps_its_contents() {
    let source = "module carry
        fn main() -> u64 {
            let mut previous: Vec<u64> = [];
            previous.push(9);
            let mut total = 0;
            for k in 0..4 {
                let mut v: Vec<u64> = [];
                v.push(k);
                total = total * 10 + previous[0];
                previous = take v;
            }
            total * 10 + previous[0]
        }";
    assert_clears(source, 0);
    engines::runs(source, engines::ENGINES, "90123");
}

#[test]
fn skip_aliases_dynamic_capacity_and_early_exits() {
    assert_clears(&changed(FILL, "= []", "= Vec.with_capacity(k + 1)"), 0);
    for statement in [
        "let alias = v; total += alias.len();",
        "if k == 2 { break; } total += v.len();",
        "if k == 2 { continue; } total += v.len();",
        "if k == 2 { return total; } total += v.len();",
    ] {
        assert_clears(&FILL.replace("total += v.len();", statement), 0);
    }
}

#[test]
fn allocation_counters_in_another_function_disable_reuse() {
    for counter in [
        "Mem.live_allocs()",
        "Mem.freed_allocs()",
        "Arena.freed_bytes()",
    ] {
        let source = format!("{FILL}\nfn observer() -> u64 {{ {counter} }}");
        assert_clears(&source, 0);
    }
}
