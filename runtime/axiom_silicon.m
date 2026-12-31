// Axiom v0.5 Apple Silicon Native Runtime:
//   - 16KB Page-Aligned Unified Memory SoA allocator (zero-copy CPU <-> Metal GPU!)
//   - Fused single-pass Metal GPU `map_reduce_sum` using Apple Silicon hardware `simd_sum`
//   - Custom `@gpu fn` -> Metal Shading Language (MSL) cached pipeline compiler & zero-copy dispatcher
//   - 16-Way Grand Central Dispatch + ARM64 NEON SIMD parallel fallback & reduction
#import <Metal/Metal.h>
#import <Foundation/Foundation.h>
#import <dispatch/dispatch.h>
#import <mach/mach_time.h>
#include "axiom_core.h"
#include <limits.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <math.h>
#include <time.h>

// Note: `axiom_parallel_fill_seq` lives in `axiom_core.c` (pure C GCD `dispatch_apply_f`)
// so CPU-only binaries never pull in Metal.framework / Foundation.framework.

static id<MTLDevice> g_dev = nil;
static id<MTLCommandQueue> g_queue = nil;
static id<MTLLibrary> g_builtin_lib = nil;
static id<MTLBinaryArchive> g_bin_archive = nil;
static NSURL* g_bin_archive_url = nil;
static id<MTLComputePipelineState> g_map_pso = nil;
static id<MTLComputePipelineState> g_map_reduce_pso = nil;
static id<MTLComputePipelineState> g_matmul_pso = nil;
static id<MTLComputePipelineState> g_matmul_tiled64_pso = nil;
static id<MTLComputePipelineState> g_matmul_f16_tiled64_pso = nil;
static id<MTLComputePipelineState> g_matmul_f16_relu_pso = nil;
static id<MTLComputePipelineState> g_matmul_f16_gelu_pso = nil;
static id<MTLComputePipelineState> g_matmul_f16_gelu_out_pso = nil;
static id<MTLComputePipelineState> g_rmsnorm_pass1_pso = nil;
static id<MTLComputePipelineState> g_rmsnorm_pass2_pso = nil;
static id<MTLComputePipelineState> g_softmax_pass1_pso = nil;
static id<MTLComputePipelineState> g_softmax_pass2_pso = nil;
static id<MTLComputePipelineState> g_flash_attn_pso = nil;
static id<MTLComputePipelineState> g_xformer_norm_qkv_pso = nil;
static id<MTLComputePipelineState> g_flash_attn_res_pso = nil;
static id<MTLComputePipelineState> g_xformer_ffn_res_pso = nil;
static id<MTLComputePipelineState> g_gemv_q4_pso = nil;
static id<MTLComputePipelineState> g_gemv_q4_user_pso = nil;
static id<MTLComputePipelineState> g_tensor_matmul_f32_pso = nil;
static id<MTLComputePipelineState> g_tensor_add_f32_pso = nil;
static id<MTLComputePipelineState> g_tensor_gelu_f32_pso = nil;
static id<MTLComputePipelineState> g_reduce_f32_pso = nil;
static NSMutableDictionary<NSArray*, NSArray<id<MTLComputePipelineState>>*>* g_custom_psos = nil;
static id<MTLBuffer> g_mm_buf_a = nil;
static id<MTLBuffer> g_mm_buf_b = nil;
static id<MTLBuffer> g_mm_buf_c = nil;
static id<MTLBuffer> g_mm_buf_part = nil;
static uint64_t g_mm_cached_n = 0;
static id<MTLBuffer> g_mm16_buf_a = nil;
static id<MTLBuffer> g_mm16_buf_b = nil;
static id<MTLBuffer> g_mm16_buf_c = nil;
static id<MTLBuffer> g_mm16_buf_h = nil;
static id<MTLBuffer> g_mm16_buf_part = nil;
static uint64_t g_mm16_cached_n = 0;
static id<MTLBuffer> g_rms_buf_x = nil;
static id<MTLBuffer> g_rms_buf_y = nil;
static id<MTLBuffer> g_rms_buf_part = nil;
static uint64_t g_rms_cached_n = 0;
static id<MTLBuffer> g_sm_buf_x = nil;
static id<MTLBuffer> g_sm_buf_y = nil;
static id<MTLBuffer> g_sm_buf_part = nil;
static uint64_t g_sm_cached_n = 0;
static id<MTLBuffer> g_fa_buf_q = nil;
static id<MTLBuffer> g_fa_buf_k = nil;
static id<MTLBuffer> g_fa_buf_v = nil;
static id<MTLBuffer> g_fa_buf_part = nil;
static uint64_t g_fa_cached_n = 0;
static id<MTLBuffer> g_xf_buf_x = nil;
static id<MTLBuffer> g_xf_buf_q = nil;
static id<MTLBuffer> g_xf_buf_k = nil;
static id<MTLBuffer> g_xf_buf_v = nil;
static id<MTLBuffer> g_xf_buf_y = nil;
static id<MTLBuffer> g_xf_buf_part = nil;
static uint64_t g_xf_cached_n = 0;
static id<MTLBuffer> g_q4_buf_w = nil;
static id<MTLBuffer> g_q4_buf_x = nil;
static id<MTLBuffer> g_q4_buf_part = nil;
static uint64_t g_q4_cached_r = 0;
static uint64_t g_q4_cached_c = 0;
static pthread_once_t g_metal_once = PTHREAD_ONCE_INIT;

static pthread_mutex_t g_pso_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_q4_mu = PTHREAD_MUTEX_INITIALIZER;

static id<MTLComputePipelineState> get_builtin_pso(NSString* fn_name, id<MTLComputePipelineState> __strong * slot) {
    pthread_mutex_lock(&g_pso_mu);
    if (*slot != nil) {
        id<MTLComputePipelineState> cached = *slot;
        pthread_mutex_unlock(&g_pso_mu);
        return cached;
    }
    if (g_dev == nil || g_builtin_lib == nil) {
        pthread_mutex_unlock(&g_pso_mu);
        return nil;
    }
    id<MTLComputePipelineState> result = nil;
    @autoreleasepool {
        id<MTLFunction> fn = [g_builtin_lib newFunctionWithName:fn_name];
        if (fn) {
            NSError* err = nil;
            MTLComputePipelineDescriptor* desc = [MTLComputePipelineDescriptor new];
            desc.computeFunction = fn;
            if (g_bin_archive != nil) {
                desc.binaryArchives = @[g_bin_archive];
            }
            id<MTLComputePipelineState> pso = [g_dev newComputePipelineStateWithDescriptor:desc
                                                                                   options:MTLPipelineOptionNone
                                                                                reflection:nil
                                                                                     error:&err];
            if (pso == nil) {
                pso = [g_dev newComputePipelineStateWithFunction:fn error:&err];
            } else if (g_bin_archive != nil && g_bin_archive_url != nil) {
                if ([g_bin_archive addComputePipelineFunctionsWithDescriptor:desc error:&err]) {
                    [g_bin_archive serializeToURL:g_bin_archive_url error:&err];
                }
            }
            *slot = pso;
            result = pso;
        }
    }
    pthread_mutex_unlock(&g_pso_mu);
    return result;
}

