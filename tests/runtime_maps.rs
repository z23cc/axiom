//! Exercise the linked runtime directly: native maps, including reusing dirty arena pages, and the
//! text lengths that a thread remembers.
use axiom::jit_rt::*;
use std::ffi::CString;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use crate::support;

fn keys() -> Vec<CString> {
    (0..512)
        .map(|k| CString::new(k.to_string()).unwrap())
        .collect()
}

/// The word of an entry at the address `place`, which a lookup gave.
fn word(place: *mut std::ffi::c_void) -> Option<u64> {
    // SAFETY: the address is null or that of an entry of a map that did not change since.
    unsafe { place.cast::<u64>().as_ref().copied() }
}

fn bytes_at_threshold(cap: u64, update: bool) -> u64 {
    let names = keys();
    // SAFETY: both handles and all string arguments remain valid until exit.
    unsafe {
        let before = axiom_arena_freed_bytes();
        axiom_arena_enter();
        let numbers = axiom_map_with_capacity(cap);
        let strings = axiom_smap_with_capacity(cap);
        for (i, name) in names.iter().take(14).enumerate() {
            axiom_map_set(numbers, i as u64, 1);
            axiom_smap_set(strings, name.as_ptr().cast(), 1);
        }
        if update {
            axiom_map_reserve(numbers, 14);
            axiom_smap_reserve(strings, 14);
            axiom_map_set(numbers, 7, 8);
            axiom_smap_set(strings, names[7].as_ptr().cast(), 8);
            assert_eq!(word(axiom_map_at(numbers, 7)), Some(8));
            assert_eq!(
                word(axiom_smap_at(strings, names[7].as_ptr().cast())),
                Some(8)
            );
            assert_eq!(axiom_map_remove(numbers, 6), 1);
            axiom_map_set(numbers, 6, 9);
            assert_eq!(word(axiom_map_at(numbers, 6)), Some(9));
        }
        axiom_arena_exit();
        axiom_arena_freed_bytes() - before
    }
}

const COMPACT_SLOTS: u64 = 1 << 16;
const COMPACT_LIMIT: u64 = COMPACT_SLOTS * 7 / 8;

#[test]
fn load_limit_does_not_grow_on_reserve_update_or_reuse() {
    if crate::isolated::in_parent(load_limit_does_not_grow_on_reserve_update_or_reuse) {
        return;
    }
    let first = bytes_at_threshold(0, false);
    assert_eq!(bytes_at_threshold(14, true), first);
    assert!(bytes_at_threshold(15, false) > first);
    compare_with_reference(true);

    // SAFETY: the map stays in this arena. Measure only the initial allocation.
    let bytes = unsafe {
        let before = axiom_arena_freed_bytes();
        axiom_arena_enter();
        axiom_map_with_capacity(COMPACT_LIMIT);
        axiom_arena_exit();
        axiom_arena_freed_bytes() - before
    };
    // 14 bytes of entries, 2 of index and 1 control byte per slot, plus fixed overhead.
    assert!(bytes > 0 && bytes < 18 * COMPACT_SLOTS, "{bytes} bytes");
}

#[test]
fn integer_map_preserves_full_words_when_indices_widen() {
    let key = |i: u64| !(i << 40);
    // SAFETY: the heap map is live through the last lookup.
    unsafe {
        let map = axiom_map_with_capacity(COMPACT_LIMIT);
        for i in 0..COMPACT_LIMIT - 1 {
            axiom_map_set(map, key(i), !i);
        }
        assert_eq!(axiom_map_remove(map, key(1)), 1);
        assert_eq!(word(axiom_map_at(map, key(1))), None);
        axiom_map_set(map, key(1), 1 << 63);
        assert_eq!(word(axiom_map_at(map, key(1))), Some(1 << 63));

        for i in COMPACT_LIMIT - 1..=COMPACT_SLOTS {
            axiom_map_set(map, key(i), !i);
        }
        assert_eq!(axiom_map_len(map), COMPACT_SLOTS + 1);
        for i in 0..=COMPACT_SLOTS {
            let expected = if i == 1 { 1 << 63 } else { !i };
            assert_eq!(word(axiom_map_at(map, key(i))), Some(expected), "entry {i}");
        }
        axiom_map_drop(map);
    }
}

#[test]
fn heap_maps_match_reference() {
    compare_with_reference(false);
}

#[test]
fn a_sent_buffer_does_not_leave_its_length_at_its_address() {
    let long = CString::new("x".repeat(1000)).unwrap();
    // SAFETY: the other thread has the buffer only between `spawn` and `join`. The text stays in the
    // room of the buffer, so its address stays valid until the drop.
    unsafe {
        let buffer = axiom_strbuf_with_capacity(4096);
        let channel = axiom_chan_new();
        axiom_strbuf_push_str(buffer, long.as_ptr().cast());
        let text = axiom_strbuf_borrow_str(buffer);
        assert_eq!(axiom_str_len(text), 1000);
        axiom_chan_send(channel, buffer as u64);
        // A join or a receive of the runtime would forget the lengths, too.
        let channel_address = channel as usize;
        let reused = std::thread::spawn(move || {
            let buffer = axiom_chan_recv(channel_address as *mut _) as *mut _;
            axiom_strbuf_clear(buffer);
            axiom_strbuf_push_str(buffer, c"42".as_ptr().cast());
            axiom_strbuf_borrow_str(buffer) as usize
        })
        .join()
        .unwrap();
        assert_eq!(reused, text as usize);
        assert_eq!((axiom_str_to_u64(text), axiom_str_len(text)), (42, 2));
        axiom_strbuf_drop(buffer);
        axiom_chan_drop(channel);
    }
}

