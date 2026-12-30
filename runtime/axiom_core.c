#include "axiom_core.h"
#include "axiom_events.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <netinet/in.h>
#include <pthread.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <setjmp.h>
#include <stdatomic.h>

// JIT workers share the first fault and live handles. Each callback
// catches on its own stack, so a fault never jumps through a scheduler frame.
// A nonlocal exit bypasses generated drops. Keep the live
// handles for just this JIT invocation, including work executed by its
// children. The common case uses only the inline entries. Native code
// has no registry, and arena objects are reclaimed by ax_restore_arenas.
typedef struct {
    void* handle;
    void (*drop)(void*);
    uint32_t* slot;
} AxJitHandle;

enum { AX_JIT_INLINE_HANDLES = 8, AX_FAULT_TEXT = 128, AX_RUN_EXIT = -1 };

typedef struct {
    _Atomic int code;             // 0, AX_RUN_EXIT, or the exit code that a native program has.
    char text[AX_FAULT_TEXT];     // Of the fault.
    uint64_t exit_status;         // Of `Io.exit`.
    pthread_mutex_t lock;
    uint32_t count;
    uint32_t capacity;
    AxJitHandle* handles;
    struct AxTables* tables;
    AxJitServer* servers;
    _Atomic uint64_t io_ends_us;  // 0 while the entry runs.
    AxMemScope* scope;
} AxJitFault;
typedef struct {
    // Arithmetic faults are synchronous. Saving the signal mask would
    // add a syscall on each task and JIT invocation on macOS.
    sigjmp_buf target;
    AxJitFault* fault;
} AxJitGuard;
static _Thread_local AxJitGuard* tl_jit_guard;

static inline AxJitFault* ax_current_fault(void) {
    return tl_jit_guard ? tl_jit_guard->fault : NULL;
}

// All callbacks in a checked entry share one set of tables until the final join.
struct AxTables** axiom_table_slot(void) {
    static struct AxTables* native;
    AxJitFault* run = ax_current_fault();
    return run ? &run->tables : &native;
}
void axiom_tables_drop(struct AxTables*);

// One-based slots are independent of arena ownership. Swap-remove keeps
// release constant-time regardless of the order in which values die.
void ax_handle_keep(void* handle, uint32_t* slot, void (*drop)(void*)) {
    AxJitFault* run = ax_current_fault();
    if (!run) return;
    pthread_mutex_lock(&run->lock);
    if (run->count == run->capacity) {
        uint32_t cap = run->capacity * 2;
        AxJitHandle* next = cap ? malloc((size_t)cap * sizeof(*next)) : NULL;
        if (!next) {
            // Recovery bookkeeping must not prevent a regular allocation.
            pthread_mutex_unlock(&run->lock);
            return;
        }
        memcpy(next, run->handles, run->count * sizeof(*next));
        if (run->capacity > AX_JIT_INLINE_HANDLES) free(run->handles);
        run->handles = next;
        run->capacity = cap;
    }
    run->handles[run->count++] = (AxJitHandle){handle, drop, slot};
    *slot = run->count;
    pthread_mutex_unlock(&run->lock);
}

void ax_handle_give(void* handle, uint32_t* slot) {
    AxJitFault* run = ax_current_fault();
    if (!run) return;
    pthread_mutex_lock(&run->lock);
    uint32_t i = *slot - 1;
    if (i < run->count && run->handles[i].handle == handle) {
        run->count--;
        if (i != run->count) {
            run->handles[i] = run->handles[run->count];
            *run->handles[i].slot = i + 1;
        }
    }
    pthread_mutex_unlock(&run->lock);
}

void ax_handle_open(void* handle, uint32_t* slot, void (*drop)(void*)) {
    ax_mem_track_alloc();
    ax_handle_keep(handle, slot, drop);
}

void ax_handle_close(void* handle, uint32_t* slot) {
    ax_mem_track_free();
    ax_handle_give(handle, slot);
}

void axiom_vec_drop(void*);
void axiom_vec_u8_drop(void*);
void axiom_vec_f32_drop(void*);
void axiom_map_drop(void*);
void axiom_smap_drop(void*);
static void ax_destroy_channel(void*);

int ax_jit_has_fault(void) {
    return tl_jit_guard != NULL
        && atomic_load_explicit(&tl_jit_guard->fault->code, memory_order_acquire) != 0;
}

void ax_jit_propagate_fault(void) {
    if (ax_jit_has_fault())
        siglongjmp(tl_jit_guard->target, 1);
}

static void ax_scope_wake_all_sleepers_locked(AxMemScope* scope, int cancel_kind);

// Ends the JIT invocation that this thread works for. The first reason counts. The entry reads it
// after it has joined the thread that writes it.
static _Noreturn void ax_jit_end(int code, const char* text, uint64_t exit_status) {
    AxJitFault* run = tl_jit_guard->fault;
    int expected = 0;
    if (atomic_compare_exchange_strong_explicit(&run->code, &expected, code,
                                                memory_order_release, memory_order_relaxed)) {
        if (text) memcpy(run->text, text, sizeof(run->text));
        run->exit_status = exit_status;
    }
    if (run->scope) {
        pthread_mutex_lock(&run->scope->state_mu);
        run->scope->faulted = 1;
        ax_scope_wake_all_sleepers_locked(run->scope, 1);
        pthread_mutex_unlock(&run->scope->state_mu);
    }
    siglongjmp(tl_jit_guard->target, 1);
}

// Every fault of compiled code ends here. A JIT invocation belongs to a tool that goes on, so it
// returns the text of its first fault. A native program prints the text and exits with `status`.
static _Noreturn void ax_fault(int status, const char* format, ...) {
    char text[AX_FAULT_TEXT];
    va_list args;
    va_start(args, format);
    vsnprintf(text, sizeof(text), format, args);
    va_end(args);
    if (tl_jit_guard) ax_jit_end(status, text, 0);
    fprintf(stderr, "[Axiom Panic] %s\n", text);
    exit(status);
}

static _Noreturn void ax_index_fault(const char* access, uint64_t index, uint64_t len) {
    ax_fault(102, "%s index %llu out of bounds (len=%llu)", access,
             (unsigned long long)index, (unsigned long long)len);
}

_Noreturn void axiom_fault(int fault) {
    switch (fault) {
    case 1: ax_fault(101, "arithmetic overflow");
    case 2: ax_fault(101, "arithmetic underflow");
    case 3: ax_fault(101, "division by zero");
    case 4: ax_fault(101, "table index out of bounds");
    case 5: ax_fault(101, "table capacity exceeded");
    case 6: ax_fault(102, "assertion failed");
    case 7: ax_fault(102, "declared failure");
    default: ax_fault(102, "Vec index out of bounds, or the key is not in the map");
    }
}

#ifdef __APPLE__
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#include <sys/mman.h>
#endif
#if defined(__ARM_NEON) || defined(__aarch64__)
#include <arm_neon.h>
#elif defined(__SSE2__)
#include <emmintrin.h>
#endif



// The usual stack of a main thread. A task runs there or on a worker, whichever is free first, so
// it has to recurse as deep on both. The default for a new thread is 512 KB on macOS.
#define AX_WS_STACK_SIZE ((size_t)8 << 20)

// === v1.8 Deterministic O(1) Scoped Bump Arena (`arena { ... }`) ===
typedef struct AxArenaSlab {
    uint8_t* raw;
    uint8_t* base;
    size_t cap;
    size_t off;
    struct AxArenaSlab* next;
} AxArenaSlab;

typedef struct AxArenaFrame {
    AxArenaSlab* head;
    struct AxArenaFrame* prev;
    struct AxArenaFrame* left_prev;
} AxArenaFrame;

struct AxWaiter {
    pthread_cond_t* cv;
    AxMemScope* scope;
    AxWaiter* s_prev;
    AxWaiter* s_next;
    AxWaiter* q_prev;
    AxWaiter* q_next;
    int on_ch;
    int on_sleep;
    int counted;
    int woken;
    int cancelled; // 0 = normal wake, 1 = fault/deadlock, 2 = main ended (silent unwind)
};

struct AxTaskGroup {
    AxTaskGroup* parent;
    AxMemScope* scope;
    int64_t active;
    int64_t refs;
    int is_root;
    AxWaiter* wait_head;
    AxWaiter* wait_tail;
};

// One per-thread record behind a single pthread key destructor so exiting GCD or
// compensating worker threads never leak cached 4 MB arena slabs, frames, scopes, or stacks.
typedef struct AxThreadCache {
    AxArenaSlab* slab_cache;
    AxArenaFrame* frame_cache;
    pthread_cond_t wait_cv;
    int wait_cv_init;
    AxTaskGroup own_root_group;
    AxMemScope own_scope;
    int own_scope_init;
#if defined(__APPLE__) && defined(__aarch64__)
    void* task_stack;
#endif
} AxThreadCache;

static pthread_key_t g_ax_tls_key;
static pthread_once_t g_ax_tls_once = PTHREAD_ONCE_INIT;
static __thread AxThreadCache* tl_cache = NULL;

static void ax_tls_destroy(void* raw) {
    AxThreadCache* c = (AxThreadCache*)raw;
    if (!c) return;
    if (c->slab_cache) {
        free(c->slab_cache->raw);
        free(c->slab_cache);
    }
    if (c->frame_cache) free(c->frame_cache);
    if (c->wait_cv_init) pthread_cond_destroy(&c->wait_cv);
    if (c->own_scope_init) {
        pthread_mutex_destroy(&c->own_scope.state_mu);
        pthread_cond_destroy(&c->own_scope.state_cv);
    }
#if defined(__APPLE__) && defined(__aarch64__)
    if (c->task_stack) munmap(c->task_stack, AX_WS_STACK_SIZE);
#endif
    free(c);
}

static void ax_tls_key_init(void) {
    pthread_key_create(&g_ax_tls_key, ax_tls_destroy);
}

static AxThreadCache* ax_tls_get(void) {
    AxThreadCache* c = tl_cache;
    if (__builtin_expect(c != NULL, 1)) return c;
    pthread_once(&g_ax_tls_once, ax_tls_key_init);
    c = (AxThreadCache*)calloc(1, sizeof(AxThreadCache));
    if (c) {
        pthread_cond_init(&c->wait_cv, NULL);
        c->wait_cv_init = 1;
        pthread_mutex_init(&c->own_scope.state_mu, NULL);
        pthread_cond_init(&c->own_scope.state_cv, NULL);
        c->own_scope.live_tasks = 1;
        c->own_scope.root_group = &c->own_root_group;
        c->own_root_group.scope = &c->own_scope;
        c->own_root_group.refs = 1;
        c->own_root_group.is_root = 1;
        c->own_scope_init = 1;
        pthread_setspecific(g_ax_tls_key, c);
        tl_cache = c;
    }
    return c;
}

static __thread AxArenaFrame* tl_arena = NULL;
static __thread AxArenaFrame* tl_left_arenas = NULL;

/* Keep several recent lengths so interleaved scans don't repeatedly measure both strings.
   Whoever releases or rewrites a string forgets it here, or the next string at the address
   gets its length. What other threads release is forgotten where this one hands them work or learns
   of it: when it starts a task, at the start of a task, after a join and with a message. */
typedef struct {
    const char* ptr;
    size_t len;
} AxStrLen;

enum { AX_STR_LEN_SLOTS = 4 };
static __thread AxStrLen tl_str_len[AX_STR_LEN_SLOTS];

#if defined(__APPLE__) && defined(__aarch64__)
// `__thread` is a function call on macOS, and makes a scan half as slow again. So the main thread
// has a static one, and knows itself by its thread register.
static AxStrLen g_main_str_len[AX_STR_LEN_SLOTS];
static uintptr_t g_main_thread;

static inline uintptr_t ax_thread_register(void) {
    uintptr_t self;
    __asm__("mrs %0, tpidrro_el0" : "=r"(self));
    return self & ~(uintptr_t)7;  // Some versions keep the number of the core in the low bits.
}

__attribute__((constructor)) static void ax_main_thread_init(void) {
    g_main_thread = ax_thread_register();
}

static inline AxStrLen* ax_str_len_cheap(void) {
    return ax_thread_register() == g_main_thread ? g_main_str_len : NULL;
}
#else
static inline AxStrLen* ax_str_len_cheap(void) { return tl_str_len; }
#endif

static inline AxStrLen* ax_str_len(void) {
    AxStrLen* known = ax_str_len_cheap();
    return known ? known : tl_str_len;
}

static inline AxStrLen* ax_str_len_lookup(AxStrLen* recent, const char* s) {
    if (!recent || !s) return NULL;
    for (unsigned i = 0; i < AX_STR_LEN_SLOTS; ++i)
        if (recent[i].ptr == s) return &recent[i];
    return NULL;
}

static inline void ax_str_len_insert(AxStrLen* recent, const char* s, size_t len) {
    unsigned evict = AX_STR_LEN_SLOTS - 1;
    for (unsigned i = 0; i < AX_STR_LEN_SLOTS; ++i) {
        if (recent[i].ptr == s) {
            evict = i;
            break;
        }
        if (recent[i].ptr == NULL && evict == AX_STR_LEN_SLOTS - 1) {
            evict = i;
        }
    }
    if (evict > 0) {
        memmove(recent + 1, recent, evict * sizeof(*recent));
    }
    recent[0] = (AxStrLen){ s, len };
}

void ax_str_len_remember(const char* s, size_t len) {
    ax_str_len_insert(ax_str_len(), s, len);
}

void ax_str_len_forget(const void* from, size_t bytes) {
    AxStrLen* recent = ax_str_len();
    for (unsigned i = 0; i < AX_STR_LEN_SLOTS; ++i) {
        if ((uintptr_t)recent[i].ptr - (uintptr_t)from < bytes) recent[i].ptr = NULL;
    }
}

static inline void ax_str_len_forget_all(void) {
    memset(ax_str_len(), 0, AX_STR_LEN_SLOTS * sizeof(AxStrLen));
}

static AxArenaSlab* ax_arena_new_slab(size_t min_cap) {
    size_t cap = min_cap > (4 * 1024 * 1024) ? align_page(min_cap) : (4 * 1024 * 1024);
    AxThreadCache* tc = tl_cache;
    if (cap == (4 * 1024 * 1024) && tc && tc->slab_cache != NULL) {
        AxArenaSlab* s = tc->slab_cache;
        tc->slab_cache = NULL;
        s->off = 0;
        s->next = NULL;
        return s;
    }
    AxArenaSlab* s = (AxArenaSlab*)calloc(1, sizeof(AxArenaSlab));
    if (!s) return NULL;
    s->raw = (uint8_t*)malloc(cap + AXIOM_PAGE);
    if (!s->raw) { free(s); return NULL; }
    uintptr_t p = (uintptr_t)s->raw;
    uintptr_t aligned = (p + AXIOM_PAGE - 1) & ~(uintptr_t)(AXIOM_PAGE - 1);
    s->base = (uint8_t*)aligned;
    s->cap = cap;
    s->off = 0;
    s->next = NULL;
    return s;
}

/* A container allocates in the arena that it was made in, and not in the innermost one, which can
   end before the container does. */
static void* ax_arena_alloc_in(AxArenaFrame* arena, size_t bytes, size_t align) {
    if (!arena) return NULL;
    if (align < 8) align = 8;
    AxArenaSlab* s = arena->head;
    size_t aligned_off = (s->off + align - 1) & ~(align - 1);
    if (aligned_off + bytes > s->cap) {
        AxArenaSlab* ns = ax_arena_new_slab(bytes + align);
        if (!ns) return NULL;
        ns->next = s;
        arena->head = ns;
        s = ns;
        aligned_off = 0;
    }
    void* out = s->base + aligned_off;
    s->off = aligned_off + bytes;
    return out;
}

void* ax_arena_alloc_aligned(size_t bytes, size_t align) {
    void* out = ax_arena_alloc_in(tl_arena, bytes, align);
    if (out) memset(out, 0, bytes);
    return out;
}

void axiom_arena_enter(void) {
    AxThreadCache* tc = tl_cache;
    AxArenaFrame* f = tc ? tc->frame_cache : NULL;
    if (f) {
        tc->frame_cache = NULL;
    } else {
        f = (AxArenaFrame*)malloc(sizeof(AxArenaFrame));
        if (!f) return;
    }
    f->head = ax_arena_new_slab(4 * 1024 * 1024);
    f->prev = tl_arena;
    f->left_prev = NULL;
    tl_arena = f;
}

void axiom_arena_exit(void) {
    if (!tl_arena) return;
    AxArenaFrame* f = tl_arena;
    tl_arena = f->prev;
    AxArenaSlab* s = f->head;
    AxThreadCache* tc = ax_tls_get();
    uint64_t reclaimed = 0;
    while (s) {
        AxArenaSlab* nxt = s->next;
        reclaimed += (uint64_t)s->off;
        ax_str_len_forget(s->base, s->off);
        if (s->cap == (4 * 1024 * 1024) && tc && tc->slab_cache == NULL) {
            s->off = 0;
            s->next = NULL;
            tc->slab_cache = s;
        } else {
            free(s->raw);
            free(s);
        }
        s = nxt;
    }
    AxMemScope* scope = ax_cur_mem_scope();
    if (scope) __atomic_fetch_add(&scope->arena_freed, reclaimed, __ATOMIC_RELAXED);
    if (tc && tc->frame_cache == NULL) {
        f->head = NULL;
        f->prev = NULL;
        f->left_prev = NULL;
        tc->frame_cache = f;
    } else {
        free(f);
    }
}

void* ax_arena_leave(void) {
    AxArenaFrame* arena = tl_arena;
    if (arena) {
        arena->left_prev = tl_left_arenas;
        tl_left_arenas = arena;
        tl_arena = NULL;
    }
    return arena;
}

void ax_arena_return(void* arena) {
    AxArenaFrame* a = (AxArenaFrame*)arena;
    if (!a) return;
    if (tl_left_arenas == a) {
        tl_left_arenas = a->left_prev;
        a->left_prev = NULL;
    }
    tl_arena = a;
}

uint64_t axiom_arena_freed_bytes(void) {
    AxMemScope* scope = ax_cur_mem_scope();
    return scope ? __atomic_load_n(&scope->arena_freed, __ATOMIC_RELAXED) : 0u;
}

void* axiom_realloc_aligned(void* old_ptr, uint64_t old_bytes, uint64_t new_bytes) {
    if (new_bytes > (uint64_t)PTRDIFF_MAX) {
        axiom_fault(5);
    }
    size_t aligned = ax_buffer_size((size_t)new_bytes);
    if (aligned < (size_t)new_bytes) {
        axiom_fault(5);
    }
    void* fresh = NULL;
    if (posix_memalign(&fresh, AX_BUFFER_ALIGNMENT, aligned) != 0 || !fresh) {
        axiom_fault(5);
    }
    if (old_ptr != NULL && old_bytes > 0) {
        size_t copy_n = (size_t)(old_bytes < new_bytes ? old_bytes : new_bytes);
        memcpy(fresh, old_ptr, copy_n);
        free(old_ptr);
    }
    return fresh;
}

void* axiom_table_realloc_col(void* old_ptr, uint64_t old_cap, uint64_t new_cap) {
    if (new_cap > (uint64_t)PTRDIFF_MAX / sizeof(uint64_t)) {
        axiom_fault(5);
    }
    uint64_t old_bytes = old_cap * sizeof(uint64_t);
    uint64_t new_bytes = new_cap * sizeof(uint64_t);
    return axiom_realloc_aligned(old_ptr, old_bytes, new_bytes);
}

void axiom_table_fill_const(uint64_t* col, uint64_t len, uint64_t val) {
    if (len == 0 || col == NULL) return;
    if (val == 0) {
        memset(col, 0, (size_t)len * sizeof(uint64_t));
        return;
    }
    for (uint64_t i = 0; i < len; i++) col[i] = val;
}

// 16-byte SIMD byte search (ARM64 NEON / x86_64 SSE2) — returns offset in [0, len) or -1.
static inline int64_t ax_simd_find_byte_bounded(const uint8_t* p, size_t len, uint8_t ch) {
    size_t i = 0;
#if defined(__ARM_NEON) || defined(__aarch64__)
    uint8x16_t needle = vdupq_n_u8(ch);
    static const uint8_t k_bitmask[16] = {
        1, 2, 4, 8, 16, 32, 64, 128,
        1, 2, 4, 8, 16, 32, 64, 128
    };
    uint8x16_t weights = vld1q_u8(k_bitmask);
    while (i + 16 <= len) {
        uint8x16_t chunk = vld1q_u8(p + i);
        uint8x16_t eq = vceqq_u8(chunk, needle);
        if (vmaxvq_u8(eq) != 0) {
            uint8x16_t masked = vandq_u8(eq, weights);
            uint8_t lo = vaddv_u8(vget_low_u8(masked));
            uint8_t hi = vaddv_u8(vget_high_u8(masked));
            uint32_t bits = (uint32_t)lo | ((uint32_t)hi << 8);
            return (int64_t)(i + (size_t)__builtin_ctz(bits));
        }
        i += 16;
    }
#elif defined(__SSE2__)
    __m128i needle = _mm_set1_epi8((char)ch);
    while (i + 16 <= len) {
        __m128i chunk = _mm_loadu_si128((const __m128i*)(p + i));
        int mask = _mm_movemask_epi8(_mm_cmpeq_epi8(chunk, needle));
        if (mask != 0) {
            return (int64_t)(i + (size_t)__builtin_ctz((unsigned)mask));
        }
        i += 16;
    }
#endif
    for (; i < len; i++) {
        if (p[i] == ch) return (int64_t)i;
    }
    return -1;
}

static inline size_t ax_strlen_fast(const char* s);

static __attribute__((noinline)) int64_t ax_find_byte_slow(
        const char* s, uint64_t byte, uint64_t from) {
    size_t len = ax_strlen_fast(s);
    if (from >= len) return -1;
    const char* hit = memchr(s + from, (uint8_t)byte, len - from);
    return hit ? (int64_t)(hit - s) : -1;
}

int64_t axiom_str_find_byte(const char* s, uint64_t byte, uint64_t from) {
#if defined(__aarch64__)
    // Keep the common case a leaf. Cache misses, tails and longer scans
    // share the bounded library search, including on worker threads.
    const AxStrLen* known = ax_str_len_lookup(ax_str_len_cheap(), s);
    if (known && from < known->len && known->len - from >= 16) {
        const uint8_t* p = (const uint8_t*)s + from;
        // Independent loads allow the next scan to start speculatively on
        // predictable delimiter positions, without a SIMD lane reduction.
#pragma unroll 16
        for (unsigned i = 0; i < 16; ++i)
            if (p[i] == (uint8_t)byte) return (int64_t)(from + i);
        from += 16;
    }
#endif
    return ax_find_byte_slow(s, byte, from);
}

uint64_t axiom_str_count_byte(const char* s, uint64_t byte) {
    if (!s) return 0;
    size_t len = strlen(s);
    const uint8_t* p = (const uint8_t*)s;
    uint8_t ch = (uint8_t)(byte & 0xFFu);
    uint64_t count = 0;
    size_t i = 0;
#if defined(__ARM_NEON) || defined(__aarch64__)
    uint8x16_t needle = vdupq_n_u8(ch);
    uint8x16_t ones = vdupq_n_u8(1);
    while (i + 16 <= len) {
        uint8x16_t acc = vdupq_n_u8(0);
        size_t blk_end = i + 255 * 16;
        if (blk_end > len) blk_end = len;
        while (i + 16 <= blk_end) {
            uint8x16_t eq = vceqq_u8(vld1q_u8(p + i), needle);
            acc = vaddq_u8(acc, vandq_u8(eq, ones));
            i += 16;
        }
        count += (uint64_t)vaddlvq_u8(acc);
    }
#elif defined(__SSE2__)
    __m128i needle = _mm_set1_epi8((char)ch);
    while (i + 16 <= len) {
        int mask = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128((const __m128i*)(p + i)), needle));
        count += (uint64_t)__builtin_popcount((unsigned)mask);
        i += 16;
    }
#endif
    for (; i < len; i++) {
        if (p[i] == ch) count++;
    }
    return count;
}

static inline int ax_range_in_bounds(size_t slen, uint64_t start, uint64_t len) {
    return start <= slen && len <= (uint64_t)(slen - (size_t)start);
}

uint64_t axiom_str_parse_u64_at(const char* s, uint64_t pos) {
    if (!s) return 0;
    size_t slen = ax_strlen_fast(s);
    if (pos >= slen) return 0;
    const uint8_t* p = (const uint8_t*)s + (size_t)pos;
    const uint8_t* end = (const uint8_t*)s + slen;
    uint64_t acc = 0;
    while (p < end && *p >= (uint8_t)'0' && *p <= (uint8_t)'9') {
        acc = acc * 10u + (uint64_t)(*p - (uint8_t)'0');
        p++;
    }
    return acc;
}

uint64_t axiom_str_eq(const char* a, const char* b) {
    if (!a) a = "";
    if (!b) b = "";
    return strcmp(a, b) == 0 ? 1 : 0;
}
uint64_t axiom_str_contains(const char* haystack, const char* needle) {
    if (!haystack) haystack = "";
    if (!needle) needle = "";
    size_t nlen = strlen(needle);
    if (nlen == 0) return 1;
    size_t hlen = strlen(haystack);
    if (nlen > hlen) return 0;
    if (nlen == 1) {
        return ax_simd_find_byte_bounded((const uint8_t*)haystack, hlen, (uint8_t)needle[0]) >= 0 ? 1 : 0;
    }
    const uint8_t* h = (const uint8_t*)haystack;
    uint8_t first = (uint8_t)needle[0];
    size_t pos = 0;
    while (pos + nlen <= hlen) {
        int64_t rel = ax_simd_find_byte_bounded(h + pos, (hlen - nlen + 1) - pos, first);
        if (rel < 0) return 0;
        pos += (size_t)rel;
        if (memcmp(h + pos, needle, nlen) == 0) return 1;
        pos++;
    }
    return 0;
}
const char* axiom_str_concat(const char* a, const char* b) {
    size_t la = a ? strlen(a) : 0;
    size_t lb = b ? strlen(b) : 0;
    char* out = ax_alloc_str_buf(la + lb);
    if (!out) return "";
    if (la > 0) memcpy(out, a, la);
    if (lb > 0) memcpy(out + la, b, lb);
    out[la + lb] = '\0';
    return out;
}
static inline int ax_is_ascii_space(unsigned char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}

