// Portable C runtime fallback for non-macOS targets (Linux / x86_64 / aarch64 CI)
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

void* axiom_realloc_aligned(void* old_ptr, uint64_t old_bytes, uint64_t new_bytes) {
    size_t sz = (size_t)(new_bytes == 0 ? 64 : new_bytes);
    void* fresh = NULL;
    if (posix_memalign(&fresh, 64, sz) != 0) {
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
    for (uint64_t i = 0; i < len; i++) {
        col[i] = start + i;
    }
}

uint64_t axiom_parallel_sum_u64(const uint64_t* col, uint64_t len) {
    if (len == 0 || col == NULL) return 0;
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
}

void axiom_gpu_map_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return;
    for (uint64_t i = 0; i < len; i++) {
        col[i] = col[i] * mul + add;
    }
}