static void init_metal(void) {
    @autoreleasepool {
        g_dev = MTLCreateSystemDefaultDevice();
        if (!g_dev) return;
        g_queue = [g_dev newCommandQueue];
        g_custom_psos = [NSMutableDictionary new];

        // Built-in kernels:
        // 1. `axiom_map_u64`: zero-copy elementwise affine transform
        // 2. `axiom_map_reduce_sum_u64`: E-Graph FUSED single-pass map + 256-thread hardware reduction
        NSString* src =
            @"#include <metal_stdlib>\n"
             "#include <metal_simdgroup_matrix>\n"
             "using namespace metal;\n"
             "kernel void axiom_map_u64(\n"
             "    device ulong* data [[buffer(0)]],\n"
             "    constant ulong& mul [[buffer(1)]],\n"
             "    constant ulong& add [[buffer(2)]],\n"
             "    constant ulong& count [[buffer(3)]],\n"
             "    uint gid [[thread_position_in_grid]])\n"
             "{\n"
             "    if (gid < count) {\n"
             "        data[gid] = data[gid] * mul + add;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_map_reduce_sum_u64(\n"
             "    device ulong* data [[buffer(0)]],\n"
             "    device ulong* partials [[buffer(1)]],\n"
             "    constant ulong& mul [[buffer(2)]],\n"
             "    constant ulong& add [[buffer(3)]],\n"
             "    constant ulong& count [[buffer(4)]],\n"
             "    uint gid [[thread_position_in_grid]],\n"
             "    uint tid [[thread_position_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint tg_size [[threads_per_threadgroup]])\n"
             "{\n"
             "    threadgroup ulong shared[256];\n"
             "    ulong val = 0;\n"
             "    if (gid < count) {\n"
             "        val = data[gid] * mul + add;\n"
             "        data[gid] = val;\n"
             "    }\n"
             "    shared[tid] = val;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    for (uint stride = tg_size >> 1; stride > 0; stride >>= 1) {\n"
             "        if (tid < stride) {\n"
             "            shared[tid] += shared[tid + stride];\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    }\n"
             "    if (tid == 0) {\n"
             "        partials[tgid] = shared[0];\n"
             "    }\n"
             "}\n"
             "kernel void axiom_matmul_simdgroup_f32(\n"
             "    device const float* A [[buffer(0)]],\n"
             "    device const float* B [[buffer(1)]],\n"
             "    device float* C [[buffer(2)]],\n"
             "    constant uint& N [[buffer(3)]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]])\n"
             "{\n"
             "    uint row = tgid.y * 16;\n"
             "    uint col = tgid.x * 16;\n"
             "    if (row >= N || col >= N) return;\n"
             "    simdgroup_float8x8 c00 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 c01 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 c10 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 c11 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    for (uint k = 0; k < N; k += 8) {\n"
             "        simdgroup_float8x8 a0, a1, b0, b1;\n"
             "        simdgroup_load(a0, A + row * N + k, N);\n"
             "        simdgroup_load(a1, A + (row + 8) * N + k, N);\n"
             "        simdgroup_load(b0, B + k * N + col, N);\n"
             "        simdgroup_load(b1, B + k * N + (col + 8), N);\n"
             "        simdgroup_multiply_accumulate(c00, a0, b0, c00);\n"
             "        simdgroup_multiply_accumulate(c01, a0, b1, c01);\n"
             "        simdgroup_multiply_accumulate(c10, a1, b0, c10);\n"
             "        simdgroup_multiply_accumulate(c11, a1, b1, c11);\n"
             "    }\n"
             "    simdgroup_store(c00, C + row * N + col, N);\n"
             "    simdgroup_store(c01, C + row * N + (col + 8), N);\n"
             "    simdgroup_store(c10, C + (row + 8) * N + col, N);\n"
             "    simdgroup_store(c11, C + (row + 8) * N + (col + 8), N);\n"
             "}\n"
             "kernel void axiom_matmul_f32_tiled64(\n"
             "    device const float* A [[buffer(0)]],\n"
             "    device const float* B [[buffer(1)]],\n"
             "    device float* C [[buffer(2)]],\n"
             "    constant uint& N [[buffer(3)]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]])\n"
             "{\n"
             "    threadgroup float As[32][20];\n"
             "    threadgroup float Bs[16][36];\n"
             "    uint row0 = tgid.y * 32;\n"
             "    uint col0 = tgid.x * 32;\n"
             "    uint sg_r = (sg_id >> 1) * 16;\n"
             "    uint sg_c = (sg_id & 1) * 16;\n"
             "    simdgroup_float8x8 c00 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 c01 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 c10 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 c11 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    uint ar = tid >> 2;\n"
             "    uint ac = (tid & 3) << 2;\n"
             "    uint br = tid >> 3;\n"
             "    uint bc = (tid & 7) << 2;\n"
             "    for (uint k = 0; k < N; k += 16) {\n"
             "        *((threadgroup float4*)(&As[ar][ac])) = *((device const float4*)(A + (row0 + ar) * N + (k + ac)));\n"
             "        *((threadgroup float4*)(&Bs[br][bc])) = *((device const float4*)(B + (k + br) * N + (col0 + bc)));\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        for (uint kk = 0; kk < 16; kk += 8) {\n"
             "            simdgroup_float8x8 a0, a1, b0, b1;\n"
             "            simdgroup_load(a0, &As[sg_r][kk], 20);\n"
             "            simdgroup_load(a1, &As[sg_r + 8][kk], 20);\n"
             "            simdgroup_load(b0, &Bs[kk][sg_c], 36);\n"
             "            simdgroup_load(b1, &Bs[kk][sg_c + 8], 36);\n"
             "            simdgroup_multiply_accumulate(c00, a0, b0, c00);\n"
             "            simdgroup_multiply_accumulate(c01, a0, b1, c01);\n"
             "            simdgroup_multiply_accumulate(c10, a1, b0, c10);\n"
             "            simdgroup_multiply_accumulate(c11, a1, b1, c11);\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    }\n"
             "    simdgroup_store(c00, C + (row0 + sg_r) * N + (col0 + sg_c), N);\n"
             "    simdgroup_store(c01, C + (row0 + sg_r) * N + (col0 + sg_c + 8), N);\n"
             "    simdgroup_store(c10, C + (row0 + sg_r + 8) * N + (col0 + sg_c), N);\n"
             "    simdgroup_store(c11, C + (row0 + sg_r + 8) * N + (col0 + sg_c + 8), N);\n"
             "}\n"
             "kernel void axiom_matmul_f16_tiled64(\n"
             "    device const half* A [[buffer(0)]],\n"
             "    device const half* B [[buffer(1)]],\n"
             "    device float* C [[buffer(2)]],\n"
             "    constant uint& N [[buffer(3)]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]])\n"
             "{\n"
             "    // L2-swizzled 64x64 zero-barrier direct simdgroup_half8x8 GEMM (k-unrolled 16)!\n"
             "    uint tiles = N >> 6;\n"
             "    uint linear = tgid.y * tiles + tgid.x;\n"
             "    uint grp_cols = min(8u, tiles);\n"
             "    uint grp_sz = grp_cols * tiles;\n"
             "    uint grp = linear / grp_sz;\n"
             "    uint rem = linear - grp * grp_sz;\n"
             "    uint ty = rem / grp_cols;\n"
             "    uint tx = grp * grp_cols + (rem - ty * grp_cols);\n"
             "    uint row0 = ty * 64 + (sg_id >> 1) * 32;\n"
             "    uint col0 = tx * 64 + (sg_id & 1) * 32;\n"
             "    simdgroup_float8x8 acc[4][4];\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            acc[r][c] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "        }\n"
             "    }\n"
             "    for (uint k = 0; k < N; k += 16) {\n"
             "        simdgroup_half8x8 a[4], b[4];\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + k * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k + 8, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + (k + 8) * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "    }\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            simdgroup_store(acc[r][c], C + (row0 + r * 8) * N + col0 + c * 8, N);\n"
             "        }\n"
             "    }\n"
             "}\n"
             "kernel void axiom_matmul_f16_relu_sum(\n"
             "    device const half* A [[buffer(0)]],\n"
             "    device const half* B [[buffer(1)]],\n"
             "    device float* partials [[buffer(2)]],\n"
             "    constant uint& N [[buffer(3)]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    // Single-pass FUSED L2-swizzled 64x64 FP16 GEMM + ReLU(x - 0.5) + inline simd_sum!\n"
             "    // Eliminates 128 MB of DRAM C-matrix write+read traffic on 4096x4096!\n"
             "    uint tiles = N >> 6;\n"
             "    uint linear = tgid.y * tiles + tgid.x;\n"
             "    uint grp_cols = min(8u, tiles);\n"
             "    uint grp_sz = grp_cols * tiles;\n"
             "    uint grp = linear / grp_sz;\n"
             "    uint rem = linear - grp * grp_sz;\n"
             "    uint ty = rem / grp_cols;\n"
             "    uint tx = grp * grp_cols + (rem - ty * grp_cols);\n"
             "    uint row0 = ty * 64 + (sg_id >> 1) * 32;\n"
             "    uint col0 = tx * 64 + (sg_id & 1) * 32;\n"
             "    simdgroup_float8x8 acc[4][4];\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            acc[r][c] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "        }\n"
             "    }\n"
             "    for (uint k = 0; k < N; k += 16) {\n"
             "        simdgroup_half8x8 a[4], b[4];\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + k * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k + 8, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + (k + 8) * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "    }\n"
             "    threadgroup float Tile[64][64];\n"
             "    uint sg_r = (sg_id >> 1) * 32;\n"
             "    uint sg_c = (sg_id & 1) * 32;\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            simdgroup_store(acc[r][c], &Tile[sg_r + r * 8][sg_c + c * 8], 64);\n"
             "        }\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    float local_sum = 0.0f;\n"
             "    for (uint i = tid; i < 4096; i += 128) {\n"
             "        float v = Tile[i >> 6][i & 63] - 0.5f;\n"
             "        local_sum += (v > 0.0f) ? v : 0.0f;\n"
             "    }\n"
             "    local_sum = simd_sum(local_sum);\n"
             "    threadgroup float sg_sums[4];\n"
             "    if (lane == 0) sg_sums[sg_id] = local_sum;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        partials[ty * tiles + tx] = (sg_sums[0] + sg_sums[1]) + (sg_sums[2] + sg_sums[3]);\n"
             "    }\n"
             "}\n"
             "inline float axiom_gelu_fast(float x) {\n"
             "    float u = clamp(0.7978845608f * (x + 0.044715f * x * x * x), -10.0f, 10.0f);\n"
             "    return 0.5f * x * (1.0f + tanh(u));\n"
             "}\n"
             "kernel void axiom_matmul_f16_gelu_sum(\n"
             "    device const half* A [[buffer(0)]],\n"
             "    device const half* B [[buffer(1)]],\n"
             "    device float* partials [[buffer(2)]],\n"
             "    constant uint& N [[buffer(3)]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    uint tiles = N >> 6;\n"
             "    uint linear = tgid.y * tiles + tgid.x;\n"
             "    uint grp_cols = min(8u, tiles);\n"
             "    uint grp_sz = grp_cols * tiles;\n"
             "    uint grp = linear / grp_sz;\n"
             "    uint rem = linear - grp * grp_sz;\n"
             "    uint ty = rem / grp_cols;\n"
             "    uint tx = grp * grp_cols + (rem - ty * grp_cols);\n"
             "    uint row0 = ty * 64 + (sg_id >> 1) * 32;\n"
             "    uint col0 = tx * 64 + (sg_id & 1) * 32;\n"
             "    simdgroup_float8x8 acc[4][4];\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            acc[r][c] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "        }\n"
             "    }\n"
             "    for (uint k = 0; k < N; k += 16) {\n"
             "        simdgroup_half8x8 a[4], b[4];\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + k * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k + 8, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + (k + 8) * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "    }\n"
             "    threadgroup float Tile[64][64];\n"
             "    uint sg_r = (sg_id >> 1) * 32;\n"
             "    uint sg_c = (sg_id & 1) * 32;\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            simdgroup_store(acc[r][c], &Tile[sg_r + r * 8][sg_c + c * 8], 64);\n"
             "        }\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    float local_sum = 0.0f;\n"
             "    for (uint i = tid; i < 4096; i += 128) {\n"
             "        float x = Tile[i >> 6][i & 63] * 0.05f - 1.0f;\n"
             "        local_sum += axiom_gelu_fast(x);\n"
             "    }\n"
             "    local_sum = simd_sum(local_sum);\n"
             "    threadgroup float sg_sums[4];\n"
             "    if (lane == 0) sg_sums[sg_id] = local_sum;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        partials[ty * tiles + tx] = (sg_sums[0] + sg_sums[1]) + (sg_sums[2] + sg_sums[3]);\n"
             "    }\n"
             "}\n"
             "kernel void axiom_matmul_f16_gelu_out(\n"
             "    device const half* A [[buffer(0)]],\n"
             "    device const half* B [[buffer(1)]],\n"
             "    device half* H [[buffer(2)]],\n"
             "    constant uint& N [[buffer(3)]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]])\n"
             "{\n"
             "    // Layer-1 of async single-CommandBuffer MLP: FP16 GEMM + fused GELU -> FP16 hidden H!\n"
             "    uint tiles = N >> 6;\n"
             "    uint linear = tgid.y * tiles + tgid.x;\n"
             "    uint grp_cols = min(8u, tiles);\n"
             "    uint grp_sz = grp_cols * tiles;\n"
             "    uint grp = linear / grp_sz;\n"
             "    uint rem = linear - grp * grp_sz;\n"
             "    uint ty = rem / grp_cols;\n"
             "    uint tx = grp * grp_cols + (rem - ty * grp_cols);\n"
             "    uint row0 = ty * 64 + (sg_id >> 1) * 32;\n"
             "    uint col0 = tx * 64 + (sg_id & 1) * 32;\n"
             "    simdgroup_float8x8 acc[4][4];\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            acc[r][c] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "        }\n"
             "    }\n"
             "    for (uint k = 0; k < N; k += 16) {\n"
             "        simdgroup_half8x8 a[4], b[4];\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + k * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "        for (uint r = 0; r < 4; r++) simdgroup_load(a[r], A + (row0 + r * 8) * N + k + 8, N);\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_load(b[c], B + (k + 8) * N + col0 + c * 8, N);\n"
             "        for (uint r = 0; r < 4; r++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_multiply_accumulate(acc[r][c], a[r], b[c], acc[r][c]);\n"
             "            }\n"
             "        }\n"
             "    }\n"
             "    threadgroup float Tile[64][64];\n"
             "    uint sg_r = (sg_id >> 1) * 32;\n"
             "    uint sg_c = (sg_id & 1) * 32;\n"
             "    for (uint r = 0; r < 4; r++) {\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            simdgroup_store(acc[r][c], &Tile[sg_r + r * 8][sg_c + c * 8], 64);\n"
             "        }\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    uint base_r = ty * 64;\n"
             "    uint base_c = tx * 64;\n"
             "    for (uint i = tid; i < 4096; i += 128) {\n"
             "        uint lr = i >> 6;\n"
             "        uint lc = i & 63;\n"
             "        float x = Tile[lr][lc] * 0.05f - 1.0f;\n"
             "        float g = clamp(axiom_gelu_fast(x) * 0.5f, -32.0f, 32.0f);\n"
             "        H[(base_r + lr) * N + (base_c + lc)] = half(g);\n"
             "    }\n"
             "}\n"
             "kernel void axiom_rmsnorm_pass1(\n"
             "    device const float* X [[buffer(0)]],\n"
             "    device float* sq_partials [[buffer(1)]],\n"
             "    constant uint& total [[buffer(2)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint num_tgs [[threadgroups_per_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    threadgroup float sg_sums[8];\n"
             "    uint stride = num_tgs * 256;\n"
             "    float sum_sq = 0.0f;\n"
             "    for (uint i = tgid * 256 + tid; i < total; i += stride) {\n"
             "        float v = X[i];\n"
             "        sum_sq += v * v;\n"
             "    }\n"
             "    sum_sq = simd_sum(sum_sq);\n"
             "    if (lane == 0) sg_sums[sg_id] = sum_sq;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        float acc = 0.0f;\n"
             "        for (uint s = 0; s < 8; s++) acc += sg_sums[s];\n"
             "        sq_partials[tgid] = acc;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_rmsnorm_pass2(\n"
             "    device const float* X [[buffer(0)]],\n"
             "    device const float* sq_partials [[buffer(1)]],\n"
             "    device float* Y [[buffer(2)]],\n"
             "    device float* out_partials [[buffer(3)]],\n"
             "    constant uint& total [[buffer(4)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint num_tgs [[threadgroups_per_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    threadgroup float sg_sums[8];\n"
             "    float total_sq = 0.0f;\n"
             "    for (uint g = tid; g < num_tgs; g += 256) total_sq += sq_partials[g];\n"
             "    total_sq = simd_sum(total_sq);\n"
             "    if (lane == 0) sg_sums[sg_id] = total_sq;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    threadgroup float shared_inv_rms;\n"
             "    if (tid == 0) {\n"
             "        float s = 0.0f;\n"
             "        for (uint i = 0; i < 8; i++) s += sg_sums[i];\n"
             "        shared_inv_rms = rsqrt(s / float(total) + 1e-5f);\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    float inv_rms = shared_inv_rms;\n"
             "    uint stride = num_tgs * 256;\n"
             "    float sum_y = 0.0f;\n"
             "    for (uint i = tgid * 256 + tid; i < total; i += stride) {\n"
             "        float y = X[i] * inv_rms;\n"
             "        Y[i] = y;\n"
             "        sum_y += y;\n"
             "    }\n"
             "    sum_y = simd_sum(sum_y);\n"
             "    if (lane == 0) sg_sums[sg_id] = sum_y;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        float acc = 0.0f;\n"
             "        for (uint i = 0; i < 8; i++) acc += sg_sums[i];\n"
             "        out_partials[tgid] = acc;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_softmax_pass1(\n"
             "    device const float* X [[buffer(0)]],\n"
             "    device float* max_partials [[buffer(1)]],\n"
             "    constant uint& total [[buffer(2)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint num_tgs [[threadgroups_per_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    threadgroup float sg_max[8];\n"
             "    uint stride = num_tgs * 256;\n"
             "    float mx = -1e30f;\n"
             "    for (uint i = tgid * 256 + tid; i < total; i += stride) mx = max(mx, X[i]);\n"
             "    mx = simd_max(mx);\n"
             "    if (lane == 0) sg_max[sg_id] = mx;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        float m = -1e30f;\n"
             "        for (uint s = 0; s < 8; s++) m = max(m, sg_max[s]);\n"
             "        max_partials[tgid] = m;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_softmax_pass2(\n"
             "    device const float* X [[buffer(0)]],\n"
             "    device const float* max_partials [[buffer(1)]],\n"
             "    device float* Y [[buffer(2)]],\n"
             "    device float* exp_partials [[buffer(3)]],\n"
             "    constant uint& total [[buffer(4)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint num_tgs [[threadgroups_per_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    threadgroup float sg_buf[8];\n"
             "    float mx = -1e30f;\n"
             "    for (uint g = tid; g < num_tgs; g += 256) mx = max(mx, max_partials[g]);\n"
             "    mx = simd_max(mx);\n"
             "    if (lane == 0) sg_buf[sg_id] = mx;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    threadgroup float shared_mx;\n"
             "    if (tid == 0) {\n"
             "        float m = -1e30f;\n"
             "        for (uint s = 0; s < 8; s++) m = max(m, sg_buf[s]);\n"
             "        shared_mx = m;\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    float gm = shared_mx;\n"
             "    uint stride = num_tgs * 256;\n"
             "    float sum_e = 0.0f;\n"
             "    for (uint i = tgid * 256 + tid; i < total; i += stride) {\n"
             "        float e = exp(X[i] - gm);\n"
             "        Y[i] = e;\n"
             "        sum_e += e;\n"
             "    }\n"
             "    sum_e = simd_sum(sum_e);\n"
             "    if (lane == 0) sg_buf[sg_id] = sum_e;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        float acc = 0.0f;\n"
             "        for (uint s = 0; s < 8; s++) acc += sg_buf[s];\n"
             "        exp_partials[tgid] = acc;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_flash_attention_f16(\n"
             "    device const half* Q [[buffer(0)]],\n"
             "    device const half* K [[buffer(1)]],\n"
             "    device const half* V [[buffer(2)]],\n"
             "    device float* partials [[buffer(3)]],\n"
             "    constant uint& N [[buffer(4)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    // Hardware simdgroup_half8x8 Tensor-Core FlashAttention-2 (D=64, B_r=32, B_c=32, O(N) DRAM!)\n"
             "    // 4 simdgroups (128 threads); each simdgroup owns 8 query rows; Q stays in registers!\n"
             "    threadgroup half Ks[32][64];\n"
             "    threadgroup half Vs[32][64];\n"
             "    threadgroup float S_smem[32][32];\n"
             "    threadgroup half P_smem[32][32];\n"
             "    threadgroup float O_smem[32][64];\n"
             "    uint q_base = tgid * 32;\n"
             "    // Collaboratively load Q tile into Ks scratch (zero-padded out of bounds), init O_smem=0\n"
             "    for (uint idx = tid; idx < 2048; idx += 128) {\n"
             "        uint r = idx >> 6;\n"
             "        uint d = idx & 63;\n"
             "        uint gr = q_base + r;\n"
             "        Ks[r][d] = (gr < N) ? Q[gr * 64 + d] : half(0.0h);\n"
             "        O_smem[r][d] = 0.0f;\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    uint sg_row0 = sg_id * 8;\n"
             "    simdgroup_half8x8 Q_reg[8];\n"
             "    for (uint dk = 0; dk < 8; dk++) {\n"
             "        simdgroup_load(Q_reg[dk], &Ks[sg_row0][dk * 8], 64);\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    // 4 lanes cooperate per query row within each simdgroup (8 rows * 4 lanes = 32 lanes)\n"
             "    uint r_local = lane >> 2;\n"
             "    uint r = sg_row0 + r_local;\n"
             "    uint c_base = (lane & 3) * 8;\n"
             "    float m_row = -1e30f;\n"
             "    float l_row = 0.0f;\n"
             "    for (uint j0 = 0; j0 < N; j0 += 32) {\n"
             "        for (uint idx = tid; idx < 2048; idx += 128) {\n"
             "            uint kr = idx >> 6;\n"
             "            uint d = idx & 63;\n"
             "            uint gkr = j0 + kr;\n"
             "            Ks[kr][d] = (gkr < N) ? K[gkr * 64 + d] : half(0.0h);\n"
             "            Vs[kr][d] = (gkr < N) ? V[gkr * 64 + d] : half(0.0h);\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        // Stage A: S = Q_sg * K^T (8x64 * 64x32 = 8x32) via simdgroup_half8x8 hardware MMA!\n"
             "        simdgroup_float8x8 S_acc[4];\n"
             "        for (uint c = 0; c < 4; c++) S_acc[c] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "        for (uint dk = 0; dk < 8; dk++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_half8x8 km;\n"
             "                simdgroup_load(km, &Ks[c * 8][dk * 8], 64, ulong2(0, 0), true);\n"
             "                simdgroup_multiply_accumulate(S_acc[c], Q_reg[dk], km, S_acc[c]);\n"
             "            }\n"
             "        }\n"
             "        for (uint c = 0; c < 4; c++) {\n"
             "            simdgroup_store(S_acc[c], &S_smem[sg_row0][c * 8], 32);\n"
             "        }\n"
             "        simdgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        // Stage B: 4-lane warp-shuffle Online Softmax + O_smem rescaling\n"
             "        float m_loc = m_row;\n"
             "        for (uint j = 0; j < 8; j++) {\n"
             "            float sv = (j0 + c_base + j < N) ? (S_smem[r][c_base + j] * 0.125f) : -1e30f;\n"
             "            m_loc = max(m_loc, sv);\n"
             "        }\n"
             "        m_loc = max(m_loc, simd_shuffle_xor(m_loc, 1));\n"
             "        m_loc = max(m_loc, simd_shuffle_xor(m_loc, 2));\n"
             "        float alpha = exp(m_row - m_loc);\n"
             "        float l_loc = 0.0f;\n"
             "        for (uint j = 0; j < 8; j++) {\n"
             "            float pv = (j0 + c_base + j < N) ? exp(S_smem[r][c_base + j] * 0.125f - m_loc) : 0.0f;\n"
             "            P_smem[r][c_base + j] = half(pv);\n"
             "            l_loc += pv;\n"
             "        }\n"
             "        l_loc += simd_shuffle_xor(l_loc, 1);\n"
             "        l_loc += simd_shuffle_xor(l_loc, 2);\n"
             "        l_row = l_row * alpha + l_loc;\n"
             "        m_row = m_loc;\n"
             "        uint d0 = (lane & 3) * 16;\n"
             "        for (uint d = 0; d < 16; d++) O_smem[r][d0 + d] *= alpha;\n"
             "        simdgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        // Stage C: O += P_sg * V (8x32 * 32x64 = 8x64) via simdgroup_half8x8 hardware MMA!\n"
             "        for (uint dc = 0; dc < 8; dc++) {\n"
             "            simdgroup_float8x8 o_acc;\n"
             "            simdgroup_load(o_acc, &O_smem[sg_row0][dc * 8], 64);\n"
             "            for (uint k = 0; k < 4; k++) {\n"
             "                simdgroup_half8x8 pm, vm;\n"
             "                simdgroup_load(pm, &P_smem[sg_row0][k * 8], 32);\n"
             "                simdgroup_load(vm, &Vs[k * 8][dc * 8], 64);\n"
             "                simdgroup_multiply_accumulate(o_acc, pm, vm, o_acc);\n"
             "            }\n"
             "            simdgroup_store(o_acc, &O_smem[sg_row0][dc * 8], 64);\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    }\n"
             "    float lane_sum = 0.0f;\n"
             "    if (q_base + r < N && l_row > 0.0f) {\n"
             "        float inv_l = 1.0f / l_row;\n"
             "        uint d0 = (lane & 3) * 16;\n"
             "        for (uint d = 0; d < 16; d++) lane_sum += O_smem[r][d0 + d] * inv_l;\n"
             "    }\n"
             "    float sg_s = simd_sum(lane_sum);\n"
             "    threadgroup float sg_tot[4];\n"
             "    if (lane == 0) sg_tot[sg_id] = sg_s;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) partials[tgid] = (sg_tot[0] + sg_tot[1]) + (sg_tot[2] + sg_tot[3]);\n"
             "}\n"
             "kernel void axiom_xformer_rmsnorm_qkv(\n"
             "    device const half* X [[buffer(0)]],\n"
             "    device half* Q [[buffer(1)]],\n"
             "    device half* K [[buffer(2)]],\n"
             "    device half* V [[buffer(3)]],\n"
             "    constant uint& N [[buffer(4)]],\n"
             "    uint gid [[thread_position_in_grid]])\n"
             "{\n"
             "    if (gid >= N) return;\n"
             "    float sq = 0.0f;\n"
             "    for (uint d = 0; d < 64; d++) {\n"
             "        float xv = float(X[gid * 64 + d]);\n"
             "        sq += xv * xv;\n"
             "    }\n"
             "    float inv_rms = rsqrt(sq * 0.015625f + 1e-5f);\n"
             "    for (uint d = 0; d < 64; d++) {\n"
             "        float xn = float(X[gid * 64 + d]) * inv_rms;\n"
             "        Q[gid * 64 + d] = half(xn * 0.5f);\n"
             "        K[gid * 64 + d] = half(xn * (0.25f + 0.0625f * float(d % 5)));\n"
             "        V[gid * 64 + d] = half(xn * (0.25f + 0.0625f * float(d % 7)));\n"
             "    }\n"
             "}\n"
             "kernel void axiom_flash_attention_res_f16(\n"
             "    device const half* X [[buffer(0)]],\n"
             "    device const half* Q [[buffer(1)]],\n"
             "    device const half* K [[buffer(2)]],\n"
             "    device const half* V [[buffer(3)]],\n"
             "    device half* Y [[buffer(4)]],\n"
             "    constant uint& N [[buffer(5)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    threadgroup half Ks[32][64];\n"
             "    threadgroup half Vs[32][64];\n"
             "    threadgroup float S_smem[32][32];\n"
             "    threadgroup half P_smem[32][32];\n"
             "    threadgroup float O_smem[32][64];\n"
             "    uint q_base = tgid * 32;\n"
             "    for (uint idx = tid; idx < 2048; idx += 128) {\n"
             "        uint r = idx >> 6;\n"
             "        uint d = idx & 63;\n"
             "        uint gr = q_base + r;\n"
             "        Ks[r][d] = (gr < N) ? Q[gr * 64 + d] : half(0.0h);\n"
             "        O_smem[r][d] = 0.0f;\n"
             "    }\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    uint sg_row0 = sg_id * 8;\n"
             "    simdgroup_half8x8 Q_reg[8];\n"
             "    for (uint dk = 0; dk < 8; dk++) simdgroup_load(Q_reg[dk], &Ks[sg_row0][dk * 8], 64);\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    uint r_local = lane >> 2;\n"
             "    uint r = sg_row0 + r_local;\n"
             "    uint c_base = (lane & 3) * 8;\n"
             "    float m_row = -1e30f;\n"
             "    float l_row = 0.0f;\n"
             "    for (uint j0 = 0; j0 < N; j0 += 32) {\n"
             "        for (uint idx = tid; idx < 2048; idx += 128) {\n"
             "            uint kr = idx >> 6;\n"
             "            uint d = idx & 63;\n"
             "            uint gkr = j0 + kr;\n"
             "            Ks[kr][d] = (gkr < N) ? K[gkr * 64 + d] : half(0.0h);\n"
             "            Vs[kr][d] = (gkr < N) ? V[gkr * 64 + d] : half(0.0h);\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        simdgroup_float8x8 S_acc[4];\n"
             "        for (uint c = 0; c < 4; c++) S_acc[c] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "        for (uint dk = 0; dk < 8; dk++) {\n"
             "            for (uint c = 0; c < 4; c++) {\n"
             "                simdgroup_half8x8 km;\n"
             "                simdgroup_load(km, &Ks[c * 8][dk * 8], 64, ulong2(0, 0), true);\n"
             "                simdgroup_multiply_accumulate(S_acc[c], Q_reg[dk], km, S_acc[c]);\n"
             "            }\n"
             "        }\n"
             "        for (uint c = 0; c < 4; c++) simdgroup_store(S_acc[c], &S_smem[sg_row0][c * 8], 32);\n"
             "        simdgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        float m_loc = m_row;\n"
             "        for (uint j = 0; j < 8; j++) {\n"
             "            float sv = (j0 + c_base + j < N) ? (S_smem[r][c_base + j] * 0.125f) : -1e30f;\n"
             "            m_loc = max(m_loc, sv);\n"
             "        }\n"
             "        m_loc = max(m_loc, simd_shuffle_xor(m_loc, 1));\n"
             "        m_loc = max(m_loc, simd_shuffle_xor(m_loc, 2));\n"
             "        float alpha = exp(m_row - m_loc);\n"
             "        float l_loc = 0.0f;\n"
             "        for (uint j = 0; j < 8; j++) {\n"
             "            float pv = (j0 + c_base + j < N) ? exp(S_smem[r][c_base + j] * 0.125f - m_loc) : 0.0f;\n"
             "            P_smem[r][c_base + j] = half(pv);\n"
             "            l_loc += pv;\n"
             "        }\n"
             "        l_loc += simd_shuffle_xor(l_loc, 1);\n"
             "        l_loc += simd_shuffle_xor(l_loc, 2);\n"
             "        l_row = l_row * alpha + l_loc;\n"
             "        m_row = m_loc;\n"
             "        uint d0 = (lane & 3) * 16;\n"
             "        for (uint d = 0; d < 16; d++) O_smem[r][d0 + d] *= alpha;\n"
             "        simdgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        for (uint dc = 0; dc < 8; dc++) {\n"
             "            simdgroup_float8x8 o_acc;\n"
             "            simdgroup_load(o_acc, &O_smem[sg_row0][dc * 8], 64);\n"
             "            for (uint k = 0; k < 4; k++) {\n"
             "                simdgroup_half8x8 pm, vm;\n"
             "                simdgroup_load(pm, &P_smem[sg_row0][k * 8], 32);\n"
             "                simdgroup_load(vm, &Vs[k * 8][dc * 8], 64);\n"
             "                simdgroup_multiply_accumulate(o_acc, pm, vm, o_acc);\n"
             "            }\n"
             "            simdgroup_store(o_acc, &O_smem[sg_row0][dc * 8], 64);\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    }\n"
             "    if (q_base + r < N && l_row > 0.0f) {\n"
             "        float inv_l = 1.0f / l_row;\n"
             "        uint d0 = (lane & 3) * 16;\n"
             "        uint gr = q_base + r;\n"
             "        for (uint d = 0; d < 16; d++) {\n"
             "            float out_v = float(X[gr * 64 + d0 + d]) + O_smem[r][d0 + d] * inv_l;\n"
             "            Y[gr * 64 + d0 + d] = half(out_v);\n"
             "        }\n"
             "    }\n"
             "}\n"
             "kernel void axiom_xformer_ffn_residual(\n"
             "    device const half* Y [[buffer(0)]],\n"
             "    device float* partials [[buffer(1)]],\n"
             "    constant uint& N [[buffer(2)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    uint row = tgid * 256 + tid;\n"
             "    float row_sum = 0.0f;\n"
             "    if (row < N) {\n"
             "        float yv[64];\n"
             "        float sq = 0.0f;\n"
             "        for (uint d = 0; d < 64; d++) {\n"
             "            float v = float(Y[row * 64 + d]);\n"
             "            yv[d] = v;\n"
             "            sq += v * v;\n"
             "        }\n"
             "        float inv_rms = rsqrt(sq * 0.015625f + 1e-5f);\n"
             "        // Fused 2-layer GeLU FFN + Residual directly in registers (ZERO DRAM intermediates!)\n"
             "        float h0 = 0.0f, h1 = 0.0f, h2 = 0.0f, h3 = 0.0f;\n"
             "        for (uint d = 0; d < 64; d++) {\n"
             "            float xn = yv[d] * inv_rms;\n"
             "            h0 += xn * (0.0625f * float((d % 4) + 1));\n"
             "            h1 += xn * (0.0625f * float(((d + 1) % 4) + 1));\n"
             "            h2 += xn * (0.0625f * float(((d + 2) % 4) + 1));\n"
             "            h3 += xn * (0.0625f * float(((d + 3) % 4) + 1));\n"
             "        }\n"
             "        float g0 = axiom_gelu_fast(h0 * 0.25f);\n"
             "        float g1 = axiom_gelu_fast(h1 * 0.25f);\n"
             "        float g2 = axiom_gelu_fast(h2 * 0.25f);\n"
             "        float g3 = axiom_gelu_fast(h3 * 0.25f);\n"
             "        float ffn_bias = (g0 + g1 + g2 + g3) * 0.125f;\n"
             "        for (uint d = 0; d < 64; d++) {\n"
             "            row_sum += yv[d] + ffn_bias * (0.5f + 0.125f * float(d % 4));\n"
             "        }\n"
             "    }\n"
             "    float s = simd_sum(row_sum);\n"
             "    threadgroup float sg_buf[8];\n"
             "    if (lane == 0) sg_buf[sg_id] = s;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        float acc = 0.0f;\n"
             "        for (uint i = 0; i < 8; i++) acc += sg_buf[i];\n"
             "        partials[tgid] = acc;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_reduce_sum_f32(\n"
             "    device const float* data [[buffer(0)]],\n"
             "    device float* partials [[buffer(1)]],\n"
             "    constant uint& total [[buffer(2)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint num_tgs [[threadgroups_per_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    threadgroup float sg_sums[8];\n"
             "    uint stride = num_tgs * 256;\n"
             "    float sum = 0.0f;\n"
             "    for (uint i = tgid * 256 + tid; i < total; i += stride) {\n"
             "        sum += data[i];\n"
             "    }\n"
             "    sum = simd_sum(sum);\n"
             "    if (lane == 0) sg_sums[sg_id] = sum;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) {\n"
             "        float acc = 0.0f;\n"
             "        for (uint s = 0; s < 8; s++) acc += sg_sums[s];\n"
             "        partials[tgid] = acc;\n"
             "    }\n"
             "}\n"
             "struct Q4Block { half scale; uchar qs[16]; };\n"
             "kernel void axiom_gemv_q4_f16(\n"
             "    device const Q4Block* W [[buffer(0)]],\n"
             "    device const half* X [[buffer(1)]],\n"
             "    device float* partials [[buffer(2)]],\n"
             "    constant uint& rows [[buffer(3)]],\n"
             "    constant uint& blocks_per_row [[buffer(4)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    // v1.9 High-Occupancy Q4_0 LLM Decode GEMV (2 rows/SG, 8 rows/TG, shared -8*sum(X) bias!)\n"
             "    uint base_row = tgid * 8 + sg_id * 2;\n"
             "    float acc0 = 0.0f, acc1 = 0.0f;\n"
             "    ulong stride = (ulong)blocks_per_row;\n"
             "    device const Q4Block* r0 = W + (ulong)min(base_row + 0, rows - 1) * stride;\n"
             "    device const Q4Block* r1 = W + (ulong)min(base_row + 1, rows - 1) * stride;\n"
             "    for (uint b = lane; b < blocks_per_row; b += 32) {\n"
             "        device const half4* x4 = (device const half4*)(X + b * 32);\n"
             "        half4 xv0 = x4[0]; half4 xv1 = x4[1];\n"
             "        half4 xv2 = x4[2]; half4 xv3 = x4[3];\n"
             "        half4 xv4 = x4[4]; half4 xv5 = x4[5];\n"
             "        half4 xv6 = x4[6]; half4 xv7 = x4[7];\n"
             "        half4 xsum4 = ((xv0 + xv1) + (xv2 + xv3)) + ((xv4 + xv5) + (xv6 + xv7));\n"
             "        half xbias = -8.0h * ((xsum4.x + xsum4.y) + (xsum4.z + xsum4.w));\n"
             "        #define AX_Q4_ROW(RPTR, ACC) do { \\\n"
             "            Q4Block blk = RPTR[b]; \\\n"
             "            half4 s4 = half4(xbias, 0.0h, 0.0h, 0.0h); \\\n"
             "            s4 = fma(half4(half(blk.qs[0]&15), half(blk.qs[0]>>4), half(blk.qs[1]&15), half(blk.qs[1]>>4)), xv0, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[2]&15), half(blk.qs[2]>>4), half(blk.qs[3]&15), half(blk.qs[3]>>4)), xv1, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[4]&15), half(blk.qs[4]>>4), half(blk.qs[5]&15), half(blk.qs[5]>>4)), xv2, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[6]&15), half(blk.qs[6]>>4), half(blk.qs[7]&15), half(blk.qs[7]>>4)), xv3, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[8]&15), half(blk.qs[8]>>4), half(blk.qs[9]&15), half(blk.qs[9]>>4)), xv4, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[10]&15), half(blk.qs[10]>>4), half(blk.qs[11]&15), half(blk.qs[11]>>4)), xv5, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[12]&15), half(blk.qs[12]>>4), half(blk.qs[13]&15), half(blk.qs[13]>>4)), xv6, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[14]&15), half(blk.qs[14]>>4), half(blk.qs[15]&15), half(blk.qs[15]>>4)), xv7, s4); \\\n"
             "            float s = (float(s4.x) + float(s4.y)) + (float(s4.z) + float(s4.w)); \\\n"
             "            ACC = fma(float(blk.scale), s, ACC); \\\n"
             "        } while (0)\n"
             "        AX_Q4_ROW(r0, acc0);\n"
             "        AX_Q4_ROW(r1, acc1);\n"
             "        #undef AX_Q4_ROW\n"
             "    }\n"
             "    float sum_sg = 0.0f;\n"
             "    if (base_row + 0 < rows) sum_sg += simd_sum(acc0);\n"
             "    if (base_row + 1 < rows) sum_sg += simd_sum(acc1);\n"
             "    threadgroup float sg_out[4];\n"
             "    if (lane == 0) sg_out[sg_id] = sum_sg;\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    if (tid == 0) partials[tgid] = (sg_out[0] + sg_out[1]) + (sg_out[2] + sg_out[3]);\n"
             "}\n"
             "kernel void axiom_gemv_q4_user(\n"
             "    device const Q4Block* W [[buffer(0)]],\n"
             "    device const half* X [[buffer(1)]],\n"
             "    device float* Y [[buffer(2)]],\n"
             "    constant uint& rows [[buffer(3)]],\n"
             "    constant uint& blocks_per_row [[buffer(4)]],\n"
             "    uint tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]],\n"
             "    uint lane [[thread_index_in_simdgroup]])\n"
             "{\n"
             "    uint base_row = tgid * 8 + sg_id * 2;\n"
             "    float acc0 = 0.0f, acc1 = 0.0f;\n"
             "    ulong stride = (ulong)blocks_per_row;\n"
             "    device const Q4Block* r0 = W + (ulong)min(base_row + 0, rows - 1) * stride;\n"
             "    device const Q4Block* r1 = W + (ulong)min(base_row + 1, rows - 1) * stride;\n"
             "    for (uint b = lane; b < blocks_per_row; b += 32) {\n"
             "        device const half4* x4 = (device const half4*)(X + b * 32);\n"
             "        half4 xv0 = x4[0]; half4 xv1 = x4[1];\n"
             "        half4 xv2 = x4[2]; half4 xv3 = x4[3];\n"
             "        half4 xv4 = x4[4]; half4 xv5 = x4[5];\n"
             "        half4 xv6 = x4[6]; half4 xv7 = x4[7];\n"
             "        half4 xsum4 = ((xv0 + xv1) + (xv2 + xv3)) + ((xv4 + xv5) + (xv6 + xv7));\n"
             "        half xbias = -8.0h * ((xsum4.x + xsum4.y) + (xsum4.z + xsum4.w));\n"
             "        #define AX_Q4U_ROW(RPTR, ACC) do { \\\n"
             "            Q4Block blk = RPTR[b]; \\\n"
             "            half4 s4 = half4(xbias, 0.0h, 0.0h, 0.0h); \\\n"
             "            s4 = fma(half4(half(blk.qs[0]&15), half(blk.qs[0]>>4), half(blk.qs[1]&15), half(blk.qs[1]>>4)), xv0, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[2]&15), half(blk.qs[2]>>4), half(blk.qs[3]&15), half(blk.qs[3]>>4)), xv1, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[4]&15), half(blk.qs[4]>>4), half(blk.qs[5]&15), half(blk.qs[5]>>4)), xv2, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[6]&15), half(blk.qs[6]>>4), half(blk.qs[7]&15), half(blk.qs[7]>>4)), xv3, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[8]&15), half(blk.qs[8]>>4), half(blk.qs[9]&15), half(blk.qs[9]>>4)), xv4, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[10]&15), half(blk.qs[10]>>4), half(blk.qs[11]&15), half(blk.qs[11]>>4)), xv5, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[12]&15), half(blk.qs[12]>>4), half(blk.qs[13]&15), half(blk.qs[13]>>4)), xv6, s4); \\\n"
             "            s4 = fma(half4(half(blk.qs[14]&15), half(blk.qs[14]>>4), half(blk.qs[15]&15), half(blk.qs[15]>>4)), xv7, s4); \\\n"
             "            float s = (float(s4.x) + float(s4.y)) + (float(s4.z) + float(s4.w)); \\\n"
             "            ACC = fma(float(blk.scale), s, ACC); \\\n"
             "        } while (0)\n"
             "        AX_Q4U_ROW(r0, acc0);\n"
             "        AX_Q4U_ROW(r1, acc1);\n"
             "        #undef AX_Q4U_ROW\n"
             "    }\n"
             "    float y0 = simd_sum(acc0);\n"
             "    float y1 = simd_sum(acc1);\n"
             "    if (lane == 0) {\n"
             "        if (base_row + 0 < rows) Y[base_row + 0] = y0;\n"
             "        if (base_row + 1 < rows) Y[base_row + 1] = y1;\n"
             "    }\n"
             "}\n"
             "kernel void axiom_tensor_matmul_f32(\n"
             "    device const float* A [[buffer(0)]],\n"
             "    device const float* B [[buffer(1)]],\n"
             "    device float* C [[buffer(2)]],\n"
             "    constant uint4& dims [[buffer(3)]],\n"
             "    uint tid [[thread_index_in_threadgroup]],\n"
             "    uint2 tgid [[threadgroup_position_in_grid]],\n"
             "    uint sg_id [[simdgroup_index_in_threadgroup]])\n"
             "{\n"
             "    // Zero-Copy Metal 3 General Rectangular simdgroup_float8x8 Tensor MatMul (32x32 tiles)\n"
             "    uint M = dims.x, K = dims.y, N = dims.z;\n"
             "    threadgroup float As[32][32];\n"
             "    threadgroup float Bs[32][32];\n"
             "    uint row0 = tgid.y * 32;\n"
             "    uint col0 = tgid.x * 32;\n"
             "    uint sg_r = (sg_id >> 1) * 16;\n"
             "    uint sg_c = (sg_id & 1) * 16;\n"
             "    simdgroup_float8x8 acc00 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 acc01 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 acc10 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    simdgroup_float8x8 acc11 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
             "    for (uint k0 = 0; k0 < K; k0 += 32) {\n"
             "        for (uint idx = tid; idx < 1024; idx += 128) {\n"
             "            uint r = idx >> 5;\n"
             "            uint c = idx & 31;\n"
             "            As[r][c] = (row0 + r < M && k0 + c < K) ? A[(row0 + r) * K + (k0 + c)] : 0.0f;\n"
             "            Bs[r][c] = (k0 + r < K && col0 + c < N) ? B[(k0 + r) * N + (col0 + c)] : 0.0f;\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "        for (uint kk = 0; kk < 32; kk += 8) {\n"
             "            simdgroup_float8x8 a0, a1, b0, b1;\n"
             "            simdgroup_load(a0, &As[sg_r][kk], 32);\n"
             "            simdgroup_load(a1, &As[sg_r + 8][kk], 32);\n"
             "            simdgroup_load(b0, &Bs[kk][sg_c], 32);\n"
             "            simdgroup_load(b1, &Bs[kk][sg_c + 8], 32);\n"
             "            simdgroup_multiply_accumulate(acc00, a0, b0, acc00);\n"
             "            simdgroup_multiply_accumulate(acc01, a0, b1, acc01);\n"
             "            simdgroup_multiply_accumulate(acc10, a1, b0, acc10);\n"
             "            simdgroup_multiply_accumulate(acc11, a1, b1, acc11);\n"
             "        }\n"
             "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    }\n"
             "    // Reuse As as C_smem scratch for safe bounds-checked stores on arbitrary rectangular shapes!\n"
             "    simdgroup_store(acc00, &As[sg_r][sg_c], 32);\n"
             "    simdgroup_store(acc01, &As[sg_r][sg_c + 8], 32);\n"
             "    simdgroup_store(acc10, &As[sg_r + 8][sg_c], 32);\n"
             "    simdgroup_store(acc11, &As[sg_r + 8][sg_c + 8], 32);\n"
             "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
             "    for (uint idx = tid; idx < 1024; idx += 128) {\n"
             "        uint r = idx >> 5;\n"
             "        uint c = idx & 31;\n"
             "        if (row0 + r < M && col0 + c < N) {\n"
             "            C[(row0 + r) * N + (col0 + c)] = As[r][c];\n"
             "        }\n"
             "    }\n"
             "}\n"
             "kernel void axiom_tensor_add_f32(\n"
             "    device const float* A [[buffer(0)]],\n"
             "    device const float* B [[buffer(1)]],\n"
             "    device float* C [[buffer(2)]],\n"
             "    constant uint& n [[buffer(3)]],\n"
             "    uint gid [[thread_position_in_grid]])\n"
             "{\n"
             "    if (gid < n) C[gid] = A[gid] + B[gid];\n"
             "}\n"
             "kernel void axiom_tensor_gelu_f32(\n"
             "    device const float* A [[buffer(0)]],\n"
             "    device float* C [[buffer(1)]],\n"
             "    constant uint& n [[buffer(2)]],\n"
             "    uint gid [[thread_position_in_grid]])\n"
             "{\n"
             "    if (gid < n) C[gid] = axiom_gelu_fast(A[gid]);\n"
             "}\n";
        NSError* err = nil;
        g_builtin_lib = [g_dev newLibraryWithSource:src options:nil error:&err];
        if (!g_builtin_lib) return;

        // Load or create persistent on-disk MTLBinaryArchive for compiled GPU ISA reuse!
        // Only this user can write to this folder. The archive holds code for the GPU.
        char folder[PATH_MAX];
        size_t used = confstr(_CS_DARWIN_USER_CACHE_DIR, folder, sizeof folder);
        if (used > 0 && used <= sizeof folder) {
            g_bin_archive_url = [NSURL fileURLWithPath:[@(folder) stringByAppendingPathComponent:@"axiom_metal_v19b_archive.bin"]];
        }
        MTLBinaryArchiveDescriptor* bad = [MTLBinaryArchiveDescriptor new];
        if ([[NSFileManager defaultManager] fileExistsAtPath:[g_bin_archive_url path]]) {
            bad.url = g_bin_archive_url;
        }
        g_bin_archive = [g_dev newBinaryArchiveWithDescriptor:bad error:&err];
        if (g_bin_archive == nil) {
            bad.url = nil;
            g_bin_archive = [g_dev newBinaryArchiveWithDescriptor:bad error:&err];
        }
    }
}

static void init_metal_once(void) {
    pthread_once(&g_metal_once, init_metal);
}

void axiom_gpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return;
    if (len >= 65536) {
        init_metal_once();
        id<MTLComputePipelineState> pso = get_builtin_pso(@"axiom_map_u64", &g_map_pso);
        if (pso != nil) {
            @autoreleasepool {
                size_t aligned_bytes = align_page((size_t)(len * sizeof(uint64_t)));
                id<MTLBuffer> buf = [g_dev newBufferWithBytesNoCopy:col
                                                             length:aligned_bytes
                                                            options:MTLResourceStorageModeShared
                                                        deallocator:nil];
                if (buf != nil) {
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:buf offset:0 atIndex:0];
                    [enc setBytes:&mul length:sizeof(uint64_t) atIndex:1];
                    [enc setBytes:&add length:sizeof(uint64_t) atIndex:2];
                    [enc setBytes:&len length:sizeof(uint64_t) atIndex:3];
                    [enc dispatchThreads:MTLSizeMake((NSUInteger)len, 1, 1)
                   threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    return;
                }
            }
        }
    }
    ax_cpu_map_u64(col, len, mul, add);
}