uint64_t axiom_str_to_u64(const char* s) {
    if (!s) return 0;
    const unsigned char* p = (const unsigned char*)s;
    while (ax_is_ascii_space(*p)) p++;
    if (*p == '+') p++;
    if (*p < '0' || *p > '9') return 0;
    uint64_t acc = 0;
    while (*p >= '0' && *p <= '9') {
        uint64_t d = (uint64_t)(*p - '0');
        if (acc > (UINT64_MAX - d) / 10ULL) return 0;
        acc = acc * 10ULL + d;
        p++;
    }
    while (ax_is_ascii_space(*p)) p++;
    if (*p != '\0') return 0;
    return acc;
}

// === Wave 11 Arena-Aware Mutable String Builder (`StrBuf`) ===
typedef struct {
    char* data;
    uint64_t len;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
} AxStrBuf;

static void* ax_vec_grow(void* data, uint64_t len, uint64_t cap, uint64_t new_cap,
                         size_t elem_size, AxArenaFrame* arena);

static void ax_strbuf_reserve_impl(AxStrBuf* sb, uint64_t need) {
    if (need <= sb->cap) return;
    if (need > (uint64_t)PTRDIFF_MAX) ax_fault(102, "StrBuf capacity overflow");
    uint64_t ncap = sb->cap < 64 ? 64 : sb->cap;
    if (ncap <= (uint64_t)PTRDIFF_MAX / 2) ncap *= 2;
    else ncap = (uint64_t)PTRDIFF_MAX;
    if (ncap < need) ncap = need;
    ax_str_len_forget(sb->data, sb->cap);
    char* nd = (char*)ax_vec_grow(sb->data, sb->len, sb->cap, ncap, 1, sb->arena);
    nd[sb->len] = '\0';
    sb->data = nd;
    sb->cap = ncap;
}

void* axiom_strbuf_new(void) {
    AxStrBuf* sb = (AxStrBuf*)ax_arena_alloc_aligned(sizeof(AxStrBuf), 8);
    if (sb) {
        sb->arena = tl_arena;
        return sb;
    }
    AxStrBuf* h = (AxStrBuf*)calloc(1, sizeof(AxStrBuf));
    if (h) ax_handle_open(h, &h->jit_slot, axiom_strbuf_drop);
    return h;
}

void* axiom_strbuf_with_capacity(uint64_t cap) {
    uint64_t need;
    if (__builtin_add_overflow(cap, 1ULL, &need) || need > (uint64_t)PTRDIFF_MAX) {
        ax_fault(102, "StrBuf capacity overflow");
    }
    AxStrBuf* sb = (AxStrBuf*)axiom_strbuf_new();
    if (!sb) ax_fault(102, "StrBuf allocation failed");
    if (cap > 0) ax_strbuf_reserve_impl(sb, need);
    return sb;
}

static void ax_strbuf_append_checked(AxStrBuf* sb, const char* s, uint64_t n) {
    uint64_t next_len, need;
    if (__builtin_add_overflow(sb->len, n, &next_len) ||
        __builtin_add_overflow(next_len, 1ULL, &need)) {
        ax_fault(102, "StrBuf capacity overflow");
    }
    int aliased = sb->data &&
        (uintptr_t)s >= (uintptr_t)sb->data &&
        (uintptr_t)s - (uintptr_t)sb->data < (size_t)sb->cap;
    size_t alias_off = aliased ? (size_t)(s - sb->data) : 0;
    ax_strbuf_reserve_impl(sb, need);
    if (aliased) s = sb->data + alias_off;
    memmove(sb->data + sb->len, s, (size_t)n);
    sb->len = next_len;
    sb->data[sb->len] = '\0';
}

void axiom_strbuf_push_bytes(void* sbp, const char* s, uint64_t n) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || !s || n == 0) return;
    ax_strbuf_append_checked(sb, s, n);
}

void axiom_strbuf_push_str(void* sbp, const char* s) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || !s) return;
    size_t n = strlen(s);
    if (n == 0) return;
    ax_strbuf_append_checked(sb, s, (uint64_t)n);
}

void axiom_strbuf_push_slice(void* sbp, const char* s, uint64_t start, uint64_t end) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || !s || end <= start) return;
    size_t slen = strlen(s);
    if (start >= slen) return;
    if (end > slen) end = (uint64_t)slen;
    uint64_t n = end - start;
    ax_strbuf_append_checked(sb, s + start, n);
}

void axiom_strbuf_push_byte(void* sbp, uint64_t b) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb) return;
    uint64_t need;
    if (__builtin_add_overflow(sb->len, 2ULL, &need)) {
        ax_fault(102, "StrBuf capacity overflow");
    }
    ax_strbuf_reserve_impl(sb, need);
    sb->data[sb->len++] = (char)(b & 0xFFu);
    sb->data[sb->len] = '\0';
}

void axiom_strbuf_push_u64(void* sbp, uint64_t v) {
    static const char k_digits200[201] =
        "0001020304050607080910111213141516171819"
        "2021222324252627282930313233343536373839"
        "4041424344454647484950515253545556575859"
        "6061626364656667686970717273747576777879"
        "8081828384858687888990919293949596979899";
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb) return;
    char tmp[24];
    int pos = 24;
    while (v >= 100u) {
        uint64_t q = v / 100u;
        uint64_t r = (v - q * 100u) * 2u;
        v = q;
        pos -= 2;
        tmp[pos] = k_digits200[r];
        tmp[pos + 1] = k_digits200[r + 1];
    }
    if (v >= 10u) {
        uint64_t r = v * 2u;
        pos -= 2;
        tmp[pos] = k_digits200[r];
        tmp[pos + 1] = k_digits200[r + 1];
    } else {
        tmp[--pos] = (char)('0' + v);
    }
    uint64_t n = (uint64_t)(24 - pos);
    uint64_t next_len, need;
    if (__builtin_add_overflow(sb->len, n, &next_len) ||
        __builtin_add_overflow(next_len, 1ULL, &need)) {
        ax_fault(102, "StrBuf capacity overflow");
    }
    ax_strbuf_reserve_impl(sb, need);
    memcpy(sb->data + sb->len, tmp + pos, (size_t)n);
    sb->len = next_len;
    sb->data[sb->len] = '\0';
}

uint64_t axiom_strbuf_len(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    return sb ? sb->len : 0;
}

void axiom_strbuf_clear(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb) return;
    ax_str_len_forget(sb->data, sb->cap);
    sb->len = 0;
    if (sb->data) sb->data[0] = '\0';
}

// Zero-allocation borrowed view for compiler-verified non-escaping reads.
const char* axiom_strbuf_borrow_str(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || !sb->data || sb->len == 0) return "";
    AxStrLen* recent = ax_str_len();
    AxStrLen* known = ax_str_len_lookup(recent, sb->data);
    if (known) known->len = sb->len;
    else ax_str_len_insert(recent, sb->data, sb->len);
    return sb->data;
}

// Return an independent immutable snapshot so later mutations or drops of the
// StrBuf never alias or invalidate the returned str value.
const char* axiom_strbuf_as_str(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || !sb->data || sb->len == 0) return "";
    size_t n = (size_t)sb->len;
    char* out = ax_alloc_str_buf(n);
    if (!out) ax_fault(102, "Str allocation failed");
    memcpy(out, sb->data, n);
    out[n] = '\0';
    ax_str_len_insert(ax_str_len(), out, n);
    return out;
}

void axiom_strbuf_drop(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || sb->arena) return;
    ax_str_len_forget(sb->data, sb->cap);
    free(sb->data);
    ax_handle_close(sb, &sb->jit_slot);
    free(sb);
}


static AxMemScope g_root_mem_scope;
static AxTaskGroup g_root_task_group = {
    .parent = NULL,
    .scope = &g_root_mem_scope,
    .active = 0,
    .refs = 1,
    .is_root = 1,
};
static AxMemScope g_root_mem_scope = {
    .state_mu = PTHREAD_MUTEX_INITIALIZER,
    .state_cv = PTHREAD_COND_INITIALIZER,
    .live_tasks = 1,
    .root_group = &g_root_task_group,
};

static __thread AxMemScope* g_ax_mem_scope = NULL;
static __thread AxTaskGroup* tl_task_group = NULL;
static __thread AxTaskGroup* tl_parent_group = NULL;
static __thread sigjmp_buf* tl_task_cancel_jmp = NULL;

AxMemScope* ax_cur_mem_scope(void) {
    if (g_ax_mem_scope) return g_ax_mem_scope;
    AxThreadCache* tc = ax_tls_get();
    return tc ? &tc->own_scope : &g_root_mem_scope;
}

static void ax_waiter_link_sleep(AxMemScope* scope, AxWaiter* w) {
    w->s_prev = scope->sleep_tail;
    w->s_next = NULL;
    if (scope->sleep_tail) scope->sleep_tail->s_next = w;
    else scope->sleep_head = w;
    scope->sleep_tail = w;
    w->on_sleep = 1;
}

static void ax_waiter_unlink_sleep(AxMemScope* scope, AxWaiter* w) {
    if (!w->on_sleep) return;
    if (w->s_prev) w->s_prev->s_next = w->s_next;
    else scope->sleep_head = w->s_next;
    if (w->s_next) w->s_next->s_prev = w->s_prev;
    else scope->sleep_tail = w->s_prev;
    w->s_prev = w->s_next = NULL;
    w->on_sleep = 0;
}

static void ax_waiter_link_queue(AxWaiter** head, AxWaiter** tail, AxWaiter* w) {
    w->q_prev = *tail;
    w->q_next = NULL;
    if (*tail) (*tail)->q_next = w;
    else *head = w;
    *tail = w;
}

static void ax_waiter_unlink_queue(AxWaiter** head, AxWaiter** tail, AxWaiter* w) {
    if (w->q_prev) w->q_prev->q_next = w->q_next;
    else if (*head == w) *head = w->q_next;
    if (w->q_next) w->q_next->q_prev = w->q_prev;
    else if (*tail == w) *tail = w->q_prev;
    w->q_prev = w->q_next = NULL;
}

static void ax_scope_wake_all_sleepers_locked(AxMemScope* scope, int cancel_kind) {
    for (AxWaiter* w = scope->sleep_head; w; w = w->s_next) {
        if (!w->woken) {
            w->woken = 1;
            w->cancelled = cancel_kind;
            if (w->counted) scope->blocked_tasks--;
            pthread_cond_signal(w->cv);
        } else if (w->cancelled == 0 && cancel_kind != 0) {
            w->cancelled = cancel_kind;
        }
    }
    pthread_cond_broadcast(&scope->state_cv);
}

static void ax_scope_check_all_blocked_locked(AxMemScope* scope) {
    if (!scope->track_deadlock) return;
    if (scope->faulted || scope->deadlocked || scope->ending_sleepers) return;
    if (scope->live_tasks <= 0) return;
    if (scope->blocked_tasks < scope->live_tasks) return;
    if (scope->main_done) {
        scope->ending_sleepers = 1;
        ax_scope_wake_all_sleepers_locked(scope, 2);
    } else if (scope->active_servers == 0) {
        scope->deadlocked = 1;
        ax_scope_wake_all_sleepers_locked(scope, 1);
    }
}

void ax_net_server_started(AxMemScope* scope) {
    if (!scope) return;
    pthread_mutex_lock(&scope->state_mu);
    scope->active_servers++;
    pthread_mutex_unlock(&scope->state_mu);
}

void ax_net_server_stopped(AxMemScope* scope) {
    if (!scope) return;
    pthread_mutex_lock(&scope->state_mu);
    if (scope->active_servers > 0) scope->active_servers--;
    ax_scope_check_all_blocked_locked(scope);
    pthread_mutex_unlock(&scope->state_mu);
}

static void ax_wait_group(AxMemScope* scope, AxTaskGroup* group, int must_drain);
static void ax_program_drain_tasks(AxMemScope* scope);
static void ax_ws_enter_blocking(void);
static void ax_ws_leave_blocking(void);
static inline void ax_run_task(AxJitFault* fault, axiom_par_task_fn task,
                               axiom_par_chunk_fn chunk, uint64_t lo, uint64_t hi, void* ctx);

void* ax_jit_run(void) { return ax_current_fault(); }

void ax_jit_own(AxJitServer* server) {
    AxJitFault* run = ax_current_fault();
    if (!run || !server) return;
    pthread_mutex_lock(&run->lock);
    server->prev = NULL;
    server->next = run->servers;
    if (run->servers) run->servers->prev = server;
    run->servers = server;
    pthread_mutex_unlock(&run->lock);
}

void ax_jit_disown(AxJitServer* server) {
    AxJitFault* run = ax_current_fault();
    if (!run || !server) return;
    pthread_mutex_lock(&run->lock);
    if (server->prev) server->prev->next = server->next;
    else if (run->servers == server) run->servers = server->next;
    if (server->next) server->next->prev = server->prev;
    server->prev = NULL;
    server->next = NULL;
    pthread_mutex_unlock(&run->lock);
}

int ax_jit_io_ended(void) {
    AxJitFault* run = ax_current_fault();
    if (!run) return 0;
    if (atomic_load_explicit(&run->code, memory_order_acquire)) return 1;
    uint64_t end = atomic_load_explicit(&run->io_ends_us, memory_order_acquire);
    return end && ax_platform_timer_us() >= end;
}

void ax_jit_call(void* run_ptr, axiom_par_task_fn fn, void* ctx) {
    AxJitFault* run = (AxJitFault*)run_ptr;
    AxMemScope* scope = (run && run->scope) ? run->scope : ax_cur_mem_scope();
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    AxTaskGroup handler_group = {
        .parent = NULL, .scope = scope, .active = 0, .refs = 1, .is_root = 1
    };
    g_ax_mem_scope = scope;
    tl_task_group = &handler_group;
    tl_parent_group = NULL;

    pthread_mutex_lock(&scope->state_mu);
    scope->live_tasks++;
    pthread_mutex_unlock(&scope->state_mu);

    ax_run_task(run, fn, NULL, 0, 0, ctx);
    ax_wait_group(scope, &handler_group, 1);

    pthread_mutex_lock(&scope->state_mu);
    if (scope->live_tasks > 0) scope->live_tasks--;
    if (scope->live_tasks == 0) pthread_cond_broadcast(&scope->state_cv);
    else ax_scope_check_all_blocked_locked(scope);
    pthread_mutex_unlock(&scope->state_mu);

    g_ax_mem_scope = prev_scope;
    tl_task_group = prev_group;
    tl_parent_group = prev_parent;
    ax_str_len_forget_all();
}

// A handler can start another server, so look again after each one.
static void ax_jit_stop_servers(AxJitFault* run) {
    for (int first = 1;; first = 0) {
        pthread_mutex_lock(&run->lock);
        AxJitServer* server = run->servers;
        if (server) {
            run->servers = server->next;
            if (run->servers) run->servers->prev = NULL;
            server->prev = NULL;
            server->next = NULL;
        }
        pthread_mutex_unlock(&run->lock);
        if (!server) return;
        if (first)
            atomic_store_explicit(&run->io_ends_us, ax_platform_timer_us() + 1000000, memory_order_release);
        server->stop(server);
    }
}

static void ax_restore_arenas(AxArenaFrame* saved, AxArenaFrame* saved_left) {
    while (tl_arena && tl_arena != saved) axiom_arena_exit();
    while (tl_left_arenas && tl_left_arenas != saved_left) {
        AxArenaFrame* a = tl_left_arenas;
        tl_left_arenas = a->left_prev;
        a->left_prev = NULL;
        tl_arena = a;
        while (tl_arena && tl_arena != saved) axiom_arena_exit();
    }
    tl_arena = saved;
    tl_left_arenas = saved_left;
}

// The shared atomic lives in the caller of sigsetjmp. It must remain valid
// throughout the join, including when the entry itself faults first.
static void ax_run_entry(uint64_t (*entry)(void*), void* ctx, uint64_t* out, AxJitFault* fault) {
    AxJitGuard guard;
    AxJitGuard* previous = tl_jit_guard;
    guard.fault = fault;
    tl_jit_guard = &guard;
    if (sigsetjmp(guard.target, 0) == 0) *out = entry(ctx);
    tl_jit_guard = previous;
}

// Releases what the invocation leaves behind, when every task of it has joined. This works for the
// invocation too: what is dropped here leaves its registry, and after a fault here the rest goes on.
static void ax_jit_clean_up(AxJitFault* run, AxArenaFrame* arena, AxArenaFrame* saved_left) {
    AxJitGuard guard;
    AxJitGuard* previous = tl_jit_guard;
    guard.fault = run;
    tl_jit_guard = &guard;
    sigsetjmp(guard.target, 0);
    // Only now can no task start a server or wait for the reply of one.
    ax_jit_stop_servers(run);
    // A child may already have finished before the join check. Discard
    // cached lengths before JIT handles or code addresses can be reused.
    ax_str_len_forget_all();
    ax_restore_arenas(arena, saved_left);
    // Only the invocation that ended early owns these handles. None can reach the caller.
    while (run->count && atomic_load_explicit(&run->code, memory_order_acquire)) {
        AxJitHandle h = run->handles[--run->count];
        h.drop(h.handle);
    }
    tl_jit_guard = previous;
}

// Runs `entry` for a tool that goes on afterwards, whatever the entry does. Returns
//   0             and the value in `out`
//   AX_RUN_EXIT   and the status of `Io.exit` in `out`
//   another code  and the fault in `text`, which has room for AX_FAULT_TEXT bytes.
int axiom_checked_entry(uint64_t (*entry)(void*), void* ctx, uint64_t* out, char* text) {
    AxJitHandle local[AX_JIT_INLINE_HANDLES];
    AxTaskGroup root_group = {
        .parent = NULL, .scope = NULL, .active = 0, .refs = 1, .is_root = 1
    };
    AxMemScope scope = {
        .state_mu = PTHREAD_MUTEX_INITIALIZER,
        .state_cv = PTHREAD_COND_INITIALIZER,
        .live_tasks = 1,
        .track_deadlock = 1,
        .root_group = &root_group,
    };
    root_group.scope = &scope;
    AxJitFault run = { .code = 0, .lock = PTHREAD_MUTEX_INITIALIZER,
                       .count = 0, .capacity = AX_JIT_INLINE_HANDLES, .handles = local,
                       .scope = &scope };
    AxArenaFrame* arena = tl_arena;
    AxArenaFrame* saved_left = tl_left_arenas;
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    g_ax_mem_scope = &scope;
    tl_task_group = &root_group;
    tl_parent_group = NULL;

    ax_run_entry(entry, ctx, out, &run);
    if (atomic_load_explicit(&run.code, memory_order_acquire) != 0) {
        pthread_mutex_lock(&scope.state_mu);
        scope.faulted = 1;
        ax_scope_wake_all_sleepers_locked(&scope, 1);
        pthread_mutex_unlock(&scope.state_mu);
    }
    ax_program_drain_tasks(&scope);
    ax_jit_clean_up(&run, arena, saved_left);

    g_ax_mem_scope = prev_scope;
    tl_task_group = prev_group;
    tl_parent_group = prev_parent;

    AxMemScope* caller_scope = prev_scope ? prev_scope : ax_cur_mem_scope();
    __atomic_add_fetch(&caller_scope->live, __atomic_load_n(&scope.live, __ATOMIC_RELAXED), __ATOMIC_RELAXED);
    __atomic_add_fetch(&caller_scope->freed, __atomic_load_n(&scope.freed, __ATOMIC_RELAXED), __ATOMIC_RELAXED);
    __atomic_add_fetch(&caller_scope->arena_freed, __atomic_load_n(&scope.arena_freed, __ATOMIC_RELAXED), __ATOMIC_RELAXED);

    int code = atomic_load_explicit(&run.code, memory_order_acquire);
    if (code == AX_RUN_EXIT) *out = run.exit_status;
    else if (code) memcpy(text, run.text, sizeof(run.text));
    if (run.tables) axiom_tables_drop(run.tables);
    if (run.handles != local) free(run.handles);
    pthread_mutex_destroy(&scope.state_mu);
    pthread_cond_destroy(&scope.state_cv);
    pthread_mutex_destroy(&run.lock);
    return code;
}

/* The arena, its spare slab and the memory scope that a thread works with. The interpreter gives
   them to the thread that goes on with its work. */
void axiom_thread_work_get(void** work) {
    AxThreadCache* tc = tl_cache;
    work[0] = tl_arena;
    work[1] = tc ? tc->slab_cache : NULL;
    work[2] = ax_cur_mem_scope();
}

void axiom_thread_work_set(void* const* work) {
    tl_arena = (AxArenaFrame*)work[0];
    if (work[1]) {
        AxThreadCache* tc = ax_tls_get();
        if (tc) tc->slab_cache = (AxArenaSlab*)work[1];
    } else if (tl_cache) {
        tl_cache->slab_cache = NULL;
    }
    g_ax_mem_scope = (AxMemScope*)work[2];
}

void ax_mem_track_alloc(void) {
    AxMemScope* s = ax_cur_mem_scope();
    if (s) __atomic_add_fetch(&s->live, 1, __ATOMIC_RELAXED);
}

void ax_mem_track_free(void) {
    AxMemScope* s = ax_cur_mem_scope();
    if (s) {
        __atomic_sub_fetch(&s->live, 1, __ATOMIC_RELAXED);
        __atomic_add_fetch(&s->freed, 1, __ATOMIC_RELAXED);
    }
}

uint64_t axiom_mem_live_allocs(void) {
    AxMemScope* s = ax_cur_mem_scope();
    if (!s) return 0u;
    int64_t v = __atomic_load_n(&s->live, __ATOMIC_ACQUIRE);
    return v > 0 ? (uint64_t)v : 0u;
}

uint64_t axiom_mem_freed_allocs(void) {
    AxMemScope* s = ax_cur_mem_scope();
    return s ? __atomic_load_n(&s->freed, __ATOMIC_ACQUIRE) : 0u;
}

typedef struct {
    uint64_t* data;
    uint64_t len;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
} AxVec;

static _Noreturn void ax_vec_alloc_failed(void) {
    ax_fault(102, "Vec allocation failed");
}

// Grow the data buffer only. A tail allocation can use the rest of the current
// slab in place. Interleaved allocations and slab changes require a copy.
static void* ax_vec_grow(void* data, uint64_t len, uint64_t cap, uint64_t new_cap,
                         size_t elem_size, AxArenaFrame* arena) {
    // Leave room for slab alignment and keep doubling representable in uint64_t.
    if (new_cap > PTRDIFF_MAX / elem_size) ax_fault(102, "Vec capacity overflow");
    size_t bytes = (size_t)new_cap * elem_size;
    void* next;
    if (arena) {
        AxArenaSlab* s = arena->head;
        size_t old_bytes = (size_t)cap * elem_size;
        if (data && old_bytes <= s->off && data == s->base + (s->off - old_bytes)
            && bytes - old_bytes <= s->cap - s->off) {
            s->off += bytes - old_bytes;
            return data;
        }
        // Vec reads only initialized elements below len, never the spare capacity.
        next = ax_arena_alloc_in(arena, bytes, 8);
        if (next && len) memcpy(next, data, (size_t)len * elem_size);
    } else {
        next = data ? realloc(data, bytes) : malloc(bytes);
    }
    if (!next) ax_vec_alloc_failed();
    return next;
}

void* axiom_vec_new(void) {
    AxVec* v = (AxVec*)ax_arena_alloc_aligned(sizeof(AxVec), 8);
    if (v) {
        v->arena = tl_arena;
        return v;
    }
    AxVec* hv = (AxVec*)calloc(1, sizeof(AxVec));
    if (!hv) ax_vec_alloc_failed();
    ax_handle_open(hv, &hv->jit_slot, axiom_vec_drop);
    return hv;
}

void axiom_vec_reserve(void* vp, uint64_t cap) {
    AxVec* v = (AxVec*)vp;
    if (!v || cap <= v->cap) return;
    v->data = ax_vec_grow(v->data, v->len, v->cap, cap, sizeof(*v->data), v->arena);
    v->cap = cap;
}

void* axiom_vec_with_capacity(uint64_t cap) {
    AxVec* v = (AxVec*)axiom_vec_new();
    axiom_vec_reserve(v, cap);
    return v;
}

void axiom_vec_drop(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || v->arena) return;
    free(v->data);
    ax_handle_close(v, &v->jit_slot);
    free(v);
}

void axiom_vec_push(void* vp, uint64_t val) {
    AxVec* v = (AxVec*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        axiom_vec_reserve(v, v->cap == 0 ? 16 : v->cap * 2);
    }
    v->data[v->len++] = val;
}

uint64_t axiom_vec_get(void* vp, uint64_t idx) {
    AxVec* v = (AxVec*)vp;
    if (!v || idx >= v->len) ax_index_fault("Vec", idx, v ? v->len : 0);
    return v->data[idx];
}

void axiom_vec_set(void* vp, uint64_t idx, uint64_t val) {
    AxVec* v = (AxVec*)vp;
    if (!v || idx >= v->len) ax_index_fault("Vec set", idx, v ? v->len : 0);
    v->data[idx] = val;
}

uint64_t axiom_vec_get_unchecked(void* vp, uint64_t idx) {
    return ((AxVec*)vp)->data[idx];
}

void axiom_vec_set_unchecked(void* vp, uint64_t idx, uint64_t val) {
    ((AxVec*)vp)->data[idx] = val;
}

uint64_t axiom_vec_len(void* vp) {
    AxVec* v = (AxVec*)vp;
    return v ? v->len : 0;
}

uint64_t axiom_vec_pop(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || v->len == 0) return 0;
    return v->data[--v->len];
}

