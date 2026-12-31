//! Scratch allocations in loops and their callees can use a shorter arena
//! scope when no reference survives it and no counters observe it.
#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::{fmt::format_module, mono::specialize_module, parser::parse_module};

fn promotions(source: &str) -> usize {
    let mut m = parse_module(source).unwrap();
    specialize_module(&mut m).auto_arenas_promoted
}

#[test]
fn a_function_called_in_a_loop_gets_its_own_arena_for_temporary_strings() {
    use axiom::ast::{Item, Stmt};

    for text in [
        r#"Str.concat("x", if i < 10 { "a" } else { "ab" })"#,
        r#"f"x{i}""#,
    ] {
        let program = |result: &str| {
            format!(
                "module scratch
                fn step(i: u64) -> u64 {{
                    let s = {text};
                    Str.len(s)
                }}
                fn main() -> u64 {{
                    let mut total = 0;
                    for i in 0..12 {{ total += step(i); }}
                    {result}
                }}"
            )
        };
        let source = program("total");
        let mut module = parse_module(&source).unwrap();
        let stats = specialize_module(&mut module);
        assert_eq!(stats.auto_arenas_promoted, 1, "{text}");
        let step_has_arena = module.items.iter().any(|item| match item {
            Item::Fn(f) if f.name == "step" => {
                f.body.stmts.iter().any(|s| matches!(s, Stmt::Arena { .. }))
            }
            _ => false,
        });
        assert!(step_has_arena, "{}", format_module(&module));
        engines::runs(&source, engines::ENGINES, "26");
        assert_eq!(
            promotions(&program("total + Mem.live_allocs()")),
            0,
            "{text}"
        );
    }
}

#[test]
fn scratch_is_reclaimed_after_the_last_read_each_iteration() {
    let source = include_str!("../bench/performance/arena.ax");
    assert_eq!(promotions(source), 1);
    let source = "module scratch
       fn main() -> u64 {
           let mut total = 0;
           arena {
               for k in 0..4 {
                   let mut v = Vec.with_capacity(k);
                   for i in 0..k { v.push(k + i); }
                   if k > 0 { total += v.get(k - 1); }
                   total += v.len();
               }
           }
           total
       }";
    assert_eq!(promotions(source), 1);
    engines::runs(source, engines::ENGINES, "15");
}

#[test]
fn an_empty_loop_never_evaluates_its_capacity() {
    let source = "module empty
        fn main() -> u64 {
            let mut i = 0;
            arena {
                while i > 0 {
                    let mut v = Vec.with_capacity(18446744073709551615);
                    v.push(i);
                    i += 1;
                }
            }
            i
        }";
    assert_eq!(promotions(source), 1);
    engines::runs(source, engines::ENGINES, "0");
}

#[test]
fn a_vector_used_in_the_following_iteration_keeps_its_storage() {
    let source = "module carry
        fn main() -> u64 {
            let mut total = 0;
            arena {
                let mut prev = Vec.new();
                prev.push(9);
                for k in 0..4 {
                    let mut v = Vec.new();
                    v.push(k);
                    total = total * 10 + prev.get(0);
                    prev = v;
                }
                total = total * 10 + prev.get(0);
            }
            total
        }";
    assert_eq!(promotions(source), 0);
    engines::runs(source, engines::ENGINES, "90123");
}

#[test]
fn external_references_and_control_flow_keep_the_original_scope() {
    for last in [
        "let alias = v;",
        "if k > 0 { break; }",
        "other.push(v.get(0));",
        "total += read(v);",
        "let mut second = Vec.new(); second = v;",
    ] {
        let source = format!(
            "module scratch
            fn read(v: Vec<u64>) -> u64 {{ v.get(0) }}
            fn main() -> u64 {{
                let mut total = 0;
                arena {{
                    let mut other = Vec.new();
                    for k in 0..4 {{
                        let mut v = Vec.new();
                        v.push(k);
                        {last}
                    }}
                }}
                total
            }}"
        );
        assert_eq!(promotions(&source), 0, "{last}");
    }
}

