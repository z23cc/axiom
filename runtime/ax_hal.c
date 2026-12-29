// Axiom Runtime: Virtualizable OS HAL (Clock, Timers, RNG, In-Memory Virtual Fs)
#include "axiom_core.h"
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

// ============================================================================
// Virtualizable OS Hardware Abstraction Layer (HAL) — Real OS + Deterministic DST
// ============================================================================

static pthread_mutex_t g_ax_hal_mu = PTHREAD_MUTEX_INITIALIZER;
static uint64_t g_ax_real_clock = 1700000001ULL;
static uint64_t g_ax_real_rng = 0x9E3779B97F4A7C15ULL;

static uint64_t ax_xorshift64star_step(uint64_t* state) {
    uint64_t x = *state;
    if (x == 0) x = 0x9E3779B97F4A7C15ULL;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    return x * 0x2545F4914F6CDD1DULL;
}

static uint64_t ax_real_now_us(void* ctx) {
    (void)ctx;
    return ax_platform_timer_us();
}

static uint64_t ax_real_now_ns(void* ctx) {
    (void)ctx;
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static uint64_t ax_real_clock_now(void* ctx) {
    (void)ctx;
    return __atomic_add_fetch(&g_ax_real_clock, 1ULL, __ATOMIC_RELAXED);
}

static uint64_t ax_real_rand_u64(void* ctx) {
    (void)ctx;
    pthread_mutex_lock(&g_ax_hal_mu);
    uint64_t out = ax_xorshift64star_step(&g_ax_real_rng);
    pthread_mutex_unlock(&g_ax_hal_mu);
    return out;
}

static const char* ax_real_fs_read_text(void* ctx, const char* path) {
    (void)ctx;
    if (!path) return "";
    FILE* f = fopen(path, "rb");
    if (!f) return "";
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    if (sz < 0) { fclose(f); return ""; }
    rewind(f);
    char* buf = (char*)malloc((size_t)sz + 1);
    if (!buf) { fclose(f); return ""; }
    size_t n = fread(buf, 1, (size_t)sz, f);
    buf[n] = '\0';
    fclose(f);
    return buf;
}

static uint64_t ax_real_fs_write_text(void* ctx, const char* path, const char* content) {
    (void)ctx;
    if (!path || !content) return 0;
    FILE* f = fopen(path, "wb");
    if (!f) return 0;
    size_t len = strlen(content);
    size_t wrote = fwrite(content, 1, len, f);
    fclose(f);
    return wrote == len ? 1 : 0;
}

typedef struct {
    char* path;
    char* content;
} AxVirtFile;

typedef struct {
    uint64_t rng;
    uint64_t clock;
    uint64_t time_ns;
    uint64_t fs_fail_writes;
    AxVirtFile* files;
    size_t file_count;
    size_t file_cap;
} AxVirtualHalState;

static AxVirtualHalState g_ax_virt_state = {
    0x9E3779B97F4A7C15ULL,
    1700000000ULL,
    1700000000000000000ULL,
    0ULL,
    NULL,
    0,
    0,
};

static void ax_virt_fs_clear_locked(AxVirtualHalState* st) {
    for (size_t i = 0; i < st->file_count; i++) {
        free(st->files[i].path);
        free(st->files[i].content);
    }
    free(st->files);
    st->files = NULL;
    st->file_count = 0;
    st->file_cap = 0;
    st->fs_fail_writes = 0;
}

static const char* ax_virt_fs_read_text(void* ctx, const char* path) {
    AxVirtualHalState* st = (AxVirtualHalState*)ctx;
    if (!path) return "";
    pthread_mutex_lock(&g_ax_hal_mu);
    const char* found = NULL;
    for (size_t i = 0; i < st->file_count; i++) {
        if (strcmp(st->files[i].path, path) == 0) {
            found = st->files[i].content;
            break;
        }
    }
    if (!found) {
        pthread_mutex_unlock(&g_ax_hal_mu);
        return "";
    }
    size_t n = strlen(found);
    char* copy = ax_alloc_str_buf(n + 1);
    if (copy) {
        memcpy(copy, found, n + 1);
    }
    pthread_mutex_unlock(&g_ax_hal_mu);
    return copy ? copy : "";
}

static uint64_t ax_virt_fs_write_text(void* ctx, const char* path, const char* content) {
    AxVirtualHalState* st = (AxVirtualHalState*)ctx;
    if (!path || !content) return 0;
    pthread_mutex_lock(&g_ax_hal_mu);
    if (st->fs_fail_writes) {
        pthread_mutex_unlock(&g_ax_hal_mu);
        return 0;
    }
    size_t clen = strlen(content);
    for (size_t i = 0; i < st->file_count; i++) {
        if (strcmp(st->files[i].path, path) == 0) {
            char* nbuf = (char*)malloc(clen + 1);
            if (!nbuf) {
                pthread_mutex_unlock(&g_ax_hal_mu);
                return 0;
            }
            memcpy(nbuf, content, clen + 1);
            free(st->files[i].content);
            st->files[i].content = nbuf;
            pthread_mutex_unlock(&g_ax_hal_mu);
            return 1;
        }
    }
    if (st->file_count == st->file_cap) {
        size_t ncap = st->file_cap ? st->file_cap * 2 : 8;
        AxVirtFile* nf = (AxVirtFile*)realloc(st->files, ncap * sizeof(AxVirtFile));
        if (!nf) {
            pthread_mutex_unlock(&g_ax_hal_mu);
            return 0;
        }
        st->files = nf;
        st->file_cap = ncap;
    }
    size_t plen = strlen(path);
    char* pcopy = (char*)malloc(plen + 1);
    char* ccopy = (char*)malloc(clen + 1);
    if (!pcopy || !ccopy) {
        free(pcopy);
        free(ccopy);
        pthread_mutex_unlock(&g_ax_hal_mu);
        return 0;
    }
    memcpy(pcopy, path, plen + 1);
    memcpy(ccopy, content, clen + 1);
    st->files[st->file_count].path = pcopy;
    st->files[st->file_count].content = ccopy;
    st->file_count++;
    pthread_mutex_unlock(&g_ax_hal_mu);
    return 1;
}

static uint64_t ax_virt_now_ns(void* ctx) {
    AxVirtualHalState* st = (AxVirtualHalState*)ctx;
    pthread_mutex_lock(&g_ax_hal_mu);
    st->time_ns += 1000ULL;
    uint64_t out = st->time_ns;
    pthread_mutex_unlock(&g_ax_hal_mu);
    return out;
}

static uint64_t ax_virt_now_us(void* ctx) {
    return ax_virt_now_ns(ctx) / 1000ULL;
}

static uint64_t ax_virt_clock_now(void* ctx) {
    AxVirtualHalState* st = (AxVirtualHalState*)ctx;
    pthread_mutex_lock(&g_ax_hal_mu);
    st->clock += 1ULL;
    uint64_t out = st->clock;
    pthread_mutex_unlock(&g_ax_hal_mu);
    return out;
}

static uint64_t ax_virt_rand_u64(void* ctx) {
    AxVirtualHalState* st = (AxVirtualHalState*)ctx;
    pthread_mutex_lock(&g_ax_hal_mu);
    uint64_t out = ax_xorshift64star_step(&st->rng);
    pthread_mutex_unlock(&g_ax_hal_mu);
    return out;
}

static const AxHal g_ax_real_hal = {
    ax_real_now_us,
    ax_real_now_ns,
    ax_real_clock_now,
    ax_real_rand_u64,
    ax_real_fs_read_text,
    ax_real_fs_write_text,
    NULL,
};

static const AxHal g_ax_virt_hal = {
    ax_virt_now_us,
    ax_virt_now_ns,
    ax_virt_clock_now,
    ax_virt_rand_u64,
    ax_virt_fs_read_text,
    ax_virt_fs_write_text,
    &g_ax_virt_state,
};

static const AxHal* g_ax_hal = &g_ax_real_hal;

void axiom_hal_set_virtual(uint64_t seed) {
    pthread_mutex_lock(&g_ax_hal_mu);
    ax_virt_fs_clear_locked(&g_ax_virt_state);
    g_ax_virt_state.rng = (seed == 0) ? 0x9E3779B97F4A7C15ULL : seed;
    uint64_t base_sec = 1700000000ULL + (seed % 100000ULL);
    g_ax_virt_state.clock = base_sec;
    g_ax_virt_state.time_ns = base_sec * 1000000000ULL;
    __atomic_store_n(&g_ax_hal, &g_ax_virt_hal, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_ax_hal_mu);
}

void axiom_hal_advance_us(uint64_t delta_us) {
    pthread_mutex_lock(&g_ax_hal_mu);
    g_ax_virt_state.time_ns += delta_us * 1000ULL;
    pthread_mutex_unlock(&g_ax_hal_mu);
}

void axiom_hal_fs_inject_write_fault(uint64_t fail_writes) {
    pthread_mutex_lock(&g_ax_hal_mu);
    g_ax_virt_state.fs_fail_writes = fail_writes ? 1ULL : 0ULL;
    pthread_mutex_unlock(&g_ax_hal_mu);
}

void axiom_hal_reset_real(void) {
    pthread_mutex_lock(&g_ax_hal_mu);
    ax_virt_fs_clear_locked(&g_ax_virt_state);
    __atomic_store_n(&g_ax_hal, &g_ax_real_hal, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_ax_hal_mu);
}

uint64_t axiom_hal_is_virtual(void) {
    return (__atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE) == &g_ax_virt_hal) ? 1ULL : 0ULL;
}