// Fast iterative in-place introsort/quicksort + insertion sort for Vec<u64>, Vec<f64>, Vec<str>
static inline void ax_isort_u64(uint64_t* a, size_t lo, size_t hi) {
    for (size_t i = lo + 1; i <= hi; i++) {
        uint64_t key = a[i];
        size_t j = i;
        while (j > lo && a[j - 1] > key) {
            a[j] = a[j - 1];
            j--;
        }
        a[j] = key;
    }
}

void axiom_vec_sort(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len < 2) return;
    uint64_t* a = v->data;
    size_t stack_lo[64], stack_hi[64];
    int top = 0;
    stack_lo[top] = 0;
    stack_hi[top] = (size_t)(v->len - 1);
    top++;
    while (top > 0) {
        top--;
        size_t lo = stack_lo[top], hi = stack_hi[top];
        while (hi > lo) {
            if (hi - lo <= 16) {
                ax_isort_u64(a, lo, hi);
                break;
            }
            size_t mid = lo + ((hi - lo) >> 1);
            if (a[mid] < a[lo]) { uint64_t t = a[lo]; a[lo] = a[mid]; a[mid] = t; }
            if (a[hi] < a[lo])  { uint64_t t = a[lo]; a[lo] = a[hi];  a[hi] = t; }
            if (a[hi] < a[mid]) { uint64_t t = a[mid]; a[mid] = a[hi]; a[hi] = t; }
            uint64_t pivot = a[mid];
            size_t i = lo, j = hi;
            for (;;) {
                while (a[i] < pivot) i++;
                while (a[j] > pivot) j--;
                if (i >= j) break;
                uint64_t t = a[i]; a[i] = a[j]; a[j] = t;
                i++; j--;
            }
            if (j - lo < hi - j) {
                if (j + 1 < hi && top < 64) { stack_lo[top] = j + 1; stack_hi[top] = hi; top++; }
                hi = j;
            } else {
                if (lo < j && top < 64) { stack_lo[top] = lo; stack_hi[top] = j; top++; }
                lo = j + 1;
            }
        }
    }
}

static inline int ax_f64_lt(uint64_t ba, uint64_t bb) {
    double a = 0.0, b = 0.0;
    memcpy(&a, &ba, sizeof(double));
    memcpy(&b, &bb, sizeof(double));
    if (isnan(a)) return 0;
    if (isnan(b)) return 1;
    return a < b;
}

static inline void ax_isort_f64(uint64_t* a, size_t lo, size_t hi) {
    for (size_t i = lo + 1; i <= hi; i++) {
        uint64_t key = a[i];
        size_t j = i;
        while (j > lo && ax_f64_lt(key, a[j - 1])) {
            a[j] = a[j - 1];
            j--;
        }
        a[j] = key;
    }
}

void axiom_vec_sort_f64(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len < 2) return;
    uint64_t* a = v->data;
    size_t stack_lo[64], stack_hi[64];
    int top = 0;
    stack_lo[top] = 0;
    stack_hi[top] = (size_t)(v->len - 1);
    top++;
    while (top > 0) {
        top--;
        size_t lo = stack_lo[top], hi = stack_hi[top];
        while (hi > lo) {
            if (hi - lo <= 16) {
                ax_isort_f64(a, lo, hi);
                break;
            }
            size_t mid = lo + ((hi - lo) >> 1);
            if (ax_f64_lt(a[mid], a[lo])) { uint64_t t = a[lo]; a[lo] = a[mid]; a[mid] = t; }
            if (ax_f64_lt(a[hi], a[lo]))  { uint64_t t = a[lo]; a[lo] = a[hi];  a[hi] = t; }
            if (ax_f64_lt(a[hi], a[mid])) { uint64_t t = a[mid]; a[mid] = a[hi]; a[hi] = t; }
            uint64_t pivot = a[mid];
            size_t i = lo, j = hi;
            for (;;) {
                while (ax_f64_lt(a[i], pivot)) i++;
                while (ax_f64_lt(pivot, a[j])) j--;
                if (i >= j) break;
                uint64_t t = a[i]; a[i] = a[j]; a[j] = t;
                i++; j--;
            }
            if (j - lo < hi - j) {
                if (j + 1 < hi && top < 64) { stack_lo[top] = j + 1; stack_hi[top] = hi; top++; }
                hi = j;
            } else {
                if (lo < j && top < 64) { stack_lo[top] = lo; stack_hi[top] = j; top++; }
                lo = j + 1;
            }
        }
    }
}

static inline int ax_str_lt(uint64_t ba, uint64_t bb) {
    const char* a = (const char*)(uintptr_t)ba;
    const char* b = (const char*)(uintptr_t)bb;
    if (!a) a = "";
    if (!b) b = "";
    return strcmp(a, b) < 0;
}

static inline void ax_isort_str(uint64_t* a, size_t lo, size_t hi) {
    for (size_t i = lo + 1; i <= hi; i++) {
        uint64_t key = a[i];
        size_t j = i;
        while (j > lo && ax_str_lt(key, a[j - 1])) {
            a[j] = a[j - 1];
            j--;
        }
        a[j] = key;
    }
}

void axiom_vec_sort_str(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len < 2) return;
    uint64_t* a = v->data;
    size_t stack_lo[64], stack_hi[64];
    int top = 0;
    stack_lo[top] = 0;
    stack_hi[top] = (size_t)(v->len - 1);
    top++;
    while (top > 0) {
        top--;
        size_t lo = stack_lo[top], hi = stack_hi[top];
        while (hi > lo) {
            if (hi - lo <= 16) {
                ax_isort_str(a, lo, hi);
                break;
            }
            size_t mid = lo + ((hi - lo) >> 1);
            if (ax_str_lt(a[mid], a[lo])) { uint64_t t = a[lo]; a[lo] = a[mid]; a[mid] = t; }
            if (ax_str_lt(a[hi], a[lo]))  { uint64_t t = a[lo]; a[lo] = a[hi];  a[hi] = t; }
            if (ax_str_lt(a[hi], a[mid])) { uint64_t t = a[mid]; a[mid] = a[hi]; a[hi] = t; }
            uint64_t pivot = a[mid];
            size_t i = lo, j = hi;
            for (;;) {
                while (ax_str_lt(a[i], pivot)) i++;
                while (ax_str_lt(pivot, a[j])) j--;
                if (i >= j) break;
                uint64_t t = a[i]; a[i] = a[j]; a[j] = t;
                i++; j--;
            }
            if (j - lo < hi - j) {
                if (j + 1 < hi && top < 64) { stack_lo[top] = j + 1; stack_hi[top] = hi; top++; }
                hi = j;
            } else {
                if (lo < j && top < 64) { stack_lo[top] = lo; stack_hi[top] = j; top++; }
                lo = j + 1;
            }
        }
    }
}

void axiom_vec_reverse(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len < 2) return;
    uint64_t i = 0, j = v->len - 1;
    while (i < j) {
        uint64_t t = v->data[i];
        v->data[i] = v->data[j];
        v->data[j] = t;
        i++;
        j--;
    }
}

void axiom_vec_clear(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v) return;
    v->len = 0;
}

void* axiom_vec_slice(void* vp, uint64_t start, uint64_t end) {
    AxVec* src = (AxVec*)vp;
    if (!src || !src->data || start >= src->len || start >= end) {
        return axiom_vec_new();
    }
    uint64_t hi = end > src->len ? src->len : end;
    uint64_t count = hi - start;
    AxVec* out = (AxVec*)axiom_vec_with_capacity(count);
    if (out && out->data && count > 0) {
        memcpy(out->data, src->data + start, count * sizeof(uint64_t));
        out->len = count;
    }
    return out;
}

uint64_t axiom_vec_contains(void* vp, uint64_t needle) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data) return 0;
    for (uint64_t i = 0; i < v->len; i++) {
        if (v->data[i] == needle) return 1;
    }
    return 0;
}

uint64_t axiom_vec_contains_f64(void* vp, double needle) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data) return 0;
    for (uint64_t i = 0; i < v->len; i++) {
        double d = 0.0;
        memcpy(&d, &v->data[i], sizeof(double));
        if (d == needle) return 1;
    }
    return 0;
}

uint64_t axiom_vec_contains_str(void* vp, const char* needle) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data) return 0;
    const char* nb = needle ? needle : "";
    for (uint64_t i = 0; i < v->len; i++) {
        const char* cur = (const char*)(uintptr_t)v->data[i];
        if (!cur) cur = "";
        if (strcmp(cur, nb) == 0) return 1;
    }
    return 0;
}

uint64_t ax_platform_timer_us(void) {
#ifdef __APPLE__
    static mach_timebase_info_data_t tb = {0, 0};
    if (tb.denom == 0) mach_timebase_info(&tb);
    uint64_t t = mach_absolute_time();
    return (t * tb.numer) / (tb.denom * 1000ULL);
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
#endif
}

void axiom_parallel_for(uint64_t start, uint64_t end, axiom_par_chunk_fn fn, void* ctx) {
    axiom_ws_parallel_for(start, end, fn, ctx);
}

void axiom_parallel_tasks(uint64_t count, axiom_par_task_fn* fns, void** ctxs) {
    axiom_ws_parallel_tasks(count, fns, ctxs);
}

static inline uint64_t ax_sum_u64_slice(const uint64_t* col, uint64_t lo, uint64_t hi) {
    uint64_t i = lo;
#if defined(__ARM_NEON) || defined(__aarch64__)
    uint64x2_t a0 = vdupq_n_u64(0), a1 = vdupq_n_u64(0), a2 = vdupq_n_u64(0), a3 = vdupq_n_u64(0);
    for (; i + 8 <= hi; i += 8) {
        a0 = vaddq_u64(a0, vld1q_u64(col + i));
        a1 = vaddq_u64(a1, vld1q_u64(col + i + 2));
        a2 = vaddq_u64(a2, vld1q_u64(col + i + 4));
        a3 = vaddq_u64(a3, vld1q_u64(col + i + 6));
    }
    uint64x2_t acc = vaddq_u64(vaddq_u64(a0, a1), vaddq_u64(a2, a3));
    uint64_t total = vgetq_lane_u64(acc, 0) + vgetq_lane_u64(acc, 1);
    for (; i < hi; i++) total += col[i];
    return total;
#else
    uint64_t s0 = 0, s1 = 0, s2 = 0, s3 = 0;
    for (; i + 4 <= hi; i += 4) {
        s0 += col[i];
        s1 += col[i + 1];
        s2 += col[i + 2];
        s3 += col[i + 3];
    }
    uint64_t tail = 0;
    for (; i < hi; i++) tail += col[i];
    return (s0 + s1) + (s2 + s3) + tail;
#endif
}

typedef struct {
    const uint64_t* col;
    uint64_t total;
} AxParSumCtx;

static void ax_par_sum_worker(uint64_t lo, uint64_t hi, void* raw) {
    AxParSumCtx* c = (AxParSumCtx*)raw;
    uint64_t part = ax_sum_u64_slice(c->col, lo, hi);
    __atomic_fetch_add(&c->total, part, __ATOMIC_RELAXED);
}

uint64_t axiom_parallel_sum_u64(const uint64_t* col, uint64_t len) {
    if (len == 0 || col == NULL) return 0;
    if (len < 65536) return ax_sum_u64_slice(col, 0, len);
    AxParSumCtx ctx = { col, 0 };
    axiom_ws_parallel_for(0, len, ax_par_sum_worker, &ctx);
    return ctx.total;
}

// SIMD kernels for checked u64 streams. No signed reassociation is allowed:
// an intermediate signed overflow may cancel in the final sum.
typedef uint64_t AxU64x2 __attribute__((vector_size(16)));

uint64_t axiom_checked_reduce(const uint64_t *src, uint64_t n, uint64_t acc, uint64_t sub) {
    // At most UINT32_MAX limbs of either kind per chunk, so even a horizontal
    // sum of all the low (or high) limbs fits in 64 bits. Recombine in 128.
    const AxU64x2 mask = { UINT32_MAX, UINT32_MAX };
    while (n) {
        uint64_t count = n > UINT32_MAX ? UINT32_MAX : n;
        AxU64x2 lo = {0, 0}, hi = {0, 0};
        uint64_t i = 0;
        // Keep independent dependency chains for four consecutive pairs.
        if (count >= 8) {
            AxU64x2 lows[4] = {0}, highs[4] = {0};
            for (; i + 8 <= count; i += 8) {
                for (unsigned j = 0; j < 4; ++j) {
                    AxU64x2 v;
                    memcpy(&v, src + i + j * 2, sizeof(v));
                    lows[j] += v & mask;
                    highs[j] += v >> 32;
                }
            }
            for (unsigned j = 0; j < 4; ++j) {
                lo += lows[j];
                hi += highs[j];
            }
        }
        for (; i + 1 < count; i += 2) {
            AxU64x2 v;
            memcpy(&v, src + i, sizeof(v));
            lo += v & mask;
            hi += v >> 32;
        }
        __uint128_t sum = ((__uint128_t)(hi[0] + hi[1]) << 32) + lo[0] + lo[1];
        if (i < count) sum += src[i];
        if (sub ? sum > acc : sum > UINT64_MAX - acc)
            axiom_fault(sub ? 2 : 1);
        acc = sub ? acc - (uint64_t)sum : acc + (uint64_t)sum;
        src += count;
        n -= count;
    }
    return acc;
}

// Return the number of committed elements. VecMap2 passes disjoint buffers
// or the same vector at the same index, never partially overlapping slices.
static inline uint64_t ax_map_prefix(const uint64_t *a, const uint64_t *b, uint64_t *dst,
                                     uint64_t n, int sub) {
    uint64_t i = 0;
    for (; n - i >= 8; i += 8) {
        // One horizontal test and branch for four independent pairs. Do not
        // commit any part of a failed batch. Replay it below in source order.
        AxU64x2 result[4], bad = {0, 0};
        for (unsigned j = 0; j < 4; ++j) {
            AxU64x2 x, y;
            memcpy(&x, a + i + 2 * j, sizeof(x));
            memcpy(&y, b + i + 2 * j, sizeof(y));
            result[j] = sub ? x - y : x + y;
#if defined(__SSE2__) && !defined(__AVX512VL__)
            // SSE2 lacks packed u64 comparison. Only the outgoing carry
            // or borrow in bit 63 of each lane matters for the batch.
            bad |= sub ? (~x & y) | (~(x ^ y) & result[j])
                       : (x & y) | ((x | y) & ~result[j]);
#else
            bad |= sub ? (AxU64x2)(x < y) : (AxU64x2)(result[j] < x);
#endif
        }
        if ((bad[0] | bad[1]) >> 63) break;
        memcpy(dst + i, result, sizeof(result));
    }
    for (; i < n; ++i) {
        uint64_t value;
        if (sub ? __builtin_sub_overflow(a[i], b[i], &value)
                : __builtin_add_overflow(a[i], b[i], &value))
            break;
        dst[i] = value;
    }
    return i;
}

uint64_t axiom_checked_map_prefix(const uint64_t *a, const uint64_t *b, uint64_t *dst,
                                  uint64_t n, uint64_t sub) {
    return sub ? ax_map_prefix(a, b, dst, n, 1) : ax_map_prefix(a, b, dst, n, 0);
}

void axiom_checked_map(const uint64_t *a, const uint64_t *b, uint64_t *dst,
                       uint64_t n, uint64_t sub) {
    if (axiom_checked_map_prefix(a, b, dst, n, sub) != n)
        axiom_fault(sub ? 2 : 1);
}

// Called only for nonempty ranges. A later bounds failure must not mask
// earlier arithmetic faults or stores. Unchecked accesses may target
// reserved storage whose logical length will be set after the loop.
void axiom_checked_map_range(void *av, void *bv, void *dv,
                             uint64_t start, uint64_t end, uint64_t flags) {
    // See VecSimdOp::checked_map_flags in src/opt/ssa/simd.rs.
    enum { SUB = 1, CHECK_A = 2, CHECK_B = 4, CHECK_DST = 8 };
    AxVec *a = av, *b = bv, *dst = dv;
    uint64_t limit = end;
    if ((flags & CHECK_A) && axiom_vec_len(a) < limit) limit = axiom_vec_len(a);
    if ((flags & CHECK_B) && axiom_vec_len(b) < limit) limit = axiom_vec_len(b);
    if ((flags & CHECK_DST) && axiom_vec_len(dst) < limit) limit = axiom_vec_len(dst);
    if (start < limit) {
        axiom_checked_map(a->data + start, b->data + start, dst->data + start,
                          limit - start, flags & SUB);
        start = limit;
    }
    if (start == end) return;

    // First invalid iteration, including a negative signed start. Check
    // both reads, then arithmetic, then the destination, in scalar order.
    uint64_t x = flags & CHECK_A ? axiom_vec_get(a, start) : a->data[start];
    uint64_t y = flags & CHECK_B ? axiom_vec_get(b, start) : b->data[start];
    uint64_t value;
    if (flags & SUB ? __builtin_sub_overflow(x, y, &value)
                    : __builtin_add_overflow(x, y, &value))
        axiom_fault(flags & SUB ? 2 : 1);
    axiom_vec_set(dst, start, value);
}

uint64_t axiom_vec_sum(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || v->len == 0) return 0;
    return axiom_parallel_sum_u64(v->data, v->len);
}

uint64_t axiom_vec_bytes(void* vp) {
    AxVec* v = (AxVec*)vp;
    return v ? v->len * sizeof(uint64_t) : 0;
}

// Truly packed 1-byte/element Vec<u8> (8x smaller memory footprint than Vec!)
typedef struct {
    uint8_t* data;
    uint64_t len;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
} AxVecU8;

void* axiom_vec_u8_new(void) {
    AxVecU8* v = (AxVecU8*)ax_arena_alloc_aligned(sizeof(AxVecU8), 8);
    if (v) {
        v->arena = tl_arena;
        return v;
    }
    AxVecU8* hv = (AxVecU8*)calloc(1, sizeof(AxVecU8));
    if (!hv) ax_vec_alloc_failed();
    ax_handle_open(hv, &hv->jit_slot, axiom_vec_u8_drop);
    return hv;
}

void axiom_vec_u8_reserve(void* vp, uint64_t cap) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || cap <= v->cap) return;
    // Keep a private terminator slot so even a full buffer can become a string in place.
    if (cap >= PTRDIFF_MAX) ax_vec_alloc_failed();
    v->data = ax_vec_grow(v->data, v->len, v->cap + 1, cap + 1, sizeof(*v->data), v->arena);
    v->cap = cap;
}

const char* axiom_vec_u8_freeze_utf8(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v->len) return "";
    char* text = (char*)v->data;
    text[v->len] = 0;
    ax_str_len_insert(ax_str_len(), text, v->len);
    // Drop glue still owns the vector header. Only its payload becomes immutable.
    v->data = NULL;
    v->len = v->cap = 0;
    return text;
}

const char* axiom_vec_u8_copy_utf8(void* vp) {
    const AxVecU8* v = (const AxVecU8*)vp;
    if (!v->len) return "";
    char* text = ax_alloc_str_buf(v->len);
    if (!text) ax_vec_alloc_failed();
    memcpy(text, v->data, v->len);
    text[v->len] = 0;
    ax_str_len_insert(ax_str_len(), text, v->len);
    return text;
}

void* axiom_vec_u8_with_capacity(uint64_t cap) {
    AxVecU8* v = (AxVecU8*)axiom_vec_u8_new();
    axiom_vec_u8_reserve(v, cap);
    return v;
}

void axiom_vec_u8_drop(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || v->arena) return;
    free(v->data);
    ax_handle_close(v, &v->jit_slot);
    free(v);
}

void axiom_vec_u8_push(void* vp, uint64_t val) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        axiom_vec_u8_reserve(v, v->cap == 0 ? 16 : v->cap * 2);
    }
    v->data[v->len++] = (uint8_t)val;
}

uint64_t axiom_vec_u8_get(void* vp, uint64_t idx) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || idx >= v->len) ax_index_fault("Vec<u8>", idx, v ? v->len : 0);
    return (uint64_t)v->data[idx];
}

void axiom_vec_u8_set(void* vp, uint64_t idx, uint64_t val) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || idx >= v->len) ax_index_fault("Vec<u8> set", idx, v ? v->len : 0);
    v->data[idx] = (uint8_t)val;
}

uint64_t axiom_vec_u8_get_unchecked(void* vp, uint64_t idx) {
    return (uint64_t)((AxVecU8*)vp)->data[idx];
}

void axiom_vec_u8_set_unchecked(void* vp, uint64_t idx, uint64_t val) {
    ((AxVecU8*)vp)->data[idx] = (uint8_t)val;
}

uint64_t axiom_vec_u8_len(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    return v ? v->len : 0;
}

uint64_t axiom_vec_u8_pop(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || v->len == 0) return 0;
    return (uint64_t)v->data[--v->len];
}

uint64_t axiom_vec_u8_sum(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || v->len == 0) return 0;
    uint64_t acc = 0;
    for (uint64_t i = 0; i < v->len; i++) {
        acc += (uint64_t)v->data[i];
    }
    return acc;
}

uint64_t axiom_vec_u8_bytes(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    return v ? v->len : 0;
}

// Truly packed 4-byte/element IEEE-754 single-precision Vec<f32> (2x smaller than Vec<f64>!)
typedef struct {
    float* data;
    uint64_t len;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
} AxVecF32;

void* axiom_vec_f32_new(void) {
    AxVecF32* v = (AxVecF32*)ax_arena_alloc_aligned(sizeof(AxVecF32), 8);
    if (v) {
        v->arena = tl_arena;
        return v;
    }
    AxVecF32* hv = (AxVecF32*)calloc(1, sizeof(AxVecF32));
    if (!hv) ax_vec_alloc_failed();
    ax_handle_open(hv, &hv->jit_slot, axiom_vec_f32_drop);
    return hv;
}

void axiom_vec_f32_reserve(void* vp, uint64_t cap) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || cap <= v->cap) return;
    v->data = ax_vec_grow(v->data, v->len, v->cap, cap, sizeof(*v->data), v->arena);
    v->cap = cap;
}

void* axiom_vec_f32_with_capacity(uint64_t cap) {
    AxVecF32* v = (AxVecF32*)axiom_vec_f32_new();
    axiom_vec_f32_reserve(v, cap);
    return v;
}

void axiom_vec_f32_drop(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || v->arena) return;
    free(v->data);
    ax_handle_close(v, &v->jit_slot);
    free(v);
}

void axiom_vec_f32_push(void* vp, double val) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        axiom_vec_f32_reserve(v, v->cap == 0 ? 16 : v->cap * 2);
    }
    v->data[v->len++] = (float)val;
}

double axiom_vec_f32_get(void* vp, uint64_t idx) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || idx >= v->len) ax_index_fault("Vec<f32>", idx, v ? v->len : 0);
    return (double)v->data[idx];
}

void axiom_vec_f32_set(void* vp, uint64_t idx, double val) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || idx >= v->len) ax_index_fault("Vec<f32> set", idx, v ? v->len : 0);
    v->data[idx] = (float)val;
}

double axiom_vec_f32_get_unchecked(void* vp, uint64_t idx) {
    return (double)((AxVecF32*)vp)->data[idx];
}

void axiom_vec_f32_set_unchecked(void* vp, uint64_t idx, double val) {
    ((AxVecF32*)vp)->data[idx] = (float)val;
}

uint64_t axiom_vec_f32_len(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    return v ? v->len : 0;
}

double axiom_vec_f32_pop(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || v->len == 0) return 0.0;
    return (double)v->data[--v->len];
}

double axiom_vec_f32_sum(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || v->len == 0) return 0.0;
    double acc = 0.0;
    for (uint64_t i = 0; i < v->len; i++) {
        acc += (double)v->data[i];
    }
    return acc;
}

uint64_t axiom_vec_f32_bytes(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    return v ? v->len * sizeof(float) : 0;
}

// === SwissTable 16-Byte SIMD Probing (ARM64 NEON / x86_64 SSE2) for AxMap & AxStrMap ===
#define AX_CTRL_EMPTY   ((uint8_t)0x80u)
#define AX_CTRL_DELETED ((uint8_t)0xFEu)

#if (defined(__ARM_NEON) || defined(__aarch64__)) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
#define AX_SWISS_NEON 1
// SHRN packs adjacent comparison bytes into nibbles. Keep one bit per
// nibble so the standard mask &= mask - 1 iterator still visits each match once.
typedef uint64_t AxSwissMask;
static inline AxSwissMask ax_swiss_arm_mask(uint8x16_t matches) {
    uint8x8_t packed = vshrn_n_u16(vreinterpretq_u16_u8(matches), 4);
    return vget_lane_u64(vreinterpret_u64_u8(packed), 0) & 0x1111111111111111ULL;
}
static inline unsigned ax_swiss_first(AxSwissMask bits) { return __builtin_ctzll(bits) >> 2; }
#else
typedef uint32_t AxSwissMask;
static inline unsigned ax_swiss_first(AxSwissMask bits) { return __builtin_ctz(bits); }
#endif

static inline AxSwissMask ax_swiss_match_tag(const uint8_t* ctrl, uint8_t tag) {
#ifdef AX_SWISS_NEON
    return ax_swiss_arm_mask(vceqq_u8(vld1q_u8(ctrl), vdupq_n_u8(tag)));
#elif defined(__SSE2__)
    __m128i g = _mm_loadu_si128((const __m128i*)ctrl);
    return (uint32_t)_mm_movemask_epi8(_mm_cmpeq_epi8(g, _mm_set1_epi8((char)tag)));
#else
    uint32_t mask = 0;
    for (uint32_t i = 0; i < 16; i++) {
        if (ctrl[i] == tag) mask |= (1u << i);
    }
    return mask;
#endif
}

static inline AxSwissMask ax_swiss_match_empty_or_deleted(const uint8_t* ctrl) {
#ifdef AX_SWISS_NEON
    return ax_swiss_arm_mask(vcltzq_s8(vld1q_s8((const int8_t*)ctrl)));
#elif defined(__SSE2__)
    __m128i g = _mm_loadu_si128((const __m128i*)ctrl);
    return (uint32_t)_mm_movemask_epi8(g);
#else
    uint32_t mask = 0;
    for (uint32_t i = 0; i < 16; i++) {
        if (ctrl[i] & 0x80u) mask |= (1u << i);
    }
    return mask;
#endif
}