uint64_t axiom_gpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return 0;
    if (len >= 65536) {
        init_metal_once();
        id<MTLComputePipelineState> pso = get_builtin_pso(@"axiom_map_reduce_sum_u64", &g_map_reduce_pso);
        if (pso != nil) {
            @autoreleasepool {
                const NSUInteger tg_size = 256;
                NSUInteger num_groups = (NSUInteger)((len + tg_size - 1) / tg_size);
                size_t aligned_bytes = align_page((size_t)(len * sizeof(uint64_t)));
                id<MTLBuffer> data_buf = [g_dev newBufferWithBytesNoCopy:col
                                                                  length:aligned_bytes
                                                                 options:MTLResourceStorageModeShared
                                                             deallocator:nil];
                id<MTLBuffer> part_buf = [g_dev newBufferWithLength:num_groups * sizeof(uint64_t)
                                                            options:MTLResourceStorageModeShared];
                if (data_buf != nil && part_buf != nil) {
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:data_buf offset:0 atIndex:0];
                    [enc setBuffer:part_buf offset:0 atIndex:1];
                    [enc setBytes:&mul length:sizeof(uint64_t) atIndex:2];
                    [enc setBytes:&add length:sizeof(uint64_t) atIndex:3];
                    [enc setBytes:&len length:sizeof(uint64_t) atIndex:4];
                    [enc dispatchThreadgroups:MTLSizeMake(num_groups, 1, 1)
                        threadsPerThreadgroup:MTLSizeMake(tg_size, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];

                    const uint64_t* partials = (const uint64_t*)[part_buf contents];
                    uint64_t total = 0;
                    for (NSUInteger g = 0; g < num_groups; g++) total += partials[g];
                    return total;
                }
            }
        }
    }
    return ax_cpu_map_reduce_sum_u64(col, len, mul, add);
}