__attribute__((constructor))
static void ax_hal_init_from_env(void) {
    const char* s = getenv("AXIOM_SEED");
    if (s && s[0] != '\0') {
        uint64_t seed = (uint64_t)strtoull(s, NULL, 0);
        axiom_hal_set_virtual(seed);
    }
}

uint64_t axiom_timer_us(void) {
    const AxHal* hal = __atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE);
    return hal->now_us(hal->ctx);
}

uint64_t axiom_time_now_ns(void) {
    const AxHal* hal = __atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE);
    return hal->now_ns(hal->ctx);
}

uint64_t axiom_time_now_ms(void) {
    return axiom_time_now_ns() / 1000000ULL;
}

uint64_t axiom_clock_now(void) {
    const AxHal* hal = __atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE);
    return hal->clock_now(hal->ctx);
}

uint64_t axiom_rand_next_u64(void) {
    const AxHal* hal = __atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE);
    return hal->rand_u64(hal->ctx);
}

const char* axiom_fs_read_text(const char* path) {
    const AxHal* hal = __atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE);
    return hal->fs_read_text(hal->ctx, path);
}

uint64_t axiom_fs_write_text(const char* path, const char* content) {
    const AxHal* hal = __atomic_load_n(&g_ax_hal, __ATOMIC_ACQUIRE);
    return hal->fs_write_text(hal->ctx, path, content);
}