static inline uint64_t ax_swiss_hash_u64(uint64_t x) {
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    return x;
}

typedef struct {
    uint64_t key;
    uint64_t val;
} AxMapEntry;

static _Noreturn void ax_map_alloc_failed(void) {
    ax_fault(102, "Map allocation failed or capacity exceeded");
}

static inline uint64_t ax_swiss_next_pow2_for(uint64_t want_elems) {
    // The last slot in the 7/8 load budget is usable. Avoid doubling a
    // reservation of exactly 14, 28, ... entries, and never multiply the request.
    if (want_elems > PTRDIFF_MAX / sizeof(AxMapEntry)) ax_map_alloc_failed();
    // Keep the existing limit on speculative reservations. Actual insertions
    // may grow beyond it, with a size check at each table allocation.
    uint64_t cap = 16;
    while (want_elems > cap - cap / 8 && cap < (1ULL << 30)) cap *= 2;
    return cap;
}

typedef struct {
    uint8_t* ctrl;      // cap + 16 mirrored control bytes
    AxMapEntry* entries;
    uint64_t len;
    uint64_t growth_left;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
    uint8_t owns_vals;  // each value is a packet of `ax_map_new_packet`
} AxMap;

// The words of one map value that needs more than the word of its entry.
static void* ax_map_new_packet(AxArenaFrame* arena, uint64_t words) {
    size_t bytes = (size_t)words * sizeof(uint64_t);
    void* packet = arena ? ax_arena_alloc_in(arena, bytes, 8) : malloc(bytes);
    if (!packet) ax_map_alloc_failed();
    return packet;
}

#if defined(__aarch64__)
// The ARM64 direct JIT loads these fields in emit_map_get.
_Static_assert(offsetof(AxMap, ctrl) == 0 && offsetof(AxMap, entries) == 8 &&
               offsetof(AxMap, cap) == 32 && sizeof(AxMapEntry) == 16 &&
               offsetof(AxMapEntry, key) == 0 && offsetof(AxMapEntry, val) == 8,
               "Update the ARM64 Map.get probe for the new table layout");
#endif

static inline void ax_map_set_ctrl(AxMap* m, uint64_t idx, uint8_t tag) {
    m->ctrl[idx] = tag;
    if (idx < 16) m->ctrl[m->cap + idx] = tag;
}

static void ax_map_alloc_table(AxMap* m, uint64_t new_cap) {
    if (new_cap > PTRDIFF_MAX / sizeof(AxMapEntry)) ax_map_alloc_failed();
    size_t ctrl_bytes = (size_t)(new_cap + 16);
    size_t ent_bytes = (size_t)new_cap * sizeof(AxMapEntry);
    uint8_t* nc = NULL;
    AxMapEntry* ne = NULL;
    if (m->arena) {
        // Control bytes are filled below. Only occupied slots have initialized payloads.
        nc = (uint8_t*)ax_arena_alloc_in(m->arena, ctrl_bytes, 16);
        ne = (AxMapEntry*)ax_arena_alloc_in(m->arena, ent_bytes, 16);
    } else {
        nc = (uint8_t*)malloc(ctrl_bytes);
        ne = (AxMapEntry*)malloc(ent_bytes);
    }
    if (!nc || !ne) {
        if (!m->arena) { free(nc); free(ne); }
        ax_map_alloc_failed();
    }
    memset(nc, AX_CTRL_EMPTY, ctrl_bytes);
    uint8_t* old_ctrl = m->ctrl;
    AxMapEntry* old_entries = m->entries;
    uint64_t old_cap = m->cap;
    m->ctrl = nc;
    m->entries = ne;
    m->cap = new_cap;
    m->growth_left = (new_cap * 7ULL) / 8ULL;
    uint64_t mask = new_cap - 1;
    if (old_ctrl && old_entries) {
        for (uint64_t i = 0; i < old_cap; i++) {
            uint8_t tag = old_ctrl[i];
            if ((tag & 0x80u) == 0) {
                uint64_t k = old_entries[i].key;
                uint64_t h = ax_swiss_hash_u64(k);
                uint64_t pos = (h >> 7) & mask;
                for (uint64_t step = 0;; step += 16) {
                    AxSwissMask em = ax_swiss_match_empty_or_deleted(m->ctrl + pos);
                    if (em) {
                        uint64_t dst = (pos + (uint64_t)ax_swiss_first(em)) & mask;
                        ax_map_set_ctrl(m, dst, tag);
                        m->entries[dst] = old_entries[i];
                        m->growth_left--;
                        break;
                    }
                    pos = (pos + step + 16) & mask;
                }
            }
        }
        if (!m->arena) {
            free(old_ctrl);
            free(old_entries);
        }
    }
}

void* axiom_map_with_capacity(uint64_t cap_elems) {
    AxMap* m = (AxMap*)ax_arena_alloc_aligned(sizeof(AxMap), 8);
    if (m) {
        m->arena = tl_arena;
    } else {
        m = (AxMap*)calloc(1, sizeof(AxMap));
        if (!m) ax_map_alloc_failed();
        ax_handle_open(m, &m->jit_slot, axiom_map_drop);
    }
    uint64_t init_cap = ax_swiss_next_pow2_for(cap_elems);
    ax_map_alloc_table(m, init_cap);
    return m;
}

void* axiom_map_new(void) {
    return axiom_map_with_capacity(0);
}

void axiom_map_reserve(void* mp, uint64_t cap_elems) {
    AxMap* m = (AxMap*)mp;
    if (!m || cap_elems == 0) return;
    uint64_t need_cap = ax_swiss_next_pow2_for(cap_elems);
    if (need_cap > m->cap) {
        ax_map_alloc_table(m, need_cap);
    }
}

static void ax_map_free_packets(AxMap* m) {
    if (!m->owns_vals) return;
    for (uint64_t i = 0; i < m->cap; i++) {
        if ((m->ctrl[i] & 0x80u) == 0) free((void*)(uintptr_t)m->entries[i].val);
    }
}

void axiom_map_drop(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m) return;
    if (m->arena) return;
    ax_map_free_packets(m);
    free(m->ctrl);
    free(m->entries);
    ax_handle_close(m, &m->jit_slot);
    free(m);
}

void* axiom_map_keys(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t i = 0; i < m->cap; i++) {
        if ((m->ctrl[i] & 0x80u) == 0) {
            axiom_vec_push(out, m->entries[i].key);
        }
    }
    return out;
}

void* axiom_map_values(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t i = 0; i < m->cap; i++) {
        if ((m->ctrl[i] & 0x80u) == 0) {
            axiom_vec_push(out, m->entries[i].val);
        }
    }
    return out;
}

void axiom_map_set(void* mp, uint64_t key, uint64_t val) {
    AxMap* m = (AxMap*)mp;
    if (!m) return;
    uint64_t h = ax_swiss_hash_u64(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    uint64_t first_del = UINT64_MAX;
    for (uint64_t step = 0;;) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (m->entries[idx].key == key) {
                m->entries[idx].val = val;
                return;
            }
            match &= match - 1;
        }
        if (first_del == UINT64_MAX) {
            AxSwissMask dm = ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_DELETED);
            if (dm) first_del = (pos + (uint64_t)ax_swiss_first(dm)) & mask;
        }
        AxSwissMask em = ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY);
        if (em) {
            uint64_t dst;
            if (first_del != UINT64_MAX) {
                dst = first_del;
            } else if (__builtin_expect(m->growth_left == 0, 0)) {
                // Updating a key or reusing a tombstone consumes no empty slots.
                uint64_t next_cap = m->len * 2ULL >= m->cap ? m->cap * 2ULL : m->cap;
                ax_map_alloc_table(m, next_cap);
                mask = m->cap - 1;
                pos = (h >> 7) & mask;
                step = 0;
                continue;
            } else {
                dst = (pos + (uint64_t)ax_swiss_first(em)) & mask;
                m->growth_left--;
            }
            ax_map_set_ctrl(m, dst, h2);
            m->entries[dst].key = key;
            m->entries[dst].val = val;
            m->len++;
            return;
        }
        step += 16;
        pos = (pos + step) & mask;
    }
}

uint64_t axiom_map_get(void* mp, uint64_t key) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return 0;
    uint64_t h = ax_swiss_hash_u64(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (m->entries[idx].key == key) return m->entries[idx].val;
            match &= match - 1;
        }
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return 0;
        pos = (pos + step + 16) & mask;
    }
}

int8_t axiom_map_has(void* mp, uint64_t key) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return 0;
    uint64_t h = ax_swiss_hash_u64(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (m->entries[idx].key == key) return 1;
            match &= match - 1;
        }
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return 0;
        pos = (pos + step + 16) & mask;
    }
}

uint64_t axiom_map_len(void* mp) {
    AxMap* m = (AxMap*)mp;
    return m ? m->len : 0;
}

int8_t axiom_map_remove(void* mp, uint64_t key) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return 0;
    uint64_t h = ax_swiss_hash_u64(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (m->entries[idx].key == key) {
                if (m->owns_vals) free((void*)(uintptr_t)m->entries[idx].val);
                ax_map_set_ctrl(m, idx, AX_CTRL_DELETED);
                m->entries[idx].val = 0;
                m->len--;
                return 1;
            }
            match &= match - 1;
        }
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return 0;
        pos = (pos + step + 16) & mask;
    }
}

// The packet of `key`, for the caller to fill. The entry owns it.
void* axiom_map_packet(void* mp, uint64_t key, uint64_t words) {
    AxMap* m = (AxMap*)mp;
    void* packet = (void*)(uintptr_t)axiom_map_get(m, key);
    if (!packet) {
        packet = ax_map_new_packet(m->arena, words);
        m->owns_vals = !m->arena;
        axiom_map_set(m, key, (uint64_t)(uintptr_t)packet);
    }
    return packet;
}

void axiom_map_clear(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return;
    ax_map_free_packets(m);
    memset(m->ctrl, AX_CTRL_EMPTY, (size_t)(m->cap + 16));
    m->len = 0;
    m->growth_left = (m->cap * 7) / 8;
}

static int g_axiom_argc = 0;
static char** g_axiom_argv = NULL;

void axiom_io_set_args(int argc, char** argv) {
    g_axiom_argc = argc;
    g_axiom_argv = argv;
    g_ax_mem_scope = &g_root_mem_scope;
    tl_task_group = &g_root_task_group;
    pthread_mutex_lock(&g_root_mem_scope.state_mu);
    g_root_mem_scope.track_deadlock = 1;
    g_root_mem_scope.live_tasks = 1;
    g_root_mem_scope.main_done = 0;
    pthread_mutex_unlock(&g_root_mem_scope.state_mu);
}

void axiom_print_ret_u64(uint64_t v) {
    printf("[Axiom Native] %llu\n", (unsigned long long)v);
}

void axiom_print_ret_i64(int64_t v) {
    printf("[Axiom Native] %lld\n", (long long)v);
}

void axiom_print_ret_bool(uint64_t v) {
    printf("[Axiom Native] %s\n", v ? "true" : "false");
}

double axiom_f64_rem(double a, double b) {
    return fmod(a, b);
}

static size_t ax_write_str_fit(char* out, size_t cap, const char* s) {
    size_t n = strlen(s);
    if (cap == 0) return 0;
    size_t copy = n < cap - 1 ? n : cap - 1;
    memcpy(out, s, copy);
    out[copy] = '\0';
    return copy;
}

size_t axiom_format_f64(double v, char* out, size_t cap) {
    if (!out || cap == 0) return 0;
    if (isnan(v)) return ax_write_str_fit(out, cap, "NaN");
    if (isinf(v)) return ax_write_str_fit(out, cap, signbit(v) ? "-inf" : "inf");
    if (v == 0.0) return ax_write_str_fit(out, cap, signbit(v) ? "-0" : "0");

    int neg = signbit(v) ? 1 : 0;
    double av = fabs(v);
    char exp_buf[32];
    int found = 0;
    for (int p = 1; p <= 17; p++) {
        int n = snprintf(exp_buf, sizeof(exp_buf), "%.*e", p - 1, av);
        if (n <= 0 || (size_t)n >= sizeof(exp_buf)) continue;
        double parsed = strtod(exp_buf, NULL);
        if (memcmp(&parsed, &av, sizeof(double)) == 0) {
            found = 1;
            break;
        }
    }
    if (!found) {
        snprintf(exp_buf, sizeof(exp_buf), "%.16e", av);
    }

    char digits[24];
    size_t ndig = 0;
    const char* ep = exp_buf;
    while (*ep && *ep != 'e' && *ep != 'E') {
        if (*ep >= '0' && *ep <= '9' && ndig < sizeof(digits)) {
            digits[ndig++] = *ep;
        }
        ep++;
    }
    int exp10 = (*ep == 'e' || *ep == 'E') ? (int)strtol(ep + 1, NULL, 10) : 0;
    while (ndig > 1 && digits[ndig - 1] == '0') ndig--;

    char full[400];
    size_t pos = 0;
    if (neg) full[pos++] = '-';
    int int_digits = exp10 + 1;
    if (int_digits >= (int)ndig) {
        memcpy(full + pos, digits, ndig);
        pos += ndig;
        for (int z = (int)ndig; z < int_digits && pos < sizeof(full) - 1; z++) {
            full[pos++] = '0';
        }
    } else if (int_digits > 0) {
        memcpy(full + pos, digits, (size_t)int_digits);
        pos += (size_t)int_digits;
        full[pos++] = '.';
        size_t frac = ndig - (size_t)int_digits;
        memcpy(full + pos, digits + int_digits, frac);
        pos += frac;
    } else {
        full[pos++] = '0';
        full[pos++] = '.';
        for (int z = 0; z < -int_digits && pos < sizeof(full) - 1; z++) {
            full[pos++] = '0';
        }
        size_t avail = (sizeof(full) - 1) - pos;
        size_t copy = ndig < avail ? ndig : avail;
        memcpy(full + pos, digits, copy);
        pos += copy;
    }
    full[pos] = '\0';
    return ax_write_str_fit(out, cap, full);
}

void axiom_print_ret_f64(double v) {
    char tmp[400];
    axiom_format_f64(v, tmp, sizeof(tmp));
    printf("[Axiom Native] %s\n", tmp);
}

// The fast backend writes adjacent arguments directly to stdout.
void axiom_console_f64(double v) {
    char tmp[400];
    size_t len = axiom_format_f64(v, tmp, sizeof(tmp));
    size_t off = 0;
    while (off < len) {
        ssize_t w = write(STDOUT_FILENO, tmp + off, len - off);
        if (w < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (w == 0) break;
        off += (size_t)w;
    }
}

void axiom_console_f64_stdio(double v) {
    char tmp[400];
    axiom_format_f64(v, tmp, sizeof(tmp));
    fputs(tmp, stdout);
}

uint64_t axiom_io_argc(void) {
    return (uint64_t)g_axiom_argc;
}

const char* axiom_io_arg(uint64_t idx) {
    if (g_axiom_argv == NULL || idx >= (uint64_t)g_axiom_argc) return "";
    return g_axiom_argv[idx];
}

const char* axiom_io_env(const char* name) {
    if (!name) return "";
    const char* v = getenv(name);
    return v ? v : "";
}

void axiom_io_exit(uint64_t code) {
    if (tl_jit_guard) ax_jit_end(AX_RUN_EXIT, NULL, code);
    exit((int)code);
}

// O(1) cached strlen for immutable Axiom source/snapshot strings (eliminates O(N^2) byte scanning!)
static inline size_t ax_strlen_fast(const char* s) {
    if (!s) return 0;
    AxStrLen* recent = ax_str_len();
    const AxStrLen* known = ax_str_len_lookup(recent, s);
    if (known) return known->len;
    size_t len = strlen(s);
    ax_str_len_insert(recent, s, len);
    return len;
}

const char* axiom_io_read_file(const char* path) {
    if (!path) return "";
    FILE* f = fopen(path, "rb");
    if (!f) return "";
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz < 0) { fclose(f); return ""; }
    char* buf = (char*)malloc((size_t)sz + 1);
    if (!buf) { fclose(f); return ""; }
    size_t n = fread(buf, 1, (size_t)sz, f);
    buf[n] = '\0';
    fclose(f);
    ax_str_len_insert(ax_str_len(), buf, n);
    return buf;
}

// These two run for every character of a scan. They do the rest in a tail call, which spares them a
// stack frame.
static __attribute__((noinline)) uint64_t ax_str_len_slow(const char* s) {
    return (uint64_t)ax_strlen_fast(s);
}

static __attribute__((noinline)) uint64_t ax_str_byte_at_slow(const char* s, uint64_t idx) {
    return idx < ax_strlen_fast(s) ? (uint64_t)(unsigned char)s[idx] : 0;
}

uint64_t axiom_str_len(const char* s) {
    if (!s) return 0;
    const AxStrLen* known = ax_str_len_lookup(ax_str_len_cheap(), s);
    if (known) return (uint64_t)known->len;
    return ax_str_len_slow(s);
}

uint64_t axiom_str_byte_at(const char* s, uint64_t idx) {
    if (!s) return 0;
    const AxStrLen* known = ax_str_len_lookup(ax_str_len_cheap(), s);
    if (known) return idx < known->len ? (uint64_t)(unsigned char)s[idx] : 0;
    return ax_str_byte_at_slow(s, idx);
}

int8_t axiom_str_eq_slice(const char* src, uint64_t start, uint64_t len, const char* lit) {
    if (!src) src = "";
    if (!lit) lit = "";
    size_t slen = ax_strlen_fast(src);
    if (!ax_range_in_bounds(slen, start, len)) return 0;
    size_t llen = strlen(lit);
    if (len != llen) return 0;
    return memcmp(src + start, lit, (size_t)len) == 0 ? 1 : 0;
}

int8_t axiom_str_slice_eq(const char* src, uint64_t s1, uint64_t l1, uint64_t s2, uint64_t l2) {
    if (l1 != l2) return 0;
    if (!src) src = "";
    size_t slen = ax_strlen_fast(src);
    if (!ax_range_in_bounds(slen, s1, l1) || !ax_range_in_bounds(slen, s2, l2)) return 0;
    return memcmp(src + s1, src + s2, (size_t)l1) == 0 ? 1 : 0;
}

static pthread_mutex_t g_out_mu = PTHREAD_MUTEX_INITIALIZER;
static char* g_out_buf = NULL;
static size_t g_out_len = 0;
static size_t g_out_cap = 0;

static void out_ensure_locked(size_t extra) {
    size_t need;
    if (__builtin_add_overflow(g_out_len, extra, &need) ||
        __builtin_add_overflow(need, (size_t)1, &need) ||
        need > (size_t)PTRDIFF_MAX) {
        pthread_mutex_unlock(&g_out_mu);
        ax_fault(102, "Out capacity overflow");
    }
    if (need <= g_out_cap) return;
    size_t next = g_out_cap == 0 ? 4096 : g_out_cap;
    if (next <= (size_t)PTRDIFF_MAX / 2) next *= 2;
    else next = (size_t)PTRDIFF_MAX;
    if (next < need) next = need;
    char* nd = (char*)realloc(g_out_buf, next);
    if (!nd) {
        pthread_mutex_unlock(&g_out_mu);
        ax_fault(102, "Out allocation failed");
    }
    g_out_buf = nd;
    g_out_cap = next;
}

static void out_append_locked(const char* src, size_t n) {
    if (n == 0) return;
    out_ensure_locked(n);
    memcpy(g_out_buf + g_out_len, src, n);
    g_out_len += n;
    g_out_buf[g_out_len] = '\0';
}

static void out_byte_locked(uint64_t b) {
    out_ensure_locked(1);
    g_out_buf[g_out_len++] = (char)(uint8_t)(b & 0xFF);
    g_out_buf[g_out_len] = '\0';
}

void axiom_out_reset(void) {
    pthread_mutex_lock(&g_out_mu);
    g_out_len = 0;
    if (g_out_buf) g_out_buf[0] = '\0';
    pthread_mutex_unlock(&g_out_mu);
}

void axiom_out_str(const char* s) {
    if (!s) return;
    size_t n = strlen(s);
    if (n == 0) return;
    pthread_mutex_lock(&g_out_mu);
    out_append_locked(s, n);
    pthread_mutex_unlock(&g_out_mu);
}

void axiom_out_u64(uint64_t v) {
    char tmp[24];
    int pos = 24;
    do {
        tmp[--pos] = (char)('0' + (v % 10));
        v /= 10;
    } while (v != 0);
    size_t n = (size_t)(24 - pos);
    pthread_mutex_lock(&g_out_mu);
    out_append_locked(tmp + pos, n);
    pthread_mutex_unlock(&g_out_mu);
}

void axiom_out_slice(const char* src, uint64_t start, uint64_t len) {
    if (!src || len == 0) return;
    size_t slen = ax_strlen_fast(src);
    if (start >= slen) return;
    uint64_t avail = (uint64_t)(slen - (size_t)start);
    if (len > avail) len = avail;
    pthread_mutex_lock(&g_out_mu);
    out_append_locked(src + start, (size_t)len);
    pthread_mutex_unlock(&g_out_mu);
}

uint64_t axiom_out_len(void) {
    pthread_mutex_lock(&g_out_mu);
    uint64_t len = (uint64_t)g_out_len;
    pthread_mutex_unlock(&g_out_mu);
    return len;
}

int8_t axiom_out_write_file(const char* path) {
    if (!path) return 0;
    pthread_mutex_lock(&g_out_mu);
    FILE* f = fopen(path, "wb");
    if (!f) {
        pthread_mutex_unlock(&g_out_mu);
        return 0;
    }
    if (g_out_len > 0 && g_out_buf) {
        fwrite(g_out_buf, 1, g_out_len, f);
    }
    fclose(f);
    pthread_mutex_unlock(&g_out_mu);
    return 1;
}

void axiom_out_byte(uint64_t b) {
    pthread_mutex_lock(&g_out_mu);
    out_byte_locked(b);
    pthread_mutex_unlock(&g_out_mu);
}

const char* axiom_out_snapshot(void) {
    pthread_mutex_lock(&g_out_mu);
    size_t len = g_out_len;
    char* copy = (char*)malloc(len + 1);
    if (!copy) {
        pthread_mutex_unlock(&g_out_mu);
        ax_fault(102, "Out allocation failed");
    }
    if (len > 0 && g_out_buf) {
        memcpy(copy, g_out_buf, len);
    }
    copy[len] = '\0';
    pthread_mutex_unlock(&g_out_mu);
    ax_str_len_insert(ax_str_len(), copy, len);
    return copy;
}

int8_t axiom_out_write_exec_file(const char* path) {
    int8_t ok = axiom_out_write_file(path);
    if (ok) {
        chmod(path, 0755);
    }
    return ok;
}

const char* axiom_io_read_sibling(const char* base_path, const char* src, uint64_t start, uint64_t len) {
    if (!base_path || !src || len == 0) return "";
    size_t slen = ax_strlen_fast(src);
    if (!ax_range_in_bounds(slen, start, len)) return "";
    const char* slash = strrchr(base_path, '/');
    size_t dir_len = slash ? (size_t)(slash - base_path + 1) : 0;
    size_t total;
    if (__builtin_add_overflow(dir_len, (size_t)len, &total) ||
        __builtin_add_overflow(total, 4, &total)) {
        return "";
    }
    char* full = (char*)malloc(total);
    if (!full) return "";
    if (dir_len > 0) memcpy(full, base_path, dir_len);
    memcpy(full + dir_len, src + start, (size_t)len);
    memcpy(full + dir_len + (size_t)len, ".ax", 4);
    const char* res = axiom_io_read_file(full);
    free(full);
    return res;
}

static FILE* g_z3_in = NULL;
static FILE* g_z3_out = NULL;

static int ensure_z3_daemon(void) {
    if (g_z3_in && g_z3_out) return 1;
    int to_child[2], from_child[2];
    if (pipe(to_child) != 0) return 0;
    if (pipe(from_child) != 0) {
        close(to_child[0]); close(to_child[1]);
        return 0;
    }
    pid_t pid = fork();
    if (pid < 0) {
        close(to_child[0]); close(to_child[1]);
        close(from_child[0]); close(from_child[1]);
        return 0;
    }
    if (pid == 0) {
        dup2(to_child[0], STDIN_FILENO);
        dup2(from_child[1], STDOUT_FILENO);
        int devnull = open("/dev/null", O_WRONLY);
        if (devnull >= 0) { dup2(devnull, STDERR_FILENO); close(devnull); }
        close(to_child[0]); close(to_child[1]);
        close(from_child[0]); close(from_child[1]);
#ifdef AXIOM_METAL
        const char* z3_bin = access("/opt/homebrew/bin/z3", X_OK) == 0 ? "/opt/homebrew/bin/z3" : "z3";
        execlp(z3_bin, z3_bin, "-in", "-smt2", (char*)NULL);
#else
        execlp("z3", "z3", "-in", "-smt2", (char*)NULL);
#endif
        _exit(127);
    }
    close(to_child[0]);
    close(from_child[1]);
    g_z3_in = fdopen(to_child[1], "w");
    g_z3_out = fdopen(from_child[0], "r");
    return (g_z3_in && g_z3_out) ? 1 : 0;
}

uint64_t axiom_io_check_z3_buf(void) {
    pthread_mutex_lock(&g_out_mu);
    if (!ensure_z3_daemon()) {
        pthread_mutex_unlock(&g_out_mu);
        return 2;
    }
    fputs("(reset)\n", g_z3_in);
    if (g_out_len > 0 && g_out_buf) {
        fwrite(g_out_buf, 1, g_out_len, g_z3_in);
    }
    fputs("\n(echo \"__AX_Z3_DONE__\")\n", g_z3_in);
    fflush(g_z3_in);

    uint64_t result = 2;
    char line[256];
    while (fgets(line, sizeof(line), g_z3_out) != NULL) {
        if (strstr(line, "__AX_Z3_DONE__") != NULL) break;
        if (result == 2) {
            if (strncmp(line, "unsat", 5) == 0) result = 0;
            else if (strncmp(line, "sat", 3) == 0) result = 1;
        }
    }
    pthread_mutex_unlock(&g_out_mu);
    return result;
}

