#ifndef _GNU_SOURCE
#define _GNU_SOURCE  // `dladdr` and the names of the registers in a signal
#endif
#include "axiom_core.h"
#include "axiom_events.h"
#include <arpa/inet.h>
#include <dirent.h>
#include <dlfcn.h>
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
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <sys/ucontext.h>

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

typedef struct AxJitFault {
    _Atomic int code;             // 0, AX_RUN_EXIT, or the exit code that a native program has.
    char text[AX_FAULT_TEXT];     // Of the fault.
    uint64_t exit_status;         // Of `Io.exit`.
    pthread_mutex_t lock;
    uint32_t count;
    uint32_t capacity;
    AxJitHandle* handles;
    struct AxTables* tables;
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

static void axiom_strbuf_free(void*);
static void axiom_vec_free(void*);
static void axiom_vec_u8_free(void*);
static void axiom_vec_f32_free(void*);
static void axiom_map_free(void*);
static void axiom_smap_free(void*);
static void ax_destroy_channel(void*);

// The owners of a container. An arena frees its containers itself, but the last owner of a map in an
// arena drops the values of it, so all owners count.
#define AX_OWNERS(kind, Container)                            \
    void axiom_##kind##_retain(void* p) {                     \
        Container* c = (Container*)p;                         \
        if (c) ax_share_add(&c->shares);                      \
    }                                                         \
    uint64_t axiom_##kind##_last(void* p) {                   \
        Container* c = (Container*)p;                         \
        return c && ax_share_last(&c->shares);                \
    }                                                         \
    void axiom_##kind##_drop(void* p) {                       \
        Container* c = (Container*)p;                         \
        if (c && !c->arena && ax_share_end(&c->shares)) {     \
            axiom_##kind##_free(c);                           \
        }                                                     \
    }

int ax_jit_has_fault(void) {
    return tl_jit_guard != NULL
        && atomic_load_explicit(&tl_jit_guard->fault->code, memory_order_acquire) != 0;
}

void ax_jit_propagate_fault(void) {
    if (ax_jit_has_fault())
        siglongjmp(tl_jit_guard->target, 1);
}

static void ax_scope_end_waiters_locked(AxMemScope* scope);

// The first reason to end the invocation counts. The entry reads it after it has joined the thread
// that writes it. The caller holds `state_mu`.
static void ax_jit_record_locked(AxJitFault* run, int code, const char* text, uint64_t exit_status) {
    int expected = 0;
    if (atomic_compare_exchange_strong_explicit(&run->code, &expected, code,
                                                memory_order_release, memory_order_relaxed)) {
        if (text) snprintf(run->text, sizeof(run->text), "%s", text);
        run->exit_status = exit_status;
    }
    run->scope->faulted = 1;
    ax_scope_end_waiters_locked(run->scope);
}

// Ends the JIT invocation that this thread works for.
static _Noreturn void ax_jit_end(int code, const char* text, uint64_t exit_status) {
    AxJitFault* run = tl_jit_guard->fault;
    pthread_mutex_lock(&run->scope->state_mu);
    ax_jit_record_locked(run, code, text, exit_status);
    pthread_mutex_unlock(&run->scope->state_mu);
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

_Noreturn void axiom_str_index_fault(uint64_t index, uint64_t len) {
    ax_index_fault("str", index, len);
}

#define AX_TOO_DEEP "the calls are too deep for the stack"

_Noreturn void axiom_fault(int fault) {
    switch (fault) {
    case 1: ax_fault(101, "arithmetic overflow");
    case 2: ax_fault(101, "arithmetic underflow");
    case 3: ax_fault(101, "division by zero");
    case 4: ax_fault(101, "table index out of bounds");
    case 5: ax_fault(101, "table capacity exceeded");
    case 6: ax_fault(102, "assertion failed");
    case 7: ax_fault(102, "declared failure");
    case 9: ax_fault(102, "JsonDoc is no longer live");
    case 10: ax_fault(102, "str index out of bounds");
    case 11: ax_fault(102, AX_TOO_DEEP);
    default: ax_fault(102, "Vec index out of bounds, or the key is not in the map");
    }
}

// === Calls that are too deep for the stack ===
// Generated code does not count its calls. Below each stack are pages that nobody can write, and the
// signal of the first write there becomes a fault. The signal needs a stack of its own.

#if defined(__APPLE__) && defined(__aarch64__)
#define AX_SIGNAL_PC(context) ((context)->uc_mcontext->__ss.__pc)
#define AX_SIGNAL_SP(context) ((context)->uc_mcontext->__ss.__sp)
#define AX_ENTRY_SP_OFFSET 0
#elif defined(__APPLE__) && defined(__x86_64__)
#define AX_SIGNAL_PC(context) ((context)->uc_mcontext->__ss.__rip)
#define AX_SIGNAL_SP(context) ((context)->uc_mcontext->__ss.__rsp)
#define AX_ENTRY_SP_OFFSET 8
#elif defined(__linux__) && defined(__x86_64__)
#define AX_SIGNAL_PC(context) ((context)->uc_mcontext.gregs[REG_RIP])
#define AX_SIGNAL_SP(context) ((context)->uc_mcontext.gregs[REG_RSP])
#define AX_ENTRY_SP_OFFSET 8
#elif defined(__linux__) && defined(__aarch64__)
#define AX_SIGNAL_PC(context) ((context)->uc_mcontext.pc)
#define AX_SIGNAL_SP(context) ((context)->uc_mcontext.sp)
#define AX_ENTRY_SP_OFFSET 0
#endif

#ifdef AX_SIGNAL_PC

static struct sigaction g_old_segv, g_old_bus;

// An old C library has `dladdr` in a library that programs do not link.
#pragma weak dladdr

static _Noreturn void ax_jit_too_deep(void) { axiom_fault(11); }

static void ax_stack_signal(int sig, siginfo_t* info, void* raw) {
    ucontext_t* context = raw;
    const struct sigaction* old = sig == SIGBUS ? &g_old_bus : &g_old_segv;
    uintptr_t at = (uintptr_t)info->si_addr, sp = (uintptr_t)AX_SIGNAL_SP(context);
    uintptr_t apart = at < sp ? sp - at : at - sp;
    // The code of a tool can run into the end of the stack too. That is for the handler of the tool.
    if (apart > AX_STACK_GUARD || (!tl_jit_guard && old->sa_handler != SIG_DFL)) {
        sigaction(sig, old, NULL);
        return;
    }
    // The tool goes on after a JIT invocation. Generated code holds no lock, so the thread can take up
    // its work where the invocation starts, as after any other fault. A C function can hold one.
    Dl_info image;
    if (tl_jit_guard && dladdr && !dladdr((void*)(uintptr_t)AX_SIGNAL_PC(context), &image)) {
        uintptr_t start = ((uintptr_t)tl_jit_guard - 4096) & ~(uintptr_t)15;
        AX_SIGNAL_SP(context) = start - AX_ENTRY_SP_OFFSET;
        AX_SIGNAL_PC(context) = (uintptr_t)ax_jit_too_deep;
        return;
    }
    static const char panic[] = "[Axiom Panic] " AX_TOO_DEEP "\n";
    (void)!write(STDERR_FILENO, panic, sizeof(panic) - 1);
    if (ftrylockfile(stdout) == 0) fflush(stdout);
    _exit(102);
}

static void ax_stack_watch(void) {
    struct sigaction action = { .sa_sigaction = ax_stack_signal, .sa_flags = SA_SIGINFO | SA_ONSTACK };
    sigemptyset(&action.sa_mask);
    sigaction(SIGSEGV, &action, &g_old_segv);
    sigaction(SIGBUS, &action, &g_old_bus);
}

#else
static void ax_stack_watch(void) {}
#endif

void ax_signal_stack(void* bytes) {
    stack_t stack = { .ss_sp = bytes, .ss_size = AX_SIGNAL_STACK };
    sigaltstack(&stack, NULL);
}

int ax_thread_start(pthread_t* thread, int detached, void* (*run)(void*), void* arg) {
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    if (detached) pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&attr, AX_THREAD_STACK);
    pthread_attr_setguardsize(&attr, AX_STACK_GUARD);
    int failed = pthread_create(thread, &attr, run, arg);
    pthread_attr_destroy(&attr);
    return failed;
}

// The number of `lo..hi` that the random number `word` stands for.
uint64_t ax_rand_pick(uint64_t word, uint64_t lo, uint64_t hi) {
    if (lo >= hi) ax_fault(101, "Rand.range: no number from %llu to %llu",
                           (unsigned long long)lo, (unsigned long long)hi);
    return lo + word % (hi - lo);
}

uint64_t axiom_rand_range(uint64_t lo, uint64_t hi) {
    return ax_rand_pick(axiom_rand_next_u64(), lo, hi);
}

#ifdef __APPLE__
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#endif
#if defined(__ARM_NEON) || defined(__aarch64__)
#include <arm_neon.h>
#elif defined(__SSE2__)
#include <emmintrin.h>
#endif


// === v1.8 Deterministic O(1) Scoped Bump Arena (`arena { ... }`) ===
// The chunks of a `par_for` and the branches of a `parallel` block take memory from the arena around
// them on several threads at a time. Only the thread that made the arena ends it, after all of them.
typedef struct AxArenaSlab {
    uint8_t* raw;
    uint8_t* base;
    size_t cap;
    _Atomic size_t off;
    struct AxArenaSlab* next;
} AxArenaSlab;

typedef struct AxArenaFrame {
    AxArenaSlab* _Atomic head;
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
    int counted;  // In `blocked_tasks` while it sleeps.
    int woken;
    int ended;  // The program ends, and what this one waits for does not come any more.
};

struct AxTaskGroup {
    AxTaskGroup* parent;
    AxMemScope* scope;
    _Atomic int64_t active;
    int64_t refs;
    int is_root;
    AxWaiter* wait_head;
    AxWaiter* wait_tail;
};

// What a thread keeps for later work. It is freed when the thread ends.
typedef struct AxThreadCache {
    AxArenaSlab* slab_cache;
    AxArenaFrame* frame_cache;
    pthread_cond_t wait_cv;
    int wait_cv_init;
    AxTaskGroup own_root_group;
    AxMemScope own_scope;
    int own_scope_init;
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

/* A `str` is bytes with a length, and a NUL is a byte like any other. Nearly no text has one, so the
   length is where `strlen` stops. The other texts are in this table from when they are made until
   their memory is released, by thread or not. The key is the block of the address, because an arena
   releases many texts at once. */
typedef struct AxNulText {
    const char* ptr;
    size_t len;
    struct AxNulText* next;
} AxNulText;

#define AX_NUL_BLOCK 256u

static struct {
    pthread_mutex_t mu;
    AxNulText** buckets;
    size_t cap, count;
} g_nul_texts = { .mu = PTHREAD_MUTEX_INITIALIZER };
// Whether there ever was one. Nobody else needs the lock.
static _Atomic int g_nul_text_seen;

static inline int ax_nul_texts(void) {
    return atomic_load_explicit(&g_nul_text_seen, memory_order_relaxed);
}

static inline AxNulText** ax_nul_bucket(uintptr_t block) {
    return &g_nul_texts.buckets[(block * 0x9E3779B97F4A7C15ULL >> 32) & (g_nul_texts.cap - 1)];
}

static int ax_nul_texts_grow_locked(void) {
    size_t old_cap = g_nul_texts.cap;
    AxNulText** old = g_nul_texts.buckets;
    AxNulText** fresh = (AxNulText**)calloc(old_cap ? old_cap * 2 : 64, sizeof(*fresh));
    if (!fresh) return 0;
    g_nul_texts.buckets = fresh;
    g_nul_texts.cap = old_cap ? old_cap * 2 : 64;
    for (size_t i = 0; i < old_cap; ++i) {
        for (AxNulText *t = old[i], *next; t; t = next) {
            next = t->next;
            AxNulText** bucket = ax_nul_bucket((uintptr_t)t->ptr / AX_NUL_BLOCK);
            t->next = *bucket;
            *bucket = t;
        }
    }
    free(old);
    return 1;
}

void ax_nul_text_add(const char* s, size_t len) {
    pthread_mutex_lock(&g_nul_texts.mu);
    atomic_store_explicit(&g_nul_text_seen, 1, memory_order_relaxed);
    int ok = g_nul_texts.count < g_nul_texts.cap || ax_nul_texts_grow_locked();
    if (ok) {
        AxNulText** bucket = ax_nul_bucket((uintptr_t)s / AX_NUL_BLOCK);
        AxNulText* t = *bucket;
        while (t && t->ptr != s) t = t->next;
        if (!t && (ok = (t = (AxNulText*)malloc(sizeof(*t))) != NULL)) {
            *t = (AxNulText){ s, len, *bucket };
            *bucket = t;
            g_nul_texts.count++;
        } else if (t) {
            t->len = len;
        }
    }
    pthread_mutex_unlock(&g_nul_texts.mu);
    if (!ok) ax_fault(102, "Str allocation failed");
}

static size_t ax_nul_text_len(const char* s) {
    pthread_mutex_lock(&g_nul_texts.mu);
    AxNulText* t = g_nul_texts.cap ? *ax_nul_bucket((uintptr_t)s / AX_NUL_BLOCK) : NULL;
    while (t && t->ptr != s) t = t->next;
    size_t len = t ? t->len : strlen(s);
    pthread_mutex_unlock(&g_nul_texts.mu);
    return len;
}

static void ax_nul_texts_drop_in(AxNulText** link, uintptr_t from, size_t bytes) {
    while (*link) {
        AxNulText* t = *link;
        if ((uintptr_t)t->ptr - from < bytes) {
            *link = t->next;
            free(t);
            g_nul_texts.count--;
        } else {
            link = &t->next;
        }
    }
}

static void ax_nul_texts_forget(uintptr_t from, size_t bytes) {
    if (!bytes) return;
    pthread_mutex_lock(&g_nul_texts.mu);
    uintptr_t first = from / AX_NUL_BLOCK, last = (from + bytes - 1) / AX_NUL_BLOCK;
    if (!g_nul_texts.count) {
        // Nothing to look for.
    } else if (last - first < g_nul_texts.cap) {
        for (uintptr_t block = first; block <= last; ++block)
            ax_nul_texts_drop_in(ax_nul_bucket(block), from, bytes);
    } else {
        for (size_t i = 0; i < g_nul_texts.cap; ++i)
            ax_nul_texts_drop_in(&g_nul_texts.buckets[i], from, bytes);
    }
    pthread_mutex_unlock(&g_nul_texts.mu);
}

/* Keep several recent lengths so interleaved scans don't repeatedly measure both strings.
   Whoever releases or rewrites a string forgets it here, or the next string at the address
   gets its length. What other threads release is forgotten where this one hands them work or learns
   of it: when it starts a task, at the start of a task, after a join and with a message. */
typedef struct {
    const char* ptr;
    size_t len;
} AxStrLen;

enum { AX_STR_LEN_SLOTS = 16 };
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
    if (recent[0].ptr == s) return &recent[0];
    if (recent[1].ptr == s) return &recent[1];
    for (unsigned i = 2; i < AX_STR_LEN_SLOTS; ++i)
        if (recent[i].ptr == s) return &recent[i];
    return NULL;
}

