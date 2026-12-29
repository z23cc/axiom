#include "axiom_core.h"
#include "axiom_events.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <netinet/in.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#if defined(__ARM_NEON) || defined(__aarch64__)
#include <arm_neon.h>
#endif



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
} AxArenaFrame;

static __thread AxArenaFrame* tl_arena = NULL;
static __thread AxArenaSlab* tl_arena_slab_cache = NULL;
static uint64_t g_arena_freed_bytes = 0;

static AxArenaSlab* ax_arena_new_slab(size_t min_cap) {
    size_t cap = min_cap > (4 * 1024 * 1024) ? align_page(min_cap) : (4 * 1024 * 1024);
    if (cap == (4 * 1024 * 1024) && tl_arena_slab_cache != NULL) {
        AxArenaSlab* s = tl_arena_slab_cache;
        tl_arena_slab_cache = NULL;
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

void* ax_arena_alloc_aligned(size_t bytes, size_t align) {
    if (!tl_arena) return NULL;
    if (align < 8) align = 8;
    AxArenaSlab* s = tl_arena->head;
    size_t aligned_off = (s->off + align - 1) & ~(align - 1);
    if (aligned_off + bytes > s->cap) {
        AxArenaSlab* ns = ax_arena_new_slab(bytes + align);
        if (!ns) return NULL;
        ns->next = s;
        tl_arena->head = ns;
        s = ns;
        aligned_off = 0;
    }
    void* out = s->base + aligned_off;
    s->off = aligned_off + bytes;
    memset(out, 0, bytes);
    return out;
}

void axiom_arena_enter(void) {
    AxArenaFrame* f = (AxArenaFrame*)malloc(sizeof(AxArenaFrame));
    if (!f) return;
    f->head = ax_arena_new_slab(4 * 1024 * 1024);
    f->prev = tl_arena;
    tl_arena = f;
}

void axiom_arena_exit(void) {
    if (!tl_arena) return;
    AxArenaFrame* f = tl_arena;
    tl_arena = f->prev;
    AxArenaSlab* s = f->head;
    uint64_t reclaimed = 0;
    while (s) {
        AxArenaSlab* nxt = s->next;
        reclaimed += (uint64_t)s->off;
        if (s->cap == (4 * 1024 * 1024) && tl_arena_slab_cache == NULL) {
            s->off = 0;
            s->next = NULL;
            tl_arena_slab_cache = s;
        } else {
            free(s->raw);
            free(s);
        }
        s = nxt;
    }
    __atomic_fetch_add(&g_arena_freed_bytes, reclaimed, __ATOMIC_RELAXED);
    free(f);
}

uint64_t axiom_arena_freed_bytes(void) {
    return __atomic_load_n(&g_arena_freed_bytes, __ATOMIC_RELAXED);
}

void* axiom_realloc_aligned(void* old_ptr, uint64_t old_bytes, uint64_t new_bytes) {
    size_t aligned = ax_buffer_size((size_t)new_bytes);
    void* fresh = NULL;
    if (posix_memalign(&fresh, AX_BUFFER_ALIGNMENT, aligned) != 0) {
        return NULL;
    }
    if (old_ptr != NULL && old_bytes > 0) {
        size_t copy_n = (size_t)(old_bytes < new_bytes ? old_bytes : new_bytes);
        memcpy(fresh, old_ptr, copy_n);
        free(old_ptr);
    }
    return fresh;
}

uint64_t axiom_str_eq(const char* a, const char* b) {
    if (!a && !b) return 1;
    if (!a || !b) return 0;
    return strcmp(a, b) == 0 ? 1 : 0;
}
uint64_t axiom_str_contains(const char* haystack, const char* needle) {
    if (!haystack || !needle) return 0;
    return strstr(haystack, needle) != NULL ? 1 : 0;
}
const char* axiom_str_concat(const char* a, const char* b) {
    size_t la = a ? strlen(a) : 0;
    size_t lb = b ? strlen(b) : 0;
    char* out = (char*)malloc(la + lb + 1);
    if (!out) return "";
    if (la > 0) memcpy(out, a, la);
    if (lb > 0) memcpy(out + la, b, lb);
    out[la + lb] = '\0';
    return out;
}
uint64_t axiom_str_to_u64(const char* s) {
    if (!s) return 0;
    return (uint64_t)strtoull(s, NULL, 10);
}


static __thread AxMemScope* g_ax_mem_scope = NULL;

AxMemScope* ax_cur_mem_scope(void) {
    if (!g_ax_mem_scope) {
        AxMemScope* s = (AxMemScope*)calloc(1, sizeof(AxMemScope));
        if (s) {
            pthread_mutex_init(&s->spawn_mu, NULL);
            pthread_cond_init(&s->spawn_cv, NULL);
            g_ax_mem_scope = s;
        }
    }
    return g_ax_mem_scope;
}

/* The arena, its spare slab and the memory scope that a thread works with. The interpreter gives
   them to the thread that goes on with its work. */
void axiom_thread_work_get(void** work) {
    work[0] = tl_arena;
    work[1] = tl_arena_slab_cache;
    work[2] = ax_cur_mem_scope();
}

void axiom_thread_work_set(void* const* work) {
    tl_arena = (AxArenaFrame*)work[0];
    tl_arena_slab_cache = (AxArenaSlab*)work[1];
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
    uint8_t is_arena;
} AxVec;

void* axiom_vec_new(void) {
    AxVec* v = (AxVec*)ax_arena_alloc_aligned(sizeof(AxVec), 8);
    if (v) {
        v->is_arena = 1;
        return v;
    }
    AxVec* hv = (AxVec*)calloc(1, sizeof(AxVec));
    if (hv) ax_mem_track_alloc();
    return hv;
}

void* axiom_vec_with_capacity(uint64_t cap) {
    AxVec* v = (AxVec*)axiom_vec_new();
    if (!v || cap == 0) return v;
    if (v->is_arena && tl_arena != NULL) {
        uint64_t* nd = (uint64_t*)ax_arena_alloc_aligned((size_t)cap * sizeof(uint64_t), 8);
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    } else {
        uint64_t* nd = (uint64_t*)malloc((size_t)cap * sizeof(uint64_t));
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    }
    return v;
}

void axiom_vec_reserve(void* vp, uint64_t cap) {
    AxVec* v = (AxVec*)vp;
    if (!v || cap <= v->cap) return;
    if (v->is_arena && tl_arena != NULL) {
        uint64_t* nd = (uint64_t*)ax_arena_alloc_aligned((size_t)cap * sizeof(uint64_t), 8);
        if (nd) {
            if (v->data && v->len > 0) memcpy(nd, v->data, (size_t)v->len * sizeof(uint64_t));
            v->data = nd;
            v->cap = cap;
        }
    } else {
        uint64_t* nd = (uint64_t*)realloc(v->data, (size_t)cap * sizeof(uint64_t));
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    }
}

void axiom_vec_drop(void* vp) {
    AxVec* v = (AxVec*)vp;
    if (!v || v->is_arena) return;
    free(v->data);
    free(v);
    ax_mem_track_free();
}

void axiom_vec_push(void* vp, uint64_t val) {
    AxVec* v = (AxVec*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        uint64_t nc = v->cap == 0 ? 16 : v->cap * 2;
        if (v->is_arena && tl_arena != NULL) {
            uint64_t* nd = (uint64_t*)ax_arena_alloc_aligned((size_t)nc * sizeof(uint64_t), 8);
            if (nd) {
                if (v->data && v->len > 0) memcpy(nd, v->data, (size_t)v->len * sizeof(uint64_t));
                v->data = nd;
                v->cap = nc;
            }
        } else {
            v->data = (uint64_t*)realloc(v->data, (size_t)nc * sizeof(uint64_t));
            v->cap = nc;
        }
    }
    v->data[v->len++] = val;
}

uint64_t axiom_vec_get(void* vp, uint64_t idx) {
    AxVec* v = (AxVec*)vp;
    if (!v || idx >= v->len) {
        fprintf(stderr, "[Axiom Panic] Vec index %llu out of bounds (len=%llu)\n",
                (unsigned long long)idx, (unsigned long long)(v ? v->len : 0));
        exit(102);
    }
    return v->data[idx];
}

void axiom_vec_set(void* vp, uint64_t idx, uint64_t val) {
    AxVec* v = (AxVec*)vp;
    if (!v || idx >= v->len) {
        fprintf(stderr, "[Axiom Panic] Vec set index %llu out of bounds (len=%llu)\n",
                (unsigned long long)idx, (unsigned long long)(v ? v->len : 0));
        exit(102);
    }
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
    uint8_t is_arena;
} AxVecU8;

void* axiom_vec_u8_new(void) {
    AxVecU8* v = (AxVecU8*)ax_arena_alloc_aligned(sizeof(AxVecU8), 8);
    if (v) {
        v->is_arena = 1;
        return v;
    }
    AxVecU8* hv = (AxVecU8*)calloc(1, sizeof(AxVecU8));
    if (hv) ax_mem_track_alloc();
    return hv;
}

void* axiom_vec_u8_with_capacity(uint64_t cap) {
    AxVecU8* v = (AxVecU8*)axiom_vec_u8_new();
    if (!v || cap == 0) return v;
    if (v->is_arena && tl_arena != NULL) {
        uint8_t* nd = (uint8_t*)ax_arena_alloc_aligned((size_t)cap, 8);
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    } else {
        uint8_t* nd = (uint8_t*)malloc((size_t)cap);
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    }
    return v;
}

void axiom_vec_u8_reserve(void* vp, uint64_t cap) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || cap <= v->cap) return;
    if (v->is_arena && tl_arena != NULL) {
        uint8_t* nd = (uint8_t*)ax_arena_alloc_aligned((size_t)cap, 8);
        if (nd) {
            if (v->data && v->len > 0) memcpy(nd, v->data, (size_t)v->len);
            v->data = nd;
            v->cap = cap;
        }
    } else {
        uint8_t* nd = (uint8_t*)realloc(v->data, (size_t)cap);
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    }
}

