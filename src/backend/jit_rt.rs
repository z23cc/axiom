//! In-Process Zero-LLVM Native Runtime Trampoline Bridge for `--jit` (`MAP_JIT` & Linux `mmap`).
//!
//! Exposes the compiled-in `libaxiom_rt.a` native runtime symbols (Arena `Vec`, open-addressed
//! `Map`, Apple Metal 3 / portable C `Gpu.*`, `Str.*`, `Fs.*`, `Json.*`) as raw function
//! pointers so both Apple Silicon ARM64 `MAP_JIT` and Linux x86_64 `mmap(RWX)` JIT can invoke
//! full native collections & GPU kernels in **< 1 ms compile time with ZERO LLVM / clang / ld**!

use std::ffi::c_void;

extern "C" {
    // Arena Vec
    pub fn axiom_vec_new() -> *mut c_void;
    pub fn axiom_vec_push(v: *mut c_void, val: u64);
    pub fn axiom_vec_get(v: *mut c_void, idx: u64) -> u64;
    pub fn axiom_vec_set(v: *mut c_void, idx: u64, val: u64);
    pub fn axiom_vec_len(v: *mut c_void) -> u64;
    pub fn axiom_vec_pop(v: *mut c_void) -> u64;
    pub fn axiom_vec_sum(v: *mut c_void) -> u64;

    // Open-Addressed Map
    pub fn axiom_map_new() -> *mut c_void;
    pub fn axiom_map_set(m: *mut c_void, key: u64, val: u64);
    pub fn axiom_map_get(m: *mut c_void, key: u64) -> u64;
    pub fn axiom_map_has(m: *mut c_void, key: u64) -> u64;
    pub fn axiom_map_len(m: *mut c_void) -> u64;
    pub fn axiom_map_remove(m: *mut c_void, key: u64) -> u64;

    // Metal 3 / Portable C GPU Primitives
    pub fn axiom_gpu_matmul_f32(n: u64) -> f64;
    pub fn axiom_gpu_matmul_f16(n: u64) -> f64;
    pub fn axiom_gpu_matmul_f16_relu(n: u64) -> f64;
    pub fn axiom_gpu_matmul_f16_gelu(n: u64) -> f64;
    pub fn axiom_gpu_rmsnorm(n: u64) -> f64;
    pub fn axiom_gpu_mlp_f16(n: u64) -> f64;
    pub fn axiom_gpu_softmax(n: u64) -> f64;
    pub fn axiom_gpu_flash_attention_f16(n: u64) -> f64;
    pub fn axiom_gpu_transformer_block_f16(n: u64) -> f64;

    // Native Str / Fs / Json helpers
    pub fn axiom_str_len(s: *const i8) -> u64;
    pub fn axiom_str_eq(a: *const i8, b: *const i8) -> u64;
    pub fn axiom_str_contains(hay: *const i8, needle: *const i8) -> u64;
    pub fn axiom_str_concat(a: *const i8, b: *const i8) -> *const i8;
    pub fn axiom_str_to_u64(s: *const i8) -> u64;
    pub fn axiom_fs_read_text(path: *const i8) -> *const i8;
    pub fn axiom_fs_write_text(path: *const i8, content: *const i8) -> u64;
    pub fn axiom_json_get_u64(json: *const i8, key: *const i8) -> u64;
    pub fn axiom_json_get_str(json: *const i8, key: *const i8) -> *const i8;
}

/// Resolve a native runtime symbol address for zero-LLVM in-process JIT dispatch.
/// Returns `(raw_fn_addr, returns_f64_in_fp_reg)`.
pub fn lookup_jit_runtime_symbol(sym: &str) -> Option<(u64, bool)> {
    let pair = match sym {
        "axiom_vec_new" => (axiom_vec_new as *const () as usize as u64, false),
        "axiom_vec_push" => (axiom_vec_push as *const () as usize as u64, false),
        "axiom_vec_get" => (axiom_vec_get as *const () as usize as u64, false),
        "axiom_vec_set" => (axiom_vec_set as *const () as usize as u64, false),
        "axiom_vec_len" => (axiom_vec_len as *const () as usize as u64, false),
        "axiom_vec_pop" => (axiom_vec_pop as *const () as usize as u64, false),
        "axiom_vec_sum" => (axiom_vec_sum as *const () as usize as u64, false),
        "axiom_map_new" => (axiom_map_new as *const () as usize as u64, false),
        "axiom_map_set" => (axiom_map_set as *const () as usize as u64, false),
        "axiom_map_get" => (axiom_map_get as *const () as usize as u64, false),
        "axiom_map_has" => (axiom_map_has as *const () as usize as u64, false),
        "axiom_map_len" => (axiom_map_len as *const () as usize as u64, false),
        "axiom_map_remove" => (axiom_map_remove as *const () as usize as u64, false),
        "axiom_gpu_matmul_f32" => (axiom_gpu_matmul_f32 as *const () as usize as u64, true),
        "axiom_gpu_matmul_f16" => (axiom_gpu_matmul_f16 as *const () as usize as u64, true),
        "axiom_gpu_matmul_f16_relu" => {
            (axiom_gpu_matmul_f16_relu as *const () as usize as u64, true)
        }
        "axiom_gpu_matmul_f16_gelu" => {
            (axiom_gpu_matmul_f16_gelu as *const () as usize as u64, true)
        }
        "axiom_gpu_rmsnorm" => (axiom_gpu_rmsnorm as *const () as usize as u64, true),
        "axiom_gpu_mlp_f16" => (axiom_gpu_mlp_f16 as *const () as usize as u64, true),
        "axiom_gpu_softmax" => (axiom_gpu_softmax as *const () as usize as u64, true),
        "axiom_gpu_flash_attention_f16" => (
            axiom_gpu_flash_attention_f16 as *const () as usize as u64,
            true,
        ),
        "axiom_gpu_transformer_block_f16" => (
            axiom_gpu_transformer_block_f16 as *const () as usize as u64,
            true,
        ),
        "axiom_str_len" => (axiom_str_len as *const () as usize as u64, false),
        "axiom_str_eq" => (axiom_str_eq as *const () as usize as u64, false),
        "axiom_str_contains" => (axiom_str_contains as *const () as usize as u64, false),
        "axiom_str_concat" => (axiom_str_concat as *const () as usize as u64, false),
        "axiom_str_to_u64" => (axiom_str_to_u64 as *const () as usize as u64, false),
        "axiom_fs_read_text" => (axiom_fs_read_text as *const () as usize as u64, false),
        "axiom_fs_write_text" => (axiom_fs_write_text as *const () as usize as u64, false),
        "axiom_json_get_u64" => (axiom_json_get_u64 as *const () as usize as u64, false),
        "axiom_json_get_str" => (axiom_json_get_str as *const () as usize as u64, false),
        _ => return None,
    };
    Some(pair)
}