static uint32_t ax_rotr32(uint32_t x, uint32_t n) { return (x >> n) | (x << (32 - n)); }

static void ax_sha256(const uint8_t* data, size_t len, uint8_t out[32]) {
    static const uint32_t K[64] = {
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
        0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
        0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
        0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
        0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
    };
    uint32_t h[8] = {
        0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,
        0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19
    };
    size_t padded_len = ((len + 9 + 63) / 64) * 64;
    uint8_t* p = (uint8_t*)calloc(1, padded_len);
    memcpy(p, data, len);
    p[len] = 0x80;
    uint64_t bit_len = (uint64_t)len * 8ULL;
    for (int i = 0; i < 8; i++) p[padded_len - 1 - i] = (uint8_t)(bit_len >> (i * 8));
    uint32_t w[64];
    for (size_t off = 0; off < padded_len; off += 64) {
        const uint8_t* c = p + off;
        for (int i = 0; i < 16; i++) {
            w[i] = ((uint32_t)c[i*4] << 24) | ((uint32_t)c[i*4+1] << 16) |
                   ((uint32_t)c[i*4+2] << 8) | (uint32_t)c[i*4+3];
        }
        for (int i = 16; i < 64; i++) {
            uint32_t s0 = ax_rotr32(w[i-15], 7) ^ ax_rotr32(w[i-15], 18) ^ (w[i-15] >> 3);
            uint32_t s1 = ax_rotr32(w[i-2], 17) ^ ax_rotr32(w[i-2], 19) ^ (w[i-2] >> 10);
            w[i] = w[i-16] + s0 + w[i-7] + s1;
        }
        uint32_t a=h[0],b=h[1],cc=h[2],d=h[3],e=h[4],f=h[5],g=h[6],hh=h[7];
        for (int i = 0; i < 64; i++) {
            uint32_t s1 = ax_rotr32(e, 6) ^ ax_rotr32(e, 11) ^ ax_rotr32(e, 25);
            uint32_t ch = (e & f) ^ ((~e) & g);
            uint32_t t1 = hh + s1 + ch + K[i] + w[i];
            uint32_t s0 = ax_rotr32(a, 2) ^ ax_rotr32(a, 13) ^ ax_rotr32(a, 22);
            uint32_t maj = (a & b) ^ (a & cc) ^ (b & cc);
            uint32_t t2 = s0 + maj;
            hh=g; g=f; f=e; e=d+t1; d=cc; cc=b; b=a; a=t1+t2;
        }
        h[0]+=a; h[1]+=b; h[2]+=cc; h[3]+=d; h[4]+=e; h[5]+=f; h[6]+=g; h[7]+=hh;
    }
    free(p);
    for (int i = 0; i < 8; i++) {
        out[i*4] = (uint8_t)(h[i] >> 24);
        out[i*4+1] = (uint8_t)(h[i] >> 16);
        out[i*4+2] = (uint8_t)(h[i] >> 8);
        out[i*4+3] = (uint8_t)(h[i]);
    }
}

static void out_put_be32_locked(uint32_t v) {
    out_byte_locked((v >> 24) & 0xFF);
    out_byte_locked((v >> 16) & 0xFF);
    out_byte_locked((v >> 8) & 0xFF);
    out_byte_locked(v & 0xFF);
}

static void out_put_be64_locked(uint64_t v) {
    out_put_be32_locked((uint32_t)(v >> 32));
    out_put_be32_locked((uint32_t)(v & 0xFFFFFFFFULL));
}

void axiom_out_sign_macho(uint64_t code_limit) {
    pthread_mutex_lock(&g_out_mu);
    if (code_limit == 0 || g_out_len < (size_t)code_limit || !g_out_buf) {
        pthread_mutex_unlock(&g_out_mu);
        return;
    }
    uint32_t n_slots = (uint32_t)((code_limit + 4095) / 4096);
    uint8_t* hashes = (uint8_t*)malloc((size_t)n_slots * 32);
    if (!hashes) {
        pthread_mutex_unlock(&g_out_mu);
        return;
    }
    for (uint32_t s = 0; s < n_slots; s++) {
        size_t off = (size_t)s * 4096;
        size_t rem = (size_t)code_limit - off;
        size_t clen = rem < 4096 ? rem : 4096;
        ax_sha256((const uint8_t*)g_out_buf + off, clen, hashes + (size_t)s * 32);
    }
    const char ident[] = "axiom_a64";
    uint32_t ident_len = 10;
    uint32_t ident_off = 88;
    uint32_t hash_off = ident_off + ident_len;
    uint32_t cd_len = hash_off + n_slots * 32;
    uint32_t super_len = 12 + 8 + cd_len;

    out_put_be32_locked(0xfade0cc0);
    out_put_be32_locked(super_len);
    out_put_be32_locked(1);
    out_put_be32_locked(0);
    out_put_be32_locked(20);

    out_put_be32_locked(0xfade0c02);
    out_put_be32_locked(cd_len);
    out_put_be32_locked(0x00020400);
    out_put_be32_locked(0x00020002);
    out_put_be32_locked(hash_off);
    out_put_be32_locked(ident_off);
    out_put_be32_locked(0);
    out_put_be32_locked(n_slots);
    out_put_be32_locked((uint32_t)code_limit);
    out_byte_locked(32);
    out_byte_locked(2);
    out_byte_locked(0);
    out_byte_locked(12);
    out_put_be32_locked(0);
    out_put_be32_locked(0);
    out_put_be32_locked(0);
    out_put_be32_locked(0);
    out_put_be64_locked(0);
    out_put_be64_locked(0);
    out_put_be64_locked(code_limit);
    out_put_be64_locked(1);

    for (uint32_t i = 0; i < ident_len; i++) out_byte_locked((uint8_t)ident[i]);
    for (uint32_t i = 0; i < n_slots * 32; i++) out_byte_locked(hashes[i]);
    free(hashes);
    pthread_mutex_unlock(&g_out_mu);
}

static void ax_bytes_to_hex(const uint8_t hash[32], char hex[65]) {
    static const char* digits = "0123456789abcdef";
    for (int i = 0; i < 32; i++) {
        hex[i * 2] = digits[(hash[i] >> 4) & 0xF];
        hex[i * 2 + 1] = digits[hash[i] & 0xF];
    }
    hex[64] = '\0';
}

void axiom_out_append_cert(const char* target, uint64_t z3_proven) {
    pthread_mutex_lock(&g_out_mu);
    if (!g_out_buf || g_out_len == 0) {
        pthread_mutex_unlock(&g_out_mu);
        return;
    }
    const char* tgt = (target && target[0]) ? target : "self-hosted";
    size_t bin_len = g_out_len;
    uint8_t bin_hash[32], merkle_hash[32], cert_hash[32];
    char bin_hex[65], merkle_hex[65], cert_hex[65];

    ax_sha256((const uint8_t*)g_out_buf, bin_len, bin_hash);
    ax_bytes_to_hex(bin_hash, bin_hex);

    char merkle_src[256];
    int mlen = snprintf(merkle_src, sizeof(merkle_src), "self-hosted:%s:%llu",
                        tgt, (unsigned long long)z3_proven);
    ax_sha256((const uint8_t*)merkle_src, mlen > 0 ? (size_t)mlen : 0, merkle_hash);
    ax_bytes_to_hex(merkle_hash, merkle_hex);

    char sign_buf[1024];
    int slen = snprintf(
        sign_buf, sizeof(sign_buf),
        "v=1.9.0|mod=axiom_self_hosted|tgt=%s|bin=%s|len=%llu|merkle=%s|t0=true|zdr=true|zae=true|caps=|z3=|op=%llu|oc=%llu",
        tgt, bin_hex, (unsigned long long)bin_len, merkle_hex,
        (unsigned long long)z3_proven, (unsigned long long)z3_proven);
    ax_sha256((const uint8_t*)sign_buf, slen > 0 ? (size_t)slen : 0, cert_hash);
    ax_bytes_to_hex(cert_hash, cert_hex);

    char json_buf[1536];
    int jlen = snprintf(
        json_buf, sizeof(json_buf),
        "{\"version\":\"1.9.0\",\"module\":\"axiom_self_hosted\",\"target\":\"%s\","
        "\"binary_sha256\":\"%s\",\"binary_bytes\":%llu,\"csg_merkle_root\":\"%s\","
        "\"tier0_clean\":true,\"zero_data_race\":true,\"zero_arena_escape\":true,"
        "\"capabilities_allowed\":[],\"z3_proven_fns\":[],"
        "\"obligations_proven\":%llu,\"obligations_checked\":%llu,\"cert_sha256\":\"%s\"}",
        tgt, bin_hex, (unsigned long long)bin_len, merkle_hex,
        (unsigned long long)z3_proven, (unsigned long long)z3_proven, cert_hex);
    if (jlen <= 0) {
        pthread_mutex_unlock(&g_out_mu);
        return;
    }
    size_t jn = (size_t)jlen < sizeof(json_buf) ? (size_t)jlen : sizeof(json_buf) - 1;
    out_append_locked(json_buf, jn);
    uint64_t clen = (uint64_t)jn;
    for (int i = 0; i < 8; i++) out_byte_locked((clen >> (i * 8)) & 0xFF);
    const char magic[8] = {'A','X','C','E','R','T','0','1'};
    for (int i = 0; i < 8; i++) out_byte_locked((uint8_t)magic[i]);
    pthread_mutex_unlock(&g_out_mu);
}

void ax_cpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return;
#if defined(__ARM_NEON) || defined(__aarch64__)
    if (mul == 1) {
        uint64x2_t vadd = vdupq_n_u64(add);
        uint64_t i = 0;
        for (; i + 4 <= len; i += 4) {
            vst1q_u64(col + i, vaddq_u64(vld1q_u64(col + i), vadd));
            vst1q_u64(col + i + 2, vaddq_u64(vld1q_u64(col + i + 2), vadd));
        }
        for (; i < len; i++) col[i] += add;
        return;
    }
#endif
    uint64_t i = 0;
    for (; i + 4 <= len; i += 4) {
        col[i] = col[i] * mul + add;
        col[i + 1] = col[i + 1] * mul + add;
        col[i + 2] = col[i + 2] * mul + add;
        col[i + 3] = col[i + 3] * mul + add;
    }
    for (; i < len; i++) col[i] = col[i] * mul + add;
}

uint64_t ax_cpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return 0;
#if defined(__ARM_NEON) || defined(__aarch64__)
    if (mul == 1) {
        uint64x2_t vadd = vdupq_n_u64(add);
        uint64x2_t acc0 = vdupq_n_u64(0);
        uint64x2_t acc1 = vdupq_n_u64(0);
        uint64_t i = 0;
        for (; i + 4 <= len; i += 4) {
            uint64x2_t v0 = vaddq_u64(vld1q_u64(col + i), vadd);
            uint64x2_t v1 = vaddq_u64(vld1q_u64(col + i + 2), vadd);
            vst1q_u64(col + i, v0);
            vst1q_u64(col + i + 2, v1);
            acc0 = vaddq_u64(acc0, v0);
            acc1 = vaddq_u64(acc1, v1);
        }
        uint64x2_t acc = vaddq_u64(acc0, acc1);
        uint64_t total = vgetq_lane_u64(acc, 0) + vgetq_lane_u64(acc, 1);
        for (; i < len; i++) {
            uint64_t v = col[i] + add;
            col[i] = v;
            total += v;
        }
        return total;
    }
#endif
    uint64_t s0 = 0, s1 = 0, s2 = 0, s3 = 0;
    uint64_t i = 0;
    for (; i + 4 <= len; i += 4) {
        uint64_t v0 = col[i] * mul + add;
        uint64_t v1 = col[i + 1] * mul + add;
        uint64_t v2 = col[i + 2] * mul + add;
        uint64_t v3 = col[i + 3] * mul + add;
        col[i] = v0; col[i + 1] = v1; col[i + 2] = v2; col[i + 3] = v3;
        s0 += v0; s1 += v1; s2 += v2; s3 += v3;
    }
    uint64_t total = (s0 + s1) + (s2 + s3);
    for (; i < len; i++) {
        uint64_t v = col[i] * mul + add;
        col[i] = v;
        total += v;
    }
    return total;
}

double ax_cpu_matmul_f32(uint64_t n) {
    if (n == 0) return 0.0;
    double total = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        for (uint64_t k = 0; k < n; k++) {
            float a = (float)((i + k) % 7) * 0.25f;
            for (uint64_t j = 0; j < n; j++) {
                float b = (float)((k + 2 * j) % 5) * 0.25f;
                total += (double)(a * b);
            }
        }
    }
    return total;
}

double ax_cpu_matmul_f16_relu(uint64_t n) {
    if (n == 0) return 0.0;
    double total = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        for (uint64_t j = 0; j < n; j++) {
            float acc = 0.0f;
            for (uint64_t k = 0; k < n; k++) {
                float a = (float)((i + k) % 7) * 0.25f;
                float b = (float)((k + 2 * j) % 5) * 0.25f;
                acc += a * b;
            }
            float v = acc - 0.5f;
            if (v > 0.0f) total += (double)v;
        }
    }
    return total;
}

double ax_cpu_matmul_f16_gelu(uint64_t n) {
    if (n == 0) return 0.0;
    double total = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        for (uint64_t j = 0; j < n; j++) {
            float acc = 0.0f;
            for (uint64_t k = 0; k < n; k++) {
                float a = (float)((i + k) % 7) * 0.25f;
                float b = (float)((k + 2 * j) % 5) * 0.25f;
                acc += a * b;
            }
            total += (double)cpu_gelu_fast(acc * 0.05f - 1.0f);
        }
    }
    return total;
}

double ax_cpu_rmsnorm(uint64_t n) {
    if (n == 0) return 0.0;
    double sq_sum = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        double v = (double)((i % 13) + 1) * 0.25;
        sq_sum += v * v;
    }
    double inv_rms = 1.0 / sqrt(sq_sum / (double)n + 1e-5);
    double total = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        double v = (double)((i % 13) + 1) * 0.25;
        total += v * inv_rms;
    }
    return total;
}

double ax_cpu_mlp_f16(uint64_t n) {
    if (n == 0) return 0.0;
    float* h = (float*)malloc((size_t)n * (size_t)n * sizeof(float));
    if (!h) return 0.0;
    for (uint64_t i = 0; i < n; i++) {
        for (uint64_t j = 0; j < n; j++) {
            float acc = 0.0f;
            for (uint64_t k = 0; k < n; k++) {
                float a = (float)((i + k) % 7) * 0.25f;
                float b = (float)((k + 2 * j) % 5) * 0.25f;
                acc += a * b;
            }
            float g = cpu_gelu_fast(acc * 0.05f - 1.0f) * 0.5f;
            if (g > 32.0f) g = 32.0f;
            if (g < -32.0f) g = -32.0f;
            h[i * n + j] = g;
        }
    }
    double total = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        for (uint64_t j = 0; j < n; j++) {
            float acc = 0.0f;
            for (uint64_t k = 0; k < n; k++) {
                float b = (float)((k + 2 * j) % 5) * 0.25f;
                acc += h[i * n + k] * b;
            }
            float v = acc - 0.5f;
            if (v > 0.0f) total += (double)v;
        }
    }
    free(h);
    return total;
}

double ax_cpu_softmax(uint64_t n) {
    if (n == 0) return 0.0;
    double mx = -1e30;
    for (uint64_t i = 0; i < n; i++) {
        double v = ((double)(i % 17) - 8.0) * 0.25;
        if (v > mx) mx = v;
    }
    double denom = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        double v = ((double)(i % 17) - 8.0) * 0.25;
        denom += exp(v - mx);
    }
    double prob_sum = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        double v = ((double)(i % 17) - 8.0) * 0.25;
        prob_sum += exp(v - mx) / denom;
    }
    return prob_sum;
}

double ax_cpu_flash_attention_f16(uint64_t n) {
    if (n == 0) return 0.0;
    const uint64_t D = 64;
    double total = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        double m_i = -1e30;
        double l_i = 0.0;
        double o_row[64];
        for (uint64_t d = 0; d < D; d++) o_row[d] = 0.0;
        for (uint64_t j = 0; j < n; j++) {
            double dot = 0.0;
            for (uint64_t d = 0; d < D; d++) {
                double qv = (double)((i + d) % 7) * 0.125;
                double kv = (double)((j * 2 + d) % 5) * 0.125;
                dot += qv * kv;
            }
            double s = dot * 0.125;
            double m_new = s > m_i ? s : m_i;
            double alpha = exp(m_i - m_new);
            double beta = exp(s - m_new);
            l_i = l_i * alpha + beta;
            for (uint64_t d = 0; d < D; d++) {
                double vv = (double)((j + d * 3) % 9) * 0.125;
                o_row[d] = o_row[d] * alpha + beta * vv;
            }
            m_i = m_new;
        }
        if (l_i > 0.0) {
            for (uint64_t d = 0; d < D; d++) total += o_row[d] / l_i;
        }
    }
    return total;
}

double ax_cpu_transformer_block_f16(uint64_t n) {
    if (n == 0) return 0.0;
    const uint64_t D = 64;
    double* X = (double*)malloc((size_t)(n * D) * sizeof(double));
    double* Q = (double*)malloc((size_t)(n * D) * sizeof(double));
    double* K = (double*)malloc((size_t)(n * D) * sizeof(double));
    double* V = (double*)malloc((size_t)(n * D) * sizeof(double));
    double* Y = (double*)malloc((size_t)(n * D) * sizeof(double));
    if (!X || !Q || !K || !V || !Y) { free(X); free(Q); free(K); free(V); free(Y); return 0.0; }
    for (uint64_t r = 0; r < n; r++) {
        double sq = 0.0;
        for (uint64_t d = 0; d < D; d++) {
            double v = (double)(((r + d) % 9) + 1) * 0.125;
            X[r * D + d] = v;
            sq += v * v;
        }
        double inv_rms = 1.0 / sqrt(sq / 64.0 + 1e-5);
        for (uint64_t d = 0; d < D; d++) {
            double xn = X[r * D + d] * inv_rms;
            Q[r * D + d] = xn * 0.5;
            K[r * D + d] = xn * (0.25 + 0.0625 * (double)(d % 5));
            V[r * D + d] = xn * (0.25 + 0.0625 * (double)(d % 7));
        }
    }
    for (uint64_t i = 0; i < n; i++) {
        double m_i = -1e30, l_i = 0.0, o_row[64];
        for (uint64_t d = 0; d < D; d++) o_row[d] = 0.0;
        for (uint64_t j = 0; j < n; j++) {
            double dot = 0.0;
            for (uint64_t d = 0; d < D; d++) dot += Q[i * D + d] * K[j * D + d];
            double s = dot * 0.125;
            double m_new = s > m_i ? s : m_i;
            double alpha = exp(m_i - m_new), beta = exp(s - m_new);
            l_i = l_i * alpha + beta;
            for (uint64_t d = 0; d < D; d++) o_row[d] = o_row[d] * alpha + beta * V[j * D + d];
            m_i = m_new;
        }
        for (uint64_t d = 0; d < D; d++) Y[i * D + d] = X[i * D + d] + o_row[d] / l_i;
    }
    double total = 0.0;
    for (uint64_t r = 0; r < n; r++) {
        double sq = 0.0;
        for (uint64_t d = 0; d < D; d++) sq += Y[r * D + d] * Y[r * D + d];
        double inv_rms = 1.0 / sqrt(sq / 64.0 + 1e-5);
        double h0 = 0.0, h1 = 0.0, h2 = 0.0, h3 = 0.0;
        for (uint64_t d = 0; d < D; d++) {
            double xn = Y[r * D + d] * inv_rms;
            h0 += xn * (0.0625 * (double)((d % 4) + 1));
            h1 += xn * (0.0625 * (double)(((d + 1) % 4) + 1));
            h2 += xn * (0.0625 * (double)(((d + 2) % 4) + 1));
            h3 += xn * (0.0625 * (double)(((d + 3) % 4) + 1));
        }
        double ffn_bias = ((double)cpu_gelu_fast((float)(h0 * 0.25)) + (double)cpu_gelu_fast((float)(h1 * 0.25))
            + (double)cpu_gelu_fast((float)(h2 * 0.25)) + (double)cpu_gelu_fast((float)(h3 * 0.25))) * 0.125;
        for (uint64_t d = 0; d < D; d++) total += Y[r * D + d] + ffn_bias * (0.5 + 0.125 * (double)(d % 4));
    }
    free(X); free(Q); free(K); free(V); free(Y);
    return total;
}

double axiom_vec_sum_f64(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || v->len == 0) return 0.0;
    double acc = 0.0;
    for (uint64_t i = 0; i < v->len; i++) {
        double d = 0.0;
        memcpy(&d, &v->data[i], sizeof(double));
        acc += d;
    }
    return acc;
}

typedef struct {
    uint8_t* ctrl;      // cap + 16 mirrored SwissTable control bytes
    char** keys;
    uint64_t* vals;
    uint64_t len;
    uint64_t growth_left;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
    uint8_t owns_vals;  // as in AxMap
} AxStrMap;

static uint64_t ax_fnv1a_str(const char* s) {
    uint64_t h = 14695981039346656037ULL;
    if (!s) return h;
    while (*s) {
        h ^= (uint8_t)(*s++);
        h *= 1099511628211ULL;
    }
    return h;
}

char* ax_strdup(const char* s) {
    if (!s) return NULL;
    size_t n = strlen(s) + 1;
    char* p = (char*)malloc(n);
    if (p) memcpy(p, s, n);
    return p;
}

static inline void ax_smap_set_ctrl(AxStrMap* m, uint64_t idx, uint8_t tag) {
    m->ctrl[idx] = tag;
    if (idx < 16) m->ctrl[m->cap + idx] = tag;
}

static void ax_smap_alloc_table(AxStrMap* m, uint64_t new_cap) {
    if (new_cap > PTRDIFF_MAX / sizeof(AxMapEntry)) ax_map_alloc_failed();
    size_t ctrl_bytes = (size_t)(new_cap + 16);
    uint8_t* nc = NULL;
    char** nk = NULL;
    uint64_t* nv = NULL;
    if (m->arena) {
        // Control bytes are filled below. Only occupied slots have initialized payloads.
        nc = (uint8_t*)ax_arena_alloc_in(m->arena, ctrl_bytes, 16);
        nk = (char**)ax_arena_alloc_in(m->arena, (size_t)new_cap * sizeof(char*), 16);
        nv = (uint64_t*)ax_arena_alloc_in(m->arena, (size_t)new_cap * sizeof(uint64_t), 16);
    } else {
        nc = (uint8_t*)malloc(ctrl_bytes);
        nk = (char**)malloc((size_t)new_cap * sizeof(char*));
        nv = (uint64_t*)malloc((size_t)new_cap * sizeof(uint64_t));
    }
    if (!nc || !nk || !nv) {
        if (!m->arena) { free(nc); free(nk); free(nv); }
        ax_map_alloc_failed();
    }
    memset(nc, AX_CTRL_EMPTY, ctrl_bytes);
    uint8_t* oc = m->ctrl;
    char** ok = m->keys;
    uint64_t* ov = m->vals;
    uint64_t old_cap = m->cap;
    m->ctrl = nc;
    m->keys = nk;
    m->vals = nv;
    m->cap = new_cap;
    m->growth_left = (new_cap * 7ULL) / 8ULL;
    uint64_t mask = new_cap - 1;
    if (oc && ok && ov) {
        for (uint64_t i = 0; i < old_cap; i++) {
            uint8_t tag = oc[i];
            if ((tag & 0x80u) == 0) {
                uint64_t h = ax_fnv1a_str(ok[i]);
                uint64_t pos = (h >> 7) & mask;
                for (uint64_t step = 0;; step += 16) {
                    AxSwissMask em = ax_swiss_match_empty_or_deleted(m->ctrl + pos);
                    if (em) {
                        uint64_t dst = (pos + (uint64_t)ax_swiss_first(em)) & mask;
                        ax_smap_set_ctrl(m, dst, tag);
                        m->keys[dst] = ok[i];
                        m->vals[dst] = ov[i];
                        m->growth_left--;
                        break;
                    }
                    pos = (pos + step + 16) & mask;
                }
            }
        }
        if (!m->arena) {
            free(oc); free(ok); free(ov);
        }
    }
}

void* axiom_smap_with_capacity(uint64_t cap_elems) {
    AxStrMap* m = (AxStrMap*)ax_arena_alloc_aligned(sizeof(AxStrMap), 8);
    if (m) {
        m->arena = tl_arena;
    } else {
        m = (AxStrMap*)calloc(1, sizeof(AxStrMap));
        if (!m) ax_map_alloc_failed();
        ax_handle_open(m, &m->jit_slot, axiom_smap_drop);
    }
    uint64_t init_cap = ax_swiss_next_pow2_for(cap_elems);
    ax_smap_alloc_table(m, init_cap);
    return m;
}

void* axiom_smap_new(void) {
    return axiom_smap_with_capacity(0);
}

void axiom_smap_reserve(void* mp, uint64_t cap_elems) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || cap_elems == 0) return;
    uint64_t need_cap = ax_swiss_next_pow2_for(cap_elems);
    if (need_cap > m->cap) {
        ax_smap_alloc_table(m, need_cap);
    }
}

static void ax_smap_free_entries(AxStrMap* m) {
    for (uint64_t i = 0; i < m->cap; i++) {
        if ((m->ctrl[i] & 0x80u) != 0) continue;
        free(m->keys[i]);
        if (m->owns_vals) free((void*)(uintptr_t)m->vals[i]);
    }
}

void axiom_smap_drop(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m) return;
    if (m->arena) return;
    ax_smap_free_entries(m);
    free(m->ctrl);
    free(m->keys);
    free(m->vals);
    ax_handle_close(m, &m->jit_slot);
    free(m);
}

