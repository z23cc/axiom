#pragma once

#include <math.h>
#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

static const size_t AXIOM_PAGE = 16384; // Apple Silicon 16KB hardware page alignment

static inline size_t align_page(size_t bytes) {
    if (bytes == 0) return AXIOM_PAGE;
    return (bytes + AXIOM_PAGE - 1) & ~(AXIOM_PAGE - 1);
}

#ifdef AXIOM_METAL
// Metal's no-copy buffers require both the address and length to be page aligned.
#define AX_BUFFER_ALIGNMENT AXIOM_PAGE
static inline size_t ax_buffer_size(size_t bytes) { return align_page(bytes); }
static inline _Float16 ax_f32_to_f16(float value) { return (_Float16)value; }
static inline float ax_f16_to_f32(_Float16 value) { return (float)value; }
#else
#define AX_BUFFER_ALIGNMENT 64
static inline size_t ax_buffer_size(size_t bytes) { return bytes ? bytes : AX_BUFFER_ALIGNMENT; }
static inline uint16_t ax_f32_to_f16(float f) {
    uint32_t x = 0;
    memcpy(&x, &f, 4);
    uint32_t sign = (x >> 16) & 0x8000u;
    int32_t exp = (int32_t)((x >> 23) & 0xFFu) - 127 + 15;
    uint32_t mant = x & 0x7FFFFFu;
    if (exp <= 0) return (uint16_t)sign;
    if (exp >= 31) return (uint16_t)(sign | 0x7C00u);
    return (uint16_t)(sign | ((uint32_t)exp << 10) | (mant >> 13));
}
static inline float ax_f16_to_f32(uint16_t h) {
    uint32_t sign = (uint32_t)(h & 0x8000u) << 16;
    uint32_t exp = (h >> 10) & 0x1Fu;
    uint32_t mant = h & 0x3FFu;
    uint32_t out = 0;
    if (exp == 0) {
        out = sign;
    } else if (exp == 31) {
        out = sign | 0x7F800000u | (mant << 13);
    } else {
        out = sign | ((exp + 112u) << 23) | (mant << 13);
    }
    float f = 0.0f;
    memcpy(&f, &out, 4);
    return f;
}
#endif

typedef struct AxWaiter AxWaiter;
typedef struct AxTaskGroup AxTaskGroup;

// What the threads that work for one program or JIT invocation share.
typedef struct {
    int64_t live;
    uint64_t freed;
    uint64_t arena_freed;  // Bytes.
    pthread_mutex_t state_mu;
    pthread_cond_t state_cv;
    // `main`, every task, and every chunk or branch that a loop or block leaves to other threads. What
    // the handler of a server does is in none of the three numbers, and neither are the tasks that it
    // starts: they work for a client, and `main` can end before them.
    int64_t live_tasks;
    int64_t blocked_tasks;    // Those that wait for a message or for the end of others of them.
    int64_t unstarted_tasks;  // Those that no thread has taken yet. Atomic.
    int32_t active_servers;   // A client of theirs can start a handler that sends a message.
    int8_t track_deadlock;    // Not for C code that calls the runtime without a program.
    int8_t main_done;
    int8_t ending_sleepers;   // `main` has ended, and nothing sends a message to those that wait.
    int8_t faulted;           // The JIT invocation has a fault or called `Io.exit`.
    struct AxServer* servers;     // The first of those that the program started.
    _Atomic uint64_t io_ends_us;  // When handlers stop to wait for a peer. 0 while the program runs.
    struct AxJitFault* run;   // NULL in a native program.
    AxWaiter* sleep_head;
    AxWaiter* sleep_tail;
    AxTaskGroup* root_group;
} AxMemScope;