#[test]
fn instrumentation_observes_the_original_scope() {
    for read in [
        "let n = Arena.freed_bytes();",
        "let n = Mem.live_allocs();",
        "let n = f\"{Mem.freed_allocs()}\";",
    ] {
        let source = format!(
            "module scratch
            fn observer() -> u64 {{ {read} 0 }}
            fn main() -> u64 {{
                arena {{
                    for k in 0..3 {{ let mut v = Vec.new(); v.push(k); }}
                }}
                observer()
            }}"
        );
        assert_eq!(promotions(&source), 0, "{read}");
    }
}

fn specialized(body: &str) -> (usize, String) {
    let mut module =
        parse_module(&format!("module scratch\nfn main() -> u64 {{ {body} 0 }}")).unwrap();
    let stats = specialize_module(&mut module);
    (stats.vector_fills_presized, format_module(&module))
}

#[test]
fn reserve_each_destination_once_for_the_exact_number_of_pushes() {
    let source = "let n = 37;
        let mut a = Vec.new();
        let mut b = Vec<u8>.new();
        for i in 5..n { a.push(i); b.push(i); a.push(i + 1); }";
    let (presized, text) = specialized(source);
    assert_eq!(presized, 1, "{text}");
    assert!(text.contains("Vec.with_capacity(64)"), "{text}");
    assert!(text.contains("Vec.with_capacity_u8(32)"), "{text}");
    let source = format!(
        "module scratch\nfn main() -> u64 {{ {source}
                         a.len() + b.len() + a.get(63) + b.get(0) }}"
    );
    engines::runs(&source, engines::ENGINES, "138");

    for (kind, suffix) in [("u8", "_u8"), ("f32", "_f32"), ("f64", "_f64")] {
        let elem = if kind == "u8" { "i" } else { "1.0" };
        let (presized, text) = specialized(&format!(
            "let mut v = Vec<{kind}>.new(); let mut i = 7;
             while i < 32 {{ v.push({elem}); i = i + 1; }}"
        ));
        assert_eq!(presized, 1, "{text}");
        assert!(
            text.contains(&format!("Vec.with_capacity{suffix}(25)")),
            "{text}"
        );
    }
}

#[test]
fn avoid_speculation_when_the_fill_or_size_is_unknown_or_excessive() {
    for body in [
        "let mut v = Vec.new(); for i in 2..18 { v.push(i); }",
        "let mut v = Vec.new(); for i in 30..20 { v.push(i); }",
        "let mut v = Vec.new(); for i in 0..1048577 { v.push(i); }",
        "let mut v = Vec.new(); for i in 0..524289 { v.push(i); v.push(i); }",
        "let mut v = Vec.new(); let mut w = Vec.new(); for i in 0..524289 { v.push(i); w.push(i); }",
        "let mut v = Vec.new(); v.push(1); let mut w = Vec.new(); for i in 0..20 { v.push(i); w.push(i); }",
        "let mut v = Vec.new(); for i in 0..20 { if i > 5 { break; } v.push(i); }",
        "let mut n = 50; let mut v = Vec.new(); for i in 0..n { v.push(i); }",
        "let mut v = Vec.new(); let mut i = 0; while i < 30 { v.push(i); i += 2; }",
        "let mut v = Vec.new(); let mut i = 0; while i < 30 { v.push(i); i += 1; v.push(i); }",
    ] {
        assert_eq!(specialized(body).0, 0, "{body}");
    }
}

#[test]
fn arena_cleanup_can_release_nested_vectors() {
    let source = "fn row(n: u64) -> Vec<f64> {
            let mut v: Vec<f64> = Vec.new();
            for i in 0..n { v.push(1.5); }
            v
        }
        fn turn() -> u64 {
            let mut rows: Vec<Vec<f64>> = Vec.new();
            for i in 0..4 { rows.push(row(17)); }
            rows.set(3, row(5));
            let saved = rows[2];
            rows[2] = row(4);
            saved.len() + rows[2].len()
        }
        fn main() -> u64 {
            let mut n = 0;
            for i in 0..3 { n += turn(); }
            n
        }";
    let mut m = parse_module(source).unwrap();
    specialize_module(&mut m);
    assert!(
        m.items.iter().any(|item| matches!(item,
            axiom::ast::Item::Fn(f) if f.name == "turn" &&
            f.body.stmts.iter().any(|s| matches!(s, axiom::ast::Stmt::Arena { .. }))
        )),
        "{}",
        format_module(&m)
    );
    engines::agree(source, 63);
}