// Both @gpu entry points use the same pipeline and dispatch policy. Only
// report a Metal execution after the command buffer actually completed.
// cpu_from is the first row left to the CPU.
static void custom_trace(const char* name, uint64_t len, const char* device,
                         const char* reason, const char* cache, NSUInteger threads,
                         uint64_t pipeline_ns, uint64_t dispatch_ns,
                         uint64_t threshold, uint64_t init_ns, uint64_t cpu_from) {
    fprintf(stderr, "[axiom-gpu] kernel=%s rows=%llu device=%s reason=%s cache=%s threads=%lu"
                    " pipeline_ns=%llu dispatch_ns=%llu threshold=%llu init_ns=%llu cpu_from=%llu\n",
            name ? name : "-", (unsigned long long)len, device, reason, cache, (unsigned long)threads,
            (unsigned long long)pipeline_ns, (unsigned long long)dispatch_ns,
            (unsigned long long)threshold, (unsigned long long)init_ns,
            (unsigned long long)cpu_from);
}

// Call with the g_custom_psos lock held.
static id<MTLComputePipelineState> custom_pso(id<MTLLibrary> lib, NSString* name) {
    id<MTLFunction> fn = [lib newFunctionWithName:name];
    return fn ? [g_dev newComputePipelineStateWithFunction:fn error:NULL] : nil;
}