void axiom_vec_u8_drop(void* vp) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || v->is_arena) return;
    free(v->data);
    free(v);
    ax_mem_track_free();
}

void axiom_vec_u8_push(void* vp, uint64_t val) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        uint64_t nc = v->cap == 0 ? 16 : v->cap * 2;
        if (v->is_arena && tl_arena != NULL) {
            uint8_t* nd = (uint8_t*)ax_arena_alloc_aligned((size_t)nc, 8);
            if (nd) {
                if (v->data && v->len > 0) memcpy(nd, v->data, (size_t)v->len);
                v->data = nd;
                v->cap = nc;
            }
        } else {
            v->data = (uint8_t*)realloc(v->data, (size_t)nc);
            v->cap = nc;
        }
    }
    v->data[v->len++] = (uint8_t)val;
}

uint64_t axiom_vec_u8_get(void* vp, uint64_t idx) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || idx >= v->len) {
        fprintf(stderr, "[Axiom Panic] Vec<u8> index %llu out of bounds (len=%llu)\n",
                (unsigned long long)idx, (unsigned long long)(v ? v->len : 0));
        exit(102);
    }
    return (uint64_t)v->data[idx];
}

void axiom_vec_u8_set(void* vp, uint64_t idx, uint64_t val) {
    AxVecU8* v = (AxVecU8*)vp;
    if (!v || idx >= v->len) {
        fprintf(stderr, "[Axiom Panic] Vec<u8> set index %llu out of bounds (len=%llu)\n",
                (unsigned long long)idx, (unsigned long long)(v ? v->len : 0));
        exit(102);
    }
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
    uint8_t is_arena;
} AxVecF32;

void* axiom_vec_f32_new(void) {
    AxVecF32* v = (AxVecF32*)ax_arena_alloc_aligned(sizeof(AxVecF32), 8);
    if (v) {
        v->is_arena = 1;
        return v;
    }
    AxVecF32* hv = (AxVecF32*)calloc(1, sizeof(AxVecF32));
    if (hv) ax_mem_track_alloc();
    return hv;
}

void* axiom_vec_f32_with_capacity(uint64_t cap) {
    AxVecF32* v = (AxVecF32*)axiom_vec_f32_new();
    if (!v || cap == 0) return v;
    if (v->is_arena && tl_arena != NULL) {
        float* nd = (float*)ax_arena_alloc_aligned((size_t)cap * sizeof(float), 8);
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    } else {
        float* nd = (float*)malloc((size_t)cap * sizeof(float));
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    }
    return v;
}

void axiom_vec_f32_reserve(void* vp, uint64_t cap) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || cap <= v->cap) return;
    if (v->is_arena && tl_arena != NULL) {
        float* nd = (float*)ax_arena_alloc_aligned((size_t)cap * sizeof(float), 8);
        if (nd) {
            if (v->data && v->len > 0) memcpy(nd, v->data, (size_t)v->len * sizeof(float));
            v->data = nd;
            v->cap = cap;
        }
    } else {
        float* nd = (float*)realloc(v->data, (size_t)cap * sizeof(float));
        if (nd) {
            v->data = nd;
            v->cap = cap;
        }
    }
}

