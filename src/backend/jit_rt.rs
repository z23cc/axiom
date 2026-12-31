//! In-Process Zero-LLVM Native Runtime Trampoline Bridge for `--jit` (`MAP_JIT` & Linux `mmap`).
//!
//! Exposes the compiled-in `libaxiom_rt.a` native runtime symbols (Arena `Vec`, open-addressed
//! `Map`, Apple Metal 3 / portable C `Gpu.*`, `Str.*`, `Fs.*`, `Json.*`) as raw function
//! pointers so both Apple Silicon ARM64 `MAP_JIT` and Linux x86_64 `mmap(RWX)` JIT can invoke
//! full native collections & GPU kernels in **< 1 ms compile time with ZERO LLVM / clang / ld**!

use std::ffi::{CStr, c_char, c_void};

/// The same constants as in runtime/axiom_core.c.
const AX_FAULT_TEXT: usize = 128;
const AX_RUN_EXIT: i32 = -1;

/// Why native code gave no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JitError {
    /// Nothing ran: the backend does not support the module, or the system gave no memory for it.
    Unsupported(String),
    /// The program stopped with this fault.
    Fault(String),
    /// The program ended itself with this status.
    Exit(i32),
}

impl std::fmt::Display for JitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(text) | Self::Fault(text) => f.write_str(text),
            Self::Exit(status) => write!(f, "the program ended itself with status {status}"),
        }
    }
}

impl std::error::Error for JitError {}

impl From<String> for JitError {
    fn from(reason: String) -> Self {
        Self::Unsupported(reason)
    }
}

impl From<&str> for JitError {
    fn from(reason: &str) -> Self {
        Self::Unsupported(reason.into())
    }
}

impl From<JitError> for String {
    fn from(error: JitError) -> Self {
        error.to_string()
    }
}

