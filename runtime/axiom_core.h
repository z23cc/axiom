#pragma once

#include <math.h>
#include <stddef.h>
#include <stdint.h>

static const size_t AXIOM_PAGE = 16384; // Apple Silicon 16KB hardware page alignment

static inline size_t align_page(size_t bytes) {
    if (bytes == 0) return AXIOM_PAGE;
    return (bytes + AXIOM_PAGE - 1) & ~(AXIOM_PAGE - 1);
}

typedef void (*axiom_par_chunk_fn)(uint64_t lo, uint64_t hi, void* ctx);
typedef void (*axiom_par_task_fn)(void* ctx);

typedef uint64_t (*axiom_gpu_cpu_fallback_fn)(uint64_t, uint64_t);
typedef uint64_t (*axiom_gpu_cpu_fallback2_fn)(uint64_t, uint64_t, uint64_t);

// Virtualizable OS Hardware Abstraction Layer (HAL) for native Deterministic Simulation Testing (DST).
typedef struct {
    uint64_t (*now_us)(void* ctx);
    uint64_t (*now_ns)(void* ctx);
    uint64_t (*clock_now)(void* ctx);
    uint64_t (*rand_u64)(void* ctx);
    void* ctx;
} AxHal;

uint64_t ax_platform_timer_us(void);
uint64_t axiom_timer_us(void);
uint64_t axiom_time_now_ns(void);
uint64_t axiom_time_now_ms(void);
uint64_t axiom_clock_now(void);
uint64_t axiom_rand_next_u64(void);
void axiom_hal_set_virtual(uint64_t seed);
void axiom_hal_advance_us(uint64_t delta_us);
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