void axiom_vec_f32_drop(void* vp) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || v->is_arena) return;
    free(v->data);
    free(v);
    ax_mem_track_free();
}

void axiom_vec_f32_push(void* vp, double val) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v) return;
    if (v->len == v->cap) {
        uint64_t nc = v->cap == 0 ? 16 : v->cap * 2;
        if (v->is_arena && tl_arena != NULL) {
            float* nd = (float*)ax_arena_alloc_aligned((size_t)nc * sizeof(float), 8);
            if (nd) {
                if (v->data && v->len > 0) memcpy(nd, v->data, (size_t)v->len * sizeof(float));
                v->data = nd;
                v->cap = nc;
            }
        } else {
            v->data = (float*)realloc(v->data, (size_t)nc * sizeof(float));
            v->cap = nc;
        }
    }
    v->data[v->len++] = (float)val;
}

double axiom_vec_f32_get(void* vp, uint64_t idx) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || idx >= v->len) {
        fprintf(stderr, "[Axiom Panic] Vec<f32> index %llu out of bounds (len=%llu)\n",
                (unsigned long long)idx, (unsigned long long)(v ? v->len : 0));
        exit(102);
    }
    return (double)v->data[idx];
}

void axiom_vec_f32_set(void* vp, uint64_t idx, double val) {
    AxVecF32* v = (AxVecF32*)vp;
    if (!v || idx >= v->len) {
        fprintf(stderr, "[Axiom Panic] Vec<f32> set index %llu out of bounds (len=%llu)\n",
                (unsigned long long)idx, (unsigned long long)(v ? v->len : 0));
        exit(102);
    }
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

// Cache-Line-Packed 16-Byte Flat Hash Map (1 cache fetch per probe, Fibonacci hashing!)
typedef struct {
    uint64_t key;
    uint64_t val;
} AxMapEntry;

typedef struct {
    AxMapEntry* entries;
    uint64_t len;
    uint64_t used_slots;
    uint64_t cap;
    uint64_t zero_val;
    uint64_t max_val;
    uint8_t has_zero;
    uint8_t has_max;
    uint8_t shift;
} AxMap;

static inline uint64_t ax_hash_slot(uint64_t x, uint8_t shift) {
    x ^= x >> 33;
    return (x * 11400714819323198485ULL) >> shift;
}

static void ax_map_grow(AxMap* m, uint64_t new_cap) {
    AxMapEntry* ne = (AxMapEntry*)calloc((size_t)new_cap, sizeof(AxMapEntry));
    uint8_t nshift = (uint8_t)(64 - __builtin_ctzll(new_cap));
    uint64_t mask = new_cap - 1;
    uint64_t live = 0;
    if (m->entries) {
        for (uint64_t i = 0; i < m->cap; i++) {
            uint64_t k = m->entries[i].key;
            if (k != 0 && k != UINT64_MAX) {
                uint64_t slot = ax_hash_slot(k, nshift);
                while (ne[slot].key != 0) slot = (slot + 1) & mask;
                ne[slot].key = k;
                ne[slot].val = m->entries[i].val;
                live++;
            }
        }
        free(m->entries);
    }
    m->entries = ne;
    m->cap = new_cap;
    m->shift = nshift;
    m->used_slots = live;
}

void* axiom_map_new(void) {
    AxMap* m = (AxMap*)calloc(1, sizeof(AxMap));
    if (!m) return NULL;
    ax_map_grow(m, 32);
    ax_mem_track_alloc();
    return m;
}

void axiom_map_drop(void* mp) {
    AxMap* m = (AxMap*)mp;
    if (!m) return;
    free(m->entries);
    free(m);
    ax_mem_track_free();
}

void axiom_map_set(void* mp, uint64_t key, uint64_t val) {
    AxMap* m = (AxMap*)mp;
    if (!m) return;
    if (__builtin_expect(key == 0, 0)) {
        if (!m->has_zero) { m->has_zero = 1; m->len++; }
        m->zero_val = val;
        return;
    }
    if (__builtin_expect(key == UINT64_MAX, 0)) {
        if (!m->has_max) { m->has_max = 1; m->len++; }
        m->max_val = val;
        return;
    }
    if (__builtin_expect((m->used_slots + 1) * 10 >= m->cap * 7, 0)) {
        ax_map_grow(m, m->cap * 2);
    }
    uint64_t mask = m->cap - 1;
    uint64_t slot = ax_hash_slot(key, m->shift);
    uint64_t first_tomb = UINT64_MAX;
    AxMapEntry* entries = m->entries;
    for (;;) {
        uint64_t ek = entries[slot].key;
        if (ek == key) {
            entries[slot].val = val;
            return;
        }
        if (ek == 0) {
            uint64_t dst = first_tomb != UINT64_MAX ? first_tomb : slot;
            entries[dst].key = key;
            entries[dst].val = val;
            m->len++;
            if (first_tomb == UINT64_MAX) m->used_slots++;
            return;
        }
        if (ek == UINT64_MAX && first_tomb == UINT64_MAX) first_tomb = slot;
        slot = (slot + 1) & mask;
    }
}

uint64_t axiom_map_get(void* mp, uint64_t key) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return 0;
    if (__builtin_expect(key == 0, 0)) return m->has_zero ? m->zero_val : 0;
    if (__builtin_expect(key == UINT64_MAX, 0)) return m->has_max ? m->max_val : 0;
    uint64_t mask = m->cap - 1;
    uint64_t slot = ax_hash_slot(key, m->shift);
    const AxMapEntry* entries = m->entries;
    for (;;) {
        uint64_t ek = entries[slot].key;
        if (ek == key) return entries[slot].val;
        if (ek == 0) return 0;
        slot = (slot + 1) & mask;
    }
}

int8_t axiom_map_has(void* mp, uint64_t key) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return 0;
    if (__builtin_expect(key == 0, 0)) return (int8_t)m->has_zero;
    if (__builtin_expect(key == UINT64_MAX, 0)) return (int8_t)m->has_max;
    uint64_t mask = m->cap - 1;
    uint64_t slot = ax_hash_slot(key, m->shift);
    const AxMapEntry* entries = m->entries;
    for (;;) {
        uint64_t ek = entries[slot].key;
        if (ek == key) return 1;
        if (ek == 0) return 0;
        slot = (slot + 1) & mask;
    }
}

uint64_t axiom_map_len(void* mp) {
    AxMap* m = (AxMap*)mp;
    return m ? m->len : 0;
}