unsafe extern "C" {
    fn axiom_checked_entry(
        entry: extern "C" fn(*mut c_void) -> u64,
        ctx: *mut c_void,
        out: *mut u64,
        text: *mut c_char,
    ) -> i32;
    pub(super) fn axiom_fault(fault: i32) -> !;
    pub fn malloc(size: usize) -> *mut c_void;
    pub fn free(ptr: *mut c_void);

    fn axiom_table_load(id: u64, width: u64, col: u64, key: u64) -> u64;
    fn axiom_table_store(id: u64, width: u64, col: u64, key: u64, value: u64);
    fn axiom_table_insert(id: u64, width: u64, row: *const u64) -> u64;
    fn axiom_table_len(id: u64, width: u64) -> u64;
    fn axiom_table_clear(id: u64, width: u64);
    fn axiom_table_reserve(id: u64, width: u64, cap: u64);
    fn axiom_table_fill_seq(id: u64, width: u64, n: u64, start: u64, kinds: *const u64);
    fn axiom_table_sum(id: u64, width: u64, col: u64) -> u64;
    fn axiom_table_add_all(id: u64, width: u64, col: u64, delta: u64);

    // Arena Vec
    fn axiom_vec_map_reduce(
        a: *mut c_void,
        b: *mut c_void,
        acc: u64,
        start: u64,
        end: u64,
        flags: u64,
    ) -> u64;
    fn axiom_checked_reduce(src: *const u64, n: u64, acc: u64, sub: u64) -> u64;
    fn axiom_checked_map(a: *const u64, b: *const u64, dst: *mut u64, n: u64, sub: u64);
    fn axiom_checked_map_range(
        a: *mut c_void,
        b: *mut c_void,
        dst: *mut c_void,
        start: u64,
        end: u64,
        flags: u64,
    );
    pub fn axiom_vec_new() -> *mut c_void;
    pub fn axiom_vec_zeroed(len: u64) -> *mut c_void;
    pub fn axiom_vec_with_capacity(cap: u64) -> *mut c_void;
    pub fn axiom_vec_reserve(v: *mut c_void, cap: u64);
    pub fn axiom_vec_push(v: *mut c_void, val: u64);
    pub fn axiom_vec_get(v: *mut c_void, idx: u64) -> u64;
    pub fn axiom_vec_set(v: *mut c_void, idx: u64, val: u64);
    pub fn axiom_vec_get_unchecked(v: *mut c_void, idx: u64) -> u64;
    pub fn axiom_vec_set_unchecked(v: *mut c_void, idx: u64, val: u64);
    pub fn axiom_vec_len(v: *mut c_void) -> u64;
    pub fn axiom_vec_pop(v: *mut c_void) -> u64;
    pub fn axiom_vec_get_wide(v: *mut c_void, idx: u64, words: u64) -> *mut c_void;
    pub fn axiom_vec_set_wide(v: *mut c_void, idx: u64, words: u64) -> *mut c_void;
    pub fn axiom_vec_push_wide(v: *mut c_void, words: u64) -> *mut c_void;
    pub fn axiom_vec_reserve_wide(v: *mut c_void, count: u64, words: u64);
    pub fn axiom_vec_sort(v: *mut c_void);
    pub fn axiom_vec_sort_i64(v: *mut c_void);
    pub fn axiom_vec_sort_f64(v: *mut c_void);
    pub fn axiom_vec_sort_str(v: *mut c_void);
    pub fn axiom_vec_reverse(v: *mut c_void);
    pub fn axiom_vec_clear(v: *mut c_void);
    pub fn axiom_vec_slice(v: *mut c_void, start: u64, end: u64) -> *mut c_void;
    pub fn axiom_vec_contains(v: *mut c_void, needle: u64) -> u64;
    pub fn axiom_vec_contains_f64(v: *mut c_void, needle: f64) -> u64;
    pub fn axiom_vec_contains_str(v: *mut c_void, needle: *const i8) -> u64;
    pub fn axiom_vec_sum(v: *mut c_void) -> u64;
    pub fn axiom_vec_bytes(v: *mut c_void) -> u64;
    // Truly packed Vec<u8> (1 byte/elem) and Vec<f32> (4 bytes/elem)
    pub fn axiom_vec_u8_new() -> *mut c_void;
    pub fn axiom_vec_u8_zeroed(len: u64) -> *mut c_void;
    pub fn axiom_vec_u8_with_capacity(cap: u64) -> *mut c_void;
    pub fn axiom_vec_u8_reserve(v: *mut c_void, cap: u64);
    pub fn axiom_vec_u8_drop(v: *mut c_void);
    pub fn axiom_vec_u8_push(v: *mut c_void, val: u64);
    pub fn axiom_vec_u8_get(v: *mut c_void, idx: u64) -> u64;
    pub fn axiom_vec_u8_set(v: *mut c_void, idx: u64, val: u64);
    pub fn axiom_vec_u8_get_unchecked(v: *mut c_void, idx: u64) -> u64;
    pub fn axiom_vec_u8_set_unchecked(v: *mut c_void, idx: u64, val: u64);
    pub fn axiom_vec_u8_len(v: *mut c_void) -> u64;
    pub fn axiom_vec_u8_pop(v: *mut c_void) -> u64;
    pub fn axiom_vec_u8_sum(v: *mut c_void) -> u64;
    pub fn axiom_vec_u8_bytes(v: *mut c_void) -> u64;
    pub fn axiom_vec_u8_freeze_utf8(v: *mut c_void) -> *const u8;
    pub fn axiom_vec_u8_copy_utf8(v: *mut c_void) -> *const u8;
    pub fn axiom_vec_u8_crc32(v: *const c_void) -> u64;
    pub fn axiom_vec_u8_from_base64(v: *const c_char) -> *mut c_void;
    pub fn axiom_vec_u8_to_base64(v: *const c_void) -> *const c_char;
    pub fn axiom_vec_u8_crc32c(v: *const c_void) -> u64;
    pub fn axiom_vec_u8_sha256(v: *const c_void) -> *mut c_void;
    pub fn axiom_vec_u8_utf8_prefix(v: *const c_void, reject_nul: u64) -> u64;
    pub fn axiom_vec_f32_new() -> *mut c_void;
    pub fn axiom_vec_f32_with_capacity(cap: u64) -> *mut c_void;
    pub fn axiom_vec_f32_reserve(v: *mut c_void, cap: u64);
    pub fn axiom_vec_f32_drop(v: *mut c_void);
    pub fn axiom_vec_f32_push(v: *mut c_void, val: f64);
    pub fn axiom_vec_f32_get(v: *mut c_void, idx: u64) -> f64;
    pub fn axiom_vec_f32_set(v: *mut c_void, idx: u64, val: f64);
    pub fn axiom_vec_f32_get_unchecked(v: *mut c_void, idx: u64) -> f64;
    pub fn axiom_vec_f32_set_unchecked(v: *mut c_void, idx: u64, val: f64);
    pub fn axiom_vec_f32_len(v: *mut c_void) -> u64;
    pub fn axiom_vec_f32_pop(v: *mut c_void) -> f64;
    pub fn axiom_vec_f32_sum(v: *mut c_void) -> f64;
    pub fn axiom_vec_f32_bytes(v: *mut c_void) -> u64;

    // SwissTable 16B SIMD Map
    pub fn axiom_map_new() -> *mut c_void;
    pub fn axiom_map_with_capacity(cap: u64) -> *mut c_void;
    pub fn axiom_map_reserve(m: *mut c_void, cap: u64);
    pub fn axiom_map_set(m: *mut c_void, key: u64, val: u64);
    pub fn axiom_map_packet(m: *mut c_void, key: u64, words: u64) -> *mut c_void;
    pub fn axiom_map_get(m: *mut c_void, key: u64) -> u64;
    pub fn axiom_map_has(m: *mut c_void, key: u64) -> i8;
    pub fn axiom_map_len(m: *mut c_void) -> u64;
    pub fn axiom_map_remove(m: *mut c_void, key: u64) -> i8;
    pub fn axiom_map_clear(m: *mut c_void);
    pub fn axiom_smap_clear(m: *mut c_void);
    pub fn axiom_map_keys(m: *mut c_void) -> *mut c_void;
    pub fn axiom_map_values(m: *mut c_void) -> *mut c_void;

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
    pub fn axiom_gpu_gemv_q4_f16(rows: u64, cols: u64) -> f64;

    // Typed Vec<f64> & Map<str, u64>
    pub fn axiom_vec_sum_f64(v: *mut c_void) -> f64;
    pub fn axiom_smap_new() -> *mut c_void;
    pub fn axiom_smap_with_capacity(cap: u64) -> *mut c_void;
    pub fn axiom_smap_reserve(m: *mut c_void, cap: u64);
    pub fn axiom_smap_set(m: *mut c_void, key: *const i8, val: u64);
    pub fn axiom_smap_packet(m: *mut c_void, key: *const i8, words: u64) -> *mut c_void;
    pub fn axiom_smap_get(m: *mut c_void, key: *const i8) -> u64;
    pub fn axiom_smap_has(m: *mut c_void, key: *const i8) -> u64;
    pub fn axiom_smap_len(m: *mut c_void) -> u64;
    pub fn axiom_smap_remove(m: *mut c_void, key: *const i8) -> u64;
    pub fn axiom_smap_keys(m: *mut c_void) -> *mut c_void;
    pub fn axiom_smap_values(m: *mut c_void) -> *mut c_void;

    // Thread-Safe Refcounted Channel, Context Packets, Structured `spawn` & Native POSIX Socket Http
    pub fn axiom_chan_new() -> *mut c_void;
    pub fn axiom_chan_retain(c: *mut c_void);
    pub fn axiom_chan_send(c: *mut c_void, val: u64);
    pub fn axiom_chan_recv(c: *mut c_void) -> u64;
    pub fn axiom_chan_len(c: *mut c_void) -> u64;
    pub fn axiom_ctx_alloc(nwords: u64) -> *mut c_void;
    pub fn axiom_ctx_set(ctx: *mut c_void, idx: u64, val: u64);
    pub fn axiom_ctx_get(ctx: *mut c_void, idx: u64) -> u64;
    pub fn axiom_ctx_free(ctx: *mut c_void);
    pub fn axiom_spawn_task(fn_ptr: *mut c_void, ctx: *mut c_void);
    pub fn axiom_spawn_task_inline(fn_ptr: *mut c_void, w0: u64, w1: u64, w2: u64, w3: u64);
    pub fn axiom_ws_parallel_for(start: u64, end: u64, fn_ptr: *mut c_void, ctx: *mut c_void);
    pub fn axiom_ws_parallel_tasks(count: u64, fns: *mut c_void, ctxs: *mut c_void);
    pub fn axiom_atomic_add_u64(ptr: *mut c_void, val: u64);
    pub fn axiom_atomic_xor_u64(ptr: *mut c_void, val: u64);
    pub fn axiom_atomic_add_f64(ptr: *mut c_void, val: f64);
    pub fn axiom_spawn_wait_all();
    pub fn axiom_ws_pool_workers() -> u64;
    pub fn axiom_ws_pool_executed() -> u64;
    pub fn axiom_ws_pool_steals() -> u64;
    pub(crate) fn axiom_thread_work_get(work: *mut *mut c_void);
    pub(crate) fn axiom_thread_work_set(work: *const *mut c_void);
    pub(crate) fn ax_scope_stop_servers(scope: *mut c_void);
    pub fn axiom_net_http_serve_bg(port: u64, body: *const i8) -> u64;
    pub fn axiom_net_http_get(host: *const i8, port: u64, path: *const i8) -> *const i8;
    pub fn axiom_net_http_post(
        host: *const i8,
        port: u64,
        path: *const i8,
        body: *const i8,
    ) -> *const i8;
    pub fn axiom_net_set_client_idle_ms(ms: u64);

    // Programmable Unified-Memory Tensor + Reverse-Mode Autograd
    pub fn axiom_tensor_zeros(rows: u64, cols: u64) -> *mut c_void;
    pub fn axiom_tensor_fill(rows: u64, cols: u64, val: f64) -> *mut c_void;
    pub fn axiom_tensor_arange(rows: u64, cols: u64) -> *mut c_void;
    pub fn axiom_tensor_rows(t: *mut c_void) -> u64;
    pub fn axiom_tensor_cols(t: *mut c_void) -> u64;
    pub fn axiom_tensor_get(t: *mut c_void, r: u64, c: u64) -> f64;
    pub fn axiom_tensor_set(t: *mut c_void, r: u64, c: u64, val: f64);
    pub fn axiom_tensor_sum(t: *mut c_void) -> f64;
    pub fn axiom_tensor_add(a: *mut c_void, b: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_matmul(a: *mut c_void, b: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_gelu(a: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_softmax(a: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_rmsnorm(a: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_mse_loss(pred: *mut c_void, tgt: *mut c_void) -> f64;
    pub fn axiom_tensor_backward_mse(pred: *mut c_void, tgt: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_linear_backward_w(x: *mut c_void, dy: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_sgd_step(param: *mut c_void, grad: *mut c_void, lr: f64);
    pub fn axiom_tensor_save_gguf(t: *mut c_void, path: *const i8) -> u64;
    pub fn axiom_tensor_load_gguf(path: *const i8) -> *mut c_void;
    pub fn axiom_tensor_quantize_q4(t: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_matmul_q4(w: *mut c_void, x: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_transpose(t: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_silu(t: *mut c_void) -> *mut c_void;
    pub fn axiom_tensor_rope(t: *mut c_void, pos: u64) -> *mut c_void;
    pub fn axiom_tensor_argmax(t: *mut c_void) -> u64;

    // Zero-Leak Deterministic MVS Memory Telemetry & Destructors (v2.0)
    pub fn axiom_mem_live_allocs() -> u64;
    pub fn axiom_mem_freed_allocs() -> u64;
    pub(crate) fn ax_mem_track_alloc();
    pub(crate) fn ax_mem_track_free();
    pub fn axiom_vec_drop(v: *mut c_void);
    pub fn axiom_vec_last(v: *mut c_void) -> u64;
    pub fn axiom_vec_retain(v: *mut c_void);
    pub fn axiom_vec_u8_retain(v: *mut c_void);
    pub fn axiom_vec_f32_retain(v: *mut c_void);
    pub fn axiom_map_drop(m: *mut c_void);
    pub fn axiom_map_retain(m: *mut c_void);
    pub fn axiom_map_last(m: *mut c_void) -> u64;
    pub fn axiom_smap_drop(m: *mut c_void);
    pub fn axiom_smap_retain(m: *mut c_void);
    pub fn axiom_smap_last(m: *mut c_void) -> u64;
    pub fn axiom_strbuf_retain(sb: *mut c_void);
    pub fn axiom_chan_drop(c: *mut c_void);
    pub fn axiom_chan_last(c: *mut c_void) -> u64;
    pub fn axiom_tensor_drop(t: *mut c_void);
    pub fn axiom_tensor_retain(t: *mut c_void);
    pub fn axiom_kv_drop(kv: *mut c_void);
    pub fn axiom_gguf_drop(g: *mut c_void);
    pub fn axiom_http_router_drop(r: *mut c_void);

    // Multi-Tensor GGUF v3 Model Archive (F32 + Q4_0 + KV Metadata)
    pub fn axiom_gguf_new() -> *mut c_void;
    pub fn axiom_gguf_add_tensor(g: *mut c_void, name: *const i8, t: *mut c_void);
    pub fn axiom_gguf_add_q4_tensor(g: *mut c_void, name: *const i8, t: *mut c_void);
    pub fn axiom_gguf_set_meta_u64(g: *mut c_void, key: *const i8, val: u64);
    pub fn axiom_gguf_get_meta_u64(g: *mut c_void, key: *const i8) -> u64;
    pub fn axiom_gguf_save(g: *mut c_void, path: *const i8) -> u64;
    pub fn axiom_gguf_open(path: *const i8) -> *mut c_void;
    pub fn axiom_gguf_count(g: *mut c_void) -> u64;
    pub fn axiom_gguf_get_tensor(g: *mut c_void, name: *const i8) -> *mut c_void;

    // Autoregressive KvCache
    pub fn axiom_kv_new(max_seq: u64, head_dim: u64) -> *mut c_void;
    pub fn axiom_kv_append(kv: *mut c_void, k: *mut c_void, v: *mut c_void);
    pub fn axiom_kv_len(kv: *mut c_void) -> u64;
    pub fn axiom_kv_attend(kv: *mut c_void, q: *mut c_void) -> *mut c_void;

    // O(1) Scoped Bump Arena
    pub fn axiom_arena_enter();
    pub fn axiom_arena_exit();
    pub fn axiom_arena_freed_bytes() -> u64;

    // Multi-Route POSIX Socket HttpRouter & String Interpolation Helpers
    pub fn axiom_http_router_new() -> *mut c_void;
    pub fn axiom_http_router_route(r: *mut c_void, path: *const i8, body: *const i8);
    pub fn axiom_http_router_route_method(
        r: *mut c_void,
        method: *const i8,
        path: *const i8,
        body: *const i8,
    );
    pub fn axiom_http_router_route_fn(
        r: *mut c_void,
        method: *const i8,
        path: *const i8,
        fn_ptr: *mut c_void,
    );
    pub fn axiom_http_router_route_host(
        r: *mut c_void,
        method: *const i8,
        path: *const i8,
        call: unsafe extern "C" fn(*mut c_void, *const i8, *const i8) -> *mut i8,
        drop: unsafe extern "C" fn(*mut c_void),
        data: *mut c_void,
    );
    pub fn axiom_http_router_serve(r: *mut c_void, port: u64) -> u64;
    pub fn axiom_http_router_serve_async(r: *mut c_void, port: u64) -> u64;
    pub fn axiom_u64_to_str(v: u64) -> *const i8;
    pub fn axiom_i64_to_str(v: i64) -> *const i8;
    pub fn axiom_f64_rem(a: f64, b: f64) -> f64;
    pub fn axiom_f64_to_str(v: f64) -> *const i8;
    pub fn axiom_bool_to_str(v: u64) -> *const i8;

    // Native Str / Clock / Fs / Json helpers
    pub fn axiom_str_len(s: *const i8) -> u64;
    pub fn axiom_str_eq(a: *const i8, b: *const i8) -> u64;
    pub fn axiom_str_contains(hay: *const i8, needle: *const i8) -> u64;
    pub fn axiom_str_concat(a: *const i8, b: *const i8) -> *const i8;
    pub fn axiom_str_to_u64(s: *const i8) -> u64;
    pub fn axiom_str_slice(s: *const i8, start: u64, end: u64) -> *const i8;
    pub fn axiom_str_byte_at(s: *const i8, idx: u64) -> u64;
    pub fn axiom_str_find_byte(s: *const i8, byte: u64, from: u64) -> i64;
    fn axiom_str_eq_slice(s: *const i8, start: u64, len: u64, other: *const i8) -> i8;
    fn axiom_str_slice_eq(s: *const i8, s1: u64, l1: u64, s2: u64, l2: u64) -> i8;
    pub fn axiom_str_count_byte(s: *const i8, byte: u64) -> u64;
    pub fn axiom_str_parse_u64_at(s: *const i8, pos: u64) -> u64;
    pub fn axiom_strbuf_new() -> *mut c_void;
    pub fn axiom_strbuf_with_capacity(cap: u64) -> *mut c_void;
    pub fn axiom_strbuf_push_str(sb: *mut c_void, s: *const i8);
    pub fn axiom_strbuf_push_slice(sb: *mut c_void, s: *const i8, start: u64, end: u64);
    pub fn axiom_strbuf_push_byte(sb: *mut c_void, b: u64);
    pub fn axiom_strbuf_push_u64(sb: *mut c_void, v: u64);
    pub fn axiom_strbuf_len(sb: *mut c_void) -> u64;
    pub fn axiom_strbuf_clear(sb: *mut c_void);
    pub fn axiom_strbuf_as_str(sb: *mut c_void) -> *const i8;
    pub fn axiom_strbuf_borrow_str(sb: *mut c_void) -> *const i8;
    pub fn axiom_strbuf_drop(sb: *mut c_void);
    pub fn axiom_str_trim(s: *const i8) -> *const i8;
    pub fn axiom_str_starts_with(s: *const i8, pfx: *const i8) -> u64;
    pub fn axiom_str_ends_with(s: *const i8, sfx: *const i8) -> u64;
    pub fn axiom_str_replace(s: *const i8, from: *const i8, to: *const i8) -> *const i8;
    pub fn axiom_str_split(s: *const i8, delim: *const i8) -> *mut c_void;
    pub fn axiom_str_join(v: *mut c_void, sep: *const i8) -> *const i8;
    pub fn axiom_str_to_lower(s: *const i8) -> *const i8;
    pub fn axiom_str_to_upper(s: *const i8) -> *const i8;
    pub fn axiom_timer_us() -> u64;
    pub fn axiom_time_now_ms() -> u64;
    pub fn axiom_time_now_ns() -> u64;
    pub fn axiom_clock_now() -> u64;
    pub fn axiom_rand_next_u64() -> u64;
    pub fn axiom_rand_range(lo: u64, hi: u64) -> u64;
    pub fn ax_rand_pick(word: u64, lo: u64, hi: u64) -> u64;
    pub fn axiom_hal_set_virtual(seed: u64);
    pub fn axiom_hal_advance_us(delta_us: u64);
    pub fn axiom_hal_fs_inject_write_fault(fail_writes: u64);
    pub fn axiom_hal_net_register_route(port: u64, path: *const i8, body: *const i8);
    pub fn axiom_hal_net_inject_fault(drop_requests: u64);
    pub fn axiom_hal_reset_real();
    pub fn axiom_hal_is_virtual() -> u64;
    pub fn axiom_fs_read_text(path: *const i8) -> *const i8;
    pub fn axiom_fs_write_text(path: *const i8, content: *const i8) -> u64;
    fn axiom_console_str(s: *const i8);
    fn axiom_console_u64(v: u64);
    fn axiom_console_i64(v: i64);
    fn axiom_console_bool(v: u64);
    fn axiom_console_f64(v: f64);
    fn axiom_console_end();
    fn axiom_format_f64(value: f64, out: *mut c_char, cap: usize) -> usize;
    fn axiom_out_reset();
    fn axiom_out_str(s: *const i8);
    fn axiom_out_u64(v: u64);
    fn axiom_out_byte(b: u64);
    fn axiom_out_slice(s: *const i8, start: u64, len: u64);
    fn axiom_out_len() -> u64;
    fn axiom_out_snapshot() -> *const i8;
    fn axiom_out_write_file(path: *const i8) -> i8;
    fn axiom_out_write_exec_file(path: *const i8) -> i8;
    fn axiom_out_sign_macho(code_limit: u64);
    fn axiom_out_append_cert(target: *const i8, z3_proven: u64);
    fn axiom_io_read_sibling(base: *const i8, src: *const i8, start: u64, len: u64) -> *const i8;
    fn axiom_io_check_z3_buf() -> u64;
    pub fn axiom_io_argc() -> u64;
    pub fn axiom_io_arg(idx: u64) -> *const i8;
    pub fn axiom_io_read_file(path: *const i8) -> *const i8;
    pub fn axiom_io_env(name: *const i8) -> *const i8;
    pub fn axiom_io_exit(code: u64);
    pub fn axiom_json_get_u64(json: *const i8, key: *const i8) -> u64;
    pub fn axiom_json_get_str(json: *const i8, key: *const i8) -> *const i8;
    pub fn axiom_json_parse(json: *const i8) -> *mut c_void;
    pub fn axiom_json_doc_drop(doc: *mut c_void);
    pub fn axiom_json_doc_is_valid(doc: *mut c_void) -> u64;
    pub fn axiom_json_doc_len(doc: *mut c_void) -> u64;
    pub fn axiom_json_doc_has(doc: *mut c_void, key: *const i8) -> u64;
    pub fn axiom_json_doc_get_u64(doc: *mut c_void, key: *const i8) -> u64;
    pub fn axiom_json_doc_get_str(doc: *mut c_void, key: *const i8) -> *const i8;
    pub fn axiom_json_doc_get_bool(doc: *mut c_void, key: *const i8) -> u64;
}

pub(crate) fn format_f64(value: f64) -> String {
    let mut buf = [0u8; 400];
    let len = unsafe { axiom_format_f64(value, buf.as_mut_ptr() as *mut c_char, buf.len()) };
    String::from_utf8_lossy(&buf[..len.min(buf.len())]).into_owned()
}

/// Runs compiled code that starts at `code` and takes no arguments.
/// The JIT owns the buffer of the code until this returns.
/// The C invocation drains child tasks before returning. The caller
/// can then unmap its code on both the success and error paths.
pub(crate) unsafe fn run_code(code: *const c_void) -> Result<u64, JitError> {
    unsafe {
        let entry = std::mem::transmute::<*const c_void, extern "C" fn(*mut c_void) -> u64>(code);
        checked_entry(entry, std::ptr::null_mut())
    }
}

fn checked_entry(
    entry: extern "C" fn(*mut c_void) -> u64,
    ctx: *mut c_void,
) -> Result<u64, JitError> {
    let mut value = 0;
    let mut text: [c_char; AX_FAULT_TEXT] = [0; AX_FAULT_TEXT];
    match unsafe { axiom_checked_entry(entry, ctx, &mut value, text.as_mut_ptr()) } {
        0 => Ok(value),
        AX_RUN_EXIT => Err(JitError::Exit(value as i32)),
        _ => {
            let text = unsafe { CStr::from_ptr(text.as_ptr()) };
            Err(JitError::Fault(text.to_string_lossy().into_owned()))
        }
    }
}

/// Calls the C runtime for the interpreter. A fault comes back as an error and does not end the
/// process. It jumps over the frame of `f`, which must not own anything that has to be dropped.
pub fn checked_call<R: Copy, F: Fn() -> R>(f: F) -> Result<R, JitError> {
    struct Call<F, R> {
        f: F,
        result: Option<R>,
    }
    extern "C" fn entry<R, F: Fn() -> R>(call: *mut c_void) -> u64 {
        let call = unsafe { &mut *call.cast::<Call<F, R>>() };
        call.result = Some((call.f)());
        0
    }
    let mut call = Call { f, result: None };
    checked_entry(entry::<R, F>, std::ptr::from_mut(&mut call).cast())?;
    Ok(call.result.expect("the call returned"))
}

/// Resolve a native runtime symbol address for zero-LLVM in-process JIT dispatch.
/// Returns `(raw_fn_addr, returns_f64_in_fp_reg)`.
pub fn lookup_jit_runtime_symbol(sym: &str) -> Option<(u64, bool)> {
    let pair = match sym {
        "axiom_table_load" => (axiom_table_load as *const () as usize as u64, false),
        "axiom_table_store" => (axiom_table_store as *const () as usize as u64, false),
        "axiom_table_insert" => (axiom_table_insert as *const () as usize as u64, false),
        "axiom_table_len" => (axiom_table_len as *const () as usize as u64, false),
        "axiom_table_clear" => (axiom_table_clear as *const () as usize as u64, false),
        "axiom_table_reserve" => (axiom_table_reserve as *const () as usize as u64, false),
        "axiom_table_fill_seq" => (axiom_table_fill_seq as *const () as usize as u64, false),
        "axiom_table_sum" => (axiom_table_sum as *const () as usize as u64, false),
        "axiom_table_add_all" => (axiom_table_add_all as *const () as usize as u64, false),
        "axiom_vec_map_reduce" => (axiom_vec_map_reduce as *const () as usize as u64, false),
        "axiom_checked_reduce" => (axiom_checked_reduce as *const () as usize as u64, false),
        "axiom_checked_map" => (axiom_checked_map as *const () as usize as u64, false),
        "axiom_checked_map_range" => (axiom_checked_map_range as *const () as usize as u64, false),
        "axiom_vec_new" => (axiom_vec_new as *const () as usize as u64, false),
        "axiom_vec_zeroed" => (axiom_vec_zeroed as *const () as usize as u64, false),
        "axiom_vec_with_capacity" => (axiom_vec_with_capacity as *const () as usize as u64, false),
        "axiom_vec_reserve" => (axiom_vec_reserve as *const () as usize as u64, false),
        "axiom_vec_push" => (axiom_vec_push as *const () as usize as u64, false),
        "axiom_vec_get" => (axiom_vec_get as *const () as usize as u64, false),
        "axiom_vec_set" => (axiom_vec_set as *const () as usize as u64, false),
        "axiom_vec_get_unchecked" => (axiom_vec_get_unchecked as *const () as usize as u64, false),
        "axiom_vec_set_unchecked" => (axiom_vec_set_unchecked as *const () as usize as u64, false),
        "axiom_vec_len" => (axiom_vec_len as *const () as usize as u64, false),
        "axiom_vec_pop" => (axiom_vec_pop as *const () as usize as u64, false),
        "axiom_vec_get_wide" => (axiom_vec_get_wide as *const () as usize as u64, false),
        "axiom_vec_set_wide" => (axiom_vec_set_wide as *const () as usize as u64, false),
        "axiom_vec_push_wide" => (axiom_vec_push_wide as *const () as usize as u64, false),
        "axiom_vec_reserve_wide" => (axiom_vec_reserve_wide as *const () as usize as u64, false),
        "axiom_vec_sort" => (axiom_vec_sort as *const () as usize as u64, false),
        "axiom_vec_sort_i64" => (axiom_vec_sort_i64 as *const () as usize as u64, false),
        "axiom_vec_sort_f64" => (axiom_vec_sort_f64 as *const () as usize as u64, false),
        "axiom_vec_sort_str" => (axiom_vec_sort_str as *const () as usize as u64, false),
        "axiom_vec_reverse" => (axiom_vec_reverse as *const () as usize as u64, false),
        "axiom_vec_clear" => (axiom_vec_clear as *const () as usize as u64, false),
        "axiom_vec_slice" => (axiom_vec_slice as *const () as usize as u64, false),
        "axiom_vec_contains" => (axiom_vec_contains as *const () as usize as u64, false),
        "axiom_vec_contains_f64" => (axiom_vec_contains_f64 as *const () as usize as u64, false),
        "axiom_vec_contains_str" => (axiom_vec_contains_str as *const () as usize as u64, false),
        "axiom_vec_sum" => (axiom_vec_sum as *const () as usize as u64, false),
        "axiom_vec_bytes" => (axiom_vec_bytes as *const () as usize as u64, false),
        "axiom_vec_u8_new" => (axiom_vec_u8_new as *const () as usize as u64, false),
        "axiom_vec_u8_zeroed" => (axiom_vec_u8_zeroed as *const () as usize as u64, false),
        "axiom_vec_u8_with_capacity" => (
            axiom_vec_u8_with_capacity as *const () as usize as u64,
            false,
        ),
        "axiom_vec_u8_reserve" => (axiom_vec_u8_reserve as *const () as usize as u64, false),
        "axiom_vec_u8_drop" => (axiom_vec_u8_drop as *const () as usize as u64, false),
        "axiom_vec_u8_push" => (axiom_vec_u8_push as *const () as usize as u64, false),
        "axiom_vec_u8_get" => (axiom_vec_u8_get as *const () as usize as u64, false),
        "axiom_vec_u8_set" => (axiom_vec_u8_set as *const () as usize as u64, false),
        "axiom_vec_u8_get_unchecked" => (
            axiom_vec_u8_get_unchecked as *const () as usize as u64,
            false,
        ),
        "axiom_vec_u8_set_unchecked" => (
            axiom_vec_u8_set_unchecked as *const () as usize as u64,
            false,
        ),
        "axiom_vec_u8_len" => (axiom_vec_u8_len as *const () as usize as u64, false),
        "axiom_vec_u8_pop" => (axiom_vec_u8_pop as *const () as usize as u64, false),
        "axiom_vec_u8_sum" => (axiom_vec_u8_sum as *const () as usize as u64, false),
        "axiom_vec_u8_freeze_utf8" => {
            (axiom_vec_u8_freeze_utf8 as *const () as usize as u64, false)
        }
        "axiom_vec_u8_copy_utf8" => (axiom_vec_u8_copy_utf8 as *const () as usize as u64, false),
        "axiom_vec_u8_crc32" => (axiom_vec_u8_crc32 as *const () as usize as u64, false),
        "axiom_vec_u8_from_base64" => {
            (axiom_vec_u8_from_base64 as *const () as usize as u64, false)
        }
        "axiom_vec_u8_to_base64" => (axiom_vec_u8_to_base64 as *const () as usize as u64, false),
        "axiom_vec_u8_crc32c" => (axiom_vec_u8_crc32c as *const () as usize as u64, false),
        "axiom_vec_u8_sha256" => (axiom_vec_u8_sha256 as *const () as usize as u64, false),
        "axiom_vec_u8_utf8_prefix" => {
            (axiom_vec_u8_utf8_prefix as *const () as usize as u64, false)
        }
        "axiom_vec_u8_bytes" => (axiom_vec_u8_bytes as *const () as usize as u64, false),
        "axiom_vec_f32_new" => (axiom_vec_f32_new as *const () as usize as u64, false),
        "axiom_vec_f32_with_capacity" => (
            axiom_vec_f32_with_capacity as *const () as usize as u64,
            false,
        ),
        "axiom_vec_f32_reserve" => (axiom_vec_f32_reserve as *const () as usize as u64, false),
        "axiom_vec_f32_drop" => (axiom_vec_f32_drop as *const () as usize as u64, false),
        "axiom_vec_f32_push" => (axiom_vec_f32_push as *const () as usize as u64, false),
        "axiom_vec_f32_get" => (axiom_vec_f32_get as *const () as usize as u64, true),
        "axiom_vec_f32_set" => (axiom_vec_f32_set as *const () as usize as u64, false),
        "axiom_vec_f32_get_unchecked" => (
            axiom_vec_f32_get_unchecked as *const () as usize as u64,
            true,
        ),
        "axiom_vec_f32_set_unchecked" => (
            axiom_vec_f32_set_unchecked as *const () as usize as u64,
            false,
        ),
        "axiom_vec_f32_len" => (axiom_vec_f32_len as *const () as usize as u64, false),
        "axiom_vec_f32_pop" => (axiom_vec_f32_pop as *const () as usize as u64, true),
        "axiom_vec_f32_sum" => (axiom_vec_f32_sum as *const () as usize as u64, true),
        "axiom_vec_f32_bytes" => (axiom_vec_f32_bytes as *const () as usize as u64, false),
        "axiom_map_new" => (axiom_map_new as *const () as usize as u64, false),
        "axiom_map_with_capacity" => (axiom_map_with_capacity as *const () as usize as u64, false),
        "axiom_map_reserve" => (axiom_map_reserve as *const () as usize as u64, false),
        "axiom_map_set" => (axiom_map_set as *const () as usize as u64, false),
        "axiom_map_packet" => (axiom_map_packet as *const () as usize as u64, false),
        "axiom_map_get" => (axiom_map_get as *const () as usize as u64, false),
        "axiom_map_has" => (axiom_map_has as *const () as usize as u64, false),
        "axiom_map_len" => (axiom_map_len as *const () as usize as u64, false),
        "axiom_map_remove" => (axiom_map_remove as *const () as usize as u64, false),
        "axiom_map_clear" => (axiom_map_clear as *const () as usize as u64, false),
        "axiom_smap_clear" => (axiom_smap_clear as *const () as usize as u64, false),
        "axiom_map_keys" => (axiom_map_keys as *const () as usize as u64, false),
        "axiom_map_values" => (axiom_map_values as *const () as usize as u64, false),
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
        "axiom_gpu_gemv_q4_f16" => (axiom_gpu_gemv_q4_f16 as *const () as usize as u64, true),
        "axiom_vec_sum_f64" => (axiom_vec_sum_f64 as *const () as usize as u64, true),
        "axiom_smap_new" => (axiom_smap_new as *const () as usize as u64, false),
        "axiom_smap_with_capacity" => {
            (axiom_smap_with_capacity as *const () as usize as u64, false)
        }
        "axiom_smap_reserve" => (axiom_smap_reserve as *const () as usize as u64, false),
        "axiom_smap_set" => (axiom_smap_set as *const () as usize as u64, false),
        "axiom_smap_packet" => (axiom_smap_packet as *const () as usize as u64, false),
        "axiom_smap_get" => (axiom_smap_get as *const () as usize as u64, false),
        "axiom_smap_has" => (axiom_smap_has as *const () as usize as u64, false),
        "axiom_smap_len" => (axiom_smap_len as *const () as usize as u64, false),
        "axiom_smap_remove" => (axiom_smap_remove as *const () as usize as u64, false),
        "axiom_smap_keys" => (axiom_smap_keys as *const () as usize as u64, false),
        "axiom_smap_values" => (axiom_smap_values as *const () as usize as u64, false),
        "axiom_chan_new" => (axiom_chan_new as *const () as usize as u64, false),
        "axiom_chan_retain" => (axiom_chan_retain as *const () as usize as u64, false),
        "axiom_chan_send" => (axiom_chan_send as *const () as usize as u64, false),
        "axiom_chan_recv" => (axiom_chan_recv as *const () as usize as u64, false),
        "axiom_chan_len" => (axiom_chan_len as *const () as usize as u64, false),
        "axiom_ctx_alloc" => (axiom_ctx_alloc as *const () as usize as u64, false),
        "axiom_ctx_set" => (axiom_ctx_set as *const () as usize as u64, false),
        "axiom_ctx_get" => (axiom_ctx_get as *const () as usize as u64, false),
        "axiom_ctx_free" => (axiom_ctx_free as *const () as usize as u64, false),
        "axiom_spawn_task" => (axiom_spawn_task as *const () as usize as u64, false),
        "axiom_spawn_task_inline" => (axiom_spawn_task_inline as *const () as usize as u64, false),
        "axiom_ws_parallel_for" => (axiom_ws_parallel_for as *const () as usize as u64, false),
        "axiom_ws_parallel_tasks" => (axiom_ws_parallel_tasks as *const () as usize as u64, false),
        "axiom_atomic_add_u64" => (axiom_atomic_add_u64 as *const () as usize as u64, false),
        "axiom_atomic_xor_u64" => (axiom_atomic_xor_u64 as *const () as usize as u64, false),
        "axiom_atomic_add_f64" => (axiom_atomic_add_f64 as *const () as usize as u64, false),
        "axiom_spawn_wait_all" => (axiom_spawn_wait_all as *const () as usize as u64, false),
        "axiom_ws_pool_workers" => (axiom_ws_pool_workers as *const () as usize as u64, false),
        "axiom_ws_pool_executed" => (axiom_ws_pool_executed as *const () as usize as u64, false),
        "axiom_ws_pool_steals" => (axiom_ws_pool_steals as *const () as usize as u64, false),
        "axiom_net_http_serve_bg" => (axiom_net_http_serve_bg as *const () as usize as u64, false),
        "axiom_net_http_get" => (axiom_net_http_get as *const () as usize as u64, false),
        "axiom_net_http_post" => (axiom_net_http_post as *const () as usize as u64, false),
        "axiom_tensor_zeros" => (axiom_tensor_zeros as *const () as usize as u64, false),
        "axiom_tensor_fill" => (axiom_tensor_fill as *const () as usize as u64, false),
        "axiom_tensor_arange" => (axiom_tensor_arange as *const () as usize as u64, false),
        "axiom_tensor_rows" => (axiom_tensor_rows as *const () as usize as u64, false),
        "axiom_tensor_cols" => (axiom_tensor_cols as *const () as usize as u64, false),
        "axiom_tensor_get" => (axiom_tensor_get as *const () as usize as u64, true),
        "axiom_tensor_set" => (axiom_tensor_set as *const () as usize as u64, false),
        "axiom_tensor_sum" => (axiom_tensor_sum as *const () as usize as u64, true),
        "axiom_tensor_add" => (axiom_tensor_add as *const () as usize as u64, false),
        "axiom_tensor_matmul" => (axiom_tensor_matmul as *const () as usize as u64, false),
        "axiom_tensor_gelu" => (axiom_tensor_gelu as *const () as usize as u64, false),
        "axiom_tensor_softmax" => (axiom_tensor_softmax as *const () as usize as u64, false),
        "axiom_tensor_rmsnorm" => (axiom_tensor_rmsnorm as *const () as usize as u64, false),
        "axiom_tensor_mse_loss" => (axiom_tensor_mse_loss as *const () as usize as u64, true),
        "axiom_tensor_backward_mse" => (
            axiom_tensor_backward_mse as *const () as usize as u64,
            false,
        ),
        "axiom_tensor_linear_backward_w" => (
            axiom_tensor_linear_backward_w as *const () as usize as u64,
            false,
        ),
        "axiom_tensor_sgd_step" => (axiom_tensor_sgd_step as *const () as usize as u64, false),
        "axiom_tensor_save_gguf" => (axiom_tensor_save_gguf as *const () as usize as u64, false),
        "axiom_tensor_load_gguf" => (axiom_tensor_load_gguf as *const () as usize as u64, false),
        "axiom_tensor_quantize_q4" => {
            (axiom_tensor_quantize_q4 as *const () as usize as u64, false)
        }
        "axiom_tensor_matmul_q4" => (axiom_tensor_matmul_q4 as *const () as usize as u64, false),
        "axiom_tensor_transpose" => (axiom_tensor_transpose as *const () as usize as u64, false),
        "axiom_tensor_silu" => (axiom_tensor_silu as *const () as usize as u64, false),
        "axiom_tensor_rope" => (axiom_tensor_rope as *const () as usize as u64, false),
        "axiom_tensor_argmax" => (axiom_tensor_argmax as *const () as usize as u64, false),
        "axiom_mem_live_allocs" => (axiom_mem_live_allocs as *const () as usize as u64, false),
        "axiom_mem_freed_allocs" => (axiom_mem_freed_allocs as *const () as usize as u64, false),
        "axiom_vec_drop" => (axiom_vec_drop as *const () as usize as u64, false),
        "axiom_vec_last" => (axiom_vec_last as *const () as usize as u64, false),
        "axiom_vec_retain" => (axiom_vec_retain as *const () as usize as u64, false),
        "axiom_vec_u8_retain" => (axiom_vec_u8_retain as *const () as usize as u64, false),
        "axiom_vec_f32_retain" => (axiom_vec_f32_retain as *const () as usize as u64, false),
        "axiom_map_drop" => (axiom_map_drop as *const () as usize as u64, false),
        "axiom_map_retain" => (axiom_map_retain as *const () as usize as u64, false),
        "axiom_smap_drop" => (axiom_smap_drop as *const () as usize as u64, false),
        "axiom_smap_retain" => (axiom_smap_retain as *const () as usize as u64, false),
        "axiom_strbuf_retain" => (axiom_strbuf_retain as *const () as usize as u64, false),
        "axiom_map_last" => (axiom_map_last as *const () as usize as u64, false),
        "axiom_smap_last" => (axiom_smap_last as *const () as usize as u64, false),
        "axiom_chan_last" => (axiom_chan_last as *const () as usize as u64, false),
        "axiom_chan_drop" => (axiom_chan_drop as *const () as usize as u64, false),
        "axiom_tensor_drop" => (axiom_tensor_drop as *const () as usize as u64, false),
        "axiom_tensor_retain" => (axiom_tensor_retain as *const () as usize as u64, false),
        "axiom_kv_drop" => (axiom_kv_drop as *const () as usize as u64, false),
        "axiom_gguf_drop" => (axiom_gguf_drop as *const () as usize as u64, false),
        "axiom_http_router_drop" => (axiom_http_router_drop as *const () as usize as u64, false),
        "axiom_gguf_new" => (axiom_gguf_new as *const () as usize as u64, false),
        "axiom_gguf_add_tensor" => (axiom_gguf_add_tensor as *const () as usize as u64, false),
        "axiom_gguf_add_q4_tensor" => {
            (axiom_gguf_add_q4_tensor as *const () as usize as u64, false)
        }
        "axiom_gguf_set_meta_u64" => (axiom_gguf_set_meta_u64 as *const () as usize as u64, false),
        "axiom_gguf_get_meta_u64" => (axiom_gguf_get_meta_u64 as *const () as usize as u64, false),
        "axiom_gguf_save" => (axiom_gguf_save as *const () as usize as u64, false),
        "axiom_gguf_open" => (axiom_gguf_open as *const () as usize as u64, false),
        "axiom_gguf_count" => (axiom_gguf_count as *const () as usize as u64, false),
        "axiom_gguf_get_tensor" => (axiom_gguf_get_tensor as *const () as usize as u64, false),
        "axiom_kv_new" => (axiom_kv_new as *const () as usize as u64, false),
        "axiom_kv_append" => (axiom_kv_append as *const () as usize as u64, false),
        "axiom_kv_len" => (axiom_kv_len as *const () as usize as u64, false),
        "axiom_kv_attend" => (axiom_kv_attend as *const () as usize as u64, false),
        "axiom_arena_enter" => (axiom_arena_enter as *const () as usize as u64, false),
        "axiom_arena_exit" => (axiom_arena_exit as *const () as usize as u64, false),
        "axiom_arena_freed_bytes" => (axiom_arena_freed_bytes as *const () as usize as u64, false),
        "axiom_http_router_new" => (axiom_http_router_new as *const () as usize as u64, false),
        "axiom_http_router_route" => (axiom_http_router_route as *const () as usize as u64, false),
        "axiom_http_router_route_method" => (
            axiom_http_router_route_method as *const () as usize as u64,
            false,
        ),
        "axiom_http_router_route_fn" => (
            axiom_http_router_route_fn as *const () as usize as u64,
            false,
        ),
        "axiom_http_router_serve" => (axiom_http_router_serve as *const () as usize as u64, false),
        "axiom_http_router_serve_async" => (
            axiom_http_router_serve_async as *const () as usize as u64,
            false,
        ),
        "axiom_u64_to_str" => (axiom_u64_to_str as *const () as usize as u64, false),
        "axiom_i64_to_str" => (axiom_i64_to_str as *const () as usize as u64, false),
        "axiom_f64_rem" => (axiom_f64_rem as *const () as usize as u64, true),
        "axiom_f64_to_str" => (axiom_f64_to_str as *const () as usize as u64, false),
        "axiom_bool_to_str" => (axiom_bool_to_str as *const () as usize as u64, false),
        "axiom_str_len" => (axiom_str_len as *const () as usize as u64, false),
        "axiom_str_eq" => (axiom_str_eq as *const () as usize as u64, false),
        "axiom_str_eq_slice" => (axiom_str_eq_slice as *const () as usize as u64, false),
        "axiom_str_slice_eq" => (axiom_str_slice_eq as *const () as usize as u64, false),
        "axiom_str_contains" => (axiom_str_contains as *const () as usize as u64, false),
        "axiom_str_concat" => (axiom_str_concat as *const () as usize as u64, false),
        "axiom_str_to_u64" => (axiom_str_to_u64 as *const () as usize as u64, false),
        "axiom_str_slice" => (axiom_str_slice as *const () as usize as u64, false),
        "axiom_str_byte_at" => (axiom_str_byte_at as *const () as usize as u64, false),
        "axiom_str_find_byte" => (axiom_str_find_byte as *const () as usize as u64, false),
        "axiom_str_count_byte" => (axiom_str_count_byte as *const () as usize as u64, false),
        "axiom_str_parse_u64_at" => (axiom_str_parse_u64_at as *const () as usize as u64, false),
        "axiom_strbuf_new" => (axiom_strbuf_new as *const () as usize as u64, false),
        "axiom_strbuf_with_capacity" => (
            axiom_strbuf_with_capacity as *const () as usize as u64,
            false,
        ),
        "axiom_strbuf_push_str" => (axiom_strbuf_push_str as *const () as usize as u64, false),
        "axiom_strbuf_push_slice" => (axiom_strbuf_push_slice as *const () as usize as u64, false),
        "axiom_strbuf_push_byte" => (axiom_strbuf_push_byte as *const () as usize as u64, false),
        "axiom_strbuf_push_u64" => (axiom_strbuf_push_u64 as *const () as usize as u64, false),
        "axiom_strbuf_len" => (axiom_strbuf_len as *const () as usize as u64, false),
        "axiom_strbuf_clear" => (axiom_strbuf_clear as *const () as usize as u64, false),
        "axiom_strbuf_as_str" => (axiom_strbuf_as_str as *const () as usize as u64, false),
        "axiom_strbuf_borrow_str" => (axiom_strbuf_borrow_str as *const () as usize as u64, false),
        "axiom_strbuf_drop" => (axiom_strbuf_drop as *const () as usize as u64, false),
        "axiom_str_trim" => (axiom_str_trim as *const () as usize as u64, false),
        "axiom_str_starts_with" => (axiom_str_starts_with as *const () as usize as u64, false),
        "axiom_str_ends_with" => (axiom_str_ends_with as *const () as usize as u64, false),
        "axiom_str_replace" => (axiom_str_replace as *const () as usize as u64, false),
        "axiom_str_split" => (axiom_str_split as *const () as usize as u64, false),
        "axiom_str_join" => (axiom_str_join as *const () as usize as u64, false),
        "axiom_str_to_lower" => (axiom_str_to_lower as *const () as usize as u64, false),
        "axiom_str_to_upper" => (axiom_str_to_upper as *const () as usize as u64, false),
        "axiom_timer_us" => (axiom_timer_us as *const () as usize as u64, false),
        "axiom_time_now_ms" => (axiom_time_now_ms as *const () as usize as u64, false),
        "axiom_time_now_ns" => (axiom_time_now_ns as *const () as usize as u64, false),
        "axiom_clock_now" => (axiom_clock_now as *const () as usize as u64, false),
        "axiom_rand_next_u64" => (axiom_rand_next_u64 as *const () as usize as u64, false),
        "axiom_rand_range" => (axiom_rand_range as *const () as usize as u64, false),
        "axiom_fs_read_text" => (axiom_fs_read_text as *const () as usize as u64, false),
        "axiom_fs_write_text" => (axiom_fs_write_text as *const () as usize as u64, false),
        "axiom_console_str" => (axiom_console_str as *const () as usize as u64, false),
        "axiom_console_u64" => (axiom_console_u64 as *const () as usize as u64, false),
        "axiom_console_i64" => (axiom_console_i64 as *const () as usize as u64, false),
        "axiom_console_bool" => (axiom_console_bool as *const () as usize as u64, false),
        "axiom_console_f64" => (axiom_console_f64 as *const () as usize as u64, false),
        "axiom_console_end" => (axiom_console_end as *const () as usize as u64, false),
        "axiom_out_reset" => (axiom_out_reset as *const () as usize as u64, false),
        "axiom_out_str" => (axiom_out_str as *const () as usize as u64, false),
        "axiom_out_u64" => (axiom_out_u64 as *const () as usize as u64, false),
        "axiom_out_byte" => (axiom_out_byte as *const () as usize as u64, false),
        "axiom_out_slice" => (axiom_out_slice as *const () as usize as u64, false),
        "axiom_out_len" => (axiom_out_len as *const () as usize as u64, false),
        "axiom_out_snapshot" => (axiom_out_snapshot as *const () as usize as u64, false),
        "axiom_out_write_file" => (axiom_out_write_file as *const () as usize as u64, false),
        "axiom_out_write_exec_file" => (
            axiom_out_write_exec_file as *const () as usize as u64,
            false,
        ),
        "axiom_out_sign_macho" => (axiom_out_sign_macho as *const () as usize as u64, false),
        "axiom_out_append_cert" => (axiom_out_append_cert as *const () as usize as u64, false),
        "axiom_io_read_sibling" => (axiom_io_read_sibling as *const () as usize as u64, false),
        "axiom_io_check_z3_buf" => (axiom_io_check_z3_buf as *const () as usize as u64, false),
        "axiom_io_argc" => (axiom_io_argc as *const () as usize as u64, false),
        "axiom_io_arg" => (axiom_io_arg as *const () as usize as u64, false),
        "axiom_io_read_file" => (axiom_io_read_file as *const () as usize as u64, false),
        "axiom_io_env" => (axiom_io_env as *const () as usize as u64, false),
        "axiom_io_exit" => (axiom_io_exit as *const () as usize as u64, false),
        "axiom_json_get_u64" => (axiom_json_get_u64 as *const () as usize as u64, false),
        "axiom_json_get_str" => (axiom_json_get_str as *const () as usize as u64, false),
        "axiom_json_parse" => (axiom_json_parse as *const () as usize as u64, false),
        "axiom_json_doc_drop" => (axiom_json_doc_drop as *const () as usize as u64, false),
        "axiom_json_doc_is_valid" => (axiom_json_doc_is_valid as *const () as usize as u64, false),
        "axiom_json_doc_len" => (axiom_json_doc_len as *const () as usize as u64, false),
        "axiom_json_doc_has" => (axiom_json_doc_has as *const () as usize as u64, false),
        "axiom_json_doc_get_u64" => (axiom_json_doc_get_u64 as *const () as usize as u64, false),
        "axiom_json_doc_get_str" => (axiom_json_doc_get_str as *const () as usize as u64, false),
        "malloc" => (malloc as *const () as usize as u64, false),
        "free" => (free as *const () as usize as u64, false),
        "axiom_json_doc_get_bool" => (axiom_json_doc_get_bool as *const () as usize as u64, false),
        _ => return None,
    };
    Some(pair)
}

static VIRTUAL_HAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// RAII guard enabling Axiom's deterministic virtual OS HAL (`AxHal`) for native JIT DST.
/// Serializes process-global HAL reconfiguration and always restores the real OS HAL on drop.
pub struct VirtualHalGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl VirtualHalGuard {
    pub fn enter(seed: u64) -> Self {
        let lock = VIRTUAL_HAL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        unsafe { axiom_hal_set_virtual(seed) };
        Self { _lock: lock }
    }

    pub fn advance_us(&self, delta_us: u64) {
        unsafe { axiom_hal_advance_us(delta_us) };
    }

    pub fn inject_fs_write_fault(&self, fail_writes: bool) {
        unsafe { axiom_hal_fs_inject_write_fault(u64::from(fail_writes)) };
    }

    pub fn register_http_route(&self, port: u64, path: &str, body: &str) {
        if let (Ok(cp), Ok(cb)) = (std::ffi::CString::new(path), std::ffi::CString::new(body)) {
            unsafe { axiom_hal_net_register_route(port, cp.as_ptr(), cb.as_ptr()) };
        }
    }

    pub fn inject_net_fault(&self, drop_requests: bool) {
        unsafe { axiom_hal_net_inject_fault(u64::from(drop_requests)) };
    }
}

impl Drop for VirtualHalGuard {
    fn drop(&mut self) {
        unsafe { axiom_hal_reset_real() };
    }
}

#[cfg(test)]
mod hal_tests {
    use super::*;

    #[test]
    fn a_checked_call_returns_a_value_or_the_fault() {
        for _ in 0..2 {
            let big = checked_call(|| unsafe { axiom_tensor_zeros(u64::MAX, 4) });
            assert_eq!(big, Err(JitError::Fault("arithmetic overflow".into())));
            let rows = checked_call(|| unsafe { axiom_tensor_rows(axiom_tensor_zeros(2, 3)) });
            assert_eq!(rows, Ok(2));
        }
    }

    #[test]
    fn virtual_hal_deterministic_clock_time_and_rng_and_restores_real_on_drop() {
        // Concurrent simulation tests may enter their own virtual HAL
        // between samples. Inspect global state under the same lock.
        let assert_real = || {
            let _lock = VIRTUAL_HAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(unsafe { axiom_hal_is_virtual() }, 0);
        };
        assert_real();
        let sample = |seed: u64| {
            let guard = VirtualHalGuard::enter(seed);
            assert_eq!(unsafe { axiom_hal_is_virtual() }, 1);
            let t0 = unsafe { axiom_time_now_ns() };
            guard.advance_us(500);
            let t1 = unsafe { axiom_time_now_ns() };
            assert_eq!(t1 - t0, 501_000);
            let us = unsafe { axiom_timer_us() };
            let c0 = unsafe { axiom_clock_now() };
            let c1 = unsafe { axiom_clock_now() };
            let r0 = unsafe { axiom_rand_next_u64() };
            let r1 = unsafe { axiom_rand_next_u64() };
            (t0, t1, us, c0, c1, r0, r1)
        };
        let a = sample(0x1234);
        assert_real();
        let b = sample(0x1234);
        let c = sample(0x5678);
        assert_eq!(a, b);
        assert_ne!(a.5, c.5);
        assert_real();

        // Verify virtual in-memory Fs isolation + fault injection (zero host disk I/O!)
        {
            let guard = VirtualHalGuard::enter(0xCAFE);
            let p = std::ffi::CString::new("/virtual_nonexistent_dir/state.txt").unwrap();
            let v1 = std::ffi::CString::new("hello-dst").unwrap();
            let v2 = std::ffi::CString::new("should-fail").unwrap();
            assert_eq!(unsafe { axiom_fs_write_text(p.as_ptr(), v1.as_ptr()) }, 1);
            let read1 = unsafe { std::ffi::CStr::from_ptr(axiom_fs_read_text(p.as_ptr())) }
                .to_str()
                .unwrap()
                .to_string();
            assert_eq!(read1, "hello-dst");

            guard.inject_fs_write_fault(true);
            assert_eq!(unsafe { axiom_fs_write_text(p.as_ptr(), v2.as_ptr()) }, 0);
            let read2 = unsafe { std::ffi::CStr::from_ptr(axiom_fs_read_text(p.as_ptr())) }
                .to_str()
                .unwrap()
                .to_string();
            assert_eq!(read2, "hello-dst");
            guard.inject_fs_write_fault(false);

            // Verify deterministic zero-socket virtual Net HAL + fault injection
            let host = std::ffi::CString::new("127.0.0.1").unwrap();
            let path = std::ffi::CString::new("/health").unwrap();
            let fallback = std::ffi::CString::new("ok-bg").unwrap();
            let vport = unsafe { axiom_net_http_serve_bg(0, fallback.as_ptr()) };
            assert_eq!(vport, 18080);
            let r_bg = unsafe {
                std::ffi::CStr::from_ptr(axiom_net_http_get(host.as_ptr(), vport, path.as_ptr()))
            }
            .to_str()
            .unwrap()
            .to_string();
            assert_eq!(r_bg, "ok-bg");

            guard.register_http_route(vport, "/health", "{\"status\":200}");
            let r_exact = unsafe {
                std::ffi::CStr::from_ptr(axiom_net_http_get(host.as_ptr(), vport, path.as_ptr()))
            }
            .to_str()
            .unwrap()
            .to_string();
            assert_eq!(r_exact, "{\"status\":200}");

            guard.inject_net_fault(true);
            let r_drop = unsafe {
                std::ffi::CStr::from_ptr(axiom_net_http_get(host.as_ptr(), vport, path.as_ptr()))
            }
            .to_str()
            .unwrap()
            .to_string();
            assert_eq!(r_drop, "");
            guard.inject_net_fault(false);
        }
        assert_real();
    }
}
