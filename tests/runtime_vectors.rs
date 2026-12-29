//! Arena vector growth must preserve the initialized prefix and avoid
//! accumulating obsolete buffers when the vector is the last allocation.
use axiom::jit_rt::*;

#[test]
fn tail_growth_and_slab_fallback_preserve_all_element_widths() {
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