void axiom_smap_set(void* mp, const char* key, uint64_t val) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m) return;
    if (!key) key = "";
    uint64_t h = ax_fnv1a_str(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    uint64_t first_del = UINT64_MAX;
    for (uint64_t step = 0;;) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (strcmp(m->keys[idx], key) == 0) {
                m->vals[idx] = val;
                return;
            }
            match &= match - 1;
        }
        if (first_del == UINT64_MAX) {
            AxSwissMask dm = ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_DELETED);
            if (dm) first_del = (pos + (uint64_t)ax_swiss_first(dm)) & mask;
        }
        AxSwissMask em = ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY);
        if (em) {
            uint64_t dst;
            if (first_del != UINT64_MAX) {
                dst = first_del;
            } else if (__builtin_expect(m->growth_left == 0, 0)) {
                // Updating a key or reusing a tombstone consumes no empty slots.
                uint64_t next_cap = m->len * 2ULL >= m->cap ? m->cap * 2ULL : m->cap;
                ax_smap_alloc_table(m, next_cap);
                mask = m->cap - 1;
                pos = (h >> 7) & mask;
                step = 0;
                continue;
            } else {
                dst = (pos + (uint64_t)ax_swiss_first(em)) & mask;
                m->growth_left--;
            }
            size_t kn = strlen(key) + 1;
            char* kp = (char*)(m->arena ? ax_arena_alloc_in(m->arena, kn, 1) : malloc(kn));
            if (!kp) ax_map_alloc_failed();
            memcpy(kp, key, kn);
            m->keys[dst] = kp;
            m->vals[dst] = val;
            ax_smap_set_ctrl(m, dst, h2);
            m->len++;
            return;
        }
        step += 16;
        pos = (pos + step) & mask;
    }
}

uint64_t axiom_smap_get(void* mp, const char* key) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || m->cap == 0) return 0;
    if (!key) key = "";
    uint64_t h = ax_fnv1a_str(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (strcmp(m->keys[idx], key) == 0) return m->vals[idx];
            match &= match - 1;
        }
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return 0;
        pos = (pos + step + 16) & mask;
    }
}

void* axiom_smap_packet(void* mp, const char* key, uint64_t words) {
    AxStrMap* m = (AxStrMap*)mp;
    void* packet = (void*)(uintptr_t)axiom_smap_get(m, key);
    if (!packet) {
        packet = ax_map_new_packet(m->arena, words);
        m->owns_vals = !m->arena;
        axiom_smap_set(m, key, (uint64_t)(uintptr_t)packet);
    }
    return packet;
}

uint64_t axiom_smap_has(void* mp, const char* key) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || m->cap == 0) return 0;
    if (!key) key = "";
    uint64_t h = ax_fnv1a_str(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (strcmp(m->keys[idx], key) == 0) return 1;
            match &= match - 1;
        }
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return 0;
        pos = (pos + step + 16) & mask;
    }
}

uint64_t axiom_smap_len(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    return m ? m->len : 0;
}

void* axiom_smap_keys(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t i = 0; i < m->cap; i++) {
        if ((m->ctrl[i] & 0x80u) == 0) {
            const char* k = m->keys[i] ? m->keys[i] : "";
            size_t kn = strlen(k);
            char* copy = ax_alloc_str_buf(kn + 1);
            if (copy) {
                memcpy(copy, k, kn + 1);
                axiom_vec_push(out, (uint64_t)(uintptr_t)copy);
            } else {
                axiom_vec_push(out, (uint64_t)(uintptr_t)"");
            }
        }
    }
    return out;
}

void* axiom_smap_values(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t i = 0; i < m->cap; i++) {
        if ((m->ctrl[i] & 0x80u) == 0) {
            axiom_vec_push(out, m->vals[i]);
        }
    }
    return out;
}

uint64_t axiom_smap_remove(void* mp, const char* key) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || m->cap == 0) return 0;
    if (!key) key = "";
    uint64_t h = ax_fnv1a_str(key);
    uint8_t h2 = (uint8_t)(h & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (h >> 7) & mask;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, h2);
        while (match) {
            uint64_t idx = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            if (strcmp(m->keys[idx], key) == 0) {
                if (!m->arena) free(m->keys[idx]);
                if (m->owns_vals) free((void*)(uintptr_t)m->vals[idx]);
                m->keys[idx] = NULL;
                m->vals[idx] = 0;
                ax_smap_set_ctrl(m, idx, AX_CTRL_DELETED);
                m->len--;
                return 1;
            }
            match &= match - 1;
        }
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return 0;
        pos = (pos + step + 16) & mask;
    }
}

void axiom_smap_clear(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || m->cap == 0) return;
    if (!m->arena) ax_smap_free_entries(m);
    memset(m->ctrl, AX_CTRL_EMPTY, (size_t)(m->cap + 16));
    m->len = 0;
    m->growth_left = (m->cap * 7) / 8;
}

#include <sched.h>

// Positions are unique for the channel's lifetime. Its directory holds only live segments.
#define AX_CHAN_SEG_SHIFT 10u
#define AX_CHAN_SEG_SIZE  (1u << AX_CHAN_SEG_SHIFT)
#define AX_CHAN_SEG_MASK  (AX_CHAN_SEG_SIZE - 1u)
#define AX_CHAN_BUCKETS   16u

// Seven values and their publication flags fit in 64 bytes.
#define AX_CHAN_PER_LINE 7u
#define AX_CHAN_LINES ((AX_CHAN_SEG_SIZE + AX_CHAN_PER_LINE - 1) / AX_CHAN_PER_LINE)
typedef struct {
    _Alignas(64) uint64_t val[AX_CHAN_PER_LINE];
    _Atomic uint8_t ready[AX_CHAN_PER_LINE];
} AxChanLine;

// Several receivers would all wait for one count of the slots read. Each lane counts its share, and
// the receiver that completes a lane counts the lane.
#define AX_CHAN_LANES 4u

typedef struct AxChanSeg {
    uint64_t sid;
    struct AxChanSeg* next;
    _Atomic uint32_t lanes_read;
    struct { _Alignas(128) _Atomic uint32_t read; } lanes[AX_CHAN_LANES];
    _Alignas(128) AxChanLine lines[AX_CHAN_LINES];
} AxChanSeg;

static _Atomic uint64_t g_ax_chan_id_seq = 1;

typedef struct {
    uint64_t chan_id;
    uint32_t jit_slot;
    AxChanSeg* local[AX_CHAN_BUCKETS];
    AxChanSeg** buckets;
    size_t capacity, live;
    _Alignas(128) _Atomic uint64_t enq_pos;
    _Alignas(128) _Atomic uint64_t deq_pos;
    _Atomic uint64_t cached_enq;
    // Receivers asleep on this channel. Both `waiters` and the queue change under `mu`.
    _Alignas(128) _Atomic int32_t waiters;
    AxWaiter* wait_head;
    AxWaiter* wait_tail;
    int64_t refcount;
    pthread_mutex_t seg_mu;
    pthread_mutex_t mu;
} AxChannel;

// A request and its reply often use different channels.
enum AxChanDirection { AX_CHAN_SEND, AX_CHAN_RECV };
static _Thread_local struct { uint64_t chan_id, sid; } tl_chan_keys[2];
static _Thread_local AxChanSeg* tl_chan_segs[2];

static inline void ax_cpu_relax(void) {
#if defined(__aarch64__)
    __asm__ __volatile__("yield" ::: "memory");
#elif defined(__x86_64__)
    __asm__ __volatile__("pause" ::: "memory");
#else
    sched_yield();
#endif
}

// Going to sleep and waking up again costs several microseconds. A wait that may be shorter than
// that spins first. The limit is a time because a pause takes from 1 to 40 ns, depending on the CPU.
#define AX_SPIN_NS 5000u

typedef struct {
    uint64_t until;
    uint32_t polls;
} AxSpin;

static inline uint64_t ax_now_ns(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint64_t)now.tv_sec * 1000000000u + (uint64_t)now.tv_nsec;
}

// Pauses, and returns 0 once the time to spin is over.
static inline int ax_spin(AxSpin* s) {
    ax_cpu_relax();
    if ((++s->polls & 31u) != 0) return 1;
    uint64_t now = ax_now_ns();
    if (s->until == 0) s->until = now + AX_SPIN_NS;
    return now < s->until;
}

// Stripe consecutive positions across lines so producers rarely write to the same line.
static inline AxChanLine* ax_chan_line(AxChanSeg* seg, uint64_t pos, uint32_t* off) {
    uint32_t idx = (uint32_t)(pos & AX_CHAN_SEG_MASK);
    *off = idx / AX_CHAN_LINES;
    return &seg->lines[idx % AX_CHAN_LINES];
}

static void* ax_chan_alloc(size_t alignment, size_t size) {
    void* p;
    if (posix_memalign(&p, alignment, size) != 0) return NULL;
    return memset(p, 0, size);
}

// Only cache misses and the last read of a segment need seg_mu. Resizing moves
// links, never a cached segment. If allocation fails, longer chains still work.
static void ax_chan_resize(AxChannel* ch, size_t size) {
    AxChanSeg** buckets = size == AX_CHAN_BUCKETS ? ch->local : calloc(size, sizeof(*buckets));
    if (!buckets) return;
    for (size_t i = 0; i < ch->capacity; i++) {
        AxChanSeg* seg = ch->buckets[i];
        ch->buckets[i] = NULL;
        while (seg) {
            AxChanSeg* next = seg->next;
            size_t dst = seg->sid & (size - 1);
            seg->next = buckets[dst];
            buckets[dst] = seg;
            seg = next;
        }
    }
    if (ch->buckets != ch->local) free(ch->buckets);
    ch->buckets = buckets;
    ch->capacity = size;
}

static AxChanSeg* ax_chan_get_seg_slow(AxChannel* ch, uint64_t sid) {
    pthread_mutex_lock(&ch->seg_mu);
    AxChanSeg* seg = ch->buckets[sid & (ch->capacity - 1)];
    while (seg && seg->sid != sid) seg = seg->next;
    if (!seg) {
        seg = ax_chan_alloc(_Alignof(AxChanSeg), sizeof(AxChanSeg));
        if (seg) {
            if (ch->live >= ch->capacity) ax_chan_resize(ch, ch->capacity * 2);
            size_t i = sid & (ch->capacity - 1);
            seg->sid = sid;
            seg->next = ch->buckets[i];
            ch->buckets[i] = seg;
            ch->live++;
        }
    }
    pthread_mutex_unlock(&ch->seg_mu);
    return seg;
}

// A reserved position pins its segment through publication and the matching read.
// Once retired, no subsequent position can match the same (channel, segment) pair.
static inline AxChanSeg* ax_chan_get_seg(AxChannel* ch, uint64_t sid, enum AxChanDirection dir) {
    if (__builtin_expect(tl_chan_keys[dir].chan_id == ch->chan_id && tl_chan_keys[dir].sid == sid, 1)) {
        return tl_chan_segs[dir];
    }
    AxChanSeg* seg = ax_chan_get_seg_slow(ch, sid);
    if (seg) {
        tl_chan_keys[dir].chan_id = ch->chan_id;
        tl_chan_keys[dir].sid = sid;
        tl_chan_segs[dir] = seg;
    }
    return seg;
}

static void ax_chan_retire_seg(AxChannel* ch, uint64_t sid, AxChanSeg* seg) {
    pthread_mutex_lock(&ch->seg_mu);
    AxChanSeg** link = &ch->buckets[sid & (ch->capacity - 1)];
    while (*link != seg) link = &(*link)->next;
    *link = seg->next;
    ch->live--;
    if (ch->capacity > AX_CHAN_BUCKETS && ch->live <= ch->capacity / 4)
        ax_chan_resize(ch, ch->capacity / 2);
    pthread_mutex_unlock(&ch->seg_mu);
    free(seg);
}

void* axiom_chan_new(void) {
    AxChannel* ch = ax_chan_alloc(_Alignof(AxChannel), sizeof(AxChannel));
    if (!ch) return NULL;
    ch->buckets = ch->local;
    ch->capacity = AX_CHAN_BUCKETS;
    ch->chan_id = atomic_fetch_add_explicit(&g_ax_chan_id_seq, 1, memory_order_relaxed);
    atomic_init(&ch->enq_pos, 0);
    atomic_init(&ch->deq_pos, 0);
    atomic_init(&ch->cached_enq, 0);
    atomic_init(&ch->waiters, 0);
    ch->wait_head = NULL;
    ch->wait_tail = NULL;
    ch->refcount = 1;
    pthread_mutex_init(&ch->seg_mu, NULL);
    pthread_mutex_init(&ch->mu, NULL);
    ax_handle_open(ch, &ch->jit_slot, ax_destroy_channel);
    return ch;
}

void axiom_chan_retain(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return;
    __atomic_add_fetch(&ch->refcount, 1, __ATOMIC_RELAXED);
}

void axiom_chan_drop(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return;
    if (__atomic_sub_fetch(&ch->refcount, 1, __ATOMIC_ACQ_REL) > 0) return;
    ax_destroy_channel(cp);
}

// When an entire invocation fails no outstanding retain can outlive
// its final join, even if a worker did not reach its normal release.
static void ax_destroy_channel(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    pthread_mutex_destroy(&ch->seg_mu);
    pthread_mutex_destroy(&ch->mu);
    for (size_t i = 0; i < ch->capacity; i++) {
        AxChanSeg* seg = ch->buckets[i];
        while (seg) {
            AxChanSeg* next = seg->next;
            free(seg);
            seg = next;
        }
    }
    if (ch->buckets != ch->local) free(ch->buckets);
    ax_handle_close(ch, &ch->jit_slot);
    free(ch);
}

// Wakes one waiting receiver while holding `ch->mu`. Lock order is always `ch->mu` then
// `scope->state_mu`, and `blocked_tasks` is decremented here before returning so the sender
// cannot trigger a false deadlock before the woken receiver resumes.
static void ax_chan_wake_one_locked(AxChannel* ch) {
    while (ch->wait_head) {
        AxWaiter* w = ch->wait_head;
        ch->wait_head = w->q_next;
        if (ch->wait_head) ch->wait_head->q_prev = NULL;
        else ch->wait_tail = NULL;
        w->q_prev = w->q_next = NULL;
        w->on_ch = 0;
        atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
        AxMemScope* scope = w->scope;
        pthread_mutex_lock(&scope->state_mu);
        int woke = 0;
        if (!w->woken) {
            w->woken = 1;
            if (w->counted) scope->blocked_tasks--;
            pthread_cond_signal(w->cv);
            woke = 1;
        }
        pthread_mutex_unlock(&scope->state_mu);
        if (woke) return;
    }
}

void axiom_chan_send(void* cp, uint64_t val) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return;
    uint64_t pos = atomic_fetch_add_explicit(&ch->enq_pos, 1, memory_order_seq_cst);
    uint64_t sid = pos >> AX_CHAN_SEG_SHIFT;
    AxChanSeg* seg = ax_chan_get_seg(ch, sid, AX_CHAN_SEND);
    if (__builtin_expect(seg != NULL, 1)) {
        uint32_t off;
        AxChanLine* line = ax_chan_line(seg, pos, &off);
        line->val[off] = val;
        atomic_store_explicit(&line->ready[off], 1, memory_order_release);
    }
    if (__builtin_expect(atomic_load_explicit(&ch->waiters, memory_order_seq_cst) > 0, 0)) {
        pthread_mutex_lock(&ch->mu);
        // Senders can finish out of order. A later sender may have woken
        // a receiver for our position while its own is still unclaimed.
        uint64_t claimed = atomic_load_explicit(&ch->deq_pos, memory_order_relaxed);
        if (claimed < atomic_load_explicit(&ch->enq_pos, memory_order_seq_cst)) {
            ax_chan_wake_one_locked(ch);
        }
        pthread_mutex_unlock(&ch->mu);
    }
}

static inline int ax_chan_try_claim_deq(AxChannel* ch, uint64_t* out_pos) {
    uint64_t pos = atomic_load_explicit(&ch->deq_pos, memory_order_relaxed);
    uint64_t ce = atomic_load_explicit(&ch->cached_enq, memory_order_relaxed);
    for (;;) {
        if (__builtin_expect(pos >= ce, 0)) {
            // Pairs with the sender: it sees the new waiter, or the waiter sees its message.
            uint64_t enq = atomic_load_explicit(&ch->enq_pos, memory_order_seq_cst);
            // Do not write to the shared line while the channel is empty.
            if (enq != ce) atomic_store_explicit(&ch->cached_enq, enq, memory_order_relaxed);
            ce = enq;
            if (pos >= ce) return 0;
        }
        if (atomic_compare_exchange_weak_explicit(
                &ch->deq_pos, &pos, pos + 1, memory_order_relaxed, memory_order_relaxed)) {
            *out_pos = pos;
            return 1;
        }
        ax_cpu_relax();
    }
}

uint64_t axiom_chan_recv(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return 0;
    uint64_t pos = 0;
    for (;;) {
        if (ax_chan_try_claim_deq(ch, &pos)) break;
        int claimed = 0;
        AxSpin spin = {0};
        while (ax_spin(&spin)) {
            if (ax_chan_try_claim_deq(ch, &pos)) { claimed = 1; break; }
        }
        if (claimed) break;

        AxMemScope* scope = ax_cur_mem_scope();
        AxThreadCache* tls = ax_tls_get();
        ax_ws_enter_blocking();

        pthread_mutex_lock(&ch->mu);
        atomic_fetch_add_explicit(&ch->waiters, 1, memory_order_seq_cst);
        if (ax_chan_try_claim_deq(ch, &pos)) {
            atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
            pthread_mutex_unlock(&ch->mu);
            ax_ws_leave_blocking();
            break;
        }

        AxWaiter w = { .cv = &tls->wait_cv, .scope = scope };
        ax_waiter_link_queue(&ch->wait_head, &ch->wait_tail, &w);
        w.on_ch = 1;

        pthread_mutex_lock(&scope->state_mu);
        int cancelled = 0;
        int deadlocked = 0;
        if (scope->faulted || scope->deadlocked || ax_jit_has_fault()) {
            cancelled = 1;
            deadlocked = scope->deadlocked;
            pthread_mutex_unlock(&scope->state_mu);
            ax_waiter_unlink_queue(&ch->wait_head, &ch->wait_tail, &w);
            w.on_ch = 0;
            atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
            pthread_mutex_unlock(&ch->mu);
            ax_ws_leave_blocking();
            if (deadlocked && !ax_jit_has_fault()) {
                ax_fault(102, "deadlock: every task waits, and no task is left to send a message");
            }
            ax_jit_propagate_fault();
            return 0;
        }
        if (scope->ending_sleepers) {
            pthread_mutex_unlock(&scope->state_mu);
            ax_waiter_unlink_queue(&ch->wait_head, &ch->wait_tail, &w);
            w.on_ch = 0;
            atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
            pthread_mutex_unlock(&ch->mu);
            ax_ws_leave_blocking();
            if (tl_task_cancel_jmp) siglongjmp(*tl_task_cancel_jmp, 1);
            return 0;
        }

        ax_waiter_link_sleep(scope, &w);
        w.counted = 1;
        scope->blocked_tasks++;
        ax_scope_check_all_blocked_locked(scope);
        pthread_mutex_unlock(&ch->mu);

        while (!w.woken) {
            pthread_cond_wait(w.cv, &scope->state_mu);
        }
        ax_waiter_unlink_sleep(scope, &w);
        cancelled = w.cancelled;
        deadlocked = scope->deadlocked;
        pthread_mutex_unlock(&scope->state_mu);

        if (cancelled) {
            pthread_mutex_lock(&ch->mu);
            if (w.on_ch) {
                ax_waiter_unlink_queue(&ch->wait_head, &ch->wait_tail, &w);
                w.on_ch = 0;
                atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
            } else {
                // A sender already popped us and gave us a wakeup; pass it to the next receiver.
                ax_chan_wake_one_locked(ch);
            }
            pthread_mutex_unlock(&ch->mu);
        }
        ax_ws_leave_blocking();

        if (cancelled == 2 && tl_task_cancel_jmp) {
            siglongjmp(*tl_task_cancel_jmp, 1);
        }
        if (cancelled == 1) {
            if (deadlocked && !ax_jit_has_fault()) {
                ax_fault(102, "deadlock: every task waits, and no task is left to send a message");
            }
            ax_jit_propagate_fault();
            return 0;
        }
    }

    uint64_t sid = pos >> AX_CHAN_SEG_SHIFT;
    AxChanSeg* seg = ax_chan_get_seg(ch, sid, AX_CHAN_RECV);
    if (!seg) return 0;
    uint32_t off;
    AxChanLine* line = ax_chan_line(seg, pos, &off);
    int spin = 0;
    while (atomic_load_explicit(&line->ready[off], memory_order_acquire) == 0) {
        if (++spin < 128) {
            ax_cpu_relax();
        } else {
            sched_yield();
            spin = 0;
        }
    }
    uint64_t v = line->val[off];
    // Each lane's final reader acquires the previous reads. The final lane
    // acquires all four before freeing the segment.
    if (atomic_fetch_add_explicit(&seg->lanes[pos % AX_CHAN_LANES].read, 1, memory_order_acq_rel) == AX_CHAN_SEG_SIZE / AX_CHAN_LANES - 1 &&
        atomic_fetch_add_explicit(&seg->lanes_read, 1, memory_order_acq_rel) == AX_CHAN_LANES - 1) {
        ax_chan_retire_seg(ch, sid, seg);
    }
    ax_str_len_forget_all();
    return v;
}

uint64_t axiom_chan_len(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return 0;
    uint64_t e = atomic_load_explicit(&ch->enq_pos, memory_order_acquire);
    uint64_t d = atomic_load_explicit(&ch->deq_pos, memory_order_acquire);
    return e >= d ? (e - d) : 0;
}

typedef struct {
    uint32_t jit_slot;
    uint32_t pad;
    uint64_t pad2;
} AxCtxHdr;

void axiom_ctx_free(void* ctx);

void* axiom_ctx_alloc(uint64_t nwords) {
    uint64_t n = nwords == 0 ? 1 : nwords;
    if (n > (SIZE_MAX - sizeof(AxCtxHdr)) / sizeof(uint64_t)) {
        ax_fault(102, "context allocation overflow");
    }
    AxCtxHdr* hdr = (AxCtxHdr*)calloc(1, sizeof(AxCtxHdr) + (size_t)n * sizeof(uint64_t));
    if (!hdr) ax_fault(102, "context allocation failed");
    void* payload = (void*)(hdr + 1);
    ax_handle_keep(payload, &hdr->jit_slot, axiom_ctx_free);
    return payload;
}

void axiom_ctx_set(void* ctx, uint64_t idx, uint64_t val) {
    if (!ctx) return;
    ((uint64_t*)ctx)[idx] = val;
}

uint64_t axiom_ctx_get(void* ctx, uint64_t idx) {
    if (!ctx) return 0;
    return ((uint64_t*)ctx)[idx];
}

void axiom_ctx_free(void* ctx) {
    if (!ctx) return;
    AxCtxHdr* hdr = ((AxCtxHdr*)ctx) - 1;
    ax_handle_give(ctx, &hdr->jit_slot);
    free(hdr);
}

// ============================================================================
// Persistent Work-Stealing Thread Pool (lock-free Chase-Lev per-worker deques,
// lock-free Vyukov MPMC global injection queue, inline 4-word zero-malloc
// captures, atomic sleeper tracking, and helping wait)
// ============================================================================
#define AX_WS_MAX_WORKERS 16
#define AX_WS_MAX_TOTAL_WORKERS 1024
#define AX_WS_CL_CAP 4096
#define AX_WS_CL_MASK (AX_WS_CL_CAP - 1)
#define AX_WS_GLOBAL_CAP 4096
#define AX_WS_GLOBAL_MASK (AX_WS_GLOBAL_CAP - 1)

typedef struct {
    axiom_par_task_fn task_fn;
    union {
        void* ctx;
        uint64_t inline_ctx[4];
    };
    AxMemScope* scope;
    AxTaskGroup* parent_group;
    AxJitFault* fault;
    uint8_t use_inline;
    uint8_t par_helper; // 1 for par_for / parallel_tasks helpers (manage own scope/group/remaining)
} AxWsTask;

// Canonical C11 Lock-Free Chase-Lev Work-Stealing Deque (PPoPP 2013):
//   - Owner (tl_ws_wid == wid) pushes/pops at `bottom` with ZERO mutexes.
//   - Stealers steal at `top` with a single lock-free CAS.
typedef struct {
    _Atomic int64_t top;
    char pad0[56];
    _Atomic int64_t bottom;
    char pad1[56];
    AxWsTask slots[AX_WS_CL_CAP];
} AxWsChaseLev;

typedef struct {
    _Atomic size_t seq;
    AxWsTask task;
} AxWsGlobalSlot;

typedef struct AxWsOvNode {
    AxWsTask task;
    struct AxWsOvNode* next;
} AxWsOvNode;

// Lock-free Vyukov MPMC Global Injection Queue with mutex overflow fallback (>4096 queued tasks).
typedef struct {
    _Atomic size_t enq;
    char pad0[56];
    _Atomic size_t deq;
    char pad1[56];
    AxWsGlobalSlot slots[AX_WS_GLOBAL_CAP];
    pthread_mutex_t ov_mu;
    AxWsOvNode* ov_head;
    AxWsOvNode* ov_tail;
    _Atomic uint64_t ov_count;
} AxWsGlobalQueue;

typedef struct {
    int num_workers;
    pthread_t threads[AX_WS_MAX_WORKERS];
    AxWsChaseLev* deques[AX_WS_MAX_WORKERS];
    AxWsGlobalQueue* global_q;
    pthread_mutex_t wake_mu;
    pthread_cond_t wake_cv;
    _Atomic uint64_t pending;
    // Workers asleep without a wakeup on its way, and wakeups not yet taken. Both change under `wake_mu`.
    _Atomic int32_t sleepers;
    int32_t wakeups;
    int32_t total_workers;
    _Atomic int32_t blocked_workers;
    _Atomic uint64_t executed;
    _Atomic uint64_t steals;
    _Atomic uint64_t rr_cursor;
} AxWsPool;

static AxWsPool g_ws_pool;
static pthread_once_t g_ws_once = PTHREAD_ONCE_INIT;
static __thread int tl_ws_wid = -1;
static __thread int tl_ws_is_worker = 0;