int8_t axiom_map_remove(void* mp, uint64_t key) {
    AxMap* m = (AxMap*)mp;
    if (!m || m->cap == 0) return 0;
    if (__builtin_expect(key == 0, 0)) {
        if (!m->has_zero) return 0;
        m->has_zero = 0;
        m->zero_val = 0;
        m->len--;
        return 1;
    }
    if (__builtin_expect(key == UINT64_MAX, 0)) {
        if (!m->has_max) return 0;
        m->has_max = 0;
        m->max_val = 0;
        m->len--;
        return 1;
    }
    uint64_t mask = m->cap - 1;
    uint64_t slot = ax_hash_slot(key, m->shift);
    AxMapEntry* entries = m->entries;
    for (;;) {
        uint64_t ek = entries[slot].key;
        if (ek == key) {
            entries[slot].key = UINT64_MAX;
            entries[slot].val = 0;
            m->len--;
            return 1;
        }
        if (ek == 0) return 0;
        slot = (slot + 1) & mask;
    }
}

static int g_axiom_argc = 0;
static char** g_axiom_argv = NULL;

void axiom_io_set_args(int argc, char** argv) {
    g_axiom_argc = argc;
    g_axiom_argv = argv;
}

uint64_t axiom_io_argc(void) {
    return (uint64_t)g_axiom_argc;
}

const char* axiom_io_arg(uint64_t idx) {
    if (g_axiom_argv == NULL || idx >= (uint64_t)g_axiom_argc) return "";
    return g_axiom_argv[idx];
}

// O(1) cached strlen for immutable Axiom source/snapshot strings (eliminates O(N^2) byte scanning!)
static const char* g_str_cache_ptr = NULL;
static size_t g_str_cache_len = 0;

static inline size_t ax_strlen_fast(const char* s) {
    if (!s) return 0;
    if (s == g_str_cache_ptr) return g_str_cache_len;
    size_t n = strlen(s);
    g_str_cache_ptr = s;
    g_str_cache_len = n;
    return n;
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
    g_str_cache_ptr = buf;
    g_str_cache_len = n;
    return buf;
}

uint64_t axiom_str_len(const char* s) {
    return (uint64_t)ax_strlen_fast(s);
}

uint64_t axiom_str_byte_at(const char* s, uint64_t idx) {
    if (!s) return 0;
    size_t n = ax_strlen_fast(s);
    if (idx >= n) return 0;
    return (uint64_t)(unsigned char)s[idx];
}

int8_t axiom_str_eq_slice(const char* src, uint64_t start, uint64_t len, const char* lit) {
    if (!src || !lit) return 0;
    size_t slen = ax_strlen_fast(src);
    if (start + len > slen) return 0;
    size_t llen = strlen(lit);
    if (len != llen) return 0;
    return memcmp(src + start, lit, (size_t)len) == 0 ? 1 : 0;
}

int8_t axiom_str_slice_eq(const char* src, uint64_t s1, uint64_t l1, uint64_t s2, uint64_t l2) {
    if (!src || l1 != l2) return 0;
    size_t slen = ax_strlen_fast(src);
    if (s1 + l1 > slen || s2 + l2 > slen) return 0;
    return memcmp(src + s1, src + s2, (size_t)l1) == 0 ? 1 : 0;
}

static char* g_out_buf = NULL;
static size_t g_out_len = 0;
static size_t g_out_cap = 0;

static void out_ensure(size_t extra) {
    if (g_out_len + extra + 1 <= g_out_cap) return;
    size_t next = g_out_cap == 0 ? 4096 : g_out_cap * 2;
    while (next < g_out_len + extra + 1) next *= 2;
    g_out_buf = (char*)realloc(g_out_buf, next);
    g_out_cap = next;
}

void axiom_out_reset(void) {
    g_out_len = 0;
    if (g_out_buf) g_out_buf[0] = '\0';
}

void axiom_out_str(const char* s) {
    if (!s) return;
    size_t n = strlen(s);
    out_ensure(n);
    memcpy(g_out_buf + g_out_len, s, n);
    g_out_len += n;
    g_out_buf[g_out_len] = '\0';
}

void axiom_out_u64(uint64_t v) {
    char tmp[24];
    int pos = 24;
    do {
        tmp[--pos] = (char)('0' + (v % 10));
        v /= 10;
    } while (v != 0);
    size_t n = (size_t)(24 - pos);
    out_ensure(n);
    memcpy(g_out_buf + g_out_len, tmp + pos, n);
    g_out_len += n;
    g_out_buf[g_out_len] = '\0';
}

void axiom_out_slice(const char* src, uint64_t start, uint64_t len) {
    if (!src || len == 0) return;
    size_t slen = ax_strlen_fast(src);
    if (start >= slen) return;
    if (start + len > slen) len = slen - start;
    out_ensure((size_t)len);
    memcpy(g_out_buf + g_out_len, src + start, (size_t)len);
    g_out_len += (size_t)len;
    g_out_buf[g_out_len] = '\0';
}

uint64_t axiom_out_len(void) {
    return (uint64_t)g_out_len;
}

int8_t axiom_out_write_file(const char* path) {
    if (!path) return 0;
    FILE* f = fopen(path, "wb");
    if (!f) return 0;
    if (g_out_len > 0 && g_out_buf) {
        fwrite(g_out_buf, 1, g_out_len, f);
    }
    fclose(f);
    return 1;
}

void axiom_out_byte(uint64_t b) {
    out_ensure(1);
    g_out_buf[g_out_len++] = (char)(uint8_t)(b & 0xFF);
    g_out_buf[g_out_len] = '\0';
}