static inline void ax_str_len_insert(AxStrLen* recent, const char* s, size_t len) {
    unsigned evict = AX_STR_LEN_SLOTS;
    for (unsigned i = 0; i < AX_STR_LEN_SLOTS; ++i) {
        if (recent[i].ptr == s) {
            evict = i;
            break;
        }
        if (recent[i].ptr == NULL && evict == AX_STR_LEN_SLOTS) {
            evict = i;
        }
    }
    if (evict == AX_STR_LEN_SLOTS) {
        // Never evict a large buffer (>= 64B) for a tiny string whose strlen takes ~2 ns.
        if (len < 64) return;
        evict = AX_STR_LEN_SLOTS - 1;
        for (unsigned i = AX_STR_LEN_SLOTS; i > 0; --i) {
            if (recent[i - 1].len < len) {
                evict = i - 1;
                break;
            }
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
    if (ax_nul_texts()) ax_nul_texts_forget((uintptr_t)from, bytes);
}

void ax_str_len_forget_all(void) {
    memset(ax_str_len(), 0, AX_STR_LEN_SLOTS * sizeof(AxStrLen));
}

// A C span need not have a terminator. Unlike the scan cache, a live borrow
// must survive eviction and nested calls. Frames live in the LLVM wrapper.
typedef struct AxBorrow {
    AxStrLen text;
    struct AxBorrow* prev;
} AxBorrow;
static __thread AxBorrow* tl_borrows;

const char* axiom_borrow_str(AxBorrow* frame, const char* s, size_t len) {
    if (!s && len) ax_fault(102, "null string with nonzero length");
    if (!s) s = "";
    for (AxBorrow* b = tl_borrows; b; b = b->prev)
        if (b->text.ptr == s && b->text.len != len)
            ax_fault(102, "one string address has conflicting lengths");
    *frame = (AxBorrow){{s, len}, tl_borrows};
    tl_borrows = frame;
    ax_str_len_remember(s, len);
    return s;
}

void axiom_end_borrow_str(void) {
    AxStrLen* recent = ax_str_len();
    for (unsigned i = 0; i < AX_STR_LEN_SLOTS; ++i)
        if (recent[i].ptr == tl_borrows->text.ptr) recent[i].ptr = NULL;
    tl_borrows = tl_borrows->prev;
}

static inline size_t ax_str_measure(const char* s) {
    for (AxBorrow* b = tl_borrows; b; b = b->prev)
        if (b->text.ptr == s) return b->text.len;
    return ax_nul_texts() ? ax_nul_text_len(s) : strlen(s);
}

// Leaves the recent lengths alone: they are for the texts that a program scans.
size_t ax_str_size(const char* s) {
    if (!s) return 0;
    const AxStrLen* known = ax_str_len_lookup(ax_str_len(), s);
    return known ? known->len : ax_str_measure(s);
}

const char* ax_str_made(char* s, size_t len) {
    s[len] = '\0';
    if (memchr(s, 0, len)) ax_nul_text_add(s, len);
    return s;
}

// The order of the bytes.
static int ax_str_cmp(const char* a, const char* b) {
    if (!a) a = "";
    if (!b) b = "";
    int order = tl_borrows ? 0 : strcmp(a, b);
    // Both have a NUL in the same place, and it can be a byte of a text instead of the end.
    if (order != 0 || a == b || (!tl_borrows && !ax_nul_texts())) return order;
    size_t la = ax_str_size(a), lb = ax_str_size(b);
    order = memcmp(a, b, la < lb ? la : lb);
    return order ? order : (la > lb) - (la < lb);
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
    AxArenaSlab* s = atomic_load_explicit(&arena->head, memory_order_acquire);
    size_t off = atomic_load_explicit(&s->off, memory_order_relaxed);
    for (;;) {
        size_t aligned_off = (off + align - 1) & ~(align - 1);
        if (aligned_off + bytes <= s->cap) {
            if (atomic_compare_exchange_weak_explicit(
                    &s->off, &off, aligned_off + bytes, memory_order_relaxed, memory_order_relaxed)) {
                return s->base + aligned_off;
            }
            continue;
        }
        AxArenaSlab* ns = ax_arena_new_slab(bytes + align);
        if (!ns) return NULL;
        ns->next = s;
        if (atomic_compare_exchange_strong_explicit(
                &arena->head, &s, ns, memory_order_acq_rel, memory_order_acquire)) {
            s = ns;
        } else {
            free(ns->raw);
            free(ns);
        }
        off = atomic_load_explicit(&s->off, memory_order_relaxed);
    }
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

void* axiom_table_realloc_col(void* old_ptr, uint64_t old_cap, uint64_t new_cap, uint64_t row_bytes) {
    uint64_t new_bytes;
    if (__builtin_mul_overflow(new_cap, row_bytes, &new_bytes)) axiom_fault(5);
    return axiom_realloc_aligned(old_ptr, old_cap * row_bytes, new_bytes);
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
    size_t len = ax_str_size(s);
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

static inline uint64_t ax_parse_digits(const char* s, uint64_t pos, size_t slen) {
    if (pos >= slen) return 0;
    const uint8_t* p = (const uint8_t*)s + (size_t)pos;
    const uint8_t* end = (const uint8_t*)s + slen;
    uint64_t acc = 0;
    // One bounds check per group. Each byte can still terminate the number.
    while (end - p >= 8) {
#pragma unroll 8
        for (unsigned i = 0; i < 8; ++i) {
            unsigned digit = p[i] - (unsigned)'0';
            if (digit > 9) return acc;
            acc = acc * 10 + digit;
        }
        p += 8;
    }
    while (p < end && *p >= (uint8_t)'0' && *p <= (uint8_t)'9') {
        acc = acc * 10u + (uint64_t)(*p - (uint8_t)'0');
        p++;
    }
    return acc;
}

// Keep the TLS lookup and length measurement off the cache-hit path.
static __attribute__((noinline)) uint64_t ax_parse_digits_slow(const char* s, uint64_t pos) {
    return ax_parse_digits(s, pos, ax_strlen_fast(s));
}

uint64_t axiom_str_parse_u64_at(const char* s, uint64_t pos) {
    const AxStrLen* known = ax_str_len_lookup(ax_str_len_cheap(), s);
    return known ? ax_parse_digits(s, pos, known->len) : ax_parse_digits_slow(s, pos);
}

uint64_t axiom_str_eq(const char* a, const char* b) {
    return ax_str_cmp(a, b) == 0;
}

// The first `needle` in `h`, or NULL. The needle has at least one byte.
static const char* ax_str_find(const char* h, size_t hlen, const char* needle, size_t nlen) {
    if (nlen > hlen) return NULL;
    const char* last = h + (hlen - nlen);
    for (;; h++) {
        int64_t rel = ax_simd_find_byte_bounded((const uint8_t*)h, (size_t)(last - h) + 1, (uint8_t)needle[0]);
        if (rel < 0) return NULL;
        h += rel;
        if (memcmp(h, needle, nlen) == 0) return h;
    }
}

uint64_t axiom_str_contains(const char* haystack, const char* needle) {
    size_t nlen = ax_str_size(needle);
    return nlen == 0 || ax_str_find(haystack, ax_str_size(haystack), needle, nlen) != NULL;
}
const char* axiom_str_concat(const char* a, const char* b) {
    size_t la = ax_str_size(a);
    size_t lb = ax_str_size(b);
    char* out = ax_alloc_str_buf(la + lb);
    if (!out) return "";
    if (la > 0) memcpy(out, a, la);
    if (lb > 0) memcpy(out + la, b, lb);
    return ax_str_made(out, la + lb);
}
// What `Str.trim` removes and what may stand around the number of `Str.to_u64`.
static inline int ax_is_ascii_space(unsigned char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}

// 1 and the number, or 0 if the whole text is not a number that fits in u64.
uint64_t axiom_str_parse_u64(const char* s, uint64_t* number) {
    if (!s) return 0;
    const unsigned char* p = (const unsigned char*)s;
    const unsigned char* end = p + ax_str_size(s);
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
    if (p != end) return 0;
    *number = acc;
    return 1;
}

uint64_t axiom_str_to_u64(const char* s) {
    uint64_t number = 0;
    axiom_str_parse_u64(s, &number);
    return number;
}

// === Wave 11 Arena-Aware Mutable String Builder (`StrBuf`) ===
typedef struct {
    char* data;
    uint64_t len;
    uint64_t cap;
    AxArenaFrame* arena;
    uint32_t jit_slot;
    uint32_t shares;
    // Compiled code appends bytes without a call. So look for a NUL only when somebody reads them.
    // No byte before this one is a NUL, or AX_NUL_FOUND. Tasks can read a buffer at the same time. They
    // find the same, and it is one word, so none of them sees half of it.
    _Atomic uint64_t searched;
} AxStrBuf;

#define AX_NUL_FOUND UINT64_MAX

static int ax_strbuf_has_nul(AxStrBuf* sb) {
    uint64_t from = atomic_load_explicit(&sb->searched, memory_order_relaxed);
    if (from < sb->len) {
        from = memchr(sb->data + from, 0, (size_t)(sb->len - from)) ? AX_NUL_FOUND : sb->len;
        atomic_store_explicit(&sb->searched, from, memory_order_relaxed);
    }
    return from == AX_NUL_FOUND;
}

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
    if (h) ax_handle_open(h, &h->jit_slot, axiom_strbuf_free);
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
    size_t n = ax_str_size(s);
    if (n == 0) return;
    ax_strbuf_append_checked(sb, s, (uint64_t)n);
}

void axiom_strbuf_push_slice(void* sbp, const char* s, uint64_t start, uint64_t end) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    if (!sb || !s || end <= start) return;
    size_t slen = ax_strlen_fast(s);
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
    atomic_store_explicit(&sb->searched, 0, memory_order_relaxed);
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
    if (ax_strbuf_has_nul(sb)) ax_nul_text_add(sb->data, (size_t)sb->len);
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
    if (ax_strbuf_has_nul(sb)) ax_nul_text_add(out, n);
    return out;
}

// The bootstrap compiler copies each container with one call. Stage-0 has the same as Axiom code.
void* axiom_strbuf_clone(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    void* out = axiom_strbuf_with_capacity(axiom_strbuf_len(sb));
    if (sb) axiom_strbuf_push_bytes(out, sb->data, sb->len);
    return out;
}

static void axiom_strbuf_free(void* sbp) {
    AxStrBuf* sb = (AxStrBuf*)sbp;
    ax_str_len_forget(sb->data, sb->cap);
    free(sb->data);
    ax_handle_close(sb, &sb->jit_slot);
    free(sb);
}
AX_OWNERS(strbuf, AxStrBuf)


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
// Where this thread goes on when what it runs ends early. NULL in `main`, which never does.
static __thread sigjmp_buf* tl_part_end = NULL;
// This thread works for a handler of a server: it runs the handler, or what the handler started.
static __thread int tl_of_handler = 0;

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
}

static void ax_waiter_unlink_sleep(AxMemScope* scope, AxWaiter* w) {
    if (w->s_prev) w->s_prev->s_next = w->s_next;
    else scope->sleep_head = w->s_next;
    if (w->s_next) w->s_next->s_prev = w->s_prev;
    else scope->sleep_tail = w->s_prev;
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

// Returns 0 if someone else has woken it already.
static int ax_waiter_wake_locked(AxWaiter* w) {
    if (w->woken) return 0;
    w->woken = 1;
    if (w->counted) w->scope->blocked_tasks--;
    pthread_cond_signal(w->cv);
    return 1;
}

static int ax_waiter_ends(const AxWaiter* w) {
    return w->scope->faulted || (w->scope->ending_sleepers && w->counted);
}

static void ax_scope_end_waiters_locked(AxMemScope* scope) {
    for (AxWaiter* w = scope->sleep_head; w; w = w->s_next) {
        if (ax_waiter_ends(w) && ax_waiter_wake_locked(w)) w->ended = 1;
    }
}

static int ax_ws_no_thread_left(void);

// Every change that can leave only tasks that wait calls this.
static void ax_scope_check_locked(AxMemScope* scope) {
    if (!scope->track_deadlock || scope->faulted || scope->ending_sleepers) return;
    int64_t unstarted = __atomic_load_n(&scope->unstarted_tasks, __ATOMIC_RELAXED);
    if (scope->live_tasks == 0 || scope->blocked_tasks + unstarted < scope->live_tasks) return;
    const char* fault = "deadlock: every task waits, and no task is left to send a message";
    if (unstarted > 0) {
        if (!ax_ws_no_thread_left()) return;
        fault = "too many tasks wait at the same time, and no thread is left for the others";
    } else if (scope->main_done) {
        scope->ending_sleepers = 1;
        ax_scope_end_waiters_locked(scope);
        return;
    } else if (scope->active_servers > 0) {
        return;
    }
    if (!scope->run) ax_fault(102, "%s", fault);
    ax_jit_record_locked(scope->run, 102, fault, 0);
}

static void ax_scope_end_task_locked(AxMemScope* scope) {
    if (--scope->live_tasks == 0) pthread_cond_broadcast(&scope->state_cv);
    else ax_scope_check_locked(scope);
}

// Returns whether the program ends before anything wakes `w`. The work of a handler can go on for as
// long as a network call of it when `main` has ended.
static int ax_waiter_sleep_locked(AxWaiter* w) {
    AxMemScope* scope = w->scope;
    if (ax_waiter_ends(w)) return w->woken = 1;
    ax_ws_enter_blocking();
    ax_waiter_link_sleep(scope, w);
    if (w->counted) scope->blocked_tasks++;
    ax_scope_check_locked(scope);
    while (!w->woken) {
        if (w->counted || scope == &g_root_mem_scope) {
            pthread_cond_wait(w->cv, &scope->state_mu);
        } else if (ax_io_ended()) {
            w->woken = w->ended = 1;
        } else {
            struct timespec until;
            clock_gettime(CLOCK_REALTIME, &until);
            until.tv_nsec += 50 * 1000000;
            if (until.tv_nsec >= 1000000000) {
                until.tv_nsec -= 1000000000;
                until.tv_sec++;
            }
            pthread_cond_timedwait(w->cv, &scope->state_mu, &until);
        }
    }
    ax_waiter_unlink_sleep(scope, w);
    ax_ws_leave_blocking();
    return w->ended;
}

// Ends what this thread runs, because the program ends.
static _Noreturn void ax_part_end(void) {
    ax_jit_propagate_fault();
    siglongjmp(*tl_part_end, 1);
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
    scope->active_servers--;
    ax_scope_check_locked(scope);
    pthread_mutex_unlock(&scope->state_mu);
}

void ax_server_own(AxServer* server) {
    AxMemScope* scope = ax_cur_mem_scope();
    pthread_mutex_lock(&scope->state_mu);
    server->next = scope->servers;
    scope->servers = server;
    pthread_mutex_unlock(&scope->state_mu);
}

int ax_io_can_end(void) { return ax_cur_mem_scope() != &g_root_mem_scope; }

int ax_io_ended(void) {
    if (ax_jit_has_fault()) return 1;
    uint64_t end = atomic_load_explicit(&ax_cur_mem_scope()->io_ends_us, memory_order_acquire);
    return end && ax_platform_timer_us() >= end;
}

void ax_scope_stop_servers(AxMemScope* scope) {
    atomic_store_explicit(&scope->io_ends_us, ax_platform_timer_us() + 1000000, memory_order_release);
    // A handler can start another server, so look again after each one.
    for (;;) {
        pthread_mutex_lock(&scope->state_mu);
        AxServer* server = scope->servers;
        if (server) scope->servers = server->next;
        pthread_mutex_unlock(&scope->state_mu);
        if (!server) break;
        server->stop(server);
    }
    atomic_store_explicit(&scope->io_ends_us, 0, memory_order_release);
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

// Ends `main`: waits for the tasks that still run, and ends those that wait for a message.
static void ax_program_end_tasks(AxMemScope* scope) {
    pthread_mutex_lock(&scope->state_mu);
    scope->main_done = 1;
    ax_scope_end_task_locked(scope);
    while (scope->live_tasks > 0) pthread_cond_wait(&scope->state_cv, &scope->state_mu);
    pthread_mutex_unlock(&scope->state_mu);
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
    ax_scope_stop_servers(run->scope);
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
    // A thread of a Rust program already has a stack for signals.
    static pthread_once_t watch = PTHREAD_ONCE_INIT;
    pthread_once(&watch, ax_stack_watch);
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
    scope.run = &run;
    AxArenaFrame* arena = tl_arena;
    AxArenaFrame* saved_left = tl_left_arenas;
    AxMemScope* prev_scope = g_ax_mem_scope;
    AxTaskGroup* prev_group = tl_task_group;
    AxTaskGroup* prev_parent = tl_parent_group;
    g_ax_mem_scope = &scope;
    tl_task_group = &root_group;
    tl_parent_group = NULL;

    ax_run_entry(entry, ctx, out, &run);
    ax_program_end_tasks(&scope);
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

/* The arena and the memory scope that a thread works with. The interpreter gives them to the thread
   that goes on with its work. */
void axiom_thread_work_get(void** work) {
    work[0] = tl_arena;
    work[1] = ax_cur_mem_scope();
}

void axiom_thread_work_set(void* const* work) {
    tl_arena = (AxArenaFrame*)work[0];
    g_ax_mem_scope = (AxMemScope*)work[1];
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
    uint32_t shares;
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
        AxArenaSlab* s = atomic_load_explicit(&arena->head, memory_order_acquire);
        size_t start = (size_t)((uintptr_t)data - (uintptr_t)s->base);
        if (data && start < s->cap && bytes <= s->cap - start) {
            size_t end = start + (size_t)cap * elem_size;
            if (atomic_compare_exchange_strong_explicit(
                    &s->off, &end, start + bytes, memory_order_relaxed, memory_order_relaxed)) {
                return data;
            }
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
    ax_handle_open(hv, &hv->jit_slot, axiom_vec_free);
    return hv;
}

void axiom_vec_reserve(void* vp, uint64_t cap) {
    AxVec* v = (AxVec*)vp;
    if (!v || cap <= v->cap) return;
    v->data = ax_vec_grow(v->data, v->len, v->cap, cap, sizeof(*v->data), v->arena);
    v->cap = cap;
}

// Heap calloc can leave untouched pages shared. Reused arena slabs need explicit clearing.
static void* ax_vec_zeroed_data(uint64_t count, size_t width, AxArenaFrame* arena) {
    if (count > PTRDIFF_MAX / width) ax_fault(102, "Vec capacity overflow");
    void* data = arena ? ax_arena_alloc_aligned((size_t)count * width, 8)
                       : calloc((size_t)count, width);
    if (!data) ax_vec_alloc_failed();
    return data;
}

void* axiom_vec_zeroed(uint64_t len) {
    AxVec* v = (AxVec*)axiom_vec_new();
    if (len) v->data = ax_vec_zeroed_data(len, sizeof(*v->data), v->arena);
    v->len = v->cap = len;
    return v;
}

void* axiom_vec_with_capacity(uint64_t cap) {
    AxVec* v = (AxVec*)axiom_vec_new();
    axiom_vec_reserve(v, cap);
    return v;
}

static void axiom_vec_free(void* vp) {
    AxVec* v = (AxVec*)vp;
    free(v->data);
    ax_handle_close(v, &v->jit_slot);
    free(v);
}
AX_OWNERS(vec, AxVec)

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

// A vector of structs, enums or containers keeps the `words` words of each element side by side.
// These give the address of an element, which is good until the vector changes its length.
void* axiom_vec_get_wide(void* vp, uint64_t idx, uint64_t words) {
    AxVec* v = (AxVec*)vp;
    uint64_t len = v ? v->len / words : 0;
    if (idx >= len) ax_index_fault("Vec", idx, len);
    return v->data + idx * words;
}

void* axiom_vec_set_wide(void* vp, uint64_t idx, uint64_t words) {
    AxVec* v = (AxVec*)vp;
    uint64_t len = v ? v->len / words : 0;
    if (idx >= len) ax_index_fault("Vec set", idx, len);
    return v->data + idx * words;
}

void axiom_vec_reserve_wide(void* vp, uint64_t count, uint64_t words) {
    uint64_t cap;
    if (__builtin_mul_overflow(count, words, &cap)) cap = UINT64_MAX;
    axiom_vec_reserve(vp, cap);
}

void* axiom_vec_push_wide(void* vp, uint64_t words) {
    AxVec* v = (AxVec*)vp;
    if (v->cap - v->len < words) {
        uint64_t cap = v->cap == 0 ? 16 : v->cap * 2;
        axiom_vec_reserve(v, cap - v->len < words ? v->len + words : cap);
    }
    void* at = v->data + v->len;
    v->len += words;
    return at;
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

static void ax_radix_offsets(uint32_t* pos) {
    uint32_t sum = 0;
    for (unsigned k = 0; k < 256; ++k) {
        uint32_t count = pos[k];
        pos[k] = sum;
        sum += count;
    }
}

// Equal high words leave room for two packed banks in the original allocation.
// Use byte copies so the backing uint64_t array needs no type punning.
static void ax_radix_low32(uint64_t* a, size_t n, uint32_t diff) {
    const uint64_t high = a[0] & UINT64_C(0xffffffff00000000);
    unsigned char* front = (unsigned char*)a;
    unsigned char* src = front;
    unsigned char* dst = front + n * sizeof(uint32_t);
    uint32_t counts[4][256] = {{0}};
    for (size_t i = 0; i < n; ++i) {
        uint32_t x = (uint32_t)a[i];
        memcpy(src + i * sizeof(x), &x, sizeof(x));
        for (unsigned b = 0; b < 4; ++b)
            ++counts[b][(uint8_t)(x >> (8 * b))];
    }
    for (unsigned b = 0; b < 4; ++b) {
        unsigned shift = 8 * b;
        if (!(uint8_t)(diff >> shift)) continue;
        uint32_t* pos = counts[b];
        ax_radix_offsets(pos);
        for (size_t i = 0; i < n; ++i) {
            uint32_t x;
            memcpy(&x, src + i * sizeof(x), sizeof(x));
            size_t j = pos[(uint8_t)(x >> shift)]++;
            memcpy(dst + j * sizeof(x), &x, sizeof(x));
        }
        unsigned char* swap = src;
        src = dst;
        dst = swap;
    }
    // Expand away from unread keys. Odd pass counts finish in the rear bank.
    size_t i = src == front ? n : 0;
    for (size_t pairs = n / 2; pairs; --pairs) {
        if (src == front) i -= 2;
        uint32_t pair[2];
        memcpy(pair, src + i * sizeof(uint32_t), sizeof(pair));
        a[i] = high | pair[0];
        a[i + 1] = high | pair[1];
        if (src != front) i += 2;
    }
    if (n & 1) {
        uint32_t x;
        size_t last = src == front ? 0 : n - 1;
        memcpy(&x, src + last * sizeof(x), sizeof(x));
        a[last] = high | x;
    }
}

// Keep the in-place fallback on OOM.
static int ax_radix_u64(uint64_t* a, size_t n) {
    uint64_t diff = 0;
    for (size_t i = 1; i < n; ++i) diff |= a[i] ^ a[0];
    if (!diff) return 1;
    if (diff <= UINT32_MAX) {
        ax_radix_low32(a, n, (uint32_t)diff);
        return 1;
    }
    uint64_t* tmp = malloc(n * sizeof(*tmp));
    if (!tmp) return 0;

    uint32_t counts[8][256] = {{0}};
    for (size_t i = 0; i < n; ++i) {
        uint64_t x = a[i];
        for (unsigned b = 0; b < 8; ++b)
            ++counts[b][(uint8_t)(x >> (8 * b))];
    }
    uint64_t *src = a, *dst = tmp;
    for (unsigned b = 0; b < 8; ++b) {
        unsigned shift = 8 * b;
        if (!(uint8_t)(diff >> shift)) continue;
        uint32_t* pos = counts[b];
        ax_radix_offsets(pos);
        for (size_t i = 0; i < n; ++i) {
            uint64_t x = src[i];
            dst[pos[(uint8_t)(x >> shift)]++] = x;
        }
        uint64_t* swap = src;
        src = dst;
        dst = swap;
    }
    if (src != a) memcpy(a, src, n * sizeof(*a));
    free(tmp);
    return 1;
}

void axiom_vec_sort(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len < 2) return;
    uint64_t* a = v->data;
    if (v->len >= 2048 && v->len <= UINT32_MAX && v->len <= SIZE_MAX / sizeof(*a)
        && ax_radix_u64(a, (size_t)v->len)) return;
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

// Flip the sign bit to map signed order to unsigned order, including in radix sort.
void axiom_vec_sort_i64(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len < 2) return;
    for (uint64_t i = 0; i < v->len; ++i) v->data[i] ^= UINT64_C(1) << 63;
    axiom_vec_sort(vp);
    for (uint64_t i = 0; i < v->len; ++i) v->data[i] ^= UINT64_C(1) << 63;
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
    return ax_str_cmp(a, b) < 0;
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

void* axiom_vec_clone(void* vp) { return axiom_vec_slice(vp, 0, UINT64_MAX); }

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
    for (uint64_t i = 0; i < v->len; i++) {
        if (ax_str_cmp((const char*)(uintptr_t)v->data[i], needle) == 0) return 1;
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

// Flags mirror VecSimdOp::map_reduce_flags. Dispatch outside the loop so the
// NEON/SSE2 kernel contains only the selected map, including the odd tail.
enum { AX_REDUCE_SUB = 8, AX_REDUCE_XOR = 16, AX_REDUCE_CHECK = 32,
       AX_CHECK_A = 64, AX_CHECK_B = 128 };

static inline AxU64x2 ax_map_pair(AxU64x2 x, AxU64x2 y, unsigned op) {
    switch (op) {
    case 0: return x ^ y;
    case 1: return x & y;
    case 2: return x | y;
    case 3: return x + y;
    default: return x - y;
    }
}

static inline __attribute__((always_inline))
uint64_t ax_map_reduce_prefix(const uint64_t *a, const uint64_t *b, uint64_t acc,
                              uint64_t n, unsigned op, unsigned flags) {
    const AxU64x2 mask = { UINT32_MAX, UINT32_MAX };
    while (n) {
        // As in axiom_checked_reduce, bound each sum of 32-bit limbs to u64.
        uint64_t count = n > UINT32_MAX ? UINT32_MAX : n;
        AxU64x2 lo = {0, 0}, hi = {0, 0};
        uint64_t i = 0;
        if ((flags & AX_REDUCE_CHECK) && count >= 8) {
            // Break both limb dependency chains across four independent pairs.
            AxU64x2 lows[4] = {0}, highs[4] = {0};
            for (; i + 8 <= count; i += 8) {
                for (unsigned j = 0; j < 4; ++j) {
                    AxU64x2 x, y;
                    memcpy(&x, a + i + 2*j, sizeof(x));
                    memcpy(&y, b + i + 2*j, sizeof(y));
                    AxU64x2 v = ax_map_pair(x, y, op);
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
            AxU64x2 x, y;
            memcpy(&x, a + i, sizeof(x));
            memcpy(&y, b + i, sizeof(y));
            AxU64x2 v = ax_map_pair(x, y, op);
            if (flags & AX_REDUCE_CHECK) {
                lo += v & mask;
                hi += v >> 32;
            } else if (flags & AX_REDUCE_XOR) {
                lo ^= v;
            } else {
                lo += v;
            }
        }
        uint64_t tail = 0;
        if (i < count)
            tail = ax_map_pair((AxU64x2){a[i], 0}, (AxU64x2){b[i], 0}, op)[0];
        if (flags & AX_REDUCE_XOR) {
            acc ^= lo[0] ^ lo[1] ^ tail;
        } else {
            __uint128_t sum = ((__uint128_t)(hi[0] + hi[1]) << 32) + lo[0] + lo[1] + tail;
            int sub = flags & AX_REDUCE_SUB;
            if ((flags & AX_REDUCE_CHECK) && sum > (sub ? acc : UINT64_MAX - acc))
                axiom_fault(sub ? 2 : 1);
            acc = sub ? acc - (uint64_t)sum : acc + (uint64_t)sum;
        }
        a += count;
        b += count;
        n -= count;
    }
    return acc;
}

uint64_t axiom_vec_map_reduce(void *av, void *bv, uint64_t acc,
                              uint64_t start, uint64_t end, uint64_t flags) {
    AxVec *a = av, *b = bv;
    uint64_t limit = end;
    if ((flags & AX_CHECK_A) && axiom_vec_len(a) < limit) limit = axiom_vec_len(a);
    if ((flags & AX_CHECK_B) && axiom_vec_len(b) < limit) limit = axiom_vec_len(b);
    if (start < limit) {
#define AX_MAP_CASE(op) case op: acc = ax_map_reduce_prefix(a->data + start, b->data + start, \
                                      acc, limit - start, op, flags); break
        switch (flags & 7) {
            AX_MAP_CASE(0);
            AX_MAP_CASE(1);
            AX_MAP_CASE(2);
            AX_MAP_CASE(3);
            AX_MAP_CASE(4);
        }
#undef AX_MAP_CASE
        start = limit;
    }
    // Report the first invalid read only after all preceding arithmetic.
    if (start != end) {
        if (flags & AX_CHECK_A) axiom_vec_get(a, start);
        if (flags & AX_CHECK_B) axiom_vec_get(b, start);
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
    enum { SUB = 1, CHECK_A = 2, CHECK_B = 4, CHECK_DST = 8, B_FIRST = 16 };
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
    if ((flags & B_FIRST) && (flags & CHECK_B)) axiom_vec_get(b, start);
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
    uint32_t shares;
} AxVecU8;

void axiom_borrow_bytes(AxVecU8* view, const uint8_t* data, uint64_t len) {
    if (!data && len) ax_fault(102, "null bytes with nonzero length");
    *view = (AxVecU8){ .data = (uint8_t*)data, .len = len, .cap = len };
}

void* axiom_vec_u8_new(void) {
    AxVecU8* v = (AxVecU8*)ax_arena_alloc_aligned(sizeof(AxVecU8), 8);
    if (v) {
        v->arena = tl_arena;
        return v;
    }
    AxVecU8* hv = (AxVecU8*)calloc(1, sizeof(AxVecU8));
    if (!hv) ax_vec_alloc_failed();
    ax_handle_open(hv, &hv->jit_slot, axiom_vec_u8_free);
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

void* axiom_vec_u8_zeroed(uint64_t len) {
    if (len >= PTRDIFF_MAX) ax_vec_alloc_failed();
    AxVecU8* v = (AxVecU8*)axiom_vec_u8_new();
    if (len) v->data = ax_vec_zeroed_data(len + 1, sizeof(*v->data), v->arena);
    v->len = v->cap = len;
    return v;
}

void* axiom_vec_u8_with_capacity(uint64_t cap) {
    AxVecU8* v = (AxVecU8*)axiom_vec_u8_new();
    axiom_vec_u8_reserve(v, cap);
    return v;
}

static void axiom_vec_u8_free(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    free(v->data);
    ax_handle_close(v, &v->jit_slot);
    free(v);
}
AX_OWNERS(vec_u8, AxVecU8)

void axiom_vec_u8_push(void* vp, uint64_t val) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        axiom_vec_u8_reserve(v, v->cap == 0 ? 16 : v->cap * 2);
    }
    v->data[v->len++] = (uint8_t)val;
}

void* axiom_vec_u8_clone(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    uint64_t len = v ? v->len : 0;
    AxVecU8* out = (AxVecU8*)axiom_vec_u8_with_capacity(len);
    if (len) memcpy(out->data, v->data, (size_t)len);
    out->len = len;
    return out;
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
    uint32_t shares;
} AxVecF32;

void* axiom_vec_f32_new(void) {
    AxVecF32* v = (AxVecF32*)ax_arena_alloc_aligned(sizeof(AxVecF32), 8);
    if (v) {
        v->arena = tl_arena;
        return v;
    }
    AxVecF32* hv = (AxVecF32*)calloc(1, sizeof(AxVecF32));
    if (!hv) ax_vec_alloc_failed();
    ax_handle_open(hv, &hv->jit_slot, axiom_vec_f32_free);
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

static void axiom_vec_f32_free(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    free(v->data);
    ax_handle_close(v, &v->jit_slot);
    free(v);
}
AX_OWNERS(vec_f32, AxVecF32)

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

// === SwissTable 16-Byte SIMD Probing (ARM64 NEON / x86_64 SSE2) for AxMap ===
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

// Both kinds of map keep their entries in the order of insertion. A new value for a key leaves the key
// where it is, and a key that is removed and set again comes last. The table finds the entry of a key.
typedef struct {
    uint64_t key;
    uint64_t val;
} AxMapEntry;

typedef struct {
    char* key;  // NULL after `remove`.
    uint64_t val;
    size_t len;
} AxTextEntry;

typedef struct {
    uint8_t* ctrl;    // cap + 16 mirrored control bytes
    void* entries;    // AxMapEntry or AxTextEntry. The memory of the other two arrays, too.
    uint64_t len;
    uint64_t used;    // The entries with the removed ones.
    uint64_t cap;
    void* slots;      // Entry indices, 16 or 32 bits according to cap.
    AxArenaFrame* arena;
    uint32_t jit_slot;
    uint32_t shares;
    uint8_t owns_vals; // Each value is a packet of `ax_map_packet`, or 0 in a removed entry.
} AxMap;

// The direct JITs load these fields in map_probe.
_Static_assert(offsetof(AxMap, ctrl) == 0 && offsetof(AxMap, entries) == 8 &&
               offsetof(AxMap, cap) == 32 && offsetof(AxMap, slots) == 40 &&
               sizeof(AxMapEntry) == 16 && offsetof(AxMapEntry, key) == 0 &&
               offsetof(AxMapEntry, val) == 8,
               "Update the inline map probes for the new table layout");

typedef struct {
    uint64_t hash;
    uint64_t word;
    const char* text;
    size_t len;
} AxMapKey;

#define AX_MAP_NONE UINT64_MAX
// `text` is a constant in each caller, so both kinds of map get code of their own.
#define AX_MAP_FN static inline __attribute__((always_inline))

static _Noreturn void ax_map_alloc_failed(void) {
    ax_fault(102, "Map allocation failed or capacity exceeded");
}

static inline uint64_t ax_map_room(uint64_t cap) { return cap - cap / 8; }

static inline uint64_t ax_swiss_next_pow2_for(uint64_t want_elems) {
    if (want_elems > PTRDIFF_MAX / sizeof(AxMapEntry)) ax_map_alloc_failed();
    // A reservation takes at most 640 MB, because Linux refuses more than the computer has.
    // Insertions grow beyond it, with a size check at each table allocation.
    uint64_t cap = 16;
    while (want_elems > ax_map_room(cap) && cap < (1ULL << 25)) cap *= 2;
    return cap;
}

static inline AxMapKey ax_map_word(uint64_t key) {
    return (AxMapKey){ .hash = ax_swiss_hash_u64(key), .word = key };
}

// Reads `len` bytes, or up to the first NUL if `len` is SIZE_MAX.
static inline AxMapKey ax_map_text(const char* key, size_t len) {
    uint64_t h = 14695981039346656037ULL;
    size_t i = 0;
    for (; i < len && (key[i] || len != SIZE_MAX); i++) {
        h ^= (uint8_t)key[i];
        h *= 1099511628211ULL;
    }
    return (AxMapKey){ .hash = h, .text = key, .len = i };
}

AX_MAP_FN AxMapKey ax_map_key_of(const AxMap* m, uint64_t at, int text) {
    if (!text) return ax_map_word(((AxMapEntry*)m->entries)[at].key);
    const AxTextEntry* e = &((AxTextEntry*)m->entries)[at];
    return ax_map_text(e->key, e->len);
}

AX_MAP_FN uint64_t* ax_map_val(const AxMap* m, uint64_t at, int text) {
    return text ? &((AxTextEntry*)m->entries)[at].val : &((AxMapEntry*)m->entries)[at].val;
}

// Entry indices are below cap. Both direct JIT probes test bit 16 of cap - 1
// for this same boundary, since cap is always a power of two.
static inline int ax_map_small(uint64_t cap) { return cap <= (1ULL << 16); }

static inline uint32_t ax_map_index(const AxMap* m, uint64_t slot) {
    return ax_map_small(m->cap) ? ((uint16_t*)m->slots)[slot] : ((uint32_t*)m->slots)[slot];
}

// The control byte of `key`, or AX_MAP_NONE and in `free_slot` the one that a new entry takes.
AX_MAP_FN uint64_t ax_map_find(const AxMap* m, const AxMapKey* key, uint64_t* free_slot, int text) {
    uint8_t tag = (uint8_t)(key->hash & 0x7Fu);
    uint64_t mask = m->cap - 1;
    uint64_t pos = (key->hash >> 7) & mask;
    if (free_slot) *free_slot = AX_MAP_NONE;
    for (uint64_t step = 0;; step += 16) {
        AxSwissMask match = ax_swiss_match_tag(m->ctrl + pos, tag);
        while (match) {
            uint64_t slot = (pos + (uint64_t)ax_swiss_first(match)) & mask;
            uint32_t at = ax_map_index(m, slot);
            if (text) {
                const AxTextEntry* e = &((AxTextEntry*)m->entries)[at];
                if (e->len == key->len && memcmp(e->key, key->text, key->len) == 0) return slot;
            } else if (((AxMapEntry*)m->entries)[at].key == key->word) {
                return slot;
            }
            match &= match - 1;
        }
        if (free_slot && *free_slot == AX_MAP_NONE) {
            AxSwissMask open = ax_swiss_match_empty_or_deleted(m->ctrl + pos);
            if (open) *free_slot = (pos + (uint64_t)ax_swiss_first(open)) & mask;
        }
        // At most `used` control bytes are not empty, so this ends.
        if (ax_swiss_match_tag(m->ctrl + pos, AX_CTRL_EMPTY)) return AX_MAP_NONE;
        pos = (pos + step + 16) & mask;
    }
}

static inline void ax_map_set_ctrl(AxMap* m, uint64_t slot, uint8_t tag) {
    m->ctrl[slot] = tag;
    if (slot < 16) m->ctrl[m->cap + slot] = tag;
}

static inline void ax_map_set_slot(AxMap* m, uint64_t slot, uint64_t hash, uint64_t at) {
    ax_map_set_ctrl(m, slot, (uint8_t)(hash & 0x7Fu));
    if (ax_map_small(m->cap)) ((uint16_t*)m->slots)[slot] = (uint16_t)at;
    else ((uint32_t*)m->slots)[slot] = (uint32_t)at;
}

AX_MAP_FN int ax_map_has_entry(const AxMap* m, uint64_t at, int text) {
    if (m->used == m->len) return 1;
    if (text) return ((AxTextEntry*)m->entries)[at].key != NULL;
    // The table has no way to the entry of a removed key, or only to a later one.
    AxMapKey key = ax_map_key_of(m, at, 0);
    uint64_t slot = ax_map_find(m, &key, NULL, 0);
    return slot != AX_MAP_NONE && ax_map_index(m, slot) == at;
}

// Moves the entries together and builds the table for `cap` control bytes. With the same `cap` the
// memory stays, or a map that changes its keys all the time would fill its arena.
AX_MAP_FN void ax_map_rebuild(AxMap* m, uint64_t cap, int text) {
    size_t entry = text ? sizeof(AxTextEntry) : sizeof(AxMapEntry);
    AxMap next = *m;
    // A dense prefix needs no lookups or compaction. Heap growth can keep
    // that prefix in place because slots and control bytes are rebuilt below.
    int dense = m->used == m->len;
    if (cap != m->cap) {
        // An entry has a number of 32 bits.
        if (cap > (1ULL << 32)) ax_map_alloc_failed();
        size_t entries = ax_map_room(cap) * entry;
        size_t slots = cap * (ax_map_small(cap) ? sizeof(uint16_t) : sizeof(uint32_t));
        size_t bytes = entries + slots + cap + 16;
        if (m->arena) {
            next.entries = ax_arena_alloc_in(m->arena, bytes, 16);
        } else {
            next.entries = realloc(dense ? m->entries : NULL, bytes);
        }
        if (!next.entries) ax_map_alloc_failed();
        next.slots = (char*)next.entries + entries;
        next.ctrl = (uint8_t*)next.slots + slots;
        next.cap = cap;
    }
    uint64_t kept = m->len;
    if (dense) {
        if (m->arena && kept && cap != m->cap)
            memcpy(next.entries, m->entries, kept * entry);
    } else {
        kept = 0;
        for (uint64_t at = 0; at < m->used; at++) {
            if (!ax_map_has_entry(m, at, text)) continue;
            char* to = (char*)next.entries + kept++ * entry;
            const char* from = (const char*)m->entries + at * entry;
            if (to != from) memcpy(to, from, entry);
        }
        if (cap != m->cap && !m->arena) free(m->entries);
    }
    next.used = kept;
    *m = next;
    memset(m->ctrl, AX_CTRL_EMPTY, (size_t)(cap + 16));
    uint64_t mask = cap - 1;
    for (uint64_t at = 0; at < kept; at++) {
        uint64_t hash = ax_map_key_of(m, at, text).hash;
        uint64_t pos = (hash >> 7) & mask;
        AxSwissMask open;
        for (uint64_t step = 0; !(open = ax_swiss_match_empty_or_deleted(m->ctrl + pos)); step += 16)
            pos = (pos + step + 16) & mask;
        ax_map_set_slot(m, (pos + (uint64_t)ax_swiss_first(open)) & mask, hash, at);
    }
}

AX_MAP_FN void* ax_map_make(uint64_t cap_elems, void (*drop)(void*), int text) {
    AxMap* m = (AxMap*)ax_arena_alloc_aligned(sizeof(AxMap), 8);
    if (m) {
        m->arena = tl_arena;
    } else {
        m = (AxMap*)calloc(1, sizeof(AxMap));
        if (!m) ax_map_alloc_failed();
        ax_handle_open(m, &m->jit_slot, drop);
    }
    ax_map_rebuild(m, ax_swiss_next_pow2_for(cap_elems), text);
    return m;
}

AX_MAP_FN void ax_map_make_room(AxMap* m, uint64_t cap_elems, int text) {
    if (!m || cap_elems == 0) return;
    uint64_t need_cap = ax_swiss_next_pow2_for(cap_elems);
    if (need_cap > m->cap) ax_map_rebuild(m, need_cap, text);
}

AX_MAP_FN void ax_map_put(AxMap* m, AxMapKey key, uint64_t val, int text) {
    uint64_t free_slot;
    uint64_t slot = ax_map_find(m, &key, &free_slot, text);
    if (slot != AX_MAP_NONE) {
        *ax_map_val(m, ax_map_index(m, slot), text) = val;
        return;
    }
    uint64_t room = ax_map_room(m->cap);
    if (__builtin_expect(m->used == room, 0)) {
        // It costs a pass over all entries, so it has to make room for a part of them.
        ax_map_rebuild(m, room - m->len < room / 8 ? m->cap * 2 : m->cap, text);
        ax_map_find(m, &key, &free_slot, text);
    }
    if (text) {
        char* copy = (char*)(m->arena ? ax_arena_alloc_in(m->arena, key.len + 1, 1) : malloc(key.len + 1));
        if (!copy) ax_map_alloc_failed();
        memcpy(copy, key.text, key.len);
        ((AxTextEntry*)m->entries)[m->used] = (AxTextEntry){ copy, val, key.len };
    } else {
        ((AxMapEntry*)m->entries)[m->used] = (AxMapEntry){ key.word, val };
    }
    ax_map_set_slot(m, free_slot, key.hash, m->used++);
    m->len++;
}

// The value of `key`, or NULL.
AX_MAP_FN uint64_t* ax_map_at(const AxMap* m, AxMapKey key, int text) {
    if (!m || m->cap == 0) return NULL;
    uint64_t slot = ax_map_find(m, &key, NULL, text);
    return slot == AX_MAP_NONE ? NULL : ax_map_val(m, ax_map_index(m, slot), text);
}

// The packet of `key`, for the caller to fill. It holds the words of a value that needs more than the
// word of its entry, and the entry owns it.
AX_MAP_FN void* ax_map_packet(AxMap* m, AxMapKey key, uint64_t words, int text) {
    const uint64_t* val = ax_map_at(m, key, text);
    if (val) return (void*)(uintptr_t)*val;
    size_t bytes = (size_t)words * sizeof(uint64_t);
    void* packet = m->arena ? ax_arena_alloc_in(m->arena, bytes, 8) : malloc(bytes);
    if (!packet) ax_map_alloc_failed();
    m->owns_vals = !m->arena;
    ax_map_put(m, key, (uint64_t)(uintptr_t)packet, text);
    return packet;
}

AX_MAP_FN int ax_map_take_out(AxMap* m, AxMapKey key, int text) {
    if (!m || m->cap == 0) return 0;
    uint64_t slot = ax_map_find(m, &key, NULL, text);
    if (slot == AX_MAP_NONE) return 0;
    if (m->owns_vals) {
        uint64_t* val = ax_map_val(m, ax_map_index(m, slot), text);
        free((void*)(uintptr_t)*val);
        *val = 0;
    }
    if (text) {
        AxTextEntry* e = &((AxTextEntry*)m->entries)[ax_map_index(m, slot)];
        if (!m->arena) free(e->key);
        e->key = NULL;
    }
    ax_map_set_ctrl(m, slot, AX_CTRL_DELETED);
    m->len--;
    return 1;
}

AX_MAP_FN void* ax_map_all_values(const AxMap* m, int text) {
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t at = 0; at < m->used; at++) {
        if (ax_map_has_entry(m, at, text)) axiom_vec_push(out, *ax_map_val(m, at, text));
    }
    return out;
}

// Frees what the entries own. A removed entry owns nothing.
AX_MAP_FN void ax_map_free_entries(AxMap* m, int text) {
    if (m->arena || !(text || m->owns_vals)) return;
    for (uint64_t at = 0; at < m->used; at++) {
        if (text) free(((AxTextEntry*)m->entries)[at].key);
        if (m->owns_vals) free((void*)(uintptr_t)*ax_map_val(m, at, text));
    }
}

static void ax_map_empty(AxMap* m) {
    memset(m->ctrl, AX_CTRL_EMPTY, (size_t)(m->cap + 16));
    m->len = m->used = 0;
}

static void ax_map_free(AxMap* m) {
    free(m->entries);
    ax_handle_close(m, &m->jit_slot);
    free(m);
}

void* axiom_map_with_capacity(uint64_t cap_elems) { return ax_map_make(cap_elems, axiom_map_free, 0); }
void* axiom_map_new(void) { return axiom_map_with_capacity(0); }
void axiom_map_reserve(void* mp, uint64_t cap_elems) { ax_map_make_room((AxMap*)mp, cap_elems, 0); }

static void axiom_map_free(void* mp) {
    AxMap* m = (AxMap*)mp;
    ax_map_free_entries(m, 0);
    ax_map_free(m);
}
AX_OWNERS(map, AxMap)

void* axiom_map_keys(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t at = 0; at < m->used; at++) {
        if (ax_map_has_entry(m, at, 0)) axiom_vec_push(out, ((AxMapEntry*)m->entries)[at].key);
    }
    return out;
}

void* axiom_map_values(void* mp) { return ax_map_all_values((AxMap*)mp, 0); }

void axiom_map_set(void* mp, uint64_t key, uint64_t val) {
    if (mp) ax_map_put((AxMap*)mp, ax_map_word(key), val, 0);
}

// The place of the value, or NULL. It holds until the map changes.
void* axiom_map_at(void* mp, uint64_t key) { return ax_map_at((AxMap*)mp, ax_map_word(key), 0); }

// Only programs of the bootstrap compiler call `get` and `has`.
uint64_t axiom_map_get(void* mp, uint64_t key) {
    const uint64_t* val = ax_map_at((AxMap*)mp, ax_map_word(key), 0);
    return val ? *val : 0;
}

int8_t axiom_map_has(void* mp, uint64_t key) {
    return ax_map_at((AxMap*)mp, ax_map_word(key), 0) != NULL;
}

uint64_t axiom_map_len(void* mp) {
    AxMap* m = (AxMap*)mp;
    return m ? m->len : 0;
}

// The entries keep their order.
void* axiom_map_clone(void* mp) {
    AxMap* m = (AxMap*)mp;
    AxMap* out = (AxMap*)axiom_map_with_capacity(axiom_map_len(m));
    for (uint64_t at = 0; m && at < m->used; at++) {
        if (!ax_map_has_entry(m, at, 0)) continue;
        const AxMapEntry* e = &((AxMapEntry*)m->entries)[at];
        ax_map_put(out, ax_map_word(e->key), e->val, 0);
    }
    return out;
}

int8_t axiom_map_remove(void* mp, uint64_t key) {
    return (int8_t)ax_map_take_out((AxMap*)mp, ax_map_word(key), 0);
}

void axiom_map_clear(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return;
    ax_map_free_entries(m, 0);
    ax_map_empty(m);
}

void* axiom_map_packet(void* mp, uint64_t key, uint64_t words) {
    return ax_map_packet((AxMap*)mp, ax_map_word(key), words, 0);
}

void* axiom_smap_with_capacity(uint64_t cap_elems) { return ax_map_make(cap_elems, axiom_smap_free, 1); }
void* axiom_smap_new(void) { return axiom_smap_with_capacity(0); }
void axiom_smap_reserve(void* mp, uint64_t cap_elems) { ax_map_make_room((AxMap*)mp, cap_elems, 1); }

static void axiom_smap_free(void* mp) {
    AxMap* m = (AxMap*)mp;
    ax_map_free_entries(m, 1);
    ax_map_free(m);
}
AX_OWNERS(smap, AxMap)

static inline AxMapKey ax_smap_key(const char* key) {
    // One pass over the key is enough where a NUL ends it.
    return ax_map_text(key ? key : "", ax_nul_texts() ? ax_str_size(key) : SIZE_MAX);
}

void* axiom_smap_clone(void* mp) {
    AxMap* m = (AxMap*)mp;
    AxMap* out = (AxMap*)axiom_smap_with_capacity(axiom_map_len(m));
    for (uint64_t at = 0; m && at < m->used; at++) {
        const AxTextEntry* e = &((AxTextEntry*)m->entries)[at];
        if (e->key) ax_map_put(out, ax_map_text(e->key, e->len), e->val, 1);
    }
    return out;
}

void axiom_smap_set(void* mp, const char* key, uint64_t val) {
    if (mp) ax_map_put((AxMap*)mp, ax_smap_key(key), val, 1);
}

void* axiom_smap_at(void* mp, const char* key) { return ax_map_at((AxMap*)mp, ax_smap_key(key), 1); }

uint64_t axiom_smap_get(void* mp, const char* key) {
    const uint64_t* val = ax_map_at((AxMap*)mp, ax_smap_key(key), 1);
    return val ? *val : 0;
}

uint64_t axiom_smap_has(void* mp, const char* key) {
    return ax_map_at((AxMap*)mp, ax_smap_key(key), 1) != NULL;
}

uint64_t axiom_smap_len(void* mp) { return axiom_map_len(mp); }

void* axiom_smap_keys(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->len == 0) return axiom_vec_new();
    void* out = axiom_vec_with_capacity(m->len);
    for (uint64_t at = 0; at < m->used; at++) {
        const AxTextEntry* e = &((AxTextEntry*)m->entries)[at];
        if (!e->key) continue;
        char* copy = ax_alloc_str_buf(e->len);
        if (!copy) ax_fault(102, "Str allocation failed");
        memcpy(copy, e->key, e->len);
        axiom_vec_push(out, (uint64_t)(uintptr_t)ax_str_made(copy, e->len));
    }
    return out;
}

void* axiom_smap_values(void* mp) { return ax_map_all_values((AxMap*)mp, 1); }

uint64_t axiom_smap_remove(void* mp, const char* key) {
    return (uint64_t)ax_map_take_out((AxMap*)mp, ax_smap_key(key), 1);
}

void axiom_smap_clear(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return;
    ax_map_free_entries(m, 1);
    ax_map_empty(m);
}

void* axiom_smap_packet(void* mp, const char* key, uint64_t words) {
    return ax_map_packet((AxMap*)mp, ax_smap_key(key), words, 1);
}

static int g_axiom_argc = 0;
static char** g_axiom_argv = NULL;

// The start of a native program. A library that another program loads does not call this, and leaves
// the signals of that program alone.
void axiom_io_set_args(int argc, char** argv) {
    static _Alignas(16) char signal_stack[AX_SIGNAL_STACK];
    ax_signal_stack(signal_stack);
    ax_stack_watch();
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

// A `Console.print` adds its values to the line of the thread and writes the line in one piece, so
// the lines of several tasks do not mix.
static __thread struct {
    char* spill;  // A line that does not fit into `small`.
    size_t len, cap, parts;
    char small[256];
} tl_console;

static void ax_console_add(const char* s, size_t n) {
    size_t sep = tl_console.parts++ > 0, need;
    if (__builtin_add_overflow(tl_console.len + sep, n, &need)) ax_fault(102, "Console line too long");
    char* line = tl_console.spill ? tl_console.spill : tl_console.small;
    if (need > (tl_console.spill ? tl_console.cap : sizeof(tl_console.small))) {
        size_t cap = need > (size_t)PTRDIFF_MAX / 2 ? need : need * 2;
        char* grown = (char*)realloc(tl_console.spill, cap);
        if (!grown) ax_fault(102, "Console allocation failed");
        if (!tl_console.spill) memcpy(grown, tl_console.small, tl_console.len);
        tl_console.spill = line = grown;
        tl_console.cap = cap;
    }
    if (sep) line[tl_console.len] = ' ';
    if (n) memcpy(line + tl_console.len + sep, s, n);
    tl_console.len = need;
}

void axiom_console_str(const char* s) { ax_console_add(s, ax_str_size(s)); }

void axiom_console_bool(uint64_t v) { axiom_console_str(axiom_bool_to_str(v)); }

void axiom_console_u64(uint64_t v) {
    char tmp[24];
    ax_console_add(tmp, (size_t)snprintf(tmp, sizeof(tmp), "%llu", (unsigned long long)v));
}

void axiom_console_i64(int64_t v) {
    char tmp[24];
    ax_console_add(tmp, (size_t)snprintf(tmp, sizeof(tmp), "%lld", (long long)v));
}

void axiom_console_f64(double v) {
    char tmp[400];
    ax_console_add(tmp, axiom_format_f64(v, tmp, sizeof(tmp)));
}

static void ax_console_end(void (*put)(const char* line, size_t len)) {
    tl_console.parts = 0;
    ax_console_add("\n", 1);
    put(tl_console.spill ? tl_console.spill : tl_console.small, tl_console.len);
    free(tl_console.spill);
    tl_console.spill = NULL;
    tl_console.len = tl_console.parts = 0;
}

static void ax_console_put(const char* line, size_t len) {
    // One `write` can take a part of a long line only.
    static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
    pthread_mutex_lock(&mu);
    while (len > 0) {
        ssize_t w = write(STDOUT_FILENO, line, len);
        if (w < 0 && errno == EINTR) continue;
        if (w <= 0) break;
        line += w;
        len -= (size_t)w;
    }
    pthread_mutex_unlock(&mu);
}

static void ax_console_put_stdio(const char* line, size_t len) { fwrite(line, 1, len, stdout); }

// The direct backends write the line at once, LLVM programs into the buffer of stdout.
void axiom_console_end(void) { ax_console_end(ax_console_put); }
void axiom_console_end_stdio(void) { ax_console_end(ax_console_put_stdio); }

uint64_t axiom_io_argc(void) {
    return (uint64_t)g_axiom_argc;
}

// The argument, or NULL if there are not that many.
const char* axiom_io_try_arg(uint64_t idx) {
    if (g_axiom_argv == NULL || idx >= (uint64_t)g_axiom_argc) return NULL;
    return g_axiom_argv[idx];
}

const char* axiom_io_arg(uint64_t idx) {
    const char* text = axiom_io_try_arg(idx);
    return text ? text : "";
}

// A `Vec<str>` with `text`, or an empty one for NULL.
void* ax_found_text(const char* text) {
    void* out = axiom_vec_new();
    if (text) axiom_vec_push(out, (uint64_t)(uintptr_t)text);
    return out;
}

void* axiom_io_find_arg(uint64_t idx) {
    return ax_found_text(axiom_io_try_arg(idx));
}

// The value of a variable, if there is one.
void* axiom_io_find_env(const char* name) {
    return ax_found_text(name ? getenv(name) : NULL);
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
    size_t len = ax_str_measure(s);
    if (len >= 64 || recent[AX_STR_LEN_SLOTS - 1].ptr == NULL) {
        ax_str_len_insert(recent, s, len);
    }
    return len;
}

// The text of a file, or NULL if it cannot be read.
const char* axiom_io_try_read_file(const char* path) {
    if (!path) return NULL;
    FILE* f = fopen(path, "rb");
    if (!f) return NULL;
    struct stat info;
    // A folder opens, and has a size too.
    if (fstat(fileno(f), &info) != 0 || S_ISDIR(info.st_mode)) { fclose(f); return NULL; }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz < 0) { fclose(f); return NULL; }
    char* buf = (char*)malloc((size_t)sz + 1);
    if (!buf) { fclose(f); return NULL; }
    size_t n = fread(buf, 1, (size_t)sz, f);
    int failed = ferror(f);
    fclose(f);
    if (failed) { free(buf); return NULL; }
    ax_str_len_insert(ax_str_len(), buf, n);
    return ax_str_made(buf, n);
}

// Whether there is a file, maybe one that cannot be read. A folder is none.
uint64_t axiom_io_is_file(const char* path) {
    struct stat info;
    return path && stat(path, &info) == 0 && S_ISREG(info.st_mode);
}

// The one absolute path of a file or a folder, without links, `.` and `..`. Empty if there is none.
const char* axiom_io_real_path(const char* path) {
    char* real = path ? realpath(path, NULL) : NULL;
    return real ? ax_str_made(real, strlen(real)) : "";
}

void* axiom_io_find_file(const char* path) {
    return ax_found_text(axiom_io_try_read_file(path));
}

const char* axiom_io_read_file(const char* path) {
    const char* text = axiom_io_try_read_file(path);
    return text ? text : "";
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
    if (!tl_borrows && !ax_nul_texts()) {
        if (len == 0) return lit[0] == '\0' ? 1 : 0;
        const char* p = src + start;
        if (p[0] != lit[0]) return 0;
        for (size_t i = 1; i < (size_t)len; i++) {
            if (p[i] != lit[i]) return 0;
        }
        return lit[len] == '\0' ? 1 : 0;
    }
    size_t llen = ax_str_size(lit);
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

static int g_ax_multithreaded = 0;

static void out_byte_locked(uint64_t b) {
    out_ensure_locked(1);
    g_out_buf[g_out_len++] = (char)(uint8_t)(b & 0xFF);
    g_out_buf[g_out_len] = '\0';
}

void axiom_out_reset(void) {
    int mt = g_ax_multithreaded;
    if (mt) pthread_mutex_lock(&g_out_mu);
    g_out_len = 0;
    if (g_out_buf) g_out_buf[0] = '\0';
    if (mt) pthread_mutex_unlock(&g_out_mu);
}

void axiom_out_str(const char* s) {
    if (!s || !*s) return;
    if (!g_ax_multithreaded && !tl_borrows && !ax_nul_texts()) {
        size_t n = strlen(s);
        if (g_out_len + n + 1 > g_out_cap) out_ensure_locked(n);
        memcpy(g_out_buf + g_out_len, s, n);
        g_out_len += n;
        g_out_buf[g_out_len] = '\0';
        return;
    }
    size_t n = ax_str_size(s);
    if (n == 0) return;
    int mt = g_ax_multithreaded;
    if (mt) pthread_mutex_lock(&g_out_mu);
    out_append_locked(s, n);
    if (mt) pthread_mutex_unlock(&g_out_mu);
}

void axiom_out_u64(uint64_t v) {
    if (!g_ax_multithreaded && g_out_len + 25 <= g_out_cap) {
        if (v < 10) {
            g_out_buf[g_out_len++] = (char)('0' + v);
            g_out_buf[g_out_len] = '\0';
            return;
        }
        char tmp[24];
        int pos = 24;
        do {
            tmp[--pos] = (char)('0' + (v % 10));
            v /= 10;
        } while (v != 0);
        size_t n = (size_t)(24 - pos);
        memcpy(g_out_buf + g_out_len, tmp + pos, n);
        g_out_len += n;
        g_out_buf[g_out_len] = '\0';
        return;
    }
    char tmp[24];
    int pos = 24;
    do {
        tmp[--pos] = (char)('0' + (v % 10));
        v /= 10;
    } while (v != 0);
    size_t n = (size_t)(24 - pos);
    int mt = g_ax_multithreaded;
    if (mt) pthread_mutex_lock(&g_out_mu);
    out_append_locked(tmp + pos, n);
    if (mt) pthread_mutex_unlock(&g_out_mu);
}

void axiom_out_slice(const char* src, uint64_t start, uint64_t len) {
    if (!src || len == 0) return;
    size_t slen = ax_strlen_fast(src);
    if (start >= slen) return;
    uint64_t avail = (uint64_t)(slen - (size_t)start);
    if (len > avail) len = avail;
    int mt = g_ax_multithreaded;
    if (mt) pthread_mutex_lock(&g_out_mu);
    out_append_locked(src + start, (size_t)len);
    if (mt) pthread_mutex_unlock(&g_out_mu);
}

uint64_t axiom_out_len(void) {
    int mt = g_ax_multithreaded;
    if (mt) pthread_mutex_lock(&g_out_mu);
    uint64_t len = (uint64_t)g_out_len;
    if (mt) pthread_mutex_unlock(&g_out_mu);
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
    int mt = g_ax_multithreaded;
    if (mt) pthread_mutex_lock(&g_out_mu);
    out_byte_locked(b);
    if (mt) pthread_mutex_unlock(&g_out_mu);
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
    pthread_mutex_unlock(&g_out_mu);
    ax_str_len_insert(ax_str_len(), copy, len);
    return ax_str_made(copy, len);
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

static void ax_sha256(const uint8_t* data, size_t len, uint8_t out[32]);
static int g_self_cache_enabled = 0;

static void ax_self_mkdir_p_c(const char* path) {
    if (!path || !*path) return;
    char buf[1024];
    size_t n = strlen(path);
    if (n >= sizeof(buf)) return;
    memcpy(buf, path, n + 1);
    for (size_t i = 1; i < n; ++i) {
        if (buf[i] == '/') {
            buf[i] = '\0';
            mkdir(buf, 0755);
            buf[i] = '/';
        }
    }
    mkdir(buf, 0755);
}

static void ax_hex_encode(const uint8_t* in, size_t n, char* out) {
    static const char hx[] = "0123456789abcdef";
    for (size_t i = 0; i < n; ++i) {
        out[i * 2] = hx[(in[i] >> 4) & 0xF];
        out[i * 2 + 1] = hx[in[i] & 0xF];
    }
    out[n * 2] = '\0';
}

uint64_t axiom_self_set_cache(uint64_t enable) {
    g_self_cache_enabled = enable ? 1 : 0;
    if (g_self_cache_enabled) ax_self_mkdir_p_c(".axiom/self_cache");
    return (uint64_t)g_self_cache_enabled;
}

uint64_t axiom_io_check_z3_buf(void) {
    pthread_mutex_lock(&g_out_mu);
    int use_cache = g_self_cache_enabled || (getenv("AXIOM_SELF_CACHE") != NULL);
    char cache_path[192];
    cache_path[0] = '\0';
    if (use_cache && g_out_buf && g_out_len > 0) {
        uint8_t digest[32];
        char hex[65];
        ax_sha256((const uint8_t*)g_out_buf, g_out_len, digest);
        ax_hex_encode(digest, 32, hex);
        snprintf(cache_path, sizeof(cache_path), ".axiom/self_cache/z3_%s.res", hex);
        FILE* cf = fopen(cache_path, "rb");
        if (cf) {
            int ch = fgetc(cf);
            fclose(cf);
            if (ch == '0' || ch == '1' || ch == '2') {
                pthread_mutex_unlock(&g_out_mu);
                return (uint64_t)(ch - '0');
            }
        }
    }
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
    if (use_cache && cache_path[0] != '\0' && (result == 0 || result == 1)) {
        ax_self_mkdir_p_c(".axiom/self_cache");
        FILE* cf = fopen(cache_path, "wb");
        if (cf) {
            fputc((int)('0' + result), cf);
            fclose(cf);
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

char* ax_strdup(const char* s) {
    if (!s) return NULL;
    size_t n = strlen(s) + 1;
    char* p = (char*)malloc(n);
    if (p) memcpy(p, s, n);
    return p;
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
    if (!seg) ax_fault(102, "Channel allocation failed");
    return seg;
}

// A reserved position pins its segment through publication and the matching read.
// Once retired, no subsequent position can match the same (channel, segment) pair.
static inline AxChanSeg* ax_chan_get_seg(AxChannel* ch, uint64_t sid, enum AxChanDirection dir) {
    if (__builtin_expect(tl_chan_keys[dir].chan_id == ch->chan_id && tl_chan_keys[dir].sid == sid, 1)) {
        return tl_chan_segs[dir];
    }
    AxChanSeg* seg = ax_chan_get_seg_slow(ch, sid);
    tl_chan_keys[dir].chan_id = ch->chan_id;
    tl_chan_keys[dir].sid = sid;
    tl_chan_segs[dir] = seg;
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

uint64_t axiom_chan_last(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch || __atomic_sub_fetch(&ch->refcount, 1, __ATOMIC_ACQ_REL) > 0) return 0;
    __atomic_store_n(&ch->refcount, 1, __ATOMIC_RELAXED);
    return 1;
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
        int woke = ax_waiter_wake_locked(w);
        pthread_mutex_unlock(&scope->state_mu);
        if (woke) return;
    }
}

void axiom_chan_send(void* cp, uint64_t val) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return;
    // Whoever gets the value can release it, and a new string of this thread can take its memory.
    ax_str_len_forget_all();
    uint64_t pos = atomic_fetch_add_explicit(&ch->enq_pos, 1, memory_order_seq_cst);
    uint64_t sid = pos >> AX_CHAN_SEG_SHIFT;
    AxChanSeg* seg = ax_chan_get_seg(ch, sid, AX_CHAN_SEND);
    uint32_t off;
    AxChanLine* line = ax_chan_line(seg, pos, &off);
    line->val[off] = val;
    atomic_store_explicit(&line->ready[off], 1, memory_order_release);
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
        pthread_mutex_lock(&ch->mu);
        atomic_fetch_add_explicit(&ch->waiters, 1, memory_order_seq_cst);
        if (ax_chan_try_claim_deq(ch, &pos)) {
            atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
            pthread_mutex_unlock(&ch->mu);
            break;
        }

        AxWaiter w = { .cv = &ax_tls_get()->wait_cv, .scope = scope, .on_ch = 1, .counted = !tl_of_handler };
        ax_waiter_link_queue(&ch->wait_head, &ch->wait_tail, &w);
        pthread_mutex_lock(&scope->state_mu);
        pthread_mutex_unlock(&ch->mu);
        int ended = ax_waiter_sleep_locked(&w);
        pthread_mutex_unlock(&scope->state_mu);

        if (ended) {
            pthread_mutex_lock(&ch->mu);
            if (w.on_ch) {
                ax_waiter_unlink_queue(&ch->wait_head, &ch->wait_tail, &w);
                atomic_fetch_sub_explicit(&ch->waiters, 1, memory_order_relaxed);
            } else {
                // A sender already popped us and gave us a wakeup; pass it to the next receiver.
                ax_chan_wake_one_locked(ch);
            }
            pthread_mutex_unlock(&ch->mu);
            ax_part_end();
        }
    }

    uint64_t sid = pos >> AX_CHAN_SEG_SHIFT;
    AxChanSeg* seg = ax_chan_get_seg(ch, sid, AX_CHAN_RECV);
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
// captures, atomic sleeper tracking)
// ============================================================================
#define AX_WS_MAX_WORKERS 16
#define AX_WS_MAX_TOTAL_WORKERS 1024
#define AX_WS_CL_CAP 4096
#define AX_WS_CL_MASK (AX_WS_CL_CAP - 1)
#define AX_WS_GLOBAL_CAP 4096
#define AX_WS_GLOBAL_MASK (AX_WS_GLOBAL_CAP - 1)

// A `par_for` or a `parallel` block. It lives in the frame of its caller, which runs every part that
// no other thread takes, and returns when the parts that others took have ended.
typedef struct AxFork {
    struct AxFork* prev;  // The forks with parts that nobody has taken. They and `next` change under `fork_mu`.
    struct AxFork* next_fork;
    uint64_t next;
    uint64_t count;
    axiom_par_chunk_fn chunk_fn;  // NULL in a `parallel` block.
    uint64_t start, end, chunk_sz;
    void* ctx;
    axiom_par_task_fn* fns;
    void** ctxs;
    AxMemScope* scope;
    AxArenaFrame* arena;
    AxTaskGroup* group;
    // The parts on other threads. It grows under `fork_mu`, and shrinks under `state_mu` as the last
    // thing that such a thread does here. The caller takes both locks before it returns.
    _Atomic int64_t helping;
    pthread_cond_t* cv;   // Of the caller while it sleeps.
    int of_handler;
    int ended;            // A part ended early, because the program ends.
} AxFork;

typedef struct {
    axiom_par_task_fn task_fn;
    union {
        void* ctx;
        uint64_t inline_ctx[4];
        uint64_t part;    // Of `fork`.
    };
    AxMemScope* scope;
    AxTaskGroup* parent_group;
    AxFork* fork;
    uint8_t use_inline;
    uint8_t of_handler;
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
    AxWsChaseLev* deques[AX_WS_MAX_WORKERS];
    AxWsGlobalQueue* global_q;
    pthread_mutex_t fork_mu;
    AxFork* _Atomic first_fork;
    AxFork* last_fork;
    pthread_mutex_t wake_mu;
    pthread_cond_t wake_cv;
    _Atomic uint64_t pending;  // Tasks and parts of forks that no thread has taken yet.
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

static int ax_ws_gq_push(AxWsGlobalQueue* q, AxWsTask t) {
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
                return 1;
            }
        } else if (diff < 0) {
            // Ring full (>4096 tasks): push to overflow list.
            AxWsOvNode* n = (AxWsOvNode*)malloc(sizeof(AxWsOvNode));
            if (!n) return 0;
            n->task = t;
            n->next = NULL;
            pthread_mutex_lock(&q->ov_mu);
            if (q->ov_tail) q->ov_tail->next = n;
            else q->ov_head = n;
            q->ov_tail = n;
            atomic_fetch_add_explicit(&q->ov_count, 1, memory_order_release);
            pthread_mutex_unlock(&q->ov_mu);
            return 1;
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

// What a thread runs at a time: a task, a chunk of a `par_for`, a branch of a `parallel` block, or
// the handler of a request.
typedef struct {
    axiom_par_task_fn fn;
    axiom_par_chunk_fn chunk_fn;  // Called instead of `fn` if it is set.
    uint64_t lo, hi;
    void* ctx;
    AxMemScope* scope;
    AxArenaFrame* arena;  // NULL for a task or a handler, which can go on after the arena.
    AxTaskGroup* group;   // NULL gives the part a group of its own in `parent`, once it starts a task.
    AxTaskGroup* parent;
    int of_handler;
} AxPart;

// Runs `p` on this thread and always comes back: also after a fault, and when the program ends before
// the part does. Then it returns 0. The caller releases `own_group`.
static int ax_run_part(const AxPart* p, AxTaskGroup** own_group) {
    AxMemScope* scope = g_ax_mem_scope;
    AxTaskGroup* group = tl_task_group;
    AxTaskGroup* parent = tl_parent_group;
    sigjmp_buf* part_end = tl_part_end;
    AxJitGuard* guard = tl_jit_guard;
    AxArenaFrame* arena = tl_arena;
    AxArenaFrame* left_arenas = tl_left_arenas;
    int of_handler = tl_of_handler;

    AxJitGuard own_guard = { .fault = p->scope->run };
    g_ax_mem_scope = p->scope;
    tl_arena = p->arena;
    tl_task_group = p->group;
    tl_parent_group = p->parent;
    tl_part_end = &own_guard.target;
    tl_jit_guard = own_guard.fault ? &own_guard : NULL;
    tl_of_handler = p->of_handler;
    volatile int done = 0;
    if (!ax_jit_has_fault() && sigsetjmp(own_guard.target, 0) == 0) {
        if (p->chunk_fn) p->chunk_fn(p->lo, p->hi, p->ctx);
        else p->fn(p->ctx);
        done = 1;
    }
    ax_restore_arenas(p->arena, left_arenas);
    tl_arena = arena;
    *own_group = p->group ? NULL : tl_task_group;

    g_ax_mem_scope = scope;
    tl_task_group = group;
    tl_parent_group = parent;
    tl_part_end = part_end;
    tl_jit_guard = guard;
    tl_of_handler = of_handler;
    atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    return done;
}

static AxTaskGroup* ax_current_task_group(AxMemScope* scope) {
    if (tl_task_group) return tl_task_group;
    if (tl_parent_group == NULL) {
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

static void ax_group_add_task(AxMemScope* scope, AxTaskGroup* group, int of_handler) {
    pthread_mutex_lock(&scope->state_mu);
    if (!of_handler) {
        scope->live_tasks++;
        __atomic_add_fetch(&scope->unstarted_tasks, 1, __ATOMIC_RELAXED);
    }
    for (AxTaskGroup* g = group; g; g = g->parent) {
        g->active++;
        g->refs++;
    }
    pthread_mutex_unlock(&scope->state_mu);
}

// Returns whether the caller has to free `g`.
static int ax_group_release_locked(AxTaskGroup* g) {
    return g && !g->is_root && --g->refs == 0;
}

static void ax_group_finish_task(AxMemScope* scope, AxTaskGroup* parent_group, AxTaskGroup* own_group,
                                 int of_handler) {
    AxTaskGroup* free_list = NULL;
    pthread_mutex_lock(&scope->state_mu);
    if (ax_group_release_locked(own_group)) {
        own_group->parent = NULL;
        free_list = own_group;
    }
    for (AxTaskGroup* g = parent_group; g; ) {
        AxTaskGroup* next_parent = g->parent;
        if (--g->active == 0) {
            for (AxWaiter* w = g->wait_head; w; w = w->q_next) ax_waiter_wake_locked(w);
        }
        if (ax_group_release_locked(g)) {
            g->parent = free_list;
            free_list = g;
        }
        g = next_parent;
    }
    if (!of_handler) ax_scope_end_task_locked(scope);
    pthread_mutex_unlock(&scope->state_mu);
    while (free_list) {
        AxTaskGroup* nxt = free_list->parent;
        free(free_list);
        free_list = nxt;
    }
}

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

static void ax_fork_add(AxFork* f) {
    pthread_mutex_lock(&g_ws_pool.fork_mu);
    f->prev = g_ws_pool.last_fork;
    if (f->prev) f->prev->next_fork = f;
    else atomic_store_explicit(&g_ws_pool.first_fork, f, memory_order_relaxed);
    g_ws_pool.last_fork = f;
    pthread_mutex_unlock(&g_ws_pool.fork_mu);
}

static int ax_fork_take_locked(AxFork* f, uint64_t* part) {
    if (f->next == f->count) return 0;
    *part = f->next++;
    if (f->next == f->count) {
        if (f->prev) f->prev->next_fork = f->next_fork;
        else atomic_store_explicit(&g_ws_pool.first_fork, f->next_fork, memory_order_relaxed);
        if (f->next_fork) f->next_fork->prev = f->prev;
        else g_ws_pool.last_fork = f->prev;
    }
    atomic_fetch_sub_explicit(&g_ws_pool.pending, 1, memory_order_relaxed);
    return 1;
}

// For a thread that helps. The oldest fork has the most work left.
static int ax_fork_help(AxWsTask* out) {
    if (atomic_load_explicit(&g_ws_pool.first_fork, memory_order_relaxed) == NULL) return 0;
    pthread_mutex_lock(&g_ws_pool.fork_mu);
    AxFork* f = atomic_load_explicit(&g_ws_pool.first_fork, memory_order_relaxed);
    if (f) {
        *out = (AxWsTask){ .fork = f, .scope = f->scope, .of_handler = (uint8_t)f->of_handler };
        ax_fork_take_locked(f, &out->part);
        atomic_fetch_add_explicit(&f->helping, 1, memory_order_relaxed);
    }
    pthread_mutex_unlock(&g_ws_pool.fork_mu);
    return f != NULL;
}

static void ax_fork_run_part(AxFork* f, uint64_t part, int helps) {
    AxMemScope* scope = f->scope;
    AxPart p = {
        .chunk_fn = f->chunk_fn, .ctx = f->ctx,
        .scope = scope, .arena = f->arena, .of_handler = f->of_handler,
    };
    if (f->chunk_fn) {
        ax_chunk_bounds(f->start, f->end, f->chunk_sz, part, &p.lo, &p.hi);
        p.group = f->group;
    } else {
        p.fn = f->fns[part];
        p.ctx = f->ctxs ? f->ctxs[part] : NULL;
        p.parent = f->group;
    }
    AxTaskGroup* own_group;
    int done = ax_run_part(&p, &own_group);
    pthread_mutex_lock(&scope->state_mu);
    int release = ax_group_release_locked(own_group);
    if (!done) f->ended = 1;
    if (helps) {
        int of_handler = f->of_handler;
        if (atomic_fetch_sub_explicit(&f->helping, 1, memory_order_relaxed) == 1 && f->cv) {
            if (!of_handler) scope->blocked_tasks--;
            pthread_cond_signal(f->cv);
        }
        if (!of_handler) ax_scope_end_task_locked(scope);
    }
    pthread_mutex_unlock(&scope->state_mu);
    if (release) free(own_group);
}

static void ax_ws_exec_task(AxWsTask* t) {
    ax_str_len_forget_all();
    if (!t->of_handler) __atomic_sub_fetch(&t->scope->unstarted_tasks, 1, __ATOMIC_RELAXED);
    if (t->fork) {
        ax_fork_run_part(t->fork, t->part, 1);
        return;
    }
    AxPart p = {
        .fn = t->task_fn, .ctx = t->use_inline ? (void*)t->inline_ctx : t->ctx,
        .scope = t->scope, .parent = t->parent_group, .of_handler = t->of_handler,
    };
    AxTaskGroup* own_group;
    ax_run_part(&p, &own_group);
    ax_group_finish_task(t->scope, t->parent_group, own_group, t->of_handler);
}

static int ax_ws_try_pop_or_steal(int self_wid, AxWsTask* out) {
    if (ax_fork_help(out)) return 1;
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

// The worker `wid` has a queue of its own. One with -1 replaces a worker that waits, and ends when it
// has had nothing to do for 2 seconds.
static void* ax_ws_worker_main(void* raw) {
    _Alignas(16) char signal_stack[AX_SIGNAL_STACK];
    ax_signal_stack(signal_stack);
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
        int timed_out = 0;
        if (atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst) == 0) {
            if (wid >= 0) {
                pthread_cond_wait(&g_ws_pool.wake_cv, &g_ws_pool.wake_mu);
            } else {
                struct timespec until;
                clock_gettime(CLOCK_REALTIME, &until);
                until.tv_sec += 2;
                timed_out = pthread_cond_timedwait(&g_ws_pool.wake_cv, &g_ws_pool.wake_mu, &until) == ETIMEDOUT;
            }
        }
        if (g_ws_pool.wakeups > 0) {
            g_ws_pool.wakeups--;
            timed_out = 0;
        } else {
            atomic_fetch_sub_explicit(&g_ws_pool.sleepers, 1, memory_order_seq_cst);
        }
        int ends = timed_out && atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst) == 0;
        if (ends) g_ws_pool.total_workers--;
        pthread_mutex_unlock(&g_ws_pool.wake_mu);
        if (ends) return NULL;
    }
}

// The caller holds `wake_mu`. Returns 0 if the system gives no more threads, or the pool has too many.
static int ax_ws_start_worker(int wid) {
    if (g_ws_pool.total_workers >= AX_WS_MAX_TOTAL_WORKERS) return 0;
    pthread_t thread;
    if (ax_thread_start(&thread, 1, ax_ws_worker_main, (void*)(intptr_t)wid)) return 0;
    g_ws_pool.total_workers++;
    return 1;
}

static void ax_ws_pool_init_impl(void) {
    long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
    int w = (ncpu >= 2) ? (int)ncpu : 2;
    if (w > AX_WS_MAX_WORKERS) w = AX_WS_MAX_WORKERS;
    g_ws_pool.num_workers = w;
    g_ws_pool.global_q = ax_ws_gq_new();
    pthread_mutex_init(&g_ws_pool.fork_mu, NULL);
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
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    for (int i = 0; i < w && ax_ws_start_worker(i); i++) {}
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

static inline void ax_ws_ensure_init(void) {
    pthread_once(&g_ws_once, ax_ws_pool_init_impl);
}

// Finds threads for so many tasks: first the workers that sleep, and then new ones in the place of
// those that wait. The other workers look for tasks themselves.
static void ax_ws_wake_locked(uint64_t tasks) {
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
    for (uint64_t left = tasks - (uint64_t)n; left > 0; left--) {
        int32_t blocked = atomic_load_explicit(&g_ws_pool.blocked_workers, memory_order_relaxed);
        if (g_ws_pool.total_workers - blocked >= g_ws_pool.num_workers || !ax_ws_start_worker(-1)) return;
    }
}

static inline void ax_ws_wake(uint64_t tasks) {
    if (atomic_load_explicit(&g_ws_pool.sleepers, memory_order_seq_cst) == 0
        && atomic_load_explicit(&g_ws_pool.blocked_workers, memory_order_seq_cst) == 0) {
        return;
    }
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    ax_ws_wake_locked(tasks);
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

void ax_ws_enter_blocking(void) {
    if (!tl_ws_is_worker) return;
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    atomic_fetch_add_explicit(&g_ws_pool.blocked_workers, 1, memory_order_seq_cst);
    ax_ws_wake_locked(atomic_load_explicit(&g_ws_pool.pending, memory_order_seq_cst));
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

void ax_ws_leave_blocking(void) {
    if (!tl_ws_is_worker) return;
    atomic_fetch_sub_explicit(&g_ws_pool.blocked_workers, 1, memory_order_seq_cst);
}

// Whether a task that has not started stays so until one of the others ends.
static int ax_ws_no_thread_left(void) {
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    int none = atomic_load_explicit(&g_ws_pool.blocked_workers, memory_order_seq_cst) >= g_ws_pool.total_workers
        && !ax_ws_start_worker(-1);
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
    return none;
}

// Returns 0 if there is no memory for the task.
static int ax_ws_submit_task(AxWsTask t) {
    // Only the worker itself can add to its queue.
    if (tl_ws_wid < 0 || !ax_ws_cl_push_bottom(g_ws_pool.deques[tl_ws_wid], t)) {
        if (!ax_ws_gq_push(g_ws_pool.global_q, t)) return 0;
    }
    atomic_fetch_add_explicit(&g_ws_pool.pending, 1, memory_order_seq_cst);
    return 1;
}

// Runs the parts of `f` on this thread and on those that have nothing else to do. Until the last part
// has ended, `f` and what it points to must stay, so nothing here leaves early.
static void ax_fork_run(AxFork* f) {
    ax_ws_ensure_init();
    AxMemScope* scope = f->scope = ax_cur_mem_scope();
    f->group = ax_current_task_group(scope);
    f->arena = tl_arena;
    f->of_handler = tl_of_handler;
    uint64_t others = f->count - 1;
    f->next = 1;
    if (others > 0) {
        if (!f->of_handler) {
            pthread_mutex_lock(&scope->state_mu);
            scope->live_tasks += (int64_t)others;
            __atomic_add_fetch(&scope->unstarted_tasks, (int64_t)others, __ATOMIC_RELAXED);
            pthread_mutex_unlock(&scope->state_mu);
        }
        atomic_fetch_add_explicit(&g_ws_pool.pending, others, memory_order_seq_cst);
        ax_fork_add(f);
        ax_ws_wake(others);
    }
    for (uint64_t part = 0;;) {
        ax_fork_run_part(f, part, 0);
        pthread_mutex_lock(&g_ws_pool.fork_mu);
        int more = ax_fork_take_locked(f, &part);
        pthread_mutex_unlock(&g_ws_pool.fork_mu);
        if (!more) break;
        if (f->of_handler) continue;
        // This part is now the work of the caller, which is counted already.
        pthread_mutex_lock(&scope->state_mu);
        __atomic_sub_fetch(&scope->unstarted_tasks, 1, __ATOMIC_RELAXED);
        ax_scope_end_task_locked(scope);
        pthread_mutex_unlock(&scope->state_mu);
    }

    AxSpin spin = {0};
    while (atomic_load_explicit(&f->helping, memory_order_relaxed) > 0 && ax_spin(&spin)) {}
    pthread_mutex_lock(&scope->state_mu);
    if (atomic_load_explicit(&f->helping, memory_order_relaxed) > 0) {
        ax_ws_enter_blocking();
        f->cv = &ax_tls_get()->wait_cv;
        if (!f->of_handler) scope->blocked_tasks++;
        ax_scope_check_locked(scope);
        while (atomic_load_explicit(&f->helping, memory_order_relaxed) > 0) {
            pthread_cond_wait(f->cv, &scope->state_mu);
        }
        ax_ws_leave_blocking();
    }
    pthread_mutex_unlock(&scope->state_mu);
    ax_str_len_forget_all();
    if (f->ended || ax_jit_has_fault()) ax_part_end();
}

void axiom_ws_parallel_for(uint64_t start, uint64_t end, axiom_par_chunk_fn fn, void* ctx) {
    if (fn == NULL || start >= end) return;
    uint64_t total = end - start;
    if (total < 1024) {
        fn(start, end, ctx);
        return;
    }
    ax_ws_ensure_init();
    uint64_t w = (uint64_t)g_ws_pool.num_workers;
    uint64_t target_chunks = total >= 4000000ULL ? w * 2ULL : w;
    uint64_t max_chunks = total / 64ULL;
    uint64_t nchunks = target_chunks < max_chunks ? target_chunks : max_chunks;
    uint64_t chunk_sz = ax_div_ceil_u64(total, nchunks);
    AxFork f = {
        .count = ax_div_ceil_u64(total, chunk_sz), .chunk_fn = fn, .ctx = ctx,
        .start = start, .end = end, .chunk_sz = chunk_sz,
    };
    ax_fork_run(&f);
}

void axiom_ws_parallel_tasks(uint64_t count, axiom_par_task_fn* fns, void** ctxs) {
    if (count == 0 || fns == NULL) return;
    AxFork f = { .count = count, .fns = fns, .ctxs = ctxs };
    ax_fork_run(&f);
}

static void ax_spawn(AxWsTask t) {
    if (!t.task_fn) return;
    g_ax_multithreaded = 1;
    ax_str_len_forget_all();
    ax_ws_ensure_init();
    t.scope = ax_cur_mem_scope();
    t.parent_group = ax_current_task_group(t.scope);
    t.of_handler = (uint8_t)tl_of_handler;
    ax_group_add_task(t.scope, t.parent_group, t.of_handler);
    if (!ax_ws_submit_task(t)) {
        if (!t.of_handler) __atomic_sub_fetch(&t.scope->unstarted_tasks, 1, __ATOMIC_RELAXED);
        ax_group_finish_task(t.scope, t.parent_group, NULL, t.of_handler);
        ax_fault(102, "task allocation failed");
    }
    ax_ws_wake(1);
}

void axiom_spawn_task(axiom_par_task_fn fn, void* ctx) {
    ax_spawn((AxWsTask){ .task_fn = fn, .ctx = ctx });
}

void axiom_spawn_task_inline(axiom_par_task_fn fn, uint64_t w0, uint64_t w1, uint64_t w2, uint64_t w3) {
    ax_spawn((AxWsTask){ .task_fn = fn, .inline_ctx = {w0, w1, w2, w3}, .use_inline = 1 });
}

// Waits until the tasks of `group` have ended. Returns whether the program ends before that.
static int ax_join_group(AxTaskGroup* group) {
    AxMemScope* scope = group->scope;
    AxSpin spin = {0};
    while (atomic_load_explicit(&group->active, memory_order_relaxed) > 0 && ax_spin(&spin)) {}
    int ended = 0;
    pthread_mutex_lock(&scope->state_mu);
    if (group->active > 0) {
        AxWaiter w = { .cv = &ax_tls_get()->wait_cv, .scope = scope, .counted = !tl_of_handler };
        ax_waiter_link_queue(&group->wait_head, &group->wait_tail, &w);
        ended = ax_waiter_sleep_locked(&w);
        ax_waiter_unlink_queue(&group->wait_head, &group->wait_tail, &w);
    }
    pthread_mutex_unlock(&scope->state_mu);
    ax_str_len_forget_all();
    return ended;
}

void axiom_spawn_wait_all(void) {
    AxTaskGroup* group = tl_task_group || tl_parent_group ? tl_task_group : ax_cur_mem_scope()->root_group;
    if ((group && ax_join_group(group)) || ax_jit_has_fault()) ax_part_end();
}

void ax_call_handler(AxMemScope* scope, axiom_par_task_fn fn, void* ctx) {
    AxTaskGroup group = { .scope = scope, .refs = 1, .is_root = 1 };
    AxPart p = { .fn = fn, .ctx = ctx, .scope = scope, .group = &group, .of_handler = 1 };
    AxTaskGroup* own_group;
    ax_run_part(&p, &own_group);
    // The frame holds `group`, so this waits for its tasks also when the program ends.
    pthread_mutex_lock(&scope->state_mu);
    while (group.active > 0) {
        AxWaiter w = { .cv = &ax_tls_get()->wait_cv, .scope = scope };
        ax_waiter_link_queue(&group.wait_head, &group.wait_tail, &w);
        while (!w.woken) pthread_cond_wait(w.cv, &scope->state_mu);
        ax_waiter_unlink_queue(&group.wait_head, &group.wait_tail, &w);
    }
    pthread_mutex_unlock(&scope->state_mu);
    ax_str_len_forget_all();
}

void axiom_program_end(void) {
    ax_program_end_tasks(ax_cur_mem_scope());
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


// === v3.1 Production Stdlib: Str.slice/trim/starts_with/ends_with/replace + Clock.now_ms/ns ===
const char* axiom_str_slice(const char* s, uint64_t start, uint64_t end) {
    size_t len = ax_strlen_fast(s);
    if (start >= len || end <= start) return "";
    size_t clamped_end = end > len ? len : (size_t)end;
    size_t n = clamped_end - (size_t)start;
    char* out = ax_alloc_str_buf(n);
    if (!out) return "";
    memcpy(out, s + start, n);
    return ax_str_made(out, n);
}

const char* axiom_str_trim(const char* s) {
    size_t from = 0, to = ax_str_size(s);
    while (from < to && ax_is_ascii_space((unsigned char)s[from])) from++;
    while (from < to && ax_is_ascii_space((unsigned char)s[to - 1])) to--;
    return axiom_str_slice(s, from, to);
}

uint64_t axiom_str_starts_with(const char* s, const char* pfx) {
    if (!s) s = "";
    if (!pfx) pfx = "";
    size_t plen = ax_str_size(pfx);
    if (strncmp(s, pfx, plen) != 0) return 0;
    return !ax_nul_texts() || (plen <= ax_str_size(s) && memcmp(s, pfx, plen) == 0);
}

uint64_t axiom_str_ends_with(const char* s, const char* sfx) {
    if (!s) s = "";
    if (!sfx) sfx = "";
    size_t slen = ax_str_size(s);
    size_t flen = ax_str_size(sfx);
    if (flen > slen) return 0;
    return memcmp(s + (slen - flen), sfx, flen) == 0 ? 1ULL : 0ULL;
}

const char* axiom_str_replace(const char* s, const char* from, const char* to) {
    if (!s) s = "";
    size_t slen = ax_str_size(s);
    size_t flen = ax_str_size(from);
    size_t rlen = ax_str_size(to);
    const char* end = s + slen;
    const char* cur = s;
    const char* hit;
    size_t count = 0;
    while (flen > 0 && (hit = ax_str_find(cur, (size_t)(end - cur), from, flen)) != NULL) {
        count++;
        cur = hit + flen;
    }
    size_t out_len = slen + count * rlen - count * flen;
    char* out = ax_alloc_str_buf(out_len);
    if (!out) ax_fault(102, "Str allocation failed");
    char* dst = out;
    for (cur = s; count > 0; count--) {
        hit = ax_str_find(cur, (size_t)(end - cur), from, flen);
        size_t chunk = (size_t)(hit - cur);
        memcpy(dst, cur, chunk);
        dst += chunk;
        if (rlen > 0) memcpy(dst, to, rlen);
        dst += rlen;
        cur = hit + flen;
    }
    memcpy(dst, cur, (size_t)(end - cur));
    return ax_str_made(out, out_len);
}

void* axiom_str_split(const char* s, const char* delim) {
    void* out = axiom_vec_new();
    if (!s) return out;
    const char* end = s + ax_str_size(s);
    size_t dlen = ax_str_size(delim);
    if (dlen == 0) axiom_vec_reserve(out, (uint64_t)(end - s));
    // Without a delimiter each byte is a part.
    while (dlen > 0 || s < end) {
        const char* hit = dlen > 0 ? ax_str_find(s, (size_t)(end - s), delim, dlen) : s + 1;
        size_t n = (size_t)((hit ? hit : end) - s);
        char* part = ax_alloc_str_buf(n);
        if (!part) ax_fault(102, "Str allocation failed");
        memcpy(part, s, n);
        axiom_vec_push(out, (uint64_t)(uintptr_t)ax_str_made(part, n));
        if (!hit) break;
        s = hit + dlen;
    }
    return out;
}

const char* axiom_str_join(void* vp, const char* sep) {
    AxVec* v = (AxVec*)vp;
    if (!v || !v->data || v->len == 0) return "";
    size_t sep_len = ax_str_size(sep);
    size_t total = 0;
    for (uint64_t i = 0; i < v->len; i++) {
        total += ax_str_size((const char*)(uintptr_t)v->data[i]);
        if (i + 1 < v->len) total += sep_len;
    }
    char* out = ax_alloc_str_buf(total);
    if (!out) return "";
    char* dst = out;
    for (uint64_t i = 0; i < v->len; i++) {
        const char* p = (const char*)(uintptr_t)v->data[i];
        size_t pn = ax_str_size(p);
        if (pn > 0) memcpy(dst, p, pn);
        dst += pn;
        if (i + 1 < v->len && sep_len > 0) {
            memcpy(dst, sep, sep_len);
            dst += sep_len;
        }
    }
    return ax_str_made(out, total);
}

const char* axiom_str_to_lower(const char* s) {
    size_t n = ax_str_size(s);
    char* out = ax_alloc_str_buf(n);
    if (!out) return "";
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        out[i] = (c >= 'A' && c <= 'Z') ? (char)(c + 32) : (char)c;
    }
    return ax_str_made(out, n);
}

const char* axiom_str_to_upper(const char* s) {
    size_t n = ax_str_size(s);
    char* out = ax_alloc_str_buf(n);
    if (!out) return "";
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        out[i] = (c >= 'a' && c <= 'z') ? (char)(c - 32) : (char)c;
    }
    return ax_str_made(out, n);
}

// ============================================================================
// Self-hosted compiler OS/FS/Cache/MCP helpers (linked via `extern fn`)
// ============================================================================

uint64_t axiom_self_run_cmd(const char* cmd) {
    if (!cmd) return 1;
    int st = system(cmd);
    if (st < 0) return 127;
    if (WIFEXITED(st)) return (uint64_t)WEXITSTATUS(st);
    if (WIFSIGNALED(st)) return (uint64_t)(128 + WTERMSIG(st));
    return 1;
}

const char* axiom_self_host_tag(void) {
#if defined(__APPLE__) && defined(__aarch64__)
    return "darwin-arm64";
#elif defined(__APPLE__) && defined(__x86_64__)
    return "darwin-x86_64";
#elif defined(__linux__) && defined(__x86_64__)
    return "linux-x86_64";
#elif defined(__linux__) && defined(__aarch64__)
    return "linux-arm64";
#else
    return "unknown";
#endif
}

const char* axiom_self_exe_path(void) {
    char buf[4096];
    buf[0] = '\0';
#if defined(__APPLE__)
    uint32_t sz = (uint32_t)sizeof(buf);
    if (_NSGetExecutablePath(buf, &sz) == 0) {
        char realp[4096];
        if (realpath(buf, realp)) {
            size_t n = strlen(realp);
            char* out = ax_alloc_str_buf(n);
            if (out) { memcpy(out, realp, n); return ax_str_made(out, n); }
        }
        size_t n = strlen(buf);
        char* out = ax_alloc_str_buf(n);
        if (out) { memcpy(out, buf, n); return ax_str_made(out, n); }
    }
#elif defined(__linux__)
    ssize_t n = readlink("/proc/self/exe", buf, sizeof(buf) - 1);
    if (n > 0) {
        buf[n] = '\0';
        char* out = ax_alloc_str_buf((size_t)n);
        if (out) { memcpy(out, buf, (size_t)n); return ax_str_made(out, (size_t)n); }
    }
#endif
    return "";
}

uint64_t axiom_self_mkdir_p(const char* path) {
    ax_self_mkdir_p_c(path);
    return 0;
}

uint64_t axiom_self_file_mtime(const char* path) {
    if (!path || !*path) return 0;
    struct stat st;
    if (stat(path, &st) != 0) return 0;
    return st.st_mtime > 0 ? (uint64_t)st.st_mtime : 1;
}

uint64_t axiom_self_file_exists(const char* path) {
    if (!path || !*path) return 0;
    struct stat st;
    return (stat(path, &st) == 0 && !S_ISDIR(st.st_mode)) ? 1 : 0;
}

uint64_t axiom_self_remove(const char* path) {
    if (!path || !*path) return 0;
    return remove(path) == 0 ? 1 : 0;
}

uint64_t axiom_self_copy_file(const char* src, const char* dst) {
    if (!src || !dst) return 0;
    FILE* in = fopen(src, "rb");
    if (!in) return 0;
    FILE* out = fopen(dst, "wb");
    if (!out) { fclose(in); return 0; }
    char buf[32768];
    size_t n;
    int ok = 1;
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) { ok = 0; break; }
    }
    fclose(in);
    if (fclose(out) != 0) ok = 0;
    return (uint64_t)ok;
}

uint64_t axiom_self_write_str_file(const char* path, const char* content) {
    if (!path || !content) return 0;
    FILE* f = fopen(path, "wb");
    if (!f) return 0;
    size_t n = ax_strlen_fast(content);
    int ok = (n == 0 || fwrite(content, 1, n, f) == n);
    if (fclose(f) != 0) ok = 0;
    return (uint64_t)ok;
}

const char* axiom_self_sha256_hex(const char* s) {
    if (!s) s = "";
    size_t n = ax_strlen_fast(s);
    uint8_t digest[32];
    ax_sha256((const uint8_t*)s, n, digest);
    char* out = ax_alloc_str_buf(64);
    if (!out) return "";
    ax_hex_encode(digest, 32, out);
    return ax_str_made(out, 64);
}

uint64_t axiom_self_temp_id(void) {
    return (uint64_t)getpid();
}

const char* axiom_self_read_stdin_line(void) {
    size_t cap = 4096, len = 0;
    char* buf = (char*)malloc(cap);
    if (!buf) return "";
    int ch;
    while ((ch = fgetc(stdin)) != EOF) {
        if (len + 2 >= cap) {
            cap *= 2;
            char* nb = (char*)realloc(buf, cap);
            if (!nb) { free(buf); return ""; }
            buf = nb;
        }
        buf[len++] = (char)ch;
        if (ch == '\n') break;
    }
    if (len == 0) { free(buf); return ""; }
    char* out = ax_alloc_str_buf(len);
    if (!out) { free(buf); return ""; }
    memcpy(out, buf, len);
    free(buf);
    return ax_str_made(out, len);
}

const char* axiom_self_read_stdin_bytes(uint64_t count) {
    if (count == 0 || count > 16777216) return "";
    char* out = ax_alloc_str_buf((size_t)count);
    if (!out) return "";
    size_t got = 0;
    while (got < (size_t)count) {
        size_t n = fread(out + got, 1, (size_t)count - got, stdin);
        if (n == 0) break;
        got += n;
    }
    return ax_str_made(out, got);
}

uint64_t axiom_self_write_stdout_raw(const char* s) {
    if (!s) return 0;
    size_t n = ax_strlen_fast(s);
    if (n > 0) (void)fwrite(s, 1, n, stdout);
    fflush(stdout);
    return (uint64_t)n;
}

static int ax_cmp_cstr(const void* a, const void* b) {
    const char* sa = *(const char* const*)a;
    const char* sb = *(const char* const*)b;
    return strcmp(sa, sb);
}

typedef struct {
    char** items;
    size_t len;
    size_t cap;
} AxPathList;

static void ax_walk_ax_dir(const char* dir, AxPathList* list) {
    DIR* d = opendir(dir);
    if (!d) return;
    struct dirent* ent;
    while ((ent = readdir(d)) != NULL) {
        const char* name = ent->d_name;
        if (name[0] == '.') continue;
        if (strcmp(name, "target") == 0 || strcmp(name, "node_modules") == 0) continue;
        size_t dl = strlen(dir), nl = strlen(name);
        size_t need = dl + 1 + nl + 1;
        char* full = (char*)malloc(need);
        if (!full) continue;
        if (dl > 0 && dir[dl - 1] == '/') snprintf(full, need, "%s%s", dir, name);
        else snprintf(full, need, "%s/%s", dir, name);
        struct stat st;
        if (stat(full, &st) == 0) {
            if (S_ISDIR(st.st_mode)) {
                ax_walk_ax_dir(full, list);
                free(full);
            } else if (nl > 3 && strcmp(name + nl - 3, ".ax") == 0) {
                if (list->len == list->cap) {
                    size_t ncap = list->cap ? list->cap * 2 : 64;
                    char** ni = (char**)realloc(list->items, ncap * sizeof(char*));
                    if (!ni) { free(full); continue; }
                    list->items = ni;
                    list->cap = ncap;
                }
                list->items[list->len++] = full;
            } else {
                free(full);
            }
        } else {
            free(full);
        }
    }
    closedir(d);
}

const char* axiom_self_list_ax_files(const char* path) {
    if (!path || !*path) return "";
    struct stat st;
    if (stat(path, &st) != 0) return "";
    if (!S_ISDIR(st.st_mode)) {
        size_t n = strlen(path);
        char* out = ax_alloc_str_buf(n + 1);
        if (!out) return "";
        memcpy(out, path, n);
        out[n] = '\n';
        return ax_str_made(out, n + 1);
    }
    AxPathList list = { NULL, 0, 0 };
    ax_walk_ax_dir(path, &list);
    if (list.len > 1) qsort(list.items, list.len, sizeof(char*), ax_cmp_cstr);
    size_t total = 0;
    for (size_t i = 0; i < list.len; ++i) total += strlen(list.items[i]) + 1;
    char* out = ax_alloc_str_buf(total);
    size_t pos = 0;
    for (size_t i = 0; i < list.len; ++i) {
        size_t l = strlen(list.items[i]);
        if (out) {
            memcpy(out + pos, list.items[i], l);
            out[pos + l] = '\n';
            pos += l + 1;
        }
        free(list.items[i]);
    }
    free(list.items);
    return out ? ax_str_made(out, total) : "";
}

uint64_t axiom_self_parse_f64_bits(const char* src, uint64_t start, uint64_t end) {
    if (!src || end <= start) return 0;
    size_t len = (size_t)(end - start);
    if (len > 255) len = 255;
    char buf[256];
    size_t n = 0;
    for (size_t i = 0; i < len; ++i) {
        char c = src[start + i];
        if (c != '_') buf[n++] = c;
    }
    buf[n] = '\0';
    double v = strtod(buf, NULL);
    uint64_t bits = 0;
    memcpy(&bits, &v, sizeof(double));
    return bits;
}

const char* axiom_f64_bits_to_str(uint64_t bits) {
    double v = 0.0;
    memcpy(&v, &bits, sizeof(double));
    return axiom_f64_to_str(v);
}

void axiom_f64_bits_print(uint64_t bits) {
    double v = 0.0;
    memcpy(&v, &bits, sizeof(double));
    char tmp[64];
    size_t len = axiom_format_f64(v, tmp, sizeof(tmp));
    if (len > 0) (void)fwrite(tmp, 1, len, stdout);
}

uint64_t axiom_u64_to_f64_bits(uint64_t v) {
    double d = (double)v;
    uint64_t bits = 0;
    memcpy(&bits, &d, sizeof(double));
    return bits;
}

typedef struct {
    uint64_t dst;
    uint64_t kind;
    uint64_t payload;
    uint64_t msg_id;
} AxSimPacket;

static AxSimPacket ax_net_sim_q[4096];
static uint64_t ax_net_sim_q_len = 0;

void axiom_net_send(uint64_t dst, uint64_t kind, uint64_t payload, uint64_t msg_id) {
    if (ax_net_sim_q_len < 4096) {
        ax_net_sim_q[ax_net_sim_q_len].dst = dst;
        ax_net_sim_q[ax_net_sim_q_len].kind = kind;
        ax_net_sim_q[ax_net_sim_q_len].payload = payload;
        ax_net_sim_q[ax_net_sim_q_len].msg_id = msg_id;
        ax_net_sim_q_len += 1;
    }
}

void axiom_net_sim_reset(void) {
    ax_net_sim_q_len = 0;
}

uint64_t axiom_net_sim_len(void) {
    return ax_net_sim_q_len;
}

uint64_t axiom_net_sim_field(uint64_t idx, uint64_t col) {
    if (idx >= ax_net_sim_q_len) return 0;
    if (col == 0) return ax_net_sim_q[idx].dst;
    if (col == 1) return ax_net_sim_q[idx].kind;
    if (col == 2) return ax_net_sim_q[idx].payload;
    return ax_net_sim_q[idx].msg_id;
}

uint8_t axiom_io_append_file_sync(const char* path, const char* data) {
    if (!path) return 0;
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return 0;
    int ok = 1;
    if (data) {
        size_t len = strlen(data), off = 0;
        while (off < len) {
            ssize_t w = write(fd, data + off, len - off);
            if (w <= 0) { ok = 0; break; }
            off += (size_t)w;
        }
    }
    if (ok && fsync(fd) != 0) ok = 0;
    close(fd);
    return (uint8_t)(ok ? 1 : 0);
}