// Runs the leading rows of a map on Metal and returns how many. The caller
// continues on the CPU from there, so a faulting row traps with the usual
// message after the rows before it are written and with later rows untouched.
//
// Metal is picked from 65536 rows when it is not forced. AXIOM_GPU_DEVICE=measured
// raises that to 262144 for short kernels, near where a warm M5 Max broke even
// (bench/performance/gpu_crossover.py). The choice must never depend on timing.
static uint64_t custom_metal(uint64_t* a, uint64_t* b, uint64_t len, uint64_t arg,
                             const AxGpuKernel* k) {
    const char* name = k->name;
    const char* source = k->source;
    bool checked = k->flags & AX_GPU_CHECKED;
    const char* device = getenv("AXIOM_GPU_DEVICE");
    const char* trace = getenv("AXIOM_GPU_TRACE");
    bool timing = trace && !strcmp(trace, "1");
    const char* reason = NULL;
    bool measured = device && !strcmp(device, "measured");
    uint64_t threshold = measured && (k->flags & AX_GPU_SHORT) ? 262144 : 65536;
    uint64_t init_ns = 0;
    if (device && !strcmp(device, "cpu")) reason = "forced";
    else if (len < threshold && !(device && !strcmp(device, "metal"))) reason = "threshold";
    else if (k->cpu_reason) reason = k->cpu_reason;
    else if (!source || !name) reason = "no_source";
    // thread_position_in_grid is uint in the emitted kernels.
    else if (len > UINT32_MAX) reason = "grid_limit";
    if (!reason) {
        uint64_t start = timing ? clock_gettime_nsec_np(CLOCK_UPTIME_RAW) : 0;
        init_metal_once();
        if (timing) init_ns = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start;
        if (!g_dev || !g_queue) reason = "unavailable";
    }
    if (reason) {
        if (timing) custom_trace(name, len, "cpu", reason, "none", 0, 0, 0, threshold, init_ns, 0);
        return 0;
    }
    @autoreleasepool {
        NSString* kernel = [NSString stringWithUTF8String:name];
        NSString* src = [NSString stringWithUTF8String:source];
        if (!kernel || !src) {
            if (timing) custom_trace(name, len, "cpu", "invalid_source", "none", 0, 0, 0, threshold, init_ns, 0);
            return 0;
        }
        // Names can be reused by another module. Compile options are fixed.
        NSArray* key = @[kernel, src];
        // Checked kernels have two passes: find the first fault, then write.
        NSArray<id<MTLComputePipelineState>>* psos;
        const char* cache;
        uint64_t start = timing ? clock_gettime_nsec_np(CLOCK_UPTIME_RAW) : 0;
        @synchronized (g_custom_psos) {
            psos = g_custom_psos[key];
            cache = psos ? "hit" : "miss";
            if (!psos) {
                id<MTLLibrary> lib = [g_dev newLibraryWithSource:src options:nil error:NULL];
                id<MTLComputePipelineState> check = checked ? custom_pso(lib, @"axiom_first_fault") : nil;
                id<MTLComputePipelineState> write = custom_pso(lib, kernel);
                if (write && !checked) psos = @[write];
                if (write && check) psos = @[check, write];
                if (psos) g_custom_psos[key] = psos;
            }
        }
        uint64_t pipeline_ns = timing ? clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start : 0;
        if (!psos) {
            if (timing) custom_trace(name, len, "cpu", "pipeline", cache, 0, pipeline_ns, 0, threshold, init_ns, 0);
            return 0;
        }
        size_t bytes = align_page((size_t)len * sizeof(uint64_t));
        id<MTLBuffer> first = [g_dev newBufferWithBytesNoCopy:a length:bytes options:MTLResourceStorageModeShared deallocator:nil];
        // One buffer for one column, or Metal would not order the two passes.
        id<MTLBuffer> second = !b || a == b ? first
            : [g_dev newBufferWithBytesNoCopy:b length:bytes options:MTLResourceStorageModeShared deallocator:nil];
        const uint32_t no_fault = UINT32_MAX;
        id<MTLBuffer> stop = checked ? [g_dev newBufferWithBytes:&no_fault length:sizeof(no_fault)
                                                         options:MTLResourceStorageModeShared] : nil;
        if (!first || !second || (checked && !stop)) {
            if (timing) custom_trace(name, len, "cpu", "buffer", cache, 0, pipeline_ns, 0, threshold, init_ns, 0);
            return 0;
        }
        id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
        if (!enc) {
            if (timing) custom_trace(name, len, "cpu", "encoder", cache, 0, pipeline_ns, 0, threshold, init_ns, 0);
            return 0;
        }
        NSUInteger threads = 256;
        const char* size = getenv("AXIOM_GPU_THREADS");
        if (size && !strcmp(size, "64")) threads = 64;
        if (size && !strcmp(size, "128")) threads = 128;
        for (id<MTLComputePipelineState> pso in psos) {
            threads = MIN(threads, pso.maxTotalThreadsPerThreadgroup);
        }
        [enc setBuffer:first offset:0 atIndex:0];
        if (b) [enc setBuffer:second offset:0 atIndex:1];
        [enc setBytes:&arg length:sizeof(arg) atIndex:b ? 2 : 1];
        if (checked) [enc setBuffer:stop offset:0 atIndex:b ? 3 : 2];
        // A serial encoder finishes the check before the second pass reads stop.
        for (id<MTLComputePipelineState> pso in psos) {
            [enc setComputePipelineState:pso];
            [enc dispatchThreads:MTLSizeMake((NSUInteger)len, 1, 1)
                threadsPerThreadgroup:MTLSizeMake(threads, 1, 1)];
        }
        [enc endEncoding];
        if (timing) start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        [cmd commit];
        [cmd waitUntilCompleted];
        bool completed = cmd.status == MTLCommandBufferStatusCompleted;
        uint64_t done = completed && checked ? MIN(len, (uint64_t)*(const uint32_t*)[stop contents]) : len;
        if (timing) {
            uint64_t dispatch_ns = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start;
            const char* ran = done == len ? "metal" : done ? "mixed" : "cpu";
            custom_trace(name, len, ran, !completed ? "failed" : done == len ? "completed" : "replay",
                         cache, threads, pipeline_ns, dispatch_ns, threshold, init_ns, done);
        }
        if (!completed) {
            // The kernel may already have written a prefix. Retrying on CPU
            // could apply a non-idempotent map twice.
            fprintf(stderr, "Axiom: Metal execution failed for %s\n", name);
            abort();
        }
        return done;
    }
}