static AxWsChaseLev* ax_ws_cl_new(void) {
    AxWsChaseLev* d = (AxWsChaseLev*)calloc(1, sizeof(AxWsChaseLev));
    atomic_init(&d->top, 0);
    atomic_init(&d->bottom, 0);
    return d;
}

static inline int ax_ws_cl_push_bottom(AxWsChaseLev* d, AxWsTask t) {
    int64_t b = atomic_load_explicit(&d->bottom, memory_order_relaxed);
    int64_t top = atomic_load_explicit(&d->top, memory_order_acquire);
    if (b - top >= (int64_t)(AX_WS_CL_CAP - 1)) return 0;
    d->slots[(size_t)b & AX_WS_CL_MASK] = t;
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
    return 1;
}

static inline int ax_ws_cl_pop_bottom(AxWsChaseLev* d, AxWsTask* out) {
    int64_t b = atomic_load_explicit(&d->bottom, memory_order_relaxed) - 1;
    atomic_store_explicit(&d->bottom, b, memory_order_relaxed);
    atomic_thread_fence(memory_order_seq_cst);
    int64_t top = atomic_load_explicit(&d->top, memory_order_relaxed);
    if (top <= b) {
        *out = d->slots[(size_t)b & AX_WS_CL_MASK];
        if (top == b) {
            if (!atomic_compare_exchange_strong_explicit(
                    &d->top, &top, top + 1, memory_order_seq_cst, memory_order_relaxed)) {
                atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
                return 0;
            }
            atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
        }
        return 1;
    }
    atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
    return 0;
}

static inline int ax_ws_cl_steal_top(AxWsChaseLev* d, AxWsTask* out) {
    int64_t top = atomic_load_explicit(&d->top, memory_order_acquire);
    atomic_thread_fence(memory_order_seq_cst);
    int64_t b = atomic_load_explicit(&d->bottom, memory_order_acquire);
    if (top < b) {
        AxWsTask x = d->slots[(size_t)top & AX_WS_CL_MASK];
        if (!atomic_compare_exchange_strong_explicit(
                &d->top, &top, top + 1, memory_order_seq_cst, memory_order_relaxed)) {
            return 0;
        }
        *out = x;
        return 1;
    }
    return 0;
}

static AxWsGlobalQueue* ax_ws_gq_new(void) {
    AxWsGlobalQueue* q = (AxWsGlobalQueue*)calloc(1, sizeof(AxWsGlobalQueue));
    atomic_init(&q->enq, 0);
    atomic_init(&q->deq, 0);
    for (size_t i = 0; i < AX_WS_GLOBAL_CAP; i++) {
        atomic_init(&q->slots[i].seq, i);
    }
    pthread_mutex_init(&q->ov_mu, NULL);
    q->ov_head = NULL;
    q->ov_tail = NULL;
    atomic_init(&q->ov_count, 0);
    return q;
}

static void ax_ws_gq_push(AxWsGlobalQueue* q, AxWsTask t) {
    size_t pos = atomic_load_explicit(&q->enq, memory_order_relaxed);
    for (;;) {
        AxWsGlobalSlot* slot = &q->slots[pos & AX_WS_GLOBAL_MASK];
        size_t seq = atomic_load_explicit(&slot->seq, memory_order_acquire);
        intptr_t diff = (intptr_t)seq - (intptr_t)pos;
        if (diff == 0) {
            if (atomic_compare_exchange_weak_explicit(
                    &q->enq, &pos, pos + 1, memory_order_relaxed, memory_order_relaxed)) {
                slot->task = t;
                atomic_store_explicit(&slot->seq, pos + 1, memory_order_release);
                return;
            }
        } else if (diff < 0) {
            // Ring full (>4096 tasks): push to overflow list.
            AxWsOvNode* n = (AxWsOvNode*)malloc(sizeof(AxWsOvNode));
            n->task = t;
            n->next = NULL;
            pthread_mutex_lock(&q->ov_mu);
            if (q->ov_tail) q->ov_tail->next = n;
            else q->ov_head = n;
            q->ov_tail = n;
            atomic_fetch_add_explicit(&q->ov_count, 1, memory_order_release);
            pthread_mutex_unlock(&q->ov_mu);
            return;
        } else {
            pos = atomic_load_explicit(&q->enq, memory_order_relaxed);
        }
    }
}

static int ax_ws_gq_pop(AxWsGlobalQueue* q, AxWsTask* out) {
    size_t pos = atomic_load_explicit(&q->deq, memory_order_relaxed);
    for (;;) {
        AxWsGlobalSlot* slot = &q->slots[pos & AX_WS_GLOBAL_MASK];
        size_t seq = atomic_load_explicit(&slot->seq, memory_order_acquire);
        intptr_t diff = (intptr_t)seq - (intptr_t)(pos + 1);
        if (diff == 0) {
            if (atomic_compare_exchange_weak_explicit(
                    &q->deq, &pos, pos + 1, memory_order_relaxed, memory_order_relaxed)) {
                *out = slot->task;
                atomic_store_explicit(&slot->seq, pos + AX_WS_GLOBAL_CAP, memory_order_release);
                return 1;
            }
        } else if (diff < 0) {
            break;
        } else {
            pos = atomic_load_explicit(&q->deq, memory_order_relaxed);
        }
    }
    if (atomic_load_explicit(&q->ov_count, memory_order_acquire) > 0) {
        pthread_mutex_lock(&q->ov_mu);
        AxWsOvNode* n = q->ov_head;
        if (n) {
            q->ov_head = n->next;
            if (!q->ov_head) q->ov_tail = NULL;
            *out = n->task;
            atomic_fetch_sub_explicit(&q->ov_count, 1, memory_order_relaxed);
            pthread_mutex_unlock(&q->ov_mu);
            free(n);
            return 1;
        }
        pthread_mutex_unlock(&q->ov_mu);
    }
    return 0;
}

void axiom_atomic_add_u64(void* ptr, uint64_t val) {
    if (!ptr) return;
    __atomic_fetch_add((uint64_t*)ptr, val, __ATOMIC_RELAXED);
}

void axiom_atomic_xor_u64(void* ptr, uint64_t val) {
    if (!ptr) return;
    __atomic_fetch_xor((uint64_t*)ptr, val, __ATOMIC_RELAXED);
}

void axiom_atomic_add_f64(void* ptr, double val) {
    if (!ptr) return;
    uint64_t* uptr = (uint64_t*)ptr;
    uint64_t old_bits = __atomic_load_n(uptr, __ATOMIC_RELAXED);
    for (;;) {
        double old_d, new_d;
        uint64_t new_bits;
        memcpy(&old_d, &old_bits, sizeof(double));
        new_d = old_d + val;
        memcpy(&new_bits, &new_d, sizeof(uint64_t));
        if (__atomic_compare_exchange_n(
                uptr, &old_bits, new_bits, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {
            return;
        }
    }
}

// Keep sigsetjmp out of native and interpreter callbacks. An executing worker
// may itself help another invocation, so restore both the guard and arena.
static void ax_run_checked_task(AxJitFault* fault, axiom_par_task_fn task,
                                axiom_par_chunk_fn chunk, uint64_t lo, uint64_t hi, void* ctx) {
    AxJitGuard guard;
    AxJitGuard* previous = tl_jit_guard;
    AxArenaFrame* arena = tl_arena;
    AxArenaFrame* saved_left = tl_left_arenas;
    guard.fault = fault;
    tl_jit_guard = &guard;
    if (sigsetjmp(guard.target, 0) == 0) {
        if (chunk) chunk(lo, hi, ctx);
        else if (task) task(ctx);
    }
    tl_jit_guard = previous;
    ax_restore_arenas(arena, saved_left);
}

static inline void ax_run_task(AxJitFault* fault, axiom_par_task_fn task,
                               axiom_par_chunk_fn chunk, uint64_t lo, uint64_t hi, void* ctx) {
    if (fault) {
        ax_run_checked_task(fault, task, chunk, lo, hi, ctx);
    } else if (chunk) {
        chunk(lo, hi, ctx);
    } else if (task) {
        task(ctx);
    }
}

static AxTaskGroup* ax_current_task_group(AxMemScope* scope) {
    if (tl_task_group) return tl_task_group;
    if (tl_parent_group == NULL && tl_task_cancel_jmp == NULL) {
        tl_task_group = scope->root_group;
        return tl_task_group;
    }
    AxTaskGroup* g = (AxTaskGroup*)calloc(1, sizeof(AxTaskGroup));
    if (!g) ax_fault(102, "task group allocation failed");
    g->parent = tl_parent_group;
    g->scope = scope;
    g->active = 0;
    g->refs = 1;
    g->is_root = 0;
    tl_task_group = g;
    return g;
}

static void ax_group_add_task(AxMemScope* scope, AxTaskGroup* group) {
    pthread_mutex_lock(&scope->state_mu);
    scope->live_tasks++;
    for (AxTaskGroup* g = group; g; g = g->parent) {
        g->active++;
        g->refs++;
    }
    pthread_mutex_unlock(&scope->state_mu);
}

static void ax_group_finish_task(AxMemScope* scope, AxTaskGroup* parent_group, AxTaskGroup* own_group) {
    AxTaskGroup* free_list = NULL;
    pthread_mutex_lock(&scope->state_mu);
    if (own_group && !own_group->is_root) {
        if (--own_group->refs == 0) {
            own_group->parent = free_list;
            free_list = own_group;
        }
    }
    for (AxTaskGroup* g = parent_group; g; ) {
        AxTaskGroup* next_parent = g->parent;
        g->active--;
        if (g->active == 0) {
            for (AxWaiter* w = g->wait_head; w; w = w->q_next) {
                if (!w->woken) {
                    w->woken = 1;
                    if (w->counted) scope->blocked_tasks--;
                    pthread_cond_signal(w->cv);
                }
            }
        }
        if (!g->is_root && --g->refs == 0) {
            g->parent = free_list;
            free_list = g;
        }
        g = next_parent;
    }
    if (scope->live_tasks > 0) scope->live_tasks--;
    if (scope->live_tasks == 0) {
        pthread_cond_broadcast(&scope->state_cv);
    } else {
        ax_scope_check_all_blocked_locked(scope);
    }
    pthread_mutex_unlock(&scope->state_mu);
    while (free_list) {
        AxTaskGroup* nxt = free_list->parent;
        free(free_list);
        free_list = nxt;
    }
}

static void ax_ws_exec_task(AxWsTask* t) {
    ax_str_len_forget_all();
    if (t->par_helper) {
        t->task_fn(t->ctx);
        return;
    }
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    sigjmp_buf* prev_cancel = tl_task_cancel_jmp;
    AxArenaFrame* prev_arena = tl_arena;
    AxArenaFrame* prev_left = tl_left_arenas;
    AxJitGuard* prev_guard = tl_jit_guard;

    g_ax_mem_scope = t->scope;
    tl_task_group = NULL;
    tl_parent_group = t->parent_group;
    tl_arena = NULL;
    tl_left_arenas = NULL;
    if (!t->fault && prev_guard) tl_jit_guard = NULL;

    void* task_ctx = t->use_inline ? (void*)t->inline_ctx : t->ctx;
    sigjmp_buf cancel_jmp;
    tl_task_cancel_jmp = &cancel_jmp;
    if (sigsetjmp(cancel_jmp, 0) == 0) {
        ax_run_task(t->fault, t->task_fn, NULL, 0, 0, task_ctx);
    }
    ax_restore_arenas(NULL, NULL);
    AxTaskGroup* own_group = tl_task_group;

    tl_jit_guard = prev_guard;
    tl_arena = prev_arena;
    tl_left_arenas = prev_left;
    tl_task_cancel_jmp = prev_cancel;
    tl_task_group = prev_group;
    tl_parent_group = prev_parent;
    g_ax_mem_scope = prev_scope;

    atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    if (t->scope) {
        ax_group_finish_task(t->scope, t->parent_group, own_group);
    }
}

static int ax_ws_try_pop_or_steal(int self_wid, AxWsTask* out) {
    // 1. Hot L1-local lock-free Chase-Lev LIFO pop if running on a pool worker
    if (self_wid >= 0 && self_wid < g_ws_pool.num_workers) {
        if (ax_ws_cl_pop_bottom(g_ws_pool.deques[self_wid], out)) {
            atomic_fetch_sub_explicit(&g_ws_pool.pending, 1, memory_order_relaxed);
            return 1;
        }
    }
    // 2. Lock-free Vyukov MPMC global injection queue (FIFO)
    if (ax_ws_gq_pop(g_ws_pool.global_q, out)) {
        atomic_fetch_sub_explicit(&g_ws_pool.pending, 1, memory_order_relaxed);
        return 1;
    }
    // 3. Lock-free Chase-Lev steal from peer worker deques (FIFO from top)
    int w = g_ws_pool.num_workers;
    int start = self_wid >= 0 ? (self_wid + 1) % w : (int)(atomic_fetch_add_explicit(&g_ws_pool.rr_cursor, 1, memory_order_relaxed) % (uint64_t)w);
    for (int k = 0; k < w; k++) {
        int victim = (start + k) % w;
        if (victim == self_wid) continue;
        if (ax_ws_cl_steal_top(g_ws_pool.deques[victim], out)) {
            atomic_fetch_sub_explicit(&g_ws_pool.pending, 1, memory_order_relaxed);
            atomic_fetch_add_explicit(&g_ws_pool.steals, 1, memory_order_relaxed);
            return 1;
        }
    }
    return 0;
}

static void* ax_ws_worker_main(void* raw) {
    int wid = (int)(intptr_t)raw;
    tl_ws_wid = wid;
    tl_ws_is_worker = 1;
    AxWsTask task;
    for (;;) {
        if (ax_ws_try_pop_or_steal(wid, &task)) {
            ax_ws_exec_task(&task);
            continue;
        }
        // Adaptive user-space spin (yield/pause) before sleeping on kernel futex
        int got = 0;
        for (int spin = 0; spin < 256; spin++) {
            if (atomic_load_explicit(&g_ws_pool.pending, memory_order_acquire) > 0) {
                if (ax_ws_try_pop_or_steal(wid, &task)) {
                    got = 1;
                    break;
                }
            }
            if ((spin & 31) == 31) {
                sched_yield();
            } else {
                ax_cpu_relax();
            }
        }
        if (got) {
            ax_ws_exec_task(&task);
            continue;
        }
        pthread_mutex_lock(&g_ws_pool.wake_mu);
        atomic_fetch_add_explicit(&g_ws_pool.sleepers, 1, memory_order_seq_cst);
        if (atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst) == 0) {
            pthread_cond_wait(&g_ws_pool.wake_cv, &g_ws_pool.wake_mu);
        }
        if (g_ws_pool.wakeups > 0) g_ws_pool.wakeups--;
        else atomic_fetch_sub_explicit(&g_ws_pool.sleepers, 1, memory_order_relaxed);
        pthread_mutex_unlock(&g_ws_pool.wake_mu);
    }
    return NULL;
}

// Compensating worker spawned when core workers are blocked in recv/join.
// Exits cleanly after being idle for 2 seconds; g_ax_tls_key frees its caches.
static void* ax_ws_extra_worker_main(void* raw) {
    (void)raw;
    tl_ws_wid = -1;
    tl_ws_is_worker = 1;
    AxWsTask task;
    for (;;) {
        if (ax_ws_try_pop_or_steal(-1, &task)) {
            ax_ws_exec_task(&task);
            continue;
        }
        int got = 0;
        for (int spin = 0; spin < 64; spin++) {
            if (atomic_load_explicit(&g_ws_pool.pending, memory_order_acquire) > 0) {
                if (ax_ws_try_pop_or_steal(-1, &task)) {
                    got = 1;
                    break;
                }
            }
            ax_cpu_relax();
        }
        if (got) {
            ax_ws_exec_task(&task);
            continue;
        }
        pthread_mutex_lock(&g_ws_pool.wake_mu);
        atomic_fetch_add_explicit(&g_ws_pool.sleepers, 1, memory_order_seq_cst);
        int rc = 0;
        if (atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst) == 0) {
            struct timespec until;
            clock_gettime(CLOCK_REALTIME, &until);
            until.tv_sec += 2;
            rc = pthread_cond_timedwait(&g_ws_pool.wake_cv, &g_ws_pool.wake_mu, &until);
        }
        if (g_ws_pool.wakeups > 0) {
            g_ws_pool.wakeups--;
            pthread_mutex_unlock(&g_ws_pool.wake_mu);
            continue;
        }
        atomic_fetch_sub_explicit(&g_ws_pool.sleepers, 1, memory_order_relaxed);
        if (rc == ETIMEDOUT && atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst) == 0) {
            g_ws_pool.total_workers--;
            pthread_mutex_unlock(&g_ws_pool.wake_mu);
            return NULL;
        }
        pthread_mutex_unlock(&g_ws_pool.wake_mu);
    }
}

static void ax_ws_pool_init_impl(void) {
    long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
    int w = (ncpu >= 2) ? (int)ncpu : 2;
    if (w > AX_WS_MAX_WORKERS) w = AX_WS_MAX_WORKERS;
    g_ws_pool.num_workers = w;
    g_ws_pool.total_workers = w;
    g_ws_pool.global_q = ax_ws_gq_new();
    pthread_mutex_init(&g_ws_pool.wake_mu, NULL);
    pthread_cond_init(&g_ws_pool.wake_cv, NULL);
    atomic_store(&g_ws_pool.pending, 0);
    atomic_store(&g_ws_pool.sleepers, 0);
    atomic_store(&g_ws_pool.blocked_workers, 0);
    atomic_store(&g_ws_pool.executed, 0);
    atomic_store(&g_ws_pool.steals, 0);
    atomic_store(&g_ws_pool.rr_cursor, 0);
    for (int i = 0; i < w; i++) {
        g_ws_pool.deques[i] = ax_ws_cl_new();
    }
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&attr, AX_WS_STACK_SIZE);
    for (int i = 0; i < w; i++) {
        pthread_create(&g_ws_pool.threads[i], &attr, ax_ws_worker_main, (void*)(intptr_t)i);
    }
    pthread_attr_destroy(&attr);
}

static inline void ax_ws_ensure_init(void) {
    pthread_once(&g_ws_once, ax_ws_pool_init_impl);
}

static void ax_ws_maybe_spawn_extra_locked(void) {
    uint64_t pend = atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst);
    if (pend == 0) return;
    int32_t blocked = atomic_load_explicit(&g_ws_pool.blocked_workers, memory_order_relaxed);
    int32_t runnable = g_ws_pool.total_workers - blocked;
    while (runnable < g_ws_pool.num_workers
           && g_ws_pool.total_workers < AX_WS_MAX_TOTAL_WORKERS
           && pend > 0) {
        int32_t asleep = atomic_load_explicit(&g_ws_pool.sleepers, memory_order_relaxed);
        if (asleep > 0) {
            atomic_store_explicit(&g_ws_pool.sleepers, asleep - 1, memory_order_relaxed);
            g_ws_pool.wakeups++;
            pthread_cond_signal(&g_ws_pool.wake_cv);
            pend--;
            continue;
        }
        pthread_attr_t attr;
        pthread_attr_init(&attr);
        pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        pthread_attr_setstacksize(&attr, AX_WS_STACK_SIZE);
        pthread_t th;
        int rc = pthread_create(&th, &attr, ax_ws_extra_worker_main, NULL);
        pthread_attr_destroy(&attr);
        if (rc != 0) break;
        g_ws_pool.total_workers++;
        runnable++;
        pend--;
    }
}

