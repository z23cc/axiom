// Portable C runtime fallback for non-macOS targets (Linux / x86_64 / aarch64 CI)
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

uint64_t axiom_timer_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
}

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

uint64_t axiom_gpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return 0;
    uint64_t total = 0;
    for (uint64_t i = 0; i < len; i++) {
        uint64_t v = col[i] * mul + add;
        col[i] = v;
        total += v;
    }
    return total;
}

typedef uint64_t (*axiom_gpu_cpu_fallback_fn)(uint64_t, uint64_t);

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
    return buf;
}

uint64_t axiom_str_len(const char* s) {
    return s ? (uint64_t)strlen(s) : 0;
}

uint64_t axiom_str_byte_at(const char* s, uint64_t idx) {
    if (!s) return 0;
    size_t n = strlen(s);
    if (idx >= n) return 0;
    return (uint64_t)(unsigned char)s[idx];
}

int8_t axiom_str_eq_slice(const char* src, uint64_t start, uint64_t len, const char* lit) {
    if (!src || !lit) return 0;
    size_t slen = strlen(src);
    size_t llen = strlen(lit);
    if (len != llen || start + len > slen) return 0;
    return memcmp(src + start, lit, (size_t)len) == 0 ? 1 : 0;
}

int8_t axiom_str_slice_eq(const char* src, uint64_t s1, uint64_t l1, uint64_t s2, uint64_t l2) {
    if (!src || l1 != l2) return 0;
    size_t slen = strlen(src);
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
    char tmp[32];
    int n = snprintf(tmp, sizeof(tmp), "%llu", (unsigned long long)v);
    if (n > 0) {
        out_ensure((size_t)n);
        memcpy(g_out_buf + g_out_len, tmp, (size_t)n);
        g_out_len += (size_t)n;
        g_out_buf[g_out_len] = '\0';
    }
}

void axiom_out_slice(const char* src, uint64_t start, uint64_t len) {
    if (!src || len == 0) return;
    size_t slen = strlen(src);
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