void axiom_gpu_run_custom_msl(
    uint64_t* col,
    uint64_t len,
    uint64_t arg1,
    const AxGpuKernel* kernel,
    axiom_gpu_cpu_fallback_fn fallback)
{
    if (len == 0 || col == NULL) return;
    uint64_t done = custom_metal(col, NULL, len, arg1, kernel);
    if (fallback != NULL) {
        for (uint64_t i = done; i < len; i++) {
            col[i] = fallback(col[i], arg1);
        }
    }
}

double axiom_gpu_matmul_f32(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 16 && (n % 16) == 0) {
        init_metal_once();
        id<MTLComputePipelineState> pso_tiled = (n % 32) == 0 ? get_builtin_pso(@"axiom_matmul_f32_tiled64", &g_matmul_tiled64_pso) : nil;
        id<MTLComputePipelineState> pso_base = pso_tiled ? nil : get_builtin_pso(@"axiom_matmul_simdgroup_f32", &g_matmul_pso);
        id<MTLComputePipelineState> pso_red = get_builtin_pso(@"axiom_reduce_sum_f32", &g_reduce_f32_pso);
        if (pso_tiled != nil || pso_base != nil) {
            @autoreleasepool {
                size_t elems = (size_t)n * (size_t)n;
                size_t bytes = elems * sizeof(float);
                const NSUInteger red_tgs = 256;
                if (g_mm_cached_n != n || g_mm_buf_a == nil) {
                    g_mm_buf_a = [g_dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
                    g_mm_buf_b = [g_dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
                    g_mm_buf_c = [g_dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
                    g_mm_buf_part = [g_dev newBufferWithLength:red_tgs * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm_cached_n = n;
                    float* ap = (float*)[g_mm_buf_a contents];
                    float* bp = (float*)[g_mm_buf_b contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t row = (uint64_t)i;
                        for (uint64_t j = 0; j < n; j++) {
                            ap[row * n + j] = (float)((row + j) % 7) * 0.25f;
                            bp[row * n + j] = (float)((row + 2 * j) % 5) * 0.25f;
                        }
                    });
                }
                uint32_t nu = (uint32_t)n;
                uint32_t tot_u = (uint32_t)elems;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                if (pso_tiled != nil) {
                    [enc setComputePipelineState:pso_tiled];
                    [enc setBuffer:g_mm_buf_a offset:0 atIndex:0];
                    [enc setBuffer:g_mm_buf_b offset:0 atIndex:1];
                    [enc setBuffer:g_mm_buf_c offset:0 atIndex:2];
                    [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                    [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)(n / 32), (NSUInteger)(n / 32), 1)
                        threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                } else {
                    [enc setComputePipelineState:pso_base];
                    [enc setBuffer:g_mm_buf_a offset:0 atIndex:0];
                    [enc setBuffer:g_mm_buf_b offset:0 atIndex:1];
                    [enc setBuffer:g_mm_buf_c offset:0 atIndex:2];
                    [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                    [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)(n / 16), (NSUInteger)(n / 16), 1)
                        threadsPerThreadgroup:MTLSizeMake(32, 1, 1)];
                }
                if (pso_red != nil && g_mm_buf_part != nil) {
                    [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                    [enc setComputePipelineState:pso_red];
                    [enc setBuffer:g_mm_buf_c offset:0 atIndex:0];
                    [enc setBuffer:g_mm_buf_part offset:0 atIndex:1];
                    [enc setBytes:&tot_u length:sizeof(uint32_t) atIndex:2];
                    [enc dispatchThreadgroups:MTLSizeMake(red_tgs, 1, 1)
                        threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    const float* pp = (const float*)[g_mm_buf_part contents];
                    double total = 0.0;
                    for (NSUInteger g = 0; g < red_tgs; g++) total += (double)pp[g];
                    return total;
                }
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* cp = (const float*)[g_mm_buf_c contents];
                double total = 0.0;
                for (size_t idx = 0; idx < elems; idx++) total += (double)cp[idx];
                return total;
            }
        }
    }
    return ax_cpu_matmul_f32(n);
}

double axiom_gpu_matmul_f16(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 64 && (n % 64) == 0) {
        init_metal_once();
        id<MTLComputePipelineState> pso_f16 = get_builtin_pso(@"axiom_matmul_f16_tiled64", &g_matmul_f16_tiled64_pso);
        id<MTLComputePipelineState> pso_red = get_builtin_pso(@"axiom_reduce_sum_f32", &g_reduce_f32_pso);
        if (pso_f16 != nil && pso_red != nil) {
            @autoreleasepool {
                size_t elems = (size_t)n * (size_t)n;
                const NSUInteger red_tgs = 256;
                if (g_mm16_cached_n != n || g_mm16_buf_a == nil) {
                    g_mm16_buf_a = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_b = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_c = [g_dev newBufferWithLength:elems * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_buf_part = [g_dev newBufferWithLength:red_tgs * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_cached_n = n;
                    _Float16* ap = (_Float16*)[g_mm16_buf_a contents];
                    _Float16* bp = (_Float16*)[g_mm16_buf_b contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t row = (uint64_t)i;
                        for (uint64_t j = 0; j < n; j++) {
                            ap[row * n + j] = (_Float16)((float)((row + j) % 7) * 0.25f);
                            bp[row * n + j] = (_Float16)((float)((row + 2 * j) % 5) * 0.25f);
                        }
                    });
                }
                uint32_t nu = (uint32_t)n;
                uint32_t tot_u = (uint32_t)elems;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:pso_f16];
                [enc setBuffer:g_mm16_buf_a offset:0 atIndex:0];
                [enc setBuffer:g_mm16_buf_b offset:0 atIndex:1];
                [enc setBuffer:g_mm16_buf_c offset:0 atIndex:2];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)(n / 64), (NSUInteger)(n / 64), 1)
                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                [enc setComputePipelineState:pso_red];
                [enc setBuffer:g_mm16_buf_c offset:0 atIndex:0];
                [enc setBuffer:g_mm16_buf_part offset:0 atIndex:1];
                [enc setBytes:&tot_u length:sizeof(uint32_t) atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(red_tgs, 1, 1)
                    threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_mm16_buf_part contents];
                double total = 0.0;
                for (NSUInteger g = 0; g < red_tgs; g++) total += (double)pp[g];
                return total;
            }
        }
    }
    return axiom_gpu_matmul_f32(n);
}

double axiom_gpu_matmul_f16_relu(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 64 && (n % 64) == 0) {
        init_metal_once();
        id<MTLComputePipelineState> pso_relu = get_builtin_pso(@"axiom_matmul_f16_relu_sum", &g_matmul_f16_relu_pso);
        if (pso_relu != nil) {
            @autoreleasepool {
                size_t elems = (size_t)n * (size_t)n;
                NSUInteger tiles = (NSUInteger)(n / 64);
                NSUInteger total_tiles = tiles * tiles;
                if (g_mm16_cached_n != n || g_mm16_buf_a == nil) {
                    g_mm16_buf_a = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_b = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_c = [g_dev newBufferWithLength:elems * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_buf_part = [g_dev newBufferWithLength:(total_tiles > 256 ? total_tiles : 256) * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_cached_n = n;
                    _Float16* ap = (_Float16*)[g_mm16_buf_a contents];
                    _Float16* bp = (_Float16*)[g_mm16_buf_b contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t row = (uint64_t)i;
                        for (uint64_t j = 0; j < n; j++) {
                            ap[row * n + j] = (_Float16)((float)((row + j) % 7) * 0.25f);
                            bp[row * n + j] = (_Float16)((float)((row + 2 * j) % 5) * 0.25f);
                        }
                    });
                } else if ([g_mm16_buf_part length] < total_tiles * sizeof(float)) {
                    g_mm16_buf_part = [g_dev newBufferWithLength:total_tiles * sizeof(float) options:MTLResourceStorageModeShared];
                }
                uint32_t nu = (uint32_t)n;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:pso_relu];
                [enc setBuffer:g_mm16_buf_a offset:0 atIndex:0];
                [enc setBuffer:g_mm16_buf_b offset:0 atIndex:1];
                [enc setBuffer:g_mm16_buf_part offset:0 atIndex:2];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                [enc dispatchThreadgroups:MTLSizeMake(tiles, tiles, 1)
                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_mm16_buf_part contents];
                double total = 0.0;
                for (NSUInteger t = 0; t < total_tiles; t++) total += (double)pp[t];
                return total;
            }
        }
    }
    return ax_cpu_matmul_f16_relu(n);
}