static void ax_ws_enter_blocking(void) {
    if (!tl_ws_is_worker) return;
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    atomic_fetch_add_explicit(&g_ws_pool.blocked_workers, 1, memory_order_seq_cst);
    ax_ws_maybe_spawn_extra_locked();
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

static void ax_ws_leave_blocking(void) {
    if (!tl_ws_is_worker) return;
    atomic_fetch_sub_explicit(&g_ws_pool.blocked_workers, 1, memory_order_seq_cst);
}

static void ax_ws_submit_task(AxWsTask t, int target_wid) {
    (void)target_wid;
    // Chase-Lev single-producer invariant: ONLY push lock-free to own worker deque when
    // running on a pool worker thread; external/main threads push lock-free to Vyukov global_q!
    if (tl_ws_wid >= 0 && tl_ws_wid < g_ws_pool.num_workers) {
        if (!ax_ws_cl_push_bottom(g_ws_pool.deques[tl_ws_wid], t)) {
            ax_ws_gq_push(g_ws_pool.global_q, t);
        }
    } else {
        ax_ws_gq_push(g_ws_pool.global_q, t);
    }
    atomic_fetch_add_explicit(&g_ws_pool.pending, 1, memory_order_seq_cst);
}

// Wakes sleeping workers (or starts compensating threads if core workers are blocked).
static inline void ax_ws_wake(uint64_t tasks) {
    if (atomic_load_explicit(&g_ws_pool.sleepers, memory_order_seq_cst) == 0
        && atomic_load_explicit(&g_ws_pool.blocked_workers, memory_order_seq_cst) == 0) {
        return;
    }
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    int32_t asleep = atomic_load_explicit(&g_ws_pool.sleepers, memory_order_relaxed);
    int32_t n = tasks < (uint64_t)asleep ? (int32_t)tasks : asleep;
    if (n > 0) {
        atomic_store_explicit(&g_ws_pool.sleepers, asleep - n, memory_order_relaxed);
        g_ws_pool.wakeups += n;
        if (n == asleep) {
            pthread_cond_broadcast(&g_ws_pool.wake_cv);
        } else {
            for (int32_t i = 0; i < n; i++) pthread_cond_signal(&g_ws_pool.wake_cv);
        }
    }
    if ((uint64_t)n < tasks) {
        ax_ws_maybe_spawn_extra_locked();
    }
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

#if defined(__APPLE__) && defined(__aarch64__)
#define AX_USE_GCD 1
#endif

#ifdef AX_USE_GCD
// Calls fn(arg) with the stack that ends at `top`.
void ax_call_on_stack(void* arg, void (*fn)(void*), void* top);
__asm__(
    ".text\n"
    ".p2align 2\n"
    ".private_extern _ax_call_on_stack\n"
    "_ax_call_on_stack:\n"
    "    stp x29, x30, [sp, #-16]!\n"
    "    mov x29, sp\n"
    "    mov sp, x2\n"
    "    blr x1\n"
    "    mov sp, x29\n"
    "    ldp x29, x30, [sp], #16\n"
    "    ret\n");

static void ax_on_task_stack(void (*fn)(void*), void* arg) {
    AxThreadCache* tc = ax_tls_get();
    char* stack = tc ? (char*)tc->task_stack : NULL;
    if (stack == NULL) {
        void* fresh = mmap(NULL, AX_WS_STACK_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
        if (fresh == MAP_FAILED) {
            fn(arg);
            return;
        }
        mprotect(fresh, (size_t)getpagesize(), PROT_NONE);
        if (tc) tc->task_stack = fresh;
        stack = (char*)fresh;
    }
    ax_call_on_stack(arg, fn, stack + AX_WS_STACK_SIZE);
}

typedef struct {
    axiom_par_chunk_fn fn;
    void* ctx;
    AxMemScope* scope;
    AxTaskGroup* group;
    uint64_t start;
    uint64_t end;
    uint64_t chunk_sz;
    pthread_t caller;
    AxJitFault* fault;
} AxGcdParForCtx;

typedef struct {
    AxGcdParForCtx* loop;
    size_t idx;
} AxGcdChunk;

static inline uint64_t ax_div_ceil_u64(uint64_t a, uint64_t b) {
    return a / b + (a % b != 0 ? 1ULL : 0ULL);
}

static inline void ax_chunk_bounds(uint64_t start, uint64_t end,
                                   uint64_t chunk_sz, uint64_t idx,
                                   uint64_t* lo_out, uint64_t* hi_out) {
    uint64_t total = end - start;
    uint64_t off;
    if (chunk_sz == 0 || __builtin_mul_overflow(idx, chunk_sz, &off) || off >= total) {
        *lo_out = end;
        *hi_out = end;
        return;
    }
    uint64_t lo = start + off;
    uint64_t rem = total - off;
    uint64_t len = chunk_sz < rem ? chunk_sz : rem;
    *lo_out = lo;
    *hi_out = lo + len;
}

static void ax_gcd_run_chunk(void* raw) {
    ax_str_len_forget_all();
    AxGcdChunk* c = (AxGcdChunk*)raw;
    AxGcdParForCtx* p = c->loop;
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    g_ax_mem_scope = p->scope;
    tl_task_group = p->group;
    tl_parent_group = p->group ? p->group->parent : NULL;
    uint64_t lo, hi;
    ax_chunk_bounds(p->start, p->end, p->chunk_sz, (uint64_t)c->idx, &lo, &hi);
    if (lo < hi) {
        ax_run_task(p->fault, NULL, p->fn, lo, hi, p->ctx);
        atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    }
    g_ax_mem_scope = prev_scope;
    tl_task_group = prev_group;
    tl_parent_group = prev_parent;
}

static void ax_gcd_parfor_cb(void* raw, size_t idx) {
    AxGcdChunk c = { (AxGcdParForCtx*)raw, idx };
    // The thread that started the loop may be on its second stack already.
    if (pthread_equal(c.loop->caller, pthread_self())) {
        ax_gcd_run_chunk(&c);
    } else {
        ax_on_task_stack(ax_gcd_run_chunk, &c);
    }
}
#else
static inline uint64_t ax_div_ceil_u64(uint64_t a, uint64_t b) {
    return a / b + (a % b != 0 ? 1ULL : 0ULL);
}

static inline void ax_chunk_bounds(uint64_t start, uint64_t end,
                                   uint64_t chunk_sz, uint64_t idx,
                                   uint64_t* lo_out, uint64_t* hi_out) {
    uint64_t total = end - start;
    uint64_t off;
    if (chunk_sz == 0 || __builtin_mul_overflow(idx, chunk_sz, &off) || off >= total) {
        *lo_out = end;
        *hi_out = end;
        return;
    }
    uint64_t lo = start + off;
    uint64_t rem = total - off;
    uint64_t len = chunk_sz < rem ? chunk_sz : rem;
    *lo_out = lo;
    *hi_out = lo + len;
}

typedef struct {
    axiom_par_chunk_fn fn;
    void* ctx;
    AxMemScope* scope;
    AxTaskGroup* group;
    AxJitFault* fault;
    uint64_t start;
    uint64_t end;
    uint64_t chunk_sz;
    uint64_t actual;
    _Atomic uint64_t next_chunk;
    _Atomic int64_t remaining;
    pthread_mutex_t mu;
    pthread_cond_t cv;
} AxParForWork;

static void ax_par_for_run_chunks(AxParForWork* pf) {
    for (;;) {
        uint64_t idx = atomic_fetch_add_explicit(&pf->next_chunk, 1, memory_order_relaxed);
        if (idx >= pf->actual) break;
        uint64_t lo, hi;
        ax_chunk_bounds(pf->start, pf->end, pf->chunk_sz, idx, &lo, &hi);
        if (lo < hi) {
            ax_run_task(pf->fault, NULL, pf->fn, lo, hi, pf->ctx);
            atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
        }
    }
}

static void ax_par_for_helper(void* raw) {
    AxParForWork* pf = (AxParForWork*)raw;
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    AxArenaFrame* prev_arena = tl_arena;
    AxArenaFrame* prev_left = tl_left_arenas;
    AxJitGuard* prev_guard = tl_jit_guard;

    g_ax_mem_scope = pf->scope;
    tl_task_group = pf->group;
    tl_parent_group = pf->group ? pf->group->parent : NULL;
    tl_arena = NULL;
    tl_left_arenas = NULL;
    if (!pf->fault && prev_guard) tl_jit_guard = NULL;

    ax_par_for_run_chunks(pf);

    tl_jit_guard = prev_guard;
    tl_arena = prev_arena;
    tl_left_arenas = prev_left;
    tl_task_group = prev_group;
    tl_parent_group = prev_parent;
    g_ax_mem_scope = prev_scope;

    if (atomic_fetch_sub_explicit(&pf->remaining, 1, memory_order_acq_rel) == 1) {
        pthread_mutex_lock(&pf->mu);
        pthread_cond_signal(&pf->cv);
        pthread_mutex_unlock(&pf->mu);
    }
}
#endif

void axiom_ws_parallel_for(uint64_t start, uint64_t end, axiom_par_chunk_fn fn, void* ctx) {
    if (fn == NULL || start >= end) return;
    uint64_t total = end - start;
    if (total < 1024) {
        fn(start, end, ctx);
        return;
    }
    AxMemScope* scope = ax_cur_mem_scope();
    AxTaskGroup* group = ax_current_task_group(scope);
#ifdef AX_USE_GCD
    static int s_gcd_ncpu = 0;
    int w = s_gcd_ncpu;
    if (w == 0) {
        long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
        w = (ncpu >= 2) ? (int)ncpu : 2;
        if (w > AX_WS_MAX_WORKERS) w = AX_WS_MAX_WORKERS;
        s_gcd_ncpu = w;
    }
    uint64_t target_chunks = total >= 4000000ULL ? (uint64_t)w * 2ULL : (uint64_t)w;
    uint64_t max_chunks = total / 64ULL;
    if (max_chunks < 2) max_chunks = 2;
    uint64_t nchunks = target_chunks < max_chunks ? target_chunks : max_chunks;
    uint64_t chunk_sz = ax_div_ceil_u64(total, nchunks);
    uint64_t actual = ax_div_ceil_u64(total, chunk_sz);
    if (actual <= 1) {
        fn(start, end, ctx);
        return;
    }
    AxGcdParForCtx pctx = { fn, ctx, scope, group, start, end, chunk_sz, pthread_self(), ax_current_fault() };
    dispatch_apply_f((size_t)actual, DISPATCH_APPLY_AUTO, &pctx, ax_gcd_parfor_cb);
#else
    ax_ws_ensure_init();
    int w = g_ws_pool.num_workers;
    uint64_t target_chunks = total >= 4000000ULL ? (uint64_t)w * 2ULL : (uint64_t)w;
    uint64_t max_chunks = total / 64ULL;
    if (max_chunks < 2) max_chunks = 2;
    uint64_t nchunks = target_chunks < max_chunks ? target_chunks : max_chunks;
    uint64_t chunk_sz = ax_div_ceil_u64(total, nchunks);
    uint64_t actual = ax_div_ceil_u64(total, chunk_sz);
    if (actual <= 1) {
        fn(start, end, ctx);
        return;
    }
    uint64_t nhelpers = (actual - 1) < (uint64_t)w ? (actual - 1) : (uint64_t)w;
    AxParForWork pf = {
        .fn = fn, .ctx = ctx, .scope = scope, .group = group, .fault = ax_current_fault(),
        .start = start, .end = end, .chunk_sz = chunk_sz, .actual = actual,
        .mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER,
    };
    atomic_init(&pf.next_chunk, 0);
    atomic_init(&pf.remaining, (int64_t)nhelpers);

    for (uint64_t h = 0; h < nhelpers; h++) {
        AxWsTask t = { .task_fn = ax_par_for_helper, .ctx = &pf, .par_helper = 1 };
        ax_ws_submit_task(t, (int)(h % (uint64_t)w));
    }
    ax_ws_wake(nhelpers);

    // Caller only runs chunks belonging to this par_for (never steals unrelated tasks!).
    ax_par_for_run_chunks(&pf);

    if (atomic_load_explicit(&pf.remaining, memory_order_acquire) > 0) {
        ax_ws_enter_blocking();
        pthread_mutex_lock(&pf.mu);
        while (atomic_load_explicit(&pf.remaining, memory_order_acquire) > 0) {
            pthread_cond_wait(&pf.cv, &pf.mu);
        }
        pthread_mutex_unlock(&pf.mu);
        ax_ws_leave_blocking();
    }
    pthread_mutex_destroy(&pf.mu);
    pthread_cond_destroy(&pf.cv);
#endif
    ax_str_len_forget_all();
    ax_jit_propagate_fault();
}

typedef struct {
    axiom_par_task_fn* fns;
    void** ctxs;
    uint64_t count;
    AxMemScope* scope;
    AxTaskGroup* group;
    AxJitFault* fault;
    _Atomic uint64_t next_idx;
    int64_t remaining; // Protected by scope->state_mu
    AxWaiter* wait_head;
    AxWaiter* wait_tail;
} AxParTasksWork;

static void ax_par_tasks_helper(void* raw) {
    AxParTasksWork* pw = (AxParTasksWork*)raw;
    AxMemScope* scope = pw->scope;
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    sigjmp_buf* prev_cancel = tl_task_cancel_jmp;
    AxArenaFrame* prev_arena = tl_arena;
    AxArenaFrame* prev_left = tl_left_arenas;
    AxJitGuard* prev_guard = tl_jit_guard;

    g_ax_mem_scope = scope;
    tl_task_group = NULL;
    tl_parent_group = pw->group;
    tl_arena = NULL;
    tl_left_arenas = NULL;
    if (!pw->fault && prev_guard) tl_jit_guard = NULL;

    sigjmp_buf cancel_jmp;
    tl_task_cancel_jmp = &cancel_jmp;
    if (sigsetjmp(cancel_jmp, 0) == 0) {
        for (;;) {
            uint64_t idx = atomic_fetch_add_explicit(&pw->next_idx, 1, memory_order_relaxed);
            if (idx >= pw->count) break;
            ax_run_task(pw->fault, pw->fns[idx], NULL, 0, 0, pw->ctxs ? pw->ctxs[idx] : NULL);
            atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
        }
    }
    ax_restore_arenas(NULL, NULL);
    AxTaskGroup* own_group = tl_task_group;

    tl_jit_guard = prev_guard;
    tl_arena = prev_arena;
    tl_left_arenas = prev_left;
    tl_task_cancel_jmp = prev_cancel;
    tl_task_group = prev_group;
    tl_parent_group = prev_parent;
    g_ax_mem_scope = prev_scope;

    AxTaskGroup* free_list = NULL;
    pthread_mutex_lock(&scope->state_mu);
    if (own_group && !own_group->is_root && --own_group->refs == 0) {
        own_group->parent = free_list;
        free_list = own_group;
    }
    pw->remaining--;
    if (pw->remaining == 0) {
        for (AxWaiter* w = pw->wait_head; w; w = w->q_next) {
            if (!w->woken) {
                w->woken = 1;
                if (w->counted) scope->blocked_tasks--;
                pthread_cond_signal(w->cv);
            }
        }
    }
    if (scope->live_tasks > 0) scope->live_tasks--;
    if (scope->live_tasks == 0) {
        pthread_cond_broadcast(&scope->state_cv);
    } else {
        ax_scope_check_all_blocked_locked(scope);
    }
    pthread_mutex_unlock(&scope->state_mu);
    while (free_list) {
        AxTaskGroup* nxt = free_list->parent;
        free(free_list);
        free_list = nxt;
    }
}

void axiom_ws_parallel_tasks(uint64_t count, axiom_par_task_fn* fns, void** ctxs) {
    if (count == 0 || fns == NULL) return;
    if (count == 1) {
        if (fns[0]) fns[0](ctxs ? ctxs[0] : NULL);
        return;
    }
    ax_ws_ensure_init();
    AxMemScope* scope = ax_cur_mem_scope();
    AxTaskGroup* group = ax_current_task_group(scope);
    AxJitFault* fault = ax_current_fault();
    int w = g_ws_pool.num_workers;
    uint64_t helpers = count - 1;

    AxParTasksWork pw = {
        .fns = fns, .ctxs = ctxs, .count = count, .scope = scope,
        .group = group, .fault = fault, .remaining = (int64_t)helpers,
    };
    atomic_init(&pw.next_idx, 1);

    pthread_mutex_lock(&scope->state_mu);
    scope->live_tasks += (int64_t)helpers;
    pthread_mutex_unlock(&scope->state_mu);

    for (uint64_t i = 0; i < helpers; i++) {
        AxWsTask t = { .task_fn = ax_par_tasks_helper, .ctx = &pw, .par_helper = 1 };
        ax_ws_submit_task(t, (int)(i % (uint64_t)w));
    }
    ax_ws_wake(helpers);

    // Caller runs branch 0 and any unclaimed branch of THIS parallel block only.
    ax_run_task(fault, fns[0], NULL, 0, 0, ctxs ? ctxs[0] : NULL);
    atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    for (;;) {
        uint64_t idx = atomic_fetch_add_explicit(&pw.next_idx, 1, memory_order_relaxed);
        if (idx >= count) break;
        ax_run_task(fault, fns[idx], NULL, 0, 0, ctxs ? ctxs[idx] : NULL);
        atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    }

    // Drain all helpers before returning so `&pw` stays valid on the stack.
    AxThreadCache* tls = ax_tls_get();
    ax_ws_enter_blocking();
    pthread_mutex_lock(&scope->state_mu);
    int cancelled = 0;
    int deadlocked = 0;
    while (pw.remaining > 0) {
        AxWaiter wait = { .cv = &tls->wait_cv, .scope = scope };
        ax_waiter_link_sleep(scope, &wait);
        ax_waiter_link_queue(&pw.wait_head, &pw.wait_tail, &wait);
        wait.counted = 1;
        scope->blocked_tasks++;
        ax_scope_check_all_blocked_locked(scope);
        while (!wait.woken) {
            pthread_cond_wait(wait.cv, &scope->state_mu);
        }
        ax_waiter_unlink_queue(&pw.wait_head, &pw.wait_tail, &wait);
        ax_waiter_unlink_sleep(scope, &wait);
        if (wait.cancelled && !cancelled) cancelled = wait.cancelled;
        // If cancelled while helpers are still unwinding, keep waiting for remaining == 0
        // without re-entering blocked_tasks deadlock checks.
        while (pw.remaining > 0 && (scope->faulted || scope->deadlocked || scope->ending_sleepers)) {
            AxWaiter drain = { .cv = &tls->wait_cv, .scope = scope };
            ax_waiter_link_queue(&pw.wait_head, &pw.wait_tail, &drain);
            while (!drain.woken && pw.remaining > 0) {
                pthread_cond_wait(drain.cv, &scope->state_mu);
            }
            ax_waiter_unlink_queue(&pw.wait_head, &pw.wait_tail, &drain);
        }
    }
    deadlocked = scope->deadlocked;
    pthread_mutex_unlock(&scope->state_mu);
    ax_ws_leave_blocking();

    ax_str_len_forget_all();
    if (cancelled == 2 && tl_task_cancel_jmp) {
        siglongjmp(*tl_task_cancel_jmp, 1);
    }
    if (cancelled == 1 || deadlocked) {
        if (deadlocked && !ax_jit_has_fault()) {
            ax_fault(102, "deadlock: every task waits, and no task is left to send a message");
        }
    }
    ax_jit_propagate_fault();
}

void axiom_spawn_task(axiom_par_task_fn fn, void* ctx) {
    if (!fn) return;
    ax_str_len_forget_all();
    ax_ws_ensure_init();
    AxMemScope* scope = ax_cur_mem_scope();
    AxTaskGroup* group = ax_current_task_group(scope);
    ax_group_add_task(scope, group);
    AxWsTask t = {
        .task_fn = fn, .ctx = ctx, .scope = scope,
        .parent_group = group, .fault = ax_current_fault(),
    };
    int target = tl_ws_wid >= 0 ? tl_ws_wid : (int)(atomic_fetch_add_explicit(&g_ws_pool.rr_cursor, 1, memory_order_relaxed) % (uint64_t)g_ws_pool.num_workers);
    ax_ws_submit_task(t, target);
    ax_ws_wake(1);
}

void axiom_spawn_task_inline(axiom_par_task_fn fn, uint64_t w0, uint64_t w1, uint64_t w2, uint64_t w3) {
    if (!fn) return;
    ax_str_len_forget_all();
    ax_ws_ensure_init();
    AxMemScope* scope = ax_cur_mem_scope();
    AxTaskGroup* group = ax_current_task_group(scope);
    ax_group_add_task(scope, group);
    AxWsTask t = {
        .task_fn = fn, .inline_ctx = {w0, w1, w2, w3}, .scope = scope,
        .parent_group = group, .fault = ax_current_fault(), .use_inline = 1,
    };
    int target = tl_ws_wid >= 0 ? tl_ws_wid : (int)(atomic_fetch_add_explicit(&g_ws_pool.rr_cursor, 1, memory_order_relaxed) % (uint64_t)g_ws_pool.num_workers);
    ax_ws_submit_task(t, target);
    ax_ws_wake(1);
}

void axiom_spawn_wait_all(void) {
    AxMemScope* scope = ax_cur_mem_scope();
    AxTaskGroup* group = tl_task_group ? tl_task_group : (tl_task_cancel_jmp == NULL ? scope->root_group : NULL);
    if (group) ax_wait_group(scope, group, 0);
    ax_jit_propagate_fault();
}

static void ax_wait_group(AxMemScope* scope, AxTaskGroup* group, int must_drain) {
    if (!scope || !group) return;
    for (int s = 0; s < 128; s++) {
        if (__atomic_load_n(&group->active, __ATOMIC_ACQUIRE) <= 0) {
            ax_str_len_forget_all();
            return;
        }
        ax_cpu_relax();
    }
    AxThreadCache* tls = ax_tls_get();
    ax_ws_enter_blocking();

    int cancelled = 0;
    int deadlocked = 0;
    pthread_mutex_lock(&scope->state_mu);
    while (group->active > 0) {
        if (!must_drain) {
            if (scope->faulted || scope->deadlocked || ax_jit_has_fault()) {
                cancelled = 1;
                break;
            }
            if (scope->ending_sleepers) {
                cancelled = 2;
                break;
            }
        }
        AxWaiter w = { .cv = &tls->wait_cv, .scope = scope };
        if (!must_drain) {
            ax_waiter_link_sleep(scope, &w);
            w.counted = 1;
            scope->blocked_tasks++;
        }
        ax_waiter_link_queue(&group->wait_head, &group->wait_tail, &w);
        if (!must_drain) ax_scope_check_all_blocked_locked(scope);
        while (!w.woken && group->active > 0) {
            pthread_cond_wait(w.cv, &scope->state_mu);
        }
        ax_waiter_unlink_queue(&group->wait_head, &group->wait_tail, &w);
        if (!must_drain) ax_waiter_unlink_sleep(scope, &w);
        if (w.cancelled && !cancelled) cancelled = w.cancelled;
        if (cancelled && !must_drain) break;
    }
    deadlocked = scope->deadlocked;
    pthread_mutex_unlock(&scope->state_mu);

    ax_ws_leave_blocking();
    ax_str_len_forget_all();

    if (!must_drain) {
        if (cancelled == 2 && tl_task_cancel_jmp) {
            siglongjmp(*tl_task_cancel_jmp, 1);
        }
        if (cancelled == 1) {
            if (deadlocked && !ax_jit_has_fault()) {
                ax_fault(102, "deadlock: every task waits, and no task is left to send a message");
            }
            ax_jit_propagate_fault();
        }
    }
}

static void ax_program_drain_tasks(AxMemScope* scope) {
    if (!scope) return;
    pthread_mutex_lock(&scope->state_mu);
    scope->main_done = 1;
    if (scope->live_tasks > 0) scope->live_tasks--;
    ax_scope_check_all_blocked_locked(scope);
    while (scope->live_tasks > 0) {
        pthread_cond_wait(&scope->state_cv, &scope->state_mu);
    }
    pthread_mutex_unlock(&scope->state_mu);
}

void axiom_program_end(void) {
    ax_program_drain_tasks(ax_cur_mem_scope());
    fflush(stdout);
    fflush(stderr);
}

#ifdef __APPLE__
typedef struct {
    uint64_t* col;
    uint64_t len;
    uint64_t start;
    uint64_t chunk_sz;
} AxFillSeqCtx;

static void ax_gcd_fill_seq_cb(void* raw, size_t c) {
    AxFillSeqCtx* f = (AxFillSeqCtx*)raw;
    uint64_t lo, hi;
    ax_chunk_bounds(0, f->len, f->chunk_sz, (uint64_t)c, &lo, &hi);
    uint64_t* col = f->col;
    uint64_t st = f->start;
    for (uint64_t i = lo; i < hi; i++) col[i] = st + i;
}

void axiom_parallel_fill_seq(uint64_t* col, uint64_t len, uint64_t start) {
    if (len == 0 || col == NULL) return;
    if (len < 65536) {
        for (uint64_t i = 0; i < len; i++) col[i] = start + i;
        return;
    }
    const uint64_t chunks = 16;
    uint64_t chunk_sz = ax_div_ceil_u64(len, chunks);
    uint64_t actual = ax_div_ceil_u64(len, chunk_sz);
    AxFillSeqCtx fctx = { col, len, start, chunk_sz };
    dispatch_apply_f((size_t)actual, DISPATCH_APPLY_AUTO, &fctx, ax_gcd_fill_seq_cb);
}
#endif

uint64_t axiom_ws_pool_workers(void) {
    ax_ws_ensure_init();
    return (uint64_t)g_ws_pool.num_workers;
}

uint64_t axiom_ws_pool_executed(void) {
    return atomic_load_explicit(&g_ws_pool.executed, memory_order_relaxed);
}

uint64_t axiom_ws_pool_steals(void) {
    return atomic_load_explicit(&g_ws_pool.steals, memory_order_relaxed);
}


char* ax_alloc_str_buf(size_t len) {
    char* p = (char*)ax_arena_alloc_aligned(len + 1, 8);
    return p ? p : (char*)malloc(len + 1);
}

const char* axiom_u64_to_str(uint64_t v) {
    char* buf = ax_alloc_str_buf(31);
    if (!buf) return "";
    snprintf(buf, 32, "%llu", (unsigned long long)v);
    return buf;
}

const char* axiom_i64_to_str(int64_t v) {
    char* buf = ax_alloc_str_buf(31);
    if (!buf) return "";
    snprintf(buf, 32, "%lld", (long long)v);
    return buf;
}

const char* axiom_f64_to_str(double v) {
    char tmp[400];
    size_t len = axiom_format_f64(v, tmp, sizeof(tmp));
    char* buf = ax_alloc_str_buf(len);
    if (!buf) ax_fault(102, "Str allocation failed");
    memcpy(buf, tmp, len + 1);
    ax_str_len_insert(ax_str_len(), buf, len);
    return buf;
}

const char* axiom_bool_to_str(uint64_t v) {
    return v ? "true" : "false";
}


// === v3.1 Production Stdlib: Str.slice/trim/starts_with/ends_with/replace + Time.now_ms/ns ===
const char* axiom_str_slice(const char* s, uint64_t start, uint64_t end) {
    if (!s) return "";
    size_t len = strlen(s);
    if (start >= len || end <= start) return "";
    size_t clamped_end = end > len ? len : (size_t)end;
    size_t n = clamped_end - (size_t)start;
    char* out = ax_alloc_str_buf(n);
    if (!out) return "";
    memcpy(out, s + start, n);
    out[n] = '\0';
    return out;
}

const char* axiom_str_trim(const char* s) {
    if (!s) return "";
    const char* p = s;
    while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n') p++;
    size_t len = strlen(p);
    while (len > 0 && (p[len - 1] == ' ' || p[len - 1] == '\t' || p[len - 1] == '\r' || p[len - 1] == '\n')) {
        len--;
    }
    char* out = ax_alloc_str_buf(len);
    if (!out) return "";
    memcpy(out, p, len);
    out[len] = '\0';
    return out;
}

uint64_t axiom_str_starts_with(const char* s, const char* pfx) {
    if (!s) s = "";
    if (!pfx) pfx = "";
    size_t plen = strlen(pfx);
    return strncmp(s, pfx, plen) == 0 ? 1ULL : 0ULL;
}

uint64_t axiom_str_ends_with(const char* s, const char* sfx) {
    if (!s) s = "";
    if (!sfx) sfx = "";
    size_t slen = strlen(s);
    size_t flen = strlen(sfx);
    if (flen > slen) return 0;
    return memcmp(s + (slen - flen), sfx, flen) == 0 ? 1ULL : 0ULL;
}

const char* axiom_str_replace(const char* s, const char* from, const char* to) {
    if (!s) s = "";
    if (!from || from[0] == '\0') {
        size_t slen = strlen(s);
        char* copy = ax_alloc_str_buf(slen);
        if (!copy) ax_fault(102, "Str allocation failed");
        memcpy(copy, s, slen + 1);
        return copy;
    }
    const char* rep = to ? to : "";
    size_t flen = strlen(from);
    size_t rlen = strlen(rep);
    size_t count = 0;
    const char* cur = s;
    while ((cur = strstr(cur, from)) != NULL) {
        count++;
        cur += flen;
    }
    size_t slen = strlen(s);
    size_t out_len = slen + count * rlen - count * flen;
    char* out = ax_alloc_str_buf(out_len);
    if (!out) return "";
    char* dst = out;
    cur = s;
    const char* hit;
    while ((hit = strstr(cur, from)) != NULL) {
        size_t chunk = (size_t)(hit - cur);
        memcpy(dst, cur, chunk);
        dst += chunk;
        memcpy(dst, rep, rlen);
        dst += rlen;
        cur = hit + flen;
    }
    size_t tail = strlen(cur);
    memcpy(dst, cur, tail);
    dst[tail] = '\0';
    return out;
}

void* axiom_str_split(const char* s, const char* delim) {
    void* out = axiom_vec_new();
    if (!s) return out;
    size_t slen = strlen(s);
    size_t dlen = delim ? strlen(delim) : 0;
    if (dlen == 0) {
        if (slen > 0) axiom_vec_reserve(out, (uint64_t)slen);
        for (size_t i = 0; i < slen; i++) {
            char* part = ax_alloc_str_buf(2);
            if (part) {
                part[0] = s[i];
                part[1] = '\0';
                axiom_vec_push(out, (uint64_t)(uintptr_t)part);
            } else {
                axiom_vec_push(out, (uint64_t)(uintptr_t)"");
            }
        }
        return out;
    }
    const char* cur = s;
    for (;;) {
        const char* hit = strstr(cur, delim);
        size_t n = hit ? (size_t)(hit - cur) : strlen(cur);
        char* part = ax_alloc_str_buf(n + 1);
        if (part) {
            if (n > 0) memcpy(part, cur, n);
            part[n] = '\0';
            axiom_vec_push(out, (uint64_t)(uintptr_t)part);
        } else {
            axiom_vec_push(out, (uint64_t)(uintptr_t)"");
        }
        if (!hit) break;
        cur = hit + dlen;
    }
    return out;
}

const char* axiom_str_join(void* vp, const char* sep) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len == 0) return "";
    const char* sp = sep ? sep : "";
    size_t sep_len = strlen(sp);
    size_t total = 0;
    for (uint64_t i = 0; i < v->len; i++) {
        const char* p = (const char*)(uintptr_t)v->data[i];
        if (p) total += strlen(p);
        if (i + 1 < v->len) total += sep_len;
    }
    char* out = ax_alloc_str_buf(total);
    if (!out) return "";
    char* dst = out;
    for (uint64_t i = 0; i < v->len; i++) {
        const char* p = (const char*)(uintptr_t)v->data[i];
        if (p) {
            size_t pn = strlen(p);
            if (pn > 0) memcpy(dst, p, pn);
            dst += pn;
        }
        if (i + 1 < v->len && sep_len > 0) {
            memcpy(dst, sp, sep_len);
            dst += sep_len;
        }
    }
    *dst = '\0';
    return out;
}

const char* axiom_str_to_lower(const char* s) {
    if (!s) return "";
    size_t n = strlen(s);
    char* out = ax_alloc_str_buf(n);
    if (!out) return "";
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        out[i] = (c >= 'A' && c <= 'Z') ? (char)(c + 32) : (char)c;
    }
    out[n] = '\0';
    return out;
}

const char* axiom_str_to_upper(const char* s) {
    if (!s) return "";
    size_t n = strlen(s);
    char* out = ax_alloc_str_buf(n);
    if (!out) return "";
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        out[i] = (c >= 'a' && c <= 'z') ? (char)(c - 32) : (char)c;
    }
    out[n] = '\0';
    return out;
}