#[test]
fn loop_arenas_distinguish_memory_from_nested_resources() {
    for (ty, expected) in [
        ("Vec<u64>", 1),
        ("Vec<Tensor>", 0),
        ("Channel<u64>", 0),
        ("Handle", 0),
    ] {
        let source = format!(
            "struct File {{ id: u64 }}
             impl Drop for File {{ fn drop(self) {{ }} }}
             struct Handle {{ file: File }}
             fn main() -> u64 {{
                 let mut n = 0;
                 for i in 0..3 {{ let v: Vec<{ty}> = Vec.new(); n += v.len(); }}
                 n
             }}"
        );
        assert_eq!(promotions(&source), expected, "{ty}");
    }
}

#[test]
fn a_function_arena_would_accumulate_replaced_rows() {
    let source = "fn row(x: u64) -> Vec<u64> { [x, x] }
        fn turn(n: u64) -> u64 {
            let mut rows: Vec<Vec<u64>> = Vec.new();
            rows.push(row(0));
            for i in 0..n { rows.set(0, row(i)); }
            rows.get(0).get(1)
        }
        fn main() -> u64 {
            let mut total = 0;
            for i in 0..3 { total += turn(10); }
            total
        }";
    assert_eq!(promotions(source), 0);
    engines::agree(source, 27);
}

#[test]
fn function_arenas_bound_allocations_through_calls() {
    let source = |end: &str, call: &str| {
        format!(
            "fn row(x: u64) -> Vec<u64> {{ [x, x] }}
         fn size(x: u64) -> u64 {{ let r = row(x); r.len() }}
         fn batch(x: u64) -> u64 {{
             let mut t = 0;
             for i in 0..4 {{ t += size(x); }}
             t
         }}
         fn recur(x: u64) -> u64 {{
             let v = [x, x];
             if x == 0 {{ v.len() }} else {{ recur(x - 1) + v.len() }}
         }}
         fn turn(n: u64) -> u64 {{
             let base = [1, 2];
             let mut s = 0;
             for i in 0..{end} {{ s += {call}; }}
             s + base.len()
         }}
         fn main() -> u64 {{
             let mut total = 0;
             for i in 0..2 {{ total += turn(8); }}
             total
         }}"
        )
    };
    for (end, call, expected) in [
        ("n", "size(i)", 0),
        ("8", "size(i)", 1),
        ("4", "batch(i)", 1),
        ("5", "batch(i)", 0),
        ("n", "recur(3)", 0),
        ("8", "recur(3)", 0),
    ] {
        let program = source(end, call);
        assert_eq!(promotions(&program), expected, "{program}");
    }
    engines::agree(&source("n", "size(i)"), 36);
    engines::agree(&source("n", "recur(3)"), 132);
}

#[test]
fn scalar_builtins_in_a_long_loop_keep_the_function_arena() {
    use axiom::ast::{Item, Stmt};
    for (container, step) in [
        (
            "let mut v = Vec.new(); v.push(1);",
            "if v.contains(i) { n += 1; }",
        ),
        ("let mut v = Vec.new();", "v.push(i); n += v.pop();"),
        (
            "let mut m = Map.new();",
            "m.set(i, i); if m.remove(i) { n += 1; }",
        ),
        (
            "let mut v = Vec.new(); v.push(1);",
            "n += U64.from_bits(I64.from_bits(v.wrapping_sum()));",
        ),
    ] {
        let source = format!(
            "module scratch
            fn step() -> u64 {{
                {container}
                let mut n = 0;
                for i in 0..100 {{ {step} }}
                n
            }}
            fn main() -> u64 {{
                let mut total = 0;
                for j in 0..20 {{ total += step(); }}
                total
            }}"
        );
        let mut module = parse_module(&source).unwrap();
        specialize_module(&mut module);
        assert!(
            module.items.iter().any(|item| matches!(item, Item::Fn(f)
            if f.name == "step" && f.body.stmts.iter().any(|s| matches!(s, Stmt::Arena { .. })))),
            "{source}"
        );
    }
}