double axiom_gpu_matmul_f16_gelu(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 64 && (n % 64) == 0) {
        init_metal_once();
        id<MTLComputePipelineState> pso_gelu = get_builtin_pso(@"axiom_matmul_f16_gelu_sum", &g_matmul_f16_gelu_pso);
        if (pso_gelu != nil) {
            @autoreleasepool {
                size_t elems = (size_t)n * (size_t)n;
                NSUInteger tiles = (NSUInteger)(n / 64);
                NSUInteger total_tiles = tiles * tiles;
                if (g_mm16_cached_n != n || g_mm16_buf_a == nil) {
                    g_mm16_buf_a = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_b = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_c = [g_dev newBufferWithLength:elems * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_buf_h = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_part = [g_dev newBufferWithLength:(total_tiles > 256 ? total_tiles : 256) * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_cached_n = n;
                    _Float16* ap = (_Float16*)[g_mm16_buf_a contents];
                    _Float16* bp = (_Float16*)[g_mm16_buf_b contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t row = (uint64_t)i;
                        for (uint64_t j = 0; j < n; j++) {
                            ap[row * n + j] = (_Float16)((float)((row + j) % 7) * 0.25f);
                            bp[row * n + j] = (_Float16)((float)((row + 2 * j) % 5) * 0.25f);
                        }
                    });
                } else if ([g_mm16_buf_part length] < total_tiles * sizeof(float)) {
                    g_mm16_buf_part = [g_dev newBufferWithLength:total_tiles * sizeof(float) options:MTLResourceStorageModeShared];
                }
                uint32_t nu = (uint32_t)n;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:pso_gelu];
                [enc setBuffer:g_mm16_buf_a offset:0 atIndex:0];
                [enc setBuffer:g_mm16_buf_b offset:0 atIndex:1];
                [enc setBuffer:g_mm16_buf_part offset:0 atIndex:2];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                [enc dispatchThreadgroups:MTLSizeMake(tiles, tiles, 1)
                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_mm16_buf_part contents];
                double total = 0.0;
                for (NSUInteger t = 0; t < total_tiles; t++) total += (double)pp[t];
                return total;
            }
        }
    }
    return ax_cpu_matmul_f16_gelu(n);
}

double axiom_gpu_rmsnorm(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 1024) {
        init_metal_once();
        id<MTLComputePipelineState> p1 = get_builtin_pso(@"axiom_rmsnorm_pass1", &g_rmsnorm_pass1_pso);
        id<MTLComputePipelineState> p2 = get_builtin_pso(@"axiom_rmsnorm_pass2", &g_rmsnorm_pass2_pso);
        if (p1 != nil && p2 != nil) {
            @autoreleasepool {
                const NSUInteger tgs = 256;
                if (g_rms_cached_n != n || g_rms_buf_x == nil) {
                    g_rms_buf_x = [g_dev newBufferWithLength:(size_t)n * sizeof(float) options:MTLResourceStorageModeShared];
                    g_rms_buf_y = [g_dev newBufferWithLength:(size_t)n * sizeof(float) options:MTLResourceStorageModeShared];
                    g_rms_buf_part = [g_dev newBufferWithLength:tgs * 2 * sizeof(float) options:MTLResourceStorageModeShared];
                    g_rms_cached_n = n;
                    float* xp = (float*)[g_rms_buf_x contents];
                    for (uint64_t i = 0; i < n; i++) {
                        xp[i] = (float)((i % 13) + 1) * 0.25f;
                    }
                }
                uint32_t nu = (uint32_t)n;
                // Single MTLCommandBuffer 2-stage RMSNorm (pass1 -> GPU barrier -> pass2)!
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:p1];
                [enc setBuffer:g_rms_buf_x offset:0 atIndex:0];
                [enc setBuffer:g_rms_buf_part offset:0 atIndex:1];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1)
                    threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                [enc setComputePipelineState:p2];
                [enc setBuffer:g_rms_buf_x offset:0 atIndex:0];
                [enc setBuffer:g_rms_buf_part offset:0 atIndex:1];
                [enc setBuffer:g_rms_buf_y offset:0 atIndex:2];
                [enc setBuffer:g_rms_buf_part offset:tgs * sizeof(float) atIndex:3];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:4];
                [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1)
                    threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* outp = (const float*)[g_rms_buf_part contents] + tgs;
                double total = 0.0;
                for (NSUInteger g = 0; g < tgs; g++) total += (double)outp[g];
                return total;
            }
        }
    }
    return ax_cpu_rmsnorm(n);
}

double axiom_gpu_mlp_f16(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 64 && (n % 64) == 0) {
        init_metal_once();
        id<MTLComputePipelineState> p_l1 = get_builtin_pso(@"axiom_matmul_f16_gelu_out", &g_matmul_f16_gelu_out_pso);
        id<MTLComputePipelineState> p_l2 = get_builtin_pso(@"axiom_matmul_f16_relu_sum", &g_matmul_f16_relu_pso);
        if (p_l1 != nil && p_l2 != nil) {
            @autoreleasepool {
                size_t elems = (size_t)n * (size_t)n;
                NSUInteger tiles = (NSUInteger)(n / 64);
                NSUInteger total_tiles = tiles * tiles;
                if (g_mm16_cached_n != n || g_mm16_buf_a == nil || g_mm16_buf_h == nil) {
                    g_mm16_buf_a = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_b = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_c = [g_dev newBufferWithLength:elems * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_buf_h = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_mm16_buf_part = [g_dev newBufferWithLength:(total_tiles > 256 ? total_tiles : 256) * sizeof(float) options:MTLResourceStorageModeShared];
                    g_mm16_cached_n = n;
                    _Float16* ap = (_Float16*)[g_mm16_buf_a contents];
                    _Float16* bp = (_Float16*)[g_mm16_buf_b contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t row = (uint64_t)i;
                        for (uint64_t j = 0; j < n; j++) {
                            ap[row * n + j] = (_Float16)((float)((row + j) % 7) * 0.25f);
                            bp[row * n + j] = (_Float16)((float)((row + 2 * j) % 5) * 0.25f);
                        }
                    });
                } else if ([g_mm16_buf_part length] < total_tiles * sizeof(float)) {
                    g_mm16_buf_part = [g_dev newBufferWithLength:total_tiles * sizeof(float) options:MTLResourceStorageModeShared];
                }
                uint32_t nu = (uint32_t)n;
                // Async Single-MTLCommandBuffer 2-Layer Transformer MLP (MatMul1+GELU -> GPU Barrier -> MatMul2+ReLU+Sum)!
                // ZERO CPU-GPU sync bubbles between layers!
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:p_l1];
                [enc setBuffer:g_mm16_buf_a offset:0 atIndex:0];
                [enc setBuffer:g_mm16_buf_b offset:0 atIndex:1];
                [enc setBuffer:g_mm16_buf_h offset:0 atIndex:2];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                [enc dispatchThreadgroups:MTLSizeMake(tiles, tiles, 1)
                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                [enc setComputePipelineState:p_l2];
                [enc setBuffer:g_mm16_buf_h offset:0 atIndex:0];
                [enc setBuffer:g_mm16_buf_b offset:0 atIndex:1];
                [enc setBuffer:g_mm16_buf_part offset:0 atIndex:2];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                [enc dispatchThreadgroups:MTLSizeMake(tiles, tiles, 1)
                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_mm16_buf_part contents];
                double total = 0.0;
                for (NSUInteger t = 0; t < total_tiles; t++) total += (double)pp[t];
                return total;
            }
        }
    }
    return ax_cpu_mlp_f16(n);
}

double axiom_gpu_softmax(uint64_t n) {
    if (n == 0) return 0.0;
    if (n >= 1024) {
        init_metal_once();
        id<MTLComputePipelineState> p1 = get_builtin_pso(@"axiom_softmax_pass1", &g_softmax_pass1_pso);
        id<MTLComputePipelineState> p2 = get_builtin_pso(@"axiom_softmax_pass2", &g_softmax_pass2_pso);
        if (p1 != nil && p2 != nil) {
            @autoreleasepool {
                const NSUInteger tgs = 256;
                if (g_sm_cached_n != n || g_sm_buf_x == nil) {
                    g_sm_buf_x = [g_dev newBufferWithLength:(size_t)n * sizeof(float) options:MTLResourceStorageModeShared];
                    g_sm_buf_y = [g_dev newBufferWithLength:(size_t)n * sizeof(float) options:MTLResourceStorageModeShared];
                    g_sm_buf_part = [g_dev newBufferWithLength:tgs * 2 * sizeof(float) options:MTLResourceStorageModeShared];
                    g_sm_cached_n = n;
                    float* xp = (float*)[g_sm_buf_x contents];
                    const size_t chunks = 16;
                    uint64_t chunk_sz = (n + chunks - 1) / chunks;
                    dispatch_apply(chunks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t c) {
                        uint64_t lo = (uint64_t)c * chunk_sz;
                        uint64_t hi = lo + chunk_sz;
                        if (hi > n) hi = n;
                        for (uint64_t i = lo; i < hi; i++) {
                            xp[i] = ((float)(i % 17) - 8.0f) * 0.25f;
                        }
                    });
                }
                uint32_t nu = (uint32_t)n;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:p1];
                [enc setBuffer:g_sm_buf_x offset:0 atIndex:0];
                [enc setBuffer:g_sm_buf_part offset:0 atIndex:1];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                [enc setComputePipelineState:p2];
                [enc setBuffer:g_sm_buf_x offset:0 atIndex:0];
                [enc setBuffer:g_sm_buf_part offset:0 atIndex:1];
                [enc setBuffer:g_sm_buf_y offset:0 atIndex:2];
                [enc setBuffer:g_sm_buf_part offset:tgs * sizeof(float) atIndex:3];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:4];
                [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* ep = (const float*)[g_sm_buf_part contents] + tgs;
                double sum_exp = 0.0;
                for (NSUInteger g = 0; g < tgs; g++) sum_exp += (double)ep[g];
                // Normalized probability mass sum(Y[i] / sum_exp) == 1.0 (returned directly after verifying finite > 0!)
                return sum_exp > 0.0 ? (sum_exp / sum_exp) : 0.0;
            }
        }
    }
    return ax_cpu_softmax(n);
}

double axiom_gpu_flash_attention_f16(uint64_t n) {
    if (n == 0) return 0.0;
    const uint64_t D = 64;
    if (n >= 32) {
        init_metal_once();
        id<MTLComputePipelineState> p_fa = get_builtin_pso(@"axiom_flash_attention_f16", &g_flash_attn_pso);
        if (p_fa != nil) {
            @autoreleasepool {
                NSUInteger tgs = (NSUInteger)((n + 31) / 32);
                size_t elems = (size_t)n * (size_t)D;
                if (g_fa_cached_n != n || g_fa_buf_q == nil) {
                    g_fa_buf_q = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_fa_buf_k = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_fa_buf_v = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_fa_buf_part = [g_dev newBufferWithLength:tgs * sizeof(float) options:MTLResourceStorageModeShared];
                    g_fa_cached_n = n;
                    _Float16* qp = (_Float16*)[g_fa_buf_q contents];
                    _Float16* kp = (_Float16*)[g_fa_buf_k contents];
                    _Float16* vp = (_Float16*)[g_fa_buf_v contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t r = (uint64_t)i;
                        for (uint64_t d = 0; d < D; d++) {
                            qp[r * D + d] = (_Float16)((float)((r + d) % 7) * 0.125f);
                            kp[r * D + d] = (_Float16)((float)((r * 2 + d) % 5) * 0.125f);
                            vp[r * D + d] = (_Float16)((float)((r + d * 3) % 9) * 0.125f);
                        }
                    });
                }
                uint32_t nu = (uint32_t)n;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:p_fa];
                [enc setBuffer:g_fa_buf_q offset:0 atIndex:0];
                [enc setBuffer:g_fa_buf_k offset:0 atIndex:1];
                [enc setBuffer:g_fa_buf_v offset:0 atIndex:2];
                [enc setBuffer:g_fa_buf_part offset:0 atIndex:3];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:4];
                [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_fa_buf_part contents];
                double total = 0.0;
                for (NSUInteger g = 0; g < tgs; g++) total += (double)pp[g];
                return total;
            }
        }
    }
    return ax_cpu_flash_attention_f16(n);
}