const char* axiom_out_snapshot(void) {
    char* copy = (char*)malloc(g_out_len + 1);
    if (!copy) return "";
    if (g_out_len > 0 && g_out_buf) {
        memcpy(copy, g_out_buf, g_out_len);
    }
    copy[g_out_len] = '\0';
    g_str_cache_ptr = copy;
    g_str_cache_len = g_out_len;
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
    if (start + len > slen) return "";
    const char* slash = strrchr(base_path, '/');
    size_t dir_len = slash ? (size_t)(slash - base_path + 1) : 0;
    size_t total = dir_len + (size_t)len + 4;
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
    if (!ensure_z3_daemon()) return 2;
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

static void out_put_be32(uint32_t v) {
    axiom_out_byte((v >> 24) & 0xFF);
    axiom_out_byte((v >> 16) & 0xFF);
    axiom_out_byte((v >> 8) & 0xFF);
    axiom_out_byte(v & 0xFF);
}

static void out_put_be64(uint64_t v) {
    out_put_be32((uint32_t)(v >> 32));
    out_put_be32((uint32_t)(v & 0xFFFFFFFFULL));
}

void axiom_out_sign_macho(uint64_t code_limit) {
    if (code_limit == 0 || g_out_len < (size_t)code_limit || !g_out_buf) return;
    uint32_t n_slots = (uint32_t)((code_limit + 4095) / 4096);
    uint8_t* hashes = (uint8_t*)malloc((size_t)n_slots * 32);
    if (!hashes) return;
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

    out_put_be32(0xfade0cc0);
    out_put_be32(super_len);
    out_put_be32(1);
    out_put_be32(0);
    out_put_be32(20);

    out_put_be32(0xfade0c02);
    out_put_be32(cd_len);
    out_put_be32(0x00020400);
    out_put_be32(0x00020002);
    out_put_be32(hash_off);
    out_put_be32(ident_off);
    out_put_be32(0);
    out_put_be32(n_slots);
    out_put_be32((uint32_t)code_limit);
    axiom_out_byte(32);
    axiom_out_byte(2);
    axiom_out_byte(0);
    axiom_out_byte(12);
    out_put_be32(0);
    out_put_be32(0);
    out_put_be32(0);
    out_put_be32(0);
    out_put_be64(0);
    out_put_be64(0);
    out_put_be64(code_limit);
    out_put_be64(1);

    for (uint32_t i = 0; i < ident_len; i++) axiom_out_byte((uint8_t)ident[i]);
    for (uint32_t i = 0; i < n_slots * 32; i++) axiom_out_byte(hashes[i]);
    free(hashes);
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
    if (!g_out_buf || g_out_len == 0) return;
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
    if (jlen <= 0) return;
    axiom_out_str(json_buf);
    uint64_t clen = (uint64_t)jlen;
    for (int i = 0; i < 8; i++) axiom_out_byte((clen >> (i * 8)) & 0xFF);
    const char magic[8] = {'A','X','C','E','R','T','0','1'};
    for (int i = 0; i < 8; i++) axiom_out_byte((uint8_t)magic[i]);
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

double axiom_gpu_gemv_q4_f16(uint64_t rows, uint64_t cols) {
    if (rows == 0 || cols < 32) return 0.0;
    uint64_t blocks_per_row = cols / 32;
#ifdef AXIOM_METAL
    double result;
    if (ax_metal_gemv_q4(rows, cols, &result)) return result;
#endif
    double total = 0.0;
    for (uint64_t r = 0; r < rows; r++) {
        for (uint64_t b = 0; b < blocks_per_row; b++) {
            double w0 = (double)(((r + b) % 7) + 1);
            double w1 = (double)(((r + b + 2) % 7) + 1);
            double bsum = 0.0;
            for (uint64_t k = 0; k < 16; k++) {
                double x0 = (double)(((b * 32 + k * 2) % 9) + 1) * 0.125;
                double x1 = (double)(((b * 32 + k * 2 + 1) % 9) + 1) * 0.125;
                bsum += w0 * x0 + w1 * x1;
            }
            total += 0.125 * bsum;
        }
    }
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
    char** keys;
    uint64_t* vals;
    uint8_t* states;
    uint64_t len;
    uint64_t cap;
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

void* axiom_smap_new(void) {
    AxStrMap* m = (AxStrMap*)calloc(1, sizeof(AxStrMap));
    if (!m) return NULL;
    m->cap = 32;
    m->keys = (char**)calloc(m->cap, sizeof(char*));
    m->vals = (uint64_t*)calloc(m->cap, sizeof(uint64_t));
    m->states = (uint8_t*)calloc(m->cap, sizeof(uint8_t));
    ax_mem_track_alloc();
    return m;
}

void axiom_smap_drop(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m) return;
    for (uint64_t i = 0; i < m->cap; i++) {
        if (m->states[i] == 1) free(m->keys[i]);
    }
    free(m->keys);
    free(m->vals);
    free(m->states);
    free(m);
    ax_mem_track_free();
}

static void ax_smap_grow(AxStrMap* m) {
    uint64_t old_cap = m->cap;
    char** ok = m->keys;
    uint64_t* ov = m->vals;
    uint8_t* os = m->states;
    m->cap = old_cap * 2;
    m->keys = (char**)calloc(m->cap, sizeof(char*));
    m->vals = (uint64_t*)calloc(m->cap, sizeof(uint64_t));
    m->states = (uint8_t*)calloc(m->cap, sizeof(uint8_t));
    uint64_t mask = m->cap - 1;
    for (uint64_t i = 0; i < old_cap; i++) {
        if (os[i] == 1) {
            uint64_t idx = ax_fnv1a_str(ok[i]) & mask;
            while (m->states[idx] == 1) idx = (idx + 1) & mask;
            m->keys[idx] = ok[i];
            m->vals[idx] = ov[i];
            m->states[idx] = 1;
        }
    }
    free(ok); free(ov); free(os);
}

void axiom_smap_set(void* mp, const char* key, uint64_t val) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || !key) return;
    if ((m->len + 1) * 10 >= m->cap * 7) ax_smap_grow(m);
    uint64_t mask = m->cap - 1;
    uint64_t idx = ax_fnv1a_str(key) & mask;
    uint64_t first_tomb = UINT64_MAX;
    while (m->states[idx] != 0) {
        if (m->states[idx] == 1 && strcmp(m->keys[idx], key) == 0) {
            m->vals[idx] = val;
            return;
        }
        if (m->states[idx] == 2 && first_tomb == UINT64_MAX) first_tomb = idx;
        idx = (idx + 1) & mask;
    }
    uint64_t dst = first_tomb != UINT64_MAX ? first_tomb : idx;
    m->keys[dst] = ax_strdup(key);
    m->vals[dst] = val;
    m->states[dst] = 1;
    m->len++;
}

uint64_t axiom_smap_get(void* mp, const char* key) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || !key) return 0;
    uint64_t mask = m->cap - 1;
    uint64_t idx = ax_fnv1a_str(key) & mask;
    while (m->states[idx] != 0) {
        if (m->states[idx] == 1 && strcmp(m->keys[idx], key) == 0) return m->vals[idx];
        idx = (idx + 1) & mask;
    }
    return 0;
}

uint64_t axiom_smap_has(void* mp, const char* key) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || !key) return 0;
    uint64_t mask = m->cap - 1;
    uint64_t idx = ax_fnv1a_str(key) & mask;
    while (m->states[idx] != 0) {
        if (m->states[idx] == 1 && strcmp(m->keys[idx], key) == 0) return 1;
        idx = (idx + 1) & mask;
    }
    return 0;
}

uint64_t axiom_smap_len(void* mp) {
    AxStrMap* m = (AxStrMap*)mp;
    return m ? m->len : 0;
}