void* ax_arena_alloc_aligned(size_t bytes, size_t align);
// What is allocated between these two is on the heap. The arena of a call can end before an object
// that keeps the memory.
void* ax_arena_leave(void);
void ax_arena_return(void* arena);
// Room for a string of `len` characters: the terminator is added here, never by the caller.
char* ax_alloc_str_buf(size_t len);
char* ax_strdup(const char* s);
// The string at `s` has `len` bytes. It saves a scan of a long text until the thread forgets it.
void ax_str_len_remember(const char* s, size_t len);
// The same for a text with a NUL in it, and for every thread, until `ax_str_len_forget`.
void ax_nul_text_add(const char* s, size_t len);
// The bytes of a `str`. It is more than `strlen` if one of them is a NUL.
size_t ax_str_size(const char* s);
// Ends the text that was written to `s`, which has room for `len` bytes and a NUL.
const char* ax_str_made(char* s, size_t len);
// The strings in this memory are released or rewritten: their length is not known any more.
void ax_str_len_forget(const void* from, size_t bytes);
// What this thread remembers. The texts with a NUL stay known.
void ax_str_len_forget_all(void);
AxMemScope* ax_cur_mem_scope(void);
void ax_mem_track_alloc(void);
void ax_mem_track_free(void);
// Counts a new object of the program on the heap, and keeps it. The object holds `slot`, 0 at first.
void ax_handle_open(void* handle, uint32_t* slot, void (*drop)(void*));
// The other end of it: `drop` calls this before it frees the object.
void ax_handle_close(void* handle, uint32_t* slot);
// A JIT invocation that ends early releases what it keeps with `drop`. An object that gets into
// another one is given to that one, whose own `drop` releases it.
void ax_handle_keep(void* handle, uint32_t* slot, void (*drop)(void*));
void ax_handle_give(void* handle, uint32_t* slot);
// An object can have several owners, also in other threads. `shares` counts the ones after the
// first. Ends one of them, and returns whether it was the last.
static inline int ax_share_end(uint32_t* shares) {
    if (__atomic_load_n(shares, __ATOMIC_ACQUIRE) == 0) return 1;
    return __atomic_fetch_sub(shares, 1, __ATOMIC_ACQ_REL) == 0;
}
static inline void ax_share_add(uint32_t* shares) {
    __atomic_fetch_add(shares, 1, __ATOMIC_RELAXED);
}
// The same, but the last owner stays: it drops what is in the object, and then the object.
static inline int ax_share_last(uint32_t* shares) {
    if (!ax_share_end(shares)) return 0;
    __atomic_store_n(shares, 0, __ATOMIC_RELAXED);
    return 1;
}
// Stops the program. The numbers are those of `Fault` in src/backend/integer.rs and of ax_table.c.
_Noreturn void axiom_fault(int fault);

typedef void (*axiom_par_chunk_fn)(uint64_t lo, uint64_t hi, void* ctx);
typedef void (*axiom_par_task_fn)(void* ctx);

// A server with threads of its own. `stop` ends it, joins them and frees it.
typedef struct AxServer {
    struct AxServer* next;
    void (*stop)(struct AxServer*);
} AxServer;
// Gives the server to the program that this thread works for. It can be gone right afterwards.
void ax_server_own(AxServer* server);
// Ends all servers of the program, whose handlers get a second for what they wait for. A process that
// goes on after a program calls this before the memory or the code of the program goes away. A native
// program ends with its process, and its servers too.
void ax_scope_stop_servers(AxMemScope* scope);
// Whether this thread works for a program that can end while the process goes on.
int ax_io_can_end(void);
// Whether that program failed, or ended a moment ago, and nothing should wait for a peer any more.
int ax_io_ended(void);
// Whether the JIT invocation of this thread already recorded a fault or `Io.exit`.
int ax_jit_has_fault(void);
// Unwinds the current JIT thread if its invocation already recorded a fault or `Io.exit`.
void ax_jit_propagate_fault(void);
// Calls the handler `fn` of a server of the program and joins the tasks that it leaves behind.
void ax_call_handler(AxMemScope* scope, axiom_par_task_fn fn, void* ctx);
// The usual stack of a main thread. A task runs there or on a worker, whichever is free first, so
// it has to recurse as deep on both. The default for a new thread is 512 KB on macOS.
#define AX_THREAD_STACK ((size_t)8 << 20)
// What is kept free below the stack of a thread. A frame that is larger can miss it.
#define AX_STACK_GUARD ((size_t)1 << 20)
#define AX_SIGNAL_STACK ((size_t)64 << 10)
// Starts a thread that runs Axiom code. Returns 0, or an error as `pthread_create`.
int ax_thread_start(pthread_t* thread, int detached, void* (*run)(void*), void* arg);
// Gives the signals of this thread `AX_SIGNAL_STACK` bytes that last as long as the thread, so that
// calls that are too deep end with a fault.
void ax_signal_stack(void* bytes);
// Around a wait for something outside of the program. Another thread runs the other tasks.
void ax_ws_enter_blocking(void);
void ax_ws_leave_blocking(void);
// Track listening HTTP servers so deadlock detection does not fire while external requests can arrive.
void ax_net_server_started(AxMemScope* scope);
void ax_net_server_stopped(AxMemScope* scope);
// Wait for spawned tasks at the end of `main`, end sleepers silently, and flush stdio.
void axiom_program_end(void);