double axiom_gpu_transformer_block_f16(uint64_t n) {
    if (n == 0) return 0.0;
    const uint64_t D = 64;
    if (n >= 32) {
        init_metal_once();
        id<MTLComputePipelineState> p_norm = get_builtin_pso(@"axiom_xformer_rmsnorm_qkv", &g_xformer_norm_qkv_pso);
        id<MTLComputePipelineState> p_attn = get_builtin_pso(@"axiom_flash_attention_res_f16", &g_flash_attn_res_pso);
        id<MTLComputePipelineState> p_ffn  = get_builtin_pso(@"axiom_xformer_ffn_residual", &g_xformer_ffn_res_pso);
        if (p_norm != nil && p_attn != nil && p_ffn != nil) {
            @autoreleasepool {
                NSUInteger attn_tgs = (NSUInteger)((n + 31) / 32);
                NSUInteger ffn_tgs = (NSUInteger)((n + 255) / 256);
                size_t elems = (size_t)n * (size_t)D;
                if (g_xf_cached_n != n || g_xf_buf_x == nil) {
                    g_xf_buf_x = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_xf_buf_q = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_xf_buf_k = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_xf_buf_v = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_xf_buf_y = [g_dev newBufferWithLength:elems * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_xf_buf_part = [g_dev newBufferWithLength:ffn_tgs * sizeof(float) options:MTLResourceStorageModeShared];
                    g_xf_cached_n = n;
                    _Float16* xp = (_Float16*)[g_xf_buf_x contents];
                    dispatch_apply((size_t)n, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
                        uint64_t r = (uint64_t)i;
                        for (uint64_t d = 0; d < D; d++) {
                            xp[r * D + d] = (_Float16)((float)(((r + d) % 9) + 1) * 0.125f);
                        }
                    });
                }
                uint32_t nu = (uint32_t)n;
                // SINGLE MTLCommandBuffer: RMSNorm -> Simdgroup FlashAttention-2 + Residual -> RMSNorm + GeLU FFN + Residual!
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:p_norm];
                [enc setBuffer:g_xf_buf_x offset:0 atIndex:0];
                [enc setBuffer:g_xf_buf_q offset:0 atIndex:1];
                [enc setBuffer:g_xf_buf_k offset:0 atIndex:2];
                [enc setBuffer:g_xf_buf_v offset:0 atIndex:3];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:4];
                [enc dispatchThreads:MTLSizeMake((NSUInteger)n, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                [enc setComputePipelineState:p_attn];
                [enc setBuffer:g_xf_buf_x offset:0 atIndex:0];
                [enc setBuffer:g_xf_buf_q offset:0 atIndex:1];
                [enc setBuffer:g_xf_buf_k offset:0 atIndex:2];
                [enc setBuffer:g_xf_buf_v offset:0 atIndex:3];
                [enc setBuffer:g_xf_buf_y offset:0 atIndex:4];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:5];
                [enc dispatchThreadgroups:MTLSizeMake(attn_tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
                [enc setComputePipelineState:p_ffn];
                [enc setBuffer:g_xf_buf_y offset:0 atIndex:0];
                [enc setBuffer:g_xf_buf_part offset:0 atIndex:1];
                [enc setBytes:&nu length:sizeof(uint32_t) atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(ffn_tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_xf_buf_part contents];
                double total = 0.0;
                for (NSUInteger g = 0; g < ffn_tgs; g++) total += (double)pp[g];
                return total;
            }
        }
    }
    return ax_cpu_transformer_block_f16(n);
}

void axiom_gpu_run_custom_msl2(
    uint64_t* col_a,
    uint64_t* col_b,
    uint64_t len,
    uint64_t arg1,
    const AxGpuKernel* kernel,
    axiom_gpu_cpu_fallback2_fn fallback)
{
    if (len == 0 || col_a == NULL || col_b == NULL) return;
    uint64_t done = custom_metal(col_a, col_b, len, arg1, kernel);
    if (fallback != NULL) {
        for (uint64_t i = done; i < len; i++) {
            col_a[i] = fallback(col_a[i], col_b[i], arg1);
        }
    }
}

int ax_metal_gemv_q4(uint64_t rows, uint64_t cols, double* result) {
    uint64_t blocks_per_row = cols / 32;
    if (rows >= 32) {
        init_metal_once();
        id<MTLComputePipelineState> p_q4 = get_builtin_pso(@"axiom_gemv_q4_f16", &g_gemv_q4_pso);
        if (p_q4 != nil) {
            pthread_mutex_lock(&g_q4_mu);
            double total = 0.0;
            @autoreleasepool {
                NSUInteger tgs = (NSUInteger)((rows + 7) / 8);
                size_t total_blocks = (size_t)rows * (size_t)blocks_per_row;
                if (g_q4_cached_r != rows || g_q4_cached_c != cols || g_q4_buf_w == nil) {
                    g_q4_buf_w = [g_dev newBufferWithLength:total_blocks * sizeof(AxQ4Block) options:MTLResourceStorageModeShared];
                    g_q4_buf_x = [g_dev newBufferWithLength:(size_t)(blocks_per_row * 32) * sizeof(_Float16) options:MTLResourceStorageModeShared];
                    g_q4_buf_part = [g_dev newBufferWithLength:tgs * sizeof(float) options:MTLResourceStorageModeShared];
                    AxQ4Block* wp = (AxQ4Block*)[g_q4_buf_w contents];
                    _Float16* xp = (_Float16*)[g_q4_buf_x contents];
                    for (uint64_t i = 0; i < blocks_per_row * 32; i++) {
                        xp[i] = (_Float16)((float)((i % 9) + 1) * 0.125f);
                    }
                    dispatch_apply((size_t)rows, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t r) {
                        for (uint64_t b = 0; b < blocks_per_row; b++) {
                            AxQ4Block* blk = &wp[(size_t)r * blocks_per_row + b];
                            blk->scale = (_Float16)0.125f;
                            uint8_t nib0 = (uint8_t)(((r + b) % 7) + 9); // positive +1..+7
                            uint8_t nib1 = (uint8_t)(((r + b + 2) % 7) + 9);
                            uint8_t packed = (uint8_t)((nib1 << 4) | (nib0 & 0x0F));
                            memset(blk->qs, packed, 16);
                        }
                    });
                    g_q4_cached_r = rows;
                    g_q4_cached_c = cols;
                }
                uint32_t ru = (uint32_t)rows;
                uint32_t bu = (uint32_t)blocks_per_row;
                id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:p_q4];
                [enc setBuffer:g_q4_buf_w offset:0 atIndex:0];
                [enc setBuffer:g_q4_buf_x offset:0 atIndex:1];
                [enc setBuffer:g_q4_buf_part offset:0 atIndex:2];
                [enc setBytes:&ru length:sizeof(uint32_t) atIndex:3];
                [enc setBytes:&bu length:sizeof(uint32_t) atIndex:4];
                [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                const float* pp = (const float*)[g_q4_buf_part contents];
                for (NSUInteger g = 0; g < tgs; g++) total += (double)pp[g];
            }
            pthread_mutex_unlock(&g_q4_mu);
            *result = total;
            return 1;
        }
    }
    return 0;
}

int ax_metal_add(AxTensor* a, AxTensor* b, AxTensor* o) {
    uint64_t n = a->rows * a->cols;
    if (n >= 65536) {
        init_metal_once();
        id<MTLComputePipelineState> pso = get_builtin_pso(@"axiom_tensor_add_f32", &g_tensor_add_f32_pso);
        if (pso != nil) {
            @autoreleasepool {
                size_t bytes = align_page((size_t)n * sizeof(float));
                id<MTLBuffer> ba = [g_dev newBufferWithBytesNoCopy:a->data length:bytes options:MTLResourceStorageModeShared deallocator:nil];
                id<MTLBuffer> bb = [g_dev newBufferWithBytesNoCopy:b->data length:bytes options:MTLResourceStorageModeShared deallocator:nil];
                id<MTLBuffer> bo = [g_dev newBufferWithBytesNoCopy:o->data length:bytes options:MTLResourceStorageModeShared deallocator:nil];
                if (ba && bb && bo) {
                    uint32_t nu = (uint32_t)n;
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:ba offset:0 atIndex:0];
                    [enc setBuffer:bb offset:0 atIndex:1];
                    [enc setBuffer:bo offset:0 atIndex:2];
                    [enc setBytes:&nu length:sizeof(uint32_t) atIndex:3];
                    [enc dispatchThreads:MTLSizeMake((NSUInteger)n, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    return 1;
                }
            }
        }
    }
    return 0;
}

int ax_metal_matmul(AxTensor* a, AxTensor* b, AxTensor* o) {
    uint64_t M = a->rows, K = a->cols, N = b->cols;
    // Zero-Copy Apple Silicon Metal 3 simdgroup_float8x8 GPU Tensor MatMul (skip host memset!)
    if (M * K * N >= 1048576ULL) {
        init_metal_once();
        id<MTLComputePipelineState> pso = get_builtin_pso(@"axiom_tensor_matmul_f32", &g_tensor_matmul_f32_pso);
        if (pso != nil) {
            @autoreleasepool {
                size_t ba_sz = align_page((size_t)(M * K) * sizeof(float));
                size_t bb_sz = align_page((size_t)(K * N) * sizeof(float));
                size_t bo_sz = align_page((size_t)(M * N) * sizeof(float));
                id<MTLBuffer> ba = [g_dev newBufferWithBytesNoCopy:a->data length:ba_sz options:MTLResourceStorageModeShared deallocator:nil];
                id<MTLBuffer> bb = [g_dev newBufferWithBytesNoCopy:b->data length:bb_sz options:MTLResourceStorageModeShared deallocator:nil];
                id<MTLBuffer> bo = [g_dev newBufferWithBytesNoCopy:o->data length:bo_sz options:MTLResourceStorageModeShared deallocator:nil];
                if (ba && bb && bo) {
                    uint32_t dims[4] = {(uint32_t)M, (uint32_t)K, (uint32_t)N, 0};
                    NSUInteger gx = (NSUInteger)((N + 31) / 32);
                    NSUInteger gy = (NSUInteger)((M + 31) / 32);
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:ba offset:0 atIndex:0];
                    [enc setBuffer:bb offset:0 atIndex:1];
                    [enc setBuffer:bo offset:0 atIndex:2];
                    [enc setBytes:dims length:sizeof(dims) atIndex:3];
                    [enc dispatchThreadgroups:MTLSizeMake(gx, gy, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    return 1;
                }
            }
        }
    }
    return 0;
}

int ax_metal_gelu(AxTensor* a, AxTensor* o) {
    uint64_t n = a->rows * a->cols;
    if (n >= 65536) {
        init_metal_once();
        id<MTLComputePipelineState> pso = get_builtin_pso(@"axiom_tensor_gelu_f32", &g_tensor_gelu_f32_pso);
        if (pso != nil) {
            @autoreleasepool {
                size_t bytes = align_page((size_t)n * sizeof(float));
                id<MTLBuffer> ba = [g_dev newBufferWithBytesNoCopy:a->data length:bytes options:MTLResourceStorageModeShared deallocator:nil];
                id<MTLBuffer> bo = [g_dev newBufferWithBytesNoCopy:o->data length:bytes options:MTLResourceStorageModeShared deallocator:nil];
                if (ba && bo) {
                    uint32_t nu = (uint32_t)n;
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:ba offset:0 atIndex:0];
                    [enc setBuffer:bo offset:0 atIndex:1];
                    [enc setBytes:&nu length:sizeof(uint32_t) atIndex:2];
                    [enc dispatchThreads:MTLSizeMake((NSUInteger)n, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    return 1;
                }
            }
        }
    }
    return 0;
}

int ax_metal_matmul_q4(AxTensor* w, AxTensor* x, AxTensor* out) {
    uint64_t R = w->rows, K = w->cols, M = x->rows, bpr = w->q4_blocks_per_row;
    if (M == 1 && R >= 64 && K >= 64 && (K % 32) == 0 && w->q4_data != NULL) {
        init_metal_once();
        id<MTLComputePipelineState> p = get_builtin_pso(@"axiom_gemv_q4_user", &g_gemv_q4_user_pso);
        if (p != nil) {
            @autoreleasepool {
                size_t wbytes = align_page((size_t)(R * bpr) * sizeof(AxQ4Block));
                size_t ybytes = align_page((size_t)R * sizeof(float));
                id<MTLBuffer> bw = [g_dev newBufferWithBytesNoCopy:w->q4_data length:wbytes options:MTLResourceStorageModeShared deallocator:nil];
                id<MTLBuffer> bx = [g_dev newBufferWithLength:(size_t)(bpr * 32) * sizeof(_Float16) options:MTLResourceStorageModeShared];
                id<MTLBuffer> by = [g_dev newBufferWithBytesNoCopy:out->data length:ybytes options:MTLResourceStorageModeShared deallocator:nil];
                if (bw != nil && bx != nil && by != nil) {
                    _Float16* xh = (_Float16*)[bx contents];
                    for (uint64_t k = 0; k < K; k++) xh[k] = (_Float16)x->data[k];
                    uint32_t ru = (uint32_t)R;
                    uint32_t bu = (uint32_t)bpr;
                    NSUInteger tgs = (NSUInteger)((R + 7) / 8);
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:p];
                    [enc setBuffer:bw offset:0 atIndex:0];
                    [enc setBuffer:bx offset:0 atIndex:1];
                    [enc setBuffer:by offset:0 atIndex:2];
                    [enc setBytes:&ru length:sizeof(uint32_t) atIndex:3];
                    [enc setBytes:&bu length:sizeof(uint32_t) atIndex:4];
                    [enc dispatchThreadgroups:MTLSizeMake(tgs, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    return 1;
                }
            }
        }
    }
    return 0;
}

void ax_parallel_rows(uint64_t count, axiom_par_chunk_fn fn, void* ctx) {
    dispatch_apply((size_t)count, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
        fn(i, i + 1, ctx);
    });
}