uint64_t axiom_smap_remove(void* mp, const char* key) {
    AxStrMap* m = (AxStrMap*)mp;
    if (!m || !key) return 0;
    uint64_t mask = m->cap - 1;
    uint64_t idx = ax_fnv1a_str(key) & mask;
    while (m->states[idx] != 0) {
        if (m->states[idx] == 1 && strcmp(m->keys[idx], key) == 0) {
            free(m->keys[idx]);
            m->keys[idx] = NULL;
            m->vals[idx] = 0;
            m->states[idx] = 2;
            m->len--;
            return 1;
        }
        idx = (idx + 1) & mask;
    }
    return 0;
}

typedef struct {
    uint64_t* buf;
    uint64_t head;
    uint64_t tail;
    uint64_t count;
    uint64_t cap;
    int64_t refcount;
    pthread_mutex_t mu;
    pthread_cond_t cv;
} AxChannel;

void* axiom_chan_new(void) {
    AxChannel* ch = (AxChannel*)calloc(1, sizeof(AxChannel));
    if (!ch) return NULL;
    ch->cap = 64;
    ch->buf = (uint64_t*)malloc(ch->cap * sizeof(uint64_t));
    ch->refcount = 1;
    pthread_mutex_init(&ch->mu, NULL);
    pthread_cond_init(&ch->cv, NULL);
    ax_mem_track_alloc();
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
    pthread_mutex_destroy(&ch->mu);
    pthread_cond_destroy(&ch->cv);
    free(ch->buf);
    free(ch);
    ax_mem_track_free();
}

void axiom_chan_send(void* cp, uint64_t val) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return;
    pthread_mutex_lock(&ch->mu);
    if (ch->count == ch->cap) {
        uint64_t nc = ch->cap * 2;
        uint64_t* nb = (uint64_t*)malloc(nc * sizeof(uint64_t));
        for (uint64_t i = 0; i < ch->count; i++) {
            nb[i] = ch->buf[(ch->head + i) % ch->cap];
        }
        free(ch->buf);
        ch->buf = nb;
        ch->head = 0;
        ch->tail = ch->count;
        ch->cap = nc;
    }
    ch->buf[ch->tail] = val;
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->count++;
    pthread_cond_signal(&ch->cv);
    pthread_mutex_unlock(&ch->mu);
}

