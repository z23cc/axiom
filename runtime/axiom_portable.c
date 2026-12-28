// Portable C runtime fallback for non-macOS targets (Linux / x86_64 / aarch64 CI)
#include <fcntl.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#if defined(__ARM_NEON) || defined(__aarch64__)
#include <arm_neon.h>
#endif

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

uint64_t axiom_gpu_map_reduce_sum_u64(uint64_t* col, uint64_t len, uint64_t mul, uint64_t add) {
    if (len == 0 || col == NULL) return 0;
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

double axiom_gpu_matmul_f32(uint64_t n) {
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

double axiom_gpu_matmul_f16(uint64_t n) {
    return axiom_gpu_matmul_f32(n);
}

double axiom_gpu_matmul_f16_relu(uint64_t n) {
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

static inline float cpu_gelu_fast(float x) {
    float u = 0.7978845608f * (x + 0.044715f * x * x * x);
    if (u > 10.0f) u = 10.0f;
    if (u < -10.0f) u = -10.0f;
    return 0.5f * x * (1.0f + tanhf(u));
}

double axiom_gpu_matmul_f16_gelu(uint64_t n) {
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

double axiom_gpu_rmsnorm(uint64_t n) {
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

double axiom_gpu_mlp_f16(uint64_t n) {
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
        execlp("z3", "z3", "-in", "-smt2", (char*)NULL);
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