void axiom_ws_parallel_for(uint64_t start, uint64_t end, axiom_par_chunk_fn fn, void* ctx);
void axiom_ws_parallel_tasks(uint64_t count, axiom_par_task_fn* fns, void** ctxs);
void axiom_spawn_task_inline(axiom_par_task_fn fn, uint64_t w0, uint64_t w1, uint64_t w2, uint64_t w3);
void axiom_atomic_add_u64(void* ptr, uint64_t val);
void axiom_atomic_xor_u64(void* ptr, uint64_t val);
void axiom_atomic_add_f64(void* ptr, double val);
int64_t axiom_str_find_byte(const char* s, uint64_t byte, uint64_t from);
uint64_t axiom_str_count_byte(const char* s, uint64_t byte);
uint64_t axiom_str_parse_u64_at(const char* s, uint64_t pos);
void* axiom_strbuf_new(void);
void* axiom_strbuf_with_capacity(uint64_t cap);
void axiom_strbuf_push_str(void* sbp, const char* s);
void axiom_strbuf_push_bytes(void* sbp, const char* s, uint64_t n);
void axiom_strbuf_push_slice(void* sbp, const char* s, uint64_t start, uint64_t end);
void axiom_strbuf_push_byte(void* sbp, uint64_t b);
void axiom_strbuf_push_u64(void* sbp, uint64_t v);
uint64_t axiom_strbuf_len(void* sbp);
void axiom_strbuf_clear(void* sbp);
const char* axiom_strbuf_as_str(void* sbp);
const char* axiom_strbuf_borrow_str(void* sbp);
void axiom_strbuf_drop(void* sbp);
size_t axiom_format_f64(double v, char* out, size_t cap);
const char* axiom_bool_to_str(uint64_t v);
uint64_t axiom_ws_pool_workers(void);
uint64_t axiom_ws_pool_executed(void);
uint64_t axiom_ws_pool_steals(void);

// Emitted as a constant by codegen_llvm. The source is NULL and cpu_reason set
// when Metal cannot reproduce the CPU result.
typedef struct {
    const char* name;
    const char* source;
    const char* cpu_reason;
    uint64_t flags;
} AxGpuKernel;
#define AX_GPU_CHECKED 1u // Rows can fault. The source defines axiom_first_fault.
#define AX_GPU_SHORT 2u   // Loop free with at most two arithmetic operators.

// Both take and return 64-bit column slots.
typedef uint64_t (*axiom_gpu_cpu_fallback_fn)(uint64_t, uint64_t);
typedef uint64_t (*axiom_gpu_cpu_fallback2_fn)(uint64_t, uint64_t, uint64_t);

// Virtualizable OS Hardware Abstraction Layer (HAL) for native Deterministic Simulation Testing (DST).
typedef struct {
    uint64_t (*now_us)(void* ctx);
    uint64_t (*now_ns)(void* ctx);
    uint64_t (*clock_now)(void* ctx);
    uint64_t (*rand_u64)(void* ctx);
    // NULL for a file that cannot be read.
    const char* (*fs_read_text)(void* ctx, const char* path);
    uint64_t (*fs_write_text)(void* ctx, const char* path, const char* content);
    uint64_t (*net_http_serve_bg)(void* ctx, uint64_t port, const char* body);
    const char* (*net_http_get)(void* ctx, const char* host, uint64_t port, const char* path);
    const char* (*net_http_post)(void* ctx, const char* host, uint64_t port, const char* path, const char* body);
    void* ctx;
} AxHal;

uint64_t ax_platform_timer_us(void);
uint64_t axiom_timer_us(void);
uint64_t axiom_time_now_ns(void);
uint64_t axiom_time_now_ms(void);
uint64_t axiom_clock_now(void);
uint64_t axiom_rand_next_u64(void);
uint64_t axiom_rand_range(uint64_t lo, uint64_t hi);
uint64_t ax_rand_pick(uint64_t word, uint64_t lo, uint64_t hi);
void* axiom_fs_find_text(const char* path);
void* ax_found_text(const char* text);
uint64_t axiom_fs_write_text(const char* path, const char* content);

// Children keep their parents alive. Cancellation is permanent and travels down the tree.
// Callers keep a handle alive across concurrent trigger/wait calls.
void* axiom_cancel_new(void);
void* axiom_cancel_child(void* parent);
// Child with a monotonic deadline capped by its parent's. Zero cancels immediately.
// UINT64_MAX only inherits the parent deadline, like axiom_cancel_child.
void* axiom_cancel_after(void* parent, uint64_t timeout_ms);
void axiom_cancel_trigger(void* scope);
uint64_t axiom_cancelled(void* scope);
void axiom_cancel_drop(void* scope);
// A watch retains its scope until unwatch. Poll the borrowed fd for explicit cancellation.
// Never drain or close it. Before each poll, cap its timeout by remaining_ms(scope):
// -1 means unlimited, 0 means cancelled or expired. Deadlines do not write to the fd.
void* axiom_cancel_watch(void* scope);
int axiom_cancel_fd(void* watch);
// Earliest inherited deadline or explicit trigger on ax_platform_timer_us()'s clock.
// UINT64_MAX means neither is set. Recheck on wake because a trigger can shorten it.
uint64_t axiom_cancel_deadline_us(void* scope);
int axiom_cancel_remaining_ms(void* scope);
void axiom_cancel_unwatch(void* watch);