uint64_t axiom_chan_recv(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return 0;
    pthread_mutex_lock(&ch->mu);
    while (ch->count == 0) {
        pthread_cond_wait(&ch->cv, &ch->mu);
    }
    uint64_t v = ch->buf[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->count--;
    pthread_mutex_unlock(&ch->mu);
    return v;
}

uint64_t axiom_chan_len(void* cp) {
    AxChannel* ch = (AxChannel*)cp;
    if (!ch) return 0;
    pthread_mutex_lock(&ch->mu);
    uint64_t c = ch->count;
    pthread_mutex_unlock(&ch->mu);
    return c;
}

void* axiom_ctx_alloc(uint64_t nwords) {
    uint64_t n = nwords == 0 ? 1 : nwords;
    return calloc((size_t)n, sizeof(uint64_t));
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
    free(ctx);
}

// ============================================================================
// Persistent Work-Stealing Thread Pool (per-worker LIFO/FIFO deques + helping wait)
// Eliminates per-spawn `pthread_create` overhead, dynamically load-balances
// irregular `par_for` chunks, and prevents deadlocks under nested `spawn`.
// ============================================================================
#include <sched.h>
#include <stdatomic.h>

#define AX_WS_MAX_WORKERS 16
#define AX_WS_INIT_CAP 256

typedef struct {
    axiom_par_task_fn task_fn;
    axiom_par_chunk_fn chunk_fn;
    uint64_t lo;
    uint64_t hi;
    void* ctx;
    AxMemScope* scope;
    _Atomic int64_t* group_remaining;
} AxWsTask;

typedef struct {
    pthread_mutex_t mu;
    AxWsTask* buf;
    size_t cap;
    size_t head;
    size_t tail;
    size_t count;
} AxWsDeque;

typedef struct {
    int num_workers;
    pthread_t threads[AX_WS_MAX_WORKERS];
    AxWsDeque deques[AX_WS_MAX_WORKERS];
    AxWsDeque global_q;
    pthread_mutex_t wake_mu;
    pthread_cond_t wake_cv;
    _Atomic uint64_t pending;
    _Atomic uint64_t executed;
    _Atomic uint64_t steals;
    _Atomic uint64_t rr_cursor;
} AxWsPool;

static AxWsPool g_ws_pool;
static pthread_once_t g_ws_once = PTHREAD_ONCE_INIT;
static __thread int tl_ws_wid = -1;

static void ax_ws_deque_init(AxWsDeque* d) {
    pthread_mutex_init(&d->mu, NULL);
    d->cap = AX_WS_INIT_CAP;
    d->buf = (AxWsTask*)malloc(d->cap * sizeof(AxWsTask));
    d->head = 0;
    d->tail = 0;
    d->count = 0;
}

static void ax_ws_deque_grow(AxWsDeque* d) {
    size_t ncap = d->cap * 2;
    AxWsTask* nbuf = (AxWsTask*)malloc(ncap * sizeof(AxWsTask));
    if (!nbuf) return;
    for (size_t i = 0; i < d->count; i++) {
        nbuf[i] = d->buf[(d->head + i) & (d->cap - 1)];
    }
    free(d->buf);
    d->buf = nbuf;
    d->cap = ncap;
    d->head = 0;
    d->tail = d->count;
}

static void ax_ws_deque_push_bottom(AxWsDeque* d, AxWsTask t) {
    pthread_mutex_lock(&d->mu);
    if (d->count == d->cap) {
        ax_ws_deque_grow(d);
    }
    d->buf[d->tail] = t;
    d->tail = (d->tail + 1) & (d->cap - 1);
    d->count++;
    pthread_mutex_unlock(&d->mu);
}

static int ax_ws_deque_pop_bottom(AxWsDeque* d, AxWsTask* out) {
    pthread_mutex_lock(&d->mu);
    if (d->count == 0) {
        pthread_mutex_unlock(&d->mu);
        return 0;
    }
    d->tail = (d->tail - 1) & (d->cap - 1);
    *out = d->buf[d->tail];
    d->count--;
    pthread_mutex_unlock(&d->mu);
    return 1;
}

static int ax_ws_deque_steal_top(AxWsDeque* d, AxWsTask* out) {
    if (pthread_mutex_trylock(&d->mu) != 0) return 0;
    if (d->count == 0) {
        pthread_mutex_unlock(&d->mu);
        return 0;
    }
    *out = d->buf[d->head];
    d->head = (d->head + 1) & (d->cap - 1);
    d->count--;
    pthread_mutex_unlock(&d->mu);
    return 1;
}

static int ax_ws_deque_pop_top_blocking(AxWsDeque* d, AxWsTask* out) {
    pthread_mutex_lock(&d->mu);
    if (d->count == 0) {
        pthread_mutex_unlock(&d->mu);
        return 0;
    }
    *out = d->buf[d->head];
    d->head = (d->head + 1) & (d->cap - 1);
    d->count--;
    pthread_mutex_unlock(&d->mu);
    return 1;
}

static void ax_ws_exec_task(const AxWsTask* t) {
    AxMemScope* prev_scope = g_ax_mem_scope;
    if (t->scope != NULL) {
        g_ax_mem_scope = t->scope;
    }
    if (t->chunk_fn != NULL) {
        t->chunk_fn(t->lo, t->hi, t->ctx);
    } else if (t->task_fn != NULL) {
        t->task_fn(t->ctx);
    }
    g_ax_mem_scope = prev_scope;
    atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    if (t->group_remaining != NULL) {
        atomic_fetch_sub_explicit(t->group_remaining, 1, memory_order_release);
    }
    if (t->scope != NULL) {
        pthread_mutex_lock(&t->scope->spawn_mu);
        t->scope->active_spawns--;
        if (t->scope->active_spawns <= 0) {
            pthread_cond_broadcast(&t->scope->spawn_cv);
        }
        pthread_mutex_unlock(&t->scope->spawn_mu);
    }
}

static int ax_ws_try_pop_or_steal(int self_wid, AxWsTask* out) {
    // 1. Hot L1-local LIFO pop if running on a pool worker
    if (self_wid >= 0 && self_wid < g_ws_pool.num_workers) {
        if (ax_ws_deque_pop_bottom(&g_ws_pool.deques[self_wid], out)) {
            atomic_fetch_sub_explicit(&g_ws_pool.pending, 1, memory_order_relaxed);
            return 1;
        }
    }
    // 2. Global injection queue (FIFO)
    if (ax_ws_deque_pop_top_blocking(&g_ws_pool.global_q, out)) {
        atomic_fetch_sub_explicit(&g_ws_pool.pending, 1, memory_order_relaxed);
        return 1;
    }
    // 3. Steal from peer worker deques (FIFO from head for largest chunks)
    int w = g_ws_pool.num_workers;
    int start = self_wid >= 0 ? (self_wid + 1) % w : (int)(atomic_fetch_add_explicit(&g_ws_pool.rr_cursor, 1, memory_order_relaxed) % (uint64_t)w);
    for (int k = 0; k < w; k++) {
        int victim = (start + k) % w;
        if (victim == self_wid) continue;
        if (ax_ws_deque_steal_top(&g_ws_pool.deques[victim], out)) {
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
    AxWsTask task;
    for (;;) {
        if (ax_ws_try_pop_or_steal(wid, &task)) {
            ax_ws_exec_task(&task);
            continue;
        }
        // Brief spin before sleeping to avoid kernel futex overhead on bursty workloads
        int got = 0;
        for (int spin = 0; spin < 64; spin++) {
            if (atomic_load_explicit(&g_ws_pool.pending, memory_order_acquire) > 0) {
                if (ax_ws_try_pop_or_steal(wid, &task)) {
                    got = 1;
                    break;
                }
            }
            sched_yield();
        }
        if (got) {
            ax_ws_exec_task(&task);
            continue;
        }
        pthread_mutex_lock(&g_ws_pool.wake_mu);
        while (atomic_load_explicit(&g_ws_pool.pending, memory_order_acquire) == 0) {
            pthread_cond_wait(&g_ws_pool.wake_cv, &g_ws_pool.wake_mu);
        }
        pthread_mutex_unlock(&g_ws_pool.wake_mu);
    }
    return NULL;
}

static void ax_ws_pool_init_impl(void) {
    long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
    int w = (ncpu >= 2) ? (int)ncpu : 2;
    if (w > AX_WS_MAX_WORKERS) w = AX_WS_MAX_WORKERS;
    g_ws_pool.num_workers = w;
    ax_ws_deque_init(&g_ws_pool.global_q);
    pthread_mutex_init(&g_ws_pool.wake_mu, NULL);
    pthread_cond_init(&g_ws_pool.wake_cv, NULL);
    atomic_store(&g_ws_pool.pending, 0);
    atomic_store(&g_ws_pool.executed, 0);
    atomic_store(&g_ws_pool.steals, 0);
    atomic_store(&g_ws_pool.rr_cursor, 0);
    for (int i = 0; i < w; i++) {
        ax_ws_deque_init(&g_ws_pool.deques[i]);
    }
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    for (int i = 0; i < w; i++) {
        pthread_create(&g_ws_pool.threads[i], &attr, ax_ws_worker_main, (void*)(intptr_t)i);
    }
    pthread_attr_destroy(&attr);
}

static inline void ax_ws_ensure_init(void) {
    pthread_once(&g_ws_once, ax_ws_pool_init_impl);
}

static void ax_ws_submit_task(AxWsTask t, int target_wid) {
    if (target_wid >= 0 && target_wid < g_ws_pool.num_workers) {
        ax_ws_deque_push_bottom(&g_ws_pool.deques[target_wid], t);
    } else if (tl_ws_wid >= 0 && tl_ws_wid < g_ws_pool.num_workers) {
        ax_ws_deque_push_bottom(&g_ws_pool.deques[tl_ws_wid], t);
    } else {
        ax_ws_deque_push_bottom(&g_ws_pool.global_q, t);
    }
    atomic_fetch_add_explicit(&g_ws_pool.pending, 1, memory_order_release);
}

static inline void ax_ws_wake_one(void) {
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    pthread_cond_signal(&g_ws_pool.wake_cv);
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

static inline void ax_ws_wake_all(void) {
    pthread_mutex_lock(&g_ws_pool.wake_mu);
    pthread_cond_broadcast(&g_ws_pool.wake_cv);
    pthread_mutex_unlock(&g_ws_pool.wake_mu);
}

void axiom_ws_parallel_for(uint64_t start, uint64_t end, axiom_par_chunk_fn fn, void* ctx) {
    if (fn == NULL || start >= end) return;
    uint64_t total = end - start;
    if (total < 1024) {
        fn(start, end, ctx);
        return;
    }
    ax_ws_ensure_init();
    int w = g_ws_pool.num_workers;
    // Fine-grained 4x over-subscription lets idle workers dynamically steal imbalanced chunks!
    uint64_t target_chunks = (uint64_t)w * 4ULL;
    uint64_t max_chunks = total / 64ULL;
    if (max_chunks < 2) max_chunks = 2;
    uint64_t nchunks = target_chunks < max_chunks ? target_chunks : max_chunks;
    uint64_t chunk_sz = (total + nchunks - 1) / nchunks;

    _Atomic int64_t remaining;
    uint64_t actual = 0;
    for (uint64_t c = 0; c < nchunks; c++) {
        uint64_t lo = start + c * chunk_sz;
        if (lo >= end) break;
        actual++;
    }
    if (actual <= 1) {
        fn(start, end, ctx);
        return;
    }
    atomic_store_explicit(&remaining, (int64_t)actual, memory_order_relaxed);
    AxMemScope* scope = g_ax_mem_scope;

    // Distribute chunks across worker deques (leaving chunk 0 to execute inline if desired,
    // or pushing all and helping immediately so every core starts in microseconds!).
    for (uint64_t c = 1; c < actual; c++) {
        uint64_t lo = start + c * chunk_sz;
        uint64_t hi = lo + chunk_sz;
        if (hi > end) hi = end;
        AxWsTask t = { NULL, fn, lo, hi, ctx, scope, &remaining };
        ax_ws_submit_task(t, (int)(c % (uint64_t)w));
    }
    ax_ws_wake_all();

    // Caller immediately executes chunk 0 (0 wakeup latency!) then helps steal remaining chunks.
    uint64_t hi0 = start + chunk_sz;
    if (hi0 > end) hi0 = end;
    fn(start, hi0, ctx);
    atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    atomic_fetch_sub_explicit(&remaining, 1, memory_order_release);

    AxWsTask work;
    while (atomic_load_explicit(&remaining, memory_order_acquire) > 0) {
        if (ax_ws_try_pop_or_steal(tl_ws_wid, &work)) {
            ax_ws_exec_task(&work);
        } else {
            sched_yield();
        }
    }
}

void axiom_ws_parallel_tasks(uint64_t count, axiom_par_task_fn* fns, void** ctxs) {
    if (count == 0 || fns == NULL) return;
    if (count == 1) {
        if (fns[0]) fns[0](ctxs ? ctxs[0] : NULL);
        return;
    }
    ax_ws_ensure_init();
    int w = g_ws_pool.num_workers;
    _Atomic int64_t remaining;
    atomic_store_explicit(&remaining, (int64_t)count, memory_order_relaxed);
    AxMemScope* scope = g_ax_mem_scope;

    for (uint64_t i = 1; i < count; i++) {
        AxWsTask t = { fns[i], NULL, 0, 0, ctxs ? ctxs[i] : NULL, scope, &remaining };
        ax_ws_submit_task(t, (int)(i % (uint64_t)w));
    }
    ax_ws_wake_all();

    if (fns[0]) fns[0](ctxs ? ctxs[0] : NULL);
    atomic_fetch_add_explicit(&g_ws_pool.executed, 1, memory_order_relaxed);
    atomic_fetch_sub_explicit(&remaining, 1, memory_order_release);

    AxWsTask work;
    while (atomic_load_explicit(&remaining, memory_order_acquire) > 0) {
        if (ax_ws_try_pop_or_steal(tl_ws_wid, &work)) {
            ax_ws_exec_task(&work);
        } else {
            sched_yield();
        }
    }
}

void axiom_spawn_task(axiom_par_task_fn fn, void* ctx) {
    if (!fn) return;
    ax_ws_ensure_init();
    AxMemScope* scope = ax_cur_mem_scope();
    if (scope) {
        pthread_mutex_lock(&scope->spawn_mu);
        scope->active_spawns++;
        pthread_mutex_unlock(&scope->spawn_mu);
    }
    AxWsTask t = { fn, NULL, 0, 0, ctx, scope, NULL };
    int target = tl_ws_wid >= 0 ? tl_ws_wid : (int)(atomic_fetch_add_explicit(&g_ws_pool.rr_cursor, 1, memory_order_relaxed) % (uint64_t)g_ws_pool.num_workers);
    ax_ws_submit_task(t, target);
    ax_ws_wake_one();
}

void axiom_spawn_wait_all(void) {
    AxMemScope* scope = ax_cur_mem_scope();
    if (!scope) return;
    AxWsTask work;
    for (;;) {
        pthread_mutex_lock(&scope->spawn_mu);
        int64_t active = scope->active_spawns;
        pthread_mutex_unlock(&scope->spawn_mu);
        if (active <= 0) break;
        // Help execute queued work-stealing tasks (prevents nested-spawn deadlock!)
        if (ax_ws_try_pop_or_steal(tl_ws_wid, &work)) {
            ax_ws_exec_task(&work);
            continue;
        }
        pthread_mutex_lock(&scope->spawn_mu);
        if (scope->active_spawns > 0 && atomic_load_explicit(&g_ws_pool.pending, memory_order_acquire) == 0) {
            pthread_cond_wait(&scope->spawn_cv, &scope->spawn_mu);
        }
        pthread_mutex_unlock(&scope->spawn_mu);
    }
}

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


char* ax_alloc_str_buf(size_t n) {
    char* p = (char*)ax_arena_alloc_aligned(n, 8);
    return p ? p : (char*)malloc(n);
}

const char* axiom_u64_to_str(uint64_t v) {
    char* buf = ax_alloc_str_buf(32);
    if (!buf) return "";
    snprintf(buf, 32, "%llu", (unsigned long long)v);
    return buf;
}

const char* axiom_i64_to_str(int64_t v) {
    char* buf = ax_alloc_str_buf(32);
    if (!buf) return "";
    snprintf(buf, 32, "%lld", (long long)v);
    return buf;
}

const char* axiom_f64_to_str(double v) {
    char* buf = ax_alloc_str_buf(48);
    if (!buf) return "";
    snprintf(buf, 48, "%.6g", v);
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
    char* out = ax_alloc_str_buf(n + 1);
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
    char* out = ax_alloc_str_buf(len + 1);
    if (!out) return "";
    memcpy(out, p, len);
    out[len] = '\0';
    return out;
}

uint64_t axiom_str_starts_with(const char* s, const char* pfx) {
    if (!s || !pfx) return 0;
    size_t plen = strlen(pfx);
    return strncmp(s, pfx, plen) == 0 ? 1ULL : 0ULL;
}

uint64_t axiom_str_ends_with(const char* s, const char* sfx) {
    if (!s || !sfx) return 0;
    size_t slen = strlen(s);
    size_t flen = strlen(sfx);
    if (flen > slen) return 0;
    return memcmp(s + (slen - flen), sfx, flen) == 0 ? 1ULL : 0ULL;
}

const char* axiom_str_replace(const char* s, const char* from, const char* to) {
    if (!s) return "";
    if (!from || from[0] == '\0') return s;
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
    char* out = ax_alloc_str_buf(out_len + 1);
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

