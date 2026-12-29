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

void axiom_parallel_fill_seq(uint64_t* col, uint64_t len, uint64_t start) {
    if (len == 0 || col == NULL) return;
    for (uint64_t i = 0; i < len; i++) {
        col[i] = start + i;
    }
}

void axiom_gpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    ax_cpu_map_u64(col, len, mul, add);
}

uint64_t axiom_gpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    return ax_cpu_map_reduce_sum_u64(col, len, mul, add);
}

static void custom_trace(const char* name, uint64_t len) {
    const char* trace = getenv("AXIOM_GPU_TRACE");
    if (trace && strcmp(trace, "1") == 0) {
        fprintf(stderr, "[axiom-gpu] kernel=%s rows=%llu device=cpu reason=portable cache=none threads=0\n",
                name ? name : "-", (unsigned long long)len);
    }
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
    if (len == 0 || col == NULL || fallback == NULL) return;
    custom_trace(kernel_name, len);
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
    if (len == 0 || col_a == NULL || col_b == NULL || fallback == NULL) return;
    custom_trace(kernel_name, len);
    for (uint64_t i = 0; i < len; i++) {
        col_a[i] = fallback(col_a[i], col_b[i], arg1);
    }
}
