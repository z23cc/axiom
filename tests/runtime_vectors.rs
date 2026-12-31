//! Interpreter vector slices, iteration snapshots and arena-backed vector growth.
use axiom::jit_rt::*;
use axiom::parser::parse_module;
use axiom::runtime::Interpreter;

#[test]
fn interpreter_slices_clamp_bounds_and_copy_into_writable_vectors() {
    for input in ["[10, 11, 12, 13]", "Range.new(10, 14)"] {
        let source = format!(
            "module slices
            fn main() -> u64 {{
                let empty = Vec<u64>.new();
                if empty.slice(0, 9).len() != 0 {{ return 1; }}
                let v = {input};
                if v.slice(2, 2).len() != 0 {{ return 2; }}
                if v.slice(3, 1).len() != 0 {{ return 3; }}
                if v.slice(8, 9).len() != 0 {{ return 4; }}
                let mut tail = v.slice(1, 9);
                if tail.len() != 3 || tail.get(0) != 11 || tail.get(2) != 13 {{ return 5; }}
                tail.set(0, 42);
                tail.push(99);
                if tail.get(0) != 42 || tail.get(1) != 12 || tail.get(3) != 99 {{ return 6; }}
                if v.len() != 4 || v.get(0) != 10 || v.get(1) != 11 {{ return 7; }}
                if v.get(2) != 12 || v.get(3) != 13 {{ return 8; }}
                0
            }}"
        );
        let module = parse_module(&source).unwrap();
        let result = Interpreter::new(&module, 1)
            .call_fn("main", &mut [])
            .unwrap();
        assert_eq!(result.as_i128(), Some(0), "{input}");
    }
}

#[test]
fn tail_growth_and_slab_fallback_preserve_all_element_widths() {
    if crate::isolated::in_parent(tail_growth_and_slab_fallback_preserve_all_element_widths) {
        return;
    }
    // SAFETY: the handles are unique, local to one arena, and never used
    // after exit. Each get addresses an element pushed earlier.
    unsafe {
        let before = axiom_arena_freed_bytes();
        axiom_arena_enter();
        let v = axiom_vec_new();
        for i in 1..=128 {
            axiom_vec_reserve(v, i * 128);
            axiom_vec_push(v, i);
        }
        assert_eq!(axiom_vec_get(v, 127), 128);
        axiom_arena_exit();
        // One header and 128 KiB of data. Retaining each buffer would use 8 MiB.
        assert!(axiom_arena_freed_bytes() - before < 132 * 1024);

        axiom_arena_enter();
        let bytes = axiom_vec_u8_with_capacity(3);
        for i in 0..36 {
            axiom_vec_u8_push(bytes, i);
        }
        let floats = axiom_vec_f32_with_capacity(5);
        for i in 0..36 {
            axiom_vec_f32_push(floats, f64::from(i) + 0.5);
        }
        axiom_vec_u8_reserve(bytes, 4096);
        axiom_vec_f32_reserve(floats, 1_100_000);
        for i in 0..36 {
            assert_eq!(axiom_vec_u8_get(bytes, i), i);
            assert_eq!(axiom_vec_f32_get(floats, i), i as f64 + 0.5);
        }
        axiom_arena_exit();
    }
}

#[test]
fn alias_writes_change_the_live_vector_but_preserve_iteration_values_and_length() {
    let source = r#"module alias_writes
        fn main() -> u64 {
            let values = [1, 2, 3];
            let mut alias = values;
            let mut seen = 0;
            for item in values {
                if item == 1 {
                    alias.set(1, 8);
                    alias.push(4);
                    if values.get(1) != 8 || values.len() != 4 { return 0; }
                }
                seen = seen * 10 + item;
            }
            if values.get(1) != 8 || values.get(3) != 4 { return 0; }
            seen
        }"#;
    let module = parse_module(source).unwrap();
    let result = Interpreter::new(&module, 1)
        .call_fn("main", &mut [])
        .unwrap();
    assert_eq!(result.as_i128(), Some(123));
}

#[test]
fn nested_loops_snapshot_the_same_vector_at_each_loop_entry() {
    let source = r#"module nested_snapshots
        fn main() -> u64 {
            let mut values = [1, 2, 3];
            let mut outer = 0;
            let mut inner = 0;
            for x in values {
                outer = outer * 10 + x;
                if x == 1 {
                    values.set(1, 4);
                    for y in values {
                        inner = inner * 10 + y;
                        if y == 1 {
                            values.clear();
                            values.push(9);
                        }
                    }
                }
            }
            if inner != 143 { return 1; }
            if values.len() != 1 || values.get(0) != 9 { return 2; }
            outer
        }"#;
    let module = parse_module(source).unwrap();
    let result = Interpreter::new(&module, 1)
        .call_fn("main", &mut [])
        .unwrap();
    assert_eq!(result.as_i128(), Some(123));
}

#[test]
fn nested_iteration_restores_each_binding_on_break_and_empty_ranges() {
    let source = r#"module shadows
        fn main() -> u64 {
            let i = 42;
            let mut total = 0;
            for i in 0..3 {
                for i in [4, 5, 6] {
                    if i == 5 { break; }
                    total += i;
                }
                total += i;
            }
            for i in 9..9 { return 1; }
            if total == 15 { i } else { 0 }
        }"#;
    let module = parse_module(source).unwrap();
    let result = Interpreter::new(&module, 1)
        .call_fn("main", &mut [])
        .unwrap();
    assert_eq!(result.as_i128(), Some(42));
}