fn compare_with_reference(arena: bool) {
    let names = keys();
    let mut expected = vec![None; names.len()];
    let mut seed = 123456789u64;
    // SAFETY: the two maps are created and destroyed in the same scope.
    // No pointers into map storage escape. Names are live, NUL-terminated strings.
    unsafe {
        if arena {
            axiom_arena_enter();
        }
        let numbers = axiom_map_new();
        let strings = axiom_smap_new();
        for step in 0..32768 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let i = (seed >> 32) as usize % names.len();
            let key = names[i].as_ptr().cast();
            if step % 8192 == 8191 {
                axiom_map_clear(numbers);
                axiom_smap_clear(strings);
                expected.fill(None);
            } else if seed.is_multiple_of(3) {
                let present = expected[i].take().is_some();
                assert_eq!(axiom_map_remove(numbers, i as u64) != 0, present);
                assert_eq!(axiom_smap_remove(strings, key) != 0, present);
            } else {
                let value = seed % 257;
                axiom_map_set(numbers, i as u64, value);
                axiom_smap_set(strings, key, value);
                expected[i] = Some(value);
            }
            if step % 256 == 255 {
                let len = expected.iter().flatten().count() as u64;
                assert_eq!(axiom_map_len(numbers), len);
                assert_eq!(axiom_smap_len(strings), len);
                for (i, value) in expected.iter().enumerate() {
                    let key = names[i].as_ptr().cast();
                    assert_eq!(word(axiom_map_at(numbers, i as u64)), *value);
                    assert_eq!(word(axiom_smap_at(strings, key)), *value);
                }
            }
        }
        axiom_map_drop(numbers);
        axiom_smap_drop(strings);
        if arena {
            axiom_arena_exit();
        }
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn excessive_capacity_is_rejected_before_allocation() {
    for ty in ["Map<u64, u64>", "Map<str, u64>"] {
        let src = format!(
            "module huge\nfn main() -> u64 {{ let m = {ty}.with_capacity(U64.MAX); m.len() }}"
        );
        let (_, err) = support::cli(&src, &["run", "--jit"], 1);
        assert!(err.contains("Map allocation failed"), "{err}");
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn jit_probes_before_and_after_map_indices_widen() {
    let src = format!(
        "module widths
        fn main() -> u64 {{
            let mut m = Map<u64, u64>.with_capacity({COMPACT_LIMIT});
            for i in 0..{COMPACT_LIMIT} {{ m[i] = i + 1; }}
            for i in 0..{COMPACT_LIMIT} {{ if m.get_or(i, 0) != i + 1 {{ return 1; }} }}
            for i in {COMPACT_LIMIT}..66000 {{ m[i] = i + 1; }}
            for i in 0..66000 {{ if m.get_or(i, 0) != i + 1 {{ return 2; }} }}
            m.len()
        }}"
    );
    let (out, _) = support::cli(&src, &["run", "--jit"], 0);
    assert!(out.trim_end().ends_with("=> 66000"), "{out}");
}

#[test]
fn dense_reserve_then_sparse_rebuild_preserves_values_and_owned_keys() {
    let names = keys();
    // SAFETY: both maps stay live until drop and all string keys are terminated.
    unsafe {
        let numbers = axiom_map_new();
        let strings = axiom_smap_new();
        for (i, name) in names.iter().enumerate() {
            axiom_map_set(numbers, i as u64, !(i as u64));
            axiom_smap_set(strings, name.as_ptr().cast(), !(i as u64));
        }
        for capacity in [COMPACT_LIMIT, COMPACT_LIMIT + 1, COMPACT_SLOTS * 2] {
            axiom_map_reserve(numbers, capacity);
            axiom_smap_reserve(strings, capacity);
            for (i, name) in names.iter().enumerate() {
                let value = if i == 13 && capacity > COMPACT_LIMIT {
                    0
                } else {
                    !(i as u64)
                };
                assert_eq!(word(axiom_map_at(numbers, i as u64)), Some(value));
                assert_eq!(
                    word(axiom_smap_at(strings, name.as_ptr().cast())),
                    Some(value)
                );
            }
            if capacity == COMPACT_LIMIT {
                assert_eq!(axiom_map_remove(numbers, 13), 1);
                assert_eq!(axiom_smap_remove(strings, names[13].as_ptr().cast()), 1);
            }
        }
        axiom_map_drop(numbers);
        axiom_smap_drop(strings);
    }
}
