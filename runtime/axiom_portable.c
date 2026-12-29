// Portable C runtime fallback for non-macOS targets (Linux / x86_64 / aarch64 CI)
#include "axiom_core.h"
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#if defined(__ARM_NEON) || defined(__aarch64__)
#include <arm_neon.h>
#endif

uint64_t ax_platform_timer_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
}

typedef struct {
    axiom_par_chunk_fn fn;
    uint64_t lo;
    uint64_t hi;
    void* ctx;
} AxParForJob;

static void* ax_parfor_trampoline(void* arg) {
    AxParForJob* j = (AxParForJob*)arg;
    j->fn(j->lo, j->hi, j->ctx);
    return NULL;
}

void axiom_parallel_for(uint64_t start, uint64_t end, axiom_par_chunk_fn fn, void* ctx) {
    if (fn == NULL || start >= end) return;
    uint64_t total = end - start;
    if (total < 4096) {
        fn(start, end, ctx);
        return;
    }
    const size_t nthreads = 4;
    pthread_t tids[4];
    AxParForJob jobs[4];
    uint64_t chunk_sz = (total + nthreads - 1) / nthreads;
    size_t spawned = 0;
    for (size_t t = 0; t < nthreads; t++) {
        uint64_t lo = start + (uint64_t)t * chunk_sz;
        if (lo >= end) break;
        uint64_t hi = lo + chunk_sz;
        if (hi > end) hi = end;
        jobs[spawned].fn = fn;
        jobs[spawned].lo = lo;
        jobs[spawned].hi = hi;
        jobs[spawned].ctx = ctx;
        if (pthread_create(&tids[spawned], NULL, ax_parfor_trampoline, &jobs[spawned]) != 0) {
            fn(lo, hi, ctx);
        } else {
            spawned++;
        }
    }
    for (size_t t = 0; t < spawned; t++) {
        pthread_join(tids[t], NULL);
    }
}

typedef struct {
    axiom_par_task_fn fn;
    void* ctx;
} AxParTaskJob;

static void* ax_partask_trampoline(void* arg) {
    AxParTaskJob* j = (AxParTaskJob*)arg;
    if (j->fn) j->fn(j->ctx);
    return NULL;
}

void axiom_parallel_tasks(uint64_t count, axiom_par_task_fn* fns, void** ctxs) {
    if (count == 0 || fns == NULL) return;
    if (count == 1) {
        if (fns[0]) fns[0](ctxs ? ctxs[0] : NULL);
        return;
    }
    size_t n = (size_t)(count > 16 ? 16 : count);
    pthread_t tids[16];
    AxParTaskJob jobs[16];
    size_t spawned = 0;
    for (size_t i = 0; i < n; i++) {
        jobs[i].fn = fns[i];
        jobs[i].ctx = ctxs ? ctxs[i] : NULL;
        if (pthread_create(&tids[spawned], NULL, ax_partask_trampoline, &jobs[i]) != 0) {
            if (jobs[i].fn) jobs[i].fn(jobs[i].ctx);
        } else {
            spawned++;
        }
    }
    for (size_t i = 0; i < spawned; i++) pthread_join(tids[i], NULL);
    for (size_t i = n; i < (size_t)count; i++) {
        if (fns[i]) fns[i](ctxs ? ctxs[i] : NULL);
    }
}

void axiom_parallel_fill_seq(uint64_t* col, uint64_t len, uint64_t start) {
    if (len == 0 || col == NULL) return;
    for (uint64_t i = 0; i < len; i++) {
        col[i] = start + i;
    }
}

uint64_t axiom_parallel_sum_u64(const uint64_t* col, uint64_t len) {
    if (len == 0 || col == NULL) return 0;
#if defined(__ARM_NEON) || defined(__aarch64__)
    uint64x2_t a0 = vdupq_n_u64(0), a1 = vdupq_n_u64(0), a2 = vdupq_n_u64(0), a3 = vdupq_n_u64(0);
    uint64_t i = 0;
    for (; i + 8 <= len; i += 8) {
        a0 = vaddq_u64(a0, vld1q_u64(col + i));
        a1 = vaddq_u64(a1, vld1q_u64(col + i + 2));
        a2 = vaddq_u64(a2, vld1q_u64(col + i + 4));
        a3 = vaddq_u64(a3, vld1q_u64(col + i + 6));
    }
    uint64x2_t acc = vaddq_u64(vaddq_u64(a0, a1), vaddq_u64(a2, a3));
    uint64_t total = vgetq_lane_u64(acc, 0) + vgetq_lane_u64(acc, 1);
    for (; i < len; i++) total += col[i];
    return total;
#else
    uint64_t s0 = 0, s1 = 0, s2 = 0, s3 = 0;
    uint64_t i = 0;
    for (; i + 4 <= len; i += 4) {
        s0 += col[i];
        s1 += col[i + 1];
        s2 += col[i + 2];
        s3 += col[i + 3];
    }
    uint64_t tail = 0;
    for (; i < len; i++) tail += col[i];
    return (s0 + s1) + (s2 + s3) + tail;
#endif
}

void axiom_gpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    ax_cpu_map_u64(col, len, mul, add);
}

uint64_t axiom_gpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    return ax_cpu_map_reduce_sum_u64(col, len, mul, add);
}

void axiom_gpu_run_custom_msl(
    uint64_t* col,
    uint64_t len,
    uint64_t arg1,
    const char* msl_src,
    const char* kernel_name,
    axiom_gpu_cpu_fallback_fn fallback)
{
    (void)msl_src;
    (void)kernel_name;
    if (len == 0 || col == NULL || fallback == NULL) return;
    for (uint64_t i = 0; i < len; i++) {
        col[i] = fallback(col[i], arg1);
    }
}

double axiom_gpu_matmul_f32(uint64_t n) {
    return ax_cpu_matmul_f32(n);
}

double axiom_gpu_matmul_f16(uint64_t n) {
    return axiom_gpu_matmul_f32(n);
}

double axiom_gpu_matmul_f16_relu(uint64_t n) {
    return ax_cpu_matmul_f16_relu(n);
}

double axiom_gpu_matmul_f16_gelu(uint64_t n) {
    return ax_cpu_matmul_f16_gelu(n);
}

double axiom_gpu_rmsnorm(uint64_t n) {
    return ax_cpu_rmsnorm(n);
}

double axiom_gpu_mlp_f16(uint64_t n) {
    return ax_cpu_mlp_f16(n);
}

double axiom_gpu_softmax(uint64_t n) {
    return ax_cpu_softmax(n);
}

double axiom_gpu_flash_attention_f16(uint64_t n) {
    return ax_cpu_flash_attention_f16(n);
}

double axiom_gpu_transformer_block_f16(uint64_t n) {
    return ax_cpu_transformer_block_f16(n);
}

void axiom_gpu_run_custom_msl2(
    uint64_t* col_a,
    uint64_t* col_b,
    uint64_t len,
    uint64_t arg1,
    const char* msl_src,
    const char* kernel_name,
    axiom_gpu_cpu_fallback2_fn fallback)
{
    (void)msl_src;
    (void)kernel_name;
    if (len == 0 || col_a == NULL || col_b == NULL || fallback == NULL) return;
    for (uint64_t i = 0; i < len; i++) {
        col_a[i] = fallback(col_a[i], col_b[i], arg1);
    }
}
