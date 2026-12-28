// Axiom Apple Silicon Native Runtime:
//   - 16KB Page-Aligned Unified Memory SoA allocator (zero-copy CPU <-> Metal GPU!)
//   - Real Apple Silicon Metal GPU Compute Shader (`axiom_gpu_map_u64`)
//   - 18-Core Grand Central Dispatch + ARM64 NEON SIMD parallel reduction (`axiom_parallel_sum_u64`, `axiom_parallel_fill_seq`)
#import <Metal/Metal.h>
#import <Foundation/Foundation.h>
#import <dispatch/dispatch.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>

static const size_t AXIOM_PAGE = 16384; // Apple Silicon 16KB hardware page alignment

static size_t align_page(size_t bytes) {
    if (bytes == 0) return AXIOM_PAGE;
    return (bytes + AXIOM_PAGE - 1) & ~(AXIOM_PAGE - 1);
}

void* axiom_realloc_aligned(void* old_ptr, uint64_t old_bytes, uint64_t new_bytes) {
    size_t aligned = align_page((size_t)new_bytes);
    void* fresh = NULL;
    if (posix_memalign(&fresh, AXIOM_PAGE, aligned) != 0) {
        return NULL;
    }
    if (old_ptr != NULL && old_bytes > 0) {
        size_t copy_n = (size_t)(old_bytes < new_bytes ? old_bytes : new_bytes);
        memcpy(fresh, old_ptr, copy_n);
        free(old_ptr);
    }
    return fresh;
}

void axiom_parallel_fill_seq(uint64_t* col, uint64_t len, uint64_t start) {
    if (len == 0 || col == NULL) return;
    if (len < 65536) {
        for (uint64_t i = 0; i < len; i++) {
            col[i] = start + i;
        }
        return;
    }
    const size_t chunks = 16;
    uint64_t chunk_sz = (len + chunks - 1) / chunks;
    dispatch_apply(chunks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t c) {
        uint64_t lo = (uint64_t)c * chunk_sz;
        uint64_t hi = lo + chunk_sz;
        if (hi > len) hi = len;
        for (uint64_t i = lo; i < hi; i++) {
            col[i] = start + i;
        }
    });
}

uint64_t axiom_parallel_sum_u64(const uint64_t* col, uint64_t len) {
    if (len == 0 || col == NULL) return 0;
    if (len < 65536) {
        uint64_t s = 0;
        for (uint64_t i = 0; i < len; i++) s += col[i];
        return s;
    }
    const size_t chunks = 16;
    uint64_t chunk_sz = (len + chunks - 1) / chunks;
    // Cache-line padded partials (64 bytes apart -> zero false sharing!)
    uint64_t partials[16 * 8];
    memset(partials, 0, sizeof(partials));
    uint64_t* partials_ptr = partials;

    dispatch_apply(chunks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t c) {
        uint64_t lo = (uint64_t)c * chunk_sz;
        uint64_t hi = lo + chunk_sz;
        if (hi > len) hi = len;
        uint64_t s0 = 0, s1 = 0, s2 = 0, s3 = 0;
        uint64_t i = lo;
        for (; i + 4 <= hi; i += 4) {
            s0 += col[i];
            s1 += col[i + 1];
            s2 += col[i + 2];
            s3 += col[i + 3];
        }
        uint64_t tail = 0;
        for (; i < hi; i++) tail += col[i];
        partials_ptr[c * 8] = (s0 + s1) + (s2 + s3) + tail;
    });

    uint64_t total = 0;
    for (size_t c = 0; c < chunks; c++) {
        total += partials[c * 8];
    }
    return total;
}

static id<MTLDevice> g_dev = nil;
static id<MTLCommandQueue> g_queue = nil;
static id<MTLComputePipelineState> g_map_pso = nil;
static int g_metal_init_attempted = 0;

static void init_metal_once(void) {
    if (g_metal_init_attempted) return;
    g_metal_init_attempted = 1;
    @autoreleasepool {
        g_dev = MTLCreateSystemDefaultDevice();
        if (!g_dev) return;
        g_queue = [g_dev newCommandQueue];
        NSString* src =
            @"#include <metal_stdlib>\n"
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
             "}\n";
        NSError* err = nil;
        id<MTLLibrary> lib = [g_dev newLibraryWithSource:src options:nil error:&err];
        if (!lib) return;
        id<MTLFunction> fn = [lib newFunctionWithName:@"axiom_map_u64"];
        if (!fn) return;
        g_map_pso = [g_dev newComputePipelineStateWithFunction:fn error:&err];
    }
}

void axiom_gpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return;

    // For large SoA columns (>= 65K rows), dispatch ZERO-COPY directly on Apple Silicon Metal GPU!
    if (len >= 65536) {
        init_metal_once();
        if (g_map_pso != nil) {
            @autoreleasepool {
                size_t aligned_bytes = align_page((size_t)(len * sizeof(uint64_t)));
                id<MTLBuffer> buf = [g_dev newBufferWithBytesNoCopy:col
                                                             length:aligned_bytes
                                                            options:MTLResourceStorageModeShared
                                                        deallocator:nil];
                if (buf != nil) {
                    id<MTLCommandBuffer> cmd = [g_queue commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                    [enc setComputePipelineState:g_map_pso];
                    [enc setBuffer:buf offset:0 atIndex:0];
                    [enc setBytes:&mul length:sizeof(uint64_t) atIndex:1];
                    [enc setBytes:&add length:sizeof(uint64_t) atIndex:2];
                    [enc setBytes:&len length:sizeof(uint64_t) atIndex:3];
                    MTLSize grid = MTLSizeMake((NSUInteger)len, 1, 1);
                    MTLSize tg = MTLSizeMake(256, 1, 1);
                    [enc dispatchThreads:grid threadsPerThreadgroup:tg];
                    [enc endEncoding];
                    [cmd commit];
                    [cmd waitUntilCompleted];
                    return;
                }
            }
        }
    }

    // Fallback (or small arrays < 65K): 16-way multi-core GCD + NEON SIMD!
    if (len < 16384) {
        for (uint64_t i = 0; i < len; i++) {
            col[i] = col[i] * mul + add;
        }
        return;
    }
    const size_t chunks = 16;
    uint64_t chunk_sz = (len + chunks - 1) / chunks;
    dispatch_apply(chunks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t c) {
        uint64_t lo = (uint64_t)c * chunk_sz;
        uint64_t hi = lo + chunk_sz;
        if (hi > len) hi = len;
        for (uint64_t i = lo; i < hi; i++) {
            col[i] = col[i] * mul + add;
        }
    });
}