// The TCP server has one owner. Another thread can wake a wait by cancelling its scope.
enum {
    AX_TCP_OK = 0, AX_TCP_TIMEOUT = 1, AX_TCP_CANCELLED = 2,
    AX_TCP_STOPPED = 3, AX_TCP_LIMIT = 4, AX_TCP_ERROR = 5,
};
void* axiom_tcp_listen(uint64_t port);
uint64_t axiom_tcp_port(void* server);
// Before first wait only. Both byte limits are per connection.
uint64_t axiom_tcp_limits(void* server, uint64_t clients, uint64_t input_bytes, uint64_t output_bytes);
uint64_t axiom_tcp_wait(void* server);
// Requires a live scope. Zero polls once and UINT64_MAX imposes no local timeout.
// A scope deadline returns AX_TCP_CANCELLED unless the local timeout is earlier.
uint64_t axiom_tcp_wait_for(void* server, void* scope, uint64_t timeout_ms);
uint64_t axiom_tcp_status(void* server);
const char* axiom_tcp_input(void* server);
void axiom_tcp_reply(void* server, uint64_t used, const char* reply);
void axiom_tcp_hangup(void* server, const char* reply);
// Stops accepting and drains pending writes. Always close the handle afterwards.
uint64_t axiom_tcp_shutdown(void* server, uint64_t timeout_ms);
void axiom_tcp_close(void* server);

uint64_t ax_real_net_http_serve_bg(void* ctx, uint64_t port, const char* body);
const char* ax_real_net_http_get(void* ctx, const char* host, uint64_t port, const char* path);
const char* ax_real_net_http_post(void* ctx, const char* host, uint64_t port, const char* path, const char* body);
uint64_t axiom_net_http_serve_bg(uint64_t port, const char* body);
const char* axiom_net_http_get(const char* host, uint64_t port, const char* path);
const char* axiom_net_http_post(const char* host, uint64_t port, const char* path, const char* body);
void axiom_hal_set_virtual(uint64_t seed);
void axiom_hal_advance_us(uint64_t delta_us);
void axiom_hal_fs_inject_write_fault(uint64_t fail_writes);
void axiom_hal_net_register_route(uint64_t port, const char* path, const char* body);
void axiom_hal_net_inject_fault(uint64_t drop_requests);
void axiom_hal_reset_real(void);
uint64_t axiom_hal_is_virtual(void);

uint64_t axiom_parallel_sum_u64(const uint64_t* col, uint64_t len);
const char* axiom_str_slice(const char* s, uint64_t start, uint64_t end);
const char* ax_json_doc_borrow_str(void* dp, const char* key);

void ax_cpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add);
uint64_t ax_cpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add);
double ax_cpu_matmul_f32(uint64_t n);
double ax_cpu_matmul_f16_relu(uint64_t n);
double ax_cpu_matmul_f16_gelu(uint64_t n);
double ax_cpu_rmsnorm(uint64_t n);
double ax_cpu_mlp_f16(uint64_t n);
double ax_cpu_softmax(uint64_t n);
double ax_cpu_flash_attention_f16(uint64_t n);
double ax_cpu_transformer_block_f16(uint64_t n);

static inline float cpu_gelu_fast(float x) {
    float u = 0.7978845608f * (x + 0.044715f * x * x * x);
    if (u > 10.0f) u = 10.0f;
    if (u < -10.0f) u = -10.0f;
    return 0.5f * x * (1.0f + tanhf(u));
}

typedef struct __attribute__((packed)) {
#ifdef AXIOM_METAL
    _Float16 scale;
#else
    uint16_t scale;
#endif
    uint8_t qs[16];
} AxQ4Block;

typedef struct {
    float* data;
    uint64_t rows;
    uint64_t cols;
    AxQ4Block* q4_data;
    uint64_t q4_blocks_per_row;
    uint8_t is_arena;
} AxTensor;

#ifdef AXIOM_METAL
void ax_parallel_rows(uint64_t count, axiom_par_chunk_fn fn, void* ctx);
int ax_metal_gemv_q4(uint64_t rows, uint64_t cols, double* result);
int ax_metal_add(AxTensor* a, AxTensor* b, AxTensor* o);
int ax_metal_matmul(AxTensor* a, AxTensor* b, AxTensor* o);
int ax_metal_gelu(AxTensor* a, AxTensor* o);
int ax_metal_matmul_q4(AxTensor* w, AxTensor* x, AxTensor* out);
#endif
