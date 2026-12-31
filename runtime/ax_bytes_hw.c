// Native implementations of the corresponding pure std_bytes functions.
#include "axiom_core.h"
#include <stdlib.h>
#include <string.h>

#if defined(__aarch64__)
#include <arm_acle.h>
#include <arm_neon.h>
#if defined(__linux__)
#include <sys/auxv.h>
#include <asm/hwcap.h>
#endif
#endif

extern void* axiom_vec_u8_with_capacity(uint64_t cap);

// Only access the stable AxVecU8 prefix. The arena and JIT bookkeeping
// stay private to axiom_core.c. Copying avoids aliasing unrelated C types.
typedef struct {
    uint8_t* data;
    uint64_t len;
} ByteView;

static inline ByteView bytes(const void* vec) {
    // axiom_vec_u8_len treats a null handle as an empty vector.
    if (!vec) return (ByteView){0};
    ByteView v;
    memcpy(&v, vec, sizeof(v));
    return v;
}

#if !defined(__ARM_FEATURE_CRC32) || !defined(__aarch64__)
#include <pthread.h>

static uint32_t tables[2][8][256];
static pthread_once_t slices_once = PTHREAD_ONCE_INIT;

static void fill_slices(uint32_t slices[8][256], uint32_t poly) {
    for (unsigned b = 0; b < 256; b++) {
        uint32_t x = b;
        for (unsigned i = 0; i < 8; i++) {
            for (unsigned j = 0; j < 8; j++)
                x = (x >> 1) ^ ((x & 1) ? poly : 0);
            slices[i][b] = x;
        }
    }
}

static void init_slices(void) {
    fill_slices(tables[0], 0xedb88320u);
    fill_slices(tables[1], 0x82f63b78u);
}

static uint32_t crc_portable(const uint8_t* p, uint64_t n, int castagnoli) {
    const uint32_t (*slices)[256] = tables[castagnoli];
    pthread_once(&slices_once, init_slices);
    uint32_t c = UINT32_MAX;
    while (n >= 8) {
        c = slices[7][(uint8_t)(c ^ p[0])] ^ slices[6][(uint8_t)((c >> 8) ^ p[1])]
          ^ slices[5][(uint8_t)((c >> 16) ^ p[2])] ^ slices[4][(c >> 24) ^ p[3]]
          ^ slices[3][p[4]] ^ slices[2][p[5]] ^ slices[1][p[6]] ^ slices[0][p[7]];
        p += 8;
        n -= 8;
    }
    while (n--) c = slices[0][(uint8_t)(c ^ *p++)] ^ (c >> 8);
    return ~c;
}
#endif

#if defined(__aarch64__) && (defined(__ARM_FEATURE_CRC32) || defined(__linux__))
// CRC32D/B are IEEE. CRC32CD/CB use the Castagnoli polynomial.
__attribute__((target("+crc")))
static uint32_t crc_arm(const uint8_t* p, uint64_t n, int castagnoli) {
    uint32_t c = UINT32_MAX;
    while (n >= 8) {
        uint64_t word;
        memcpy(&word, p, 8);
#if __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
        word = __builtin_bswap64(word);
#endif
        c = castagnoli ? __crc32cd(c, word) : __crc32d(c, word);
        p += 8;
        n -= 8;
    }
    while (n--) c = castagnoli ? __crc32cb(c, *p++) : __crc32b(c, *p++);
    return ~c;
}
#endif

#if defined(__x86_64__)
#include <nmmintrin.h>
// `zig cc` turns `crc32` off for its default CPU, and then `sse4.2` alone does not turn it on.
__attribute__((target("sse4.2,crc32")))
static uint32_t crc32c_x86(const uint8_t* p, uint64_t n) {
    uint32_t c = UINT32_MAX;
    while (n >= 8) {
        uint64_t word;
        memcpy(&word, p, 8);
        c = (uint32_t)_mm_crc32_u64(c, word);
        p += 8;
        n -= 8;
    }
    while (n--) c = _mm_crc32_u8(c, *p++);
    return ~c;
}
#endif

static inline uint32_t checksum(const void* vec, int castagnoli) {
    ByteView v = bytes(vec);
#if defined(__aarch64__) && defined(__ARM_FEATURE_CRC32)
    return crc_arm(v.data, v.len, castagnoli);
#else
#if defined(__aarch64__) && defined(__linux__)
    if (getauxval(AT_HWCAP) & HWCAP_CRC32) return crc_arm(v.data, v.len, castagnoli);
#endif
#if defined(__x86_64__)
    if (castagnoli && __builtin_cpu_supports("sse4.2")) return crc32c_x86(v.data, v.len);
#endif
    return crc_portable(v.data, v.len, castagnoli);
#endif
}

uint64_t axiom_vec_u8_crc32(const void* vec) {
    return checksum(vec, 0);
}

uint64_t axiom_vec_u8_crc32c(const void* vec) {
    return checksum(vec, 1);
}

static const uint32_t k[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5,
    0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
    0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
    0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
};

#if defined(__aarch64__) && (defined(__ARM_FEATURE_SHA2) || defined(__ARM_FEATURE_CRYPTO))
#define AX_SHA2_BASELINE
#endif

#if defined(AX_SHA2_BASELINE) || (defined(__aarch64__) && defined(__linux__))
__attribute__((target("+crypto")))
static void sha_arm(uint32_t state[8], const uint8_t* p, uint64_t blocks) {
    uint32x4_t abcd = vld1q_u32(state), efgh = vld1q_u32(state + 4);
    for (; blocks; blocks--, p += 64) {
        uint32x4_t a = abcd, e = efgh, w[4];
        for (unsigned i = 0; i < 4; i++)
            w[i] = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p + i * 16)));
        // Each group consumes four words, then recycles its slot for W[t+16..t+19].
#pragma GCC unroll 16
        for (unsigned i = 0; i < 16; i++) {
            unsigned j = i & 3;
            uint32x4_t wk = vaddq_u32(w[j], vld1q_u32(k + i * 4));
            if (i < 12) {
                uint32x4_t lo = vsha256su0q_u32(w[j], w[(j + 1) & 3]);
                w[j] = vsha256su1q_u32(lo, w[(j + 2) & 3], w[(j + 3) & 3]);
            }
            uint32x4_t old_a = a;
            a = vsha256hq_u32(a, e, wk);
            e = vsha256h2q_u32(e, old_a, wk);
        }
        abcd = vaddq_u32(abcd, a);
        efgh = vaddq_u32(efgh, e);
    }
    vst1q_u32(state, abcd);
    vst1q_u32(state + 4, efgh);
}
#endif

#ifndef AX_SHA2_BASELINE
static inline uint32_t rotr(uint32_t x, unsigned n) {
    return (x >> n) | (x << (32 - n));
}

static void sha_scalar(uint32_t state[8], const uint8_t* p, uint64_t blocks) {
    for (; blocks; blocks--, p += 64) {
        uint32_t w[64];
        for (unsigned i = 0; i < 16; i++) {
            const uint8_t* q = p + i * 4;
            w[i] = (uint32_t)q[0] << 24 | (uint32_t)q[1] << 16 | (uint32_t)q[2] << 8 | q[3];
        }
        for (unsigned i = 16; i < 64; i++) {
            uint32_t x = w[i - 15], y = w[i - 2];
            uint32_t s0 = rotr(x, 7) ^ rotr(x, 18) ^ (x >> 3);
            uint32_t s1 = rotr(y, 17) ^ rotr(y, 19) ^ (y >> 10);
            w[i] = w[i - 16] + s0 + w[i - 7] + s1;
        }
        uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
        uint32_t e = state[4], f = state[5], g = state[6], h = state[7];
#pragma GCC unroll 8
        for (unsigned i = 0; i < 64; i++) {
            uint32_t upper = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
            uint32_t lower = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            uint32_t t1 = h + upper + ((e & f) ^ (~e & g)) + k[i] + w[i];
            uint32_t t2 = lower + ((a & b) ^ (a & c) ^ (b & c));
            h = g; g = f; f = e; e = d + t1;
            d = c; c = b; b = a; a = t1 + t2;
        }
        state[0] += a; state[1] += b; state[2] += c; state[3] += d;
        state[4] += e; state[5] += f; state[6] += g; state[7] += h;
    }
}
#endif

void* axiom_vec_u8_sha256(const void* vec) {
    ByteView v = bytes(vec);
    uint32_t state[8] = {
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19
    };
#ifdef AX_SHA2_BASELINE
    void (*compress)(uint32_t*, const uint8_t*, uint64_t) = sha_arm;
#else
    void (*compress)(uint32_t*, const uint8_t*, uint64_t) = sha_scalar;
#if defined(__aarch64__) && defined(__linux__)
    if (getauxval(AT_HWCAP) & HWCAP_SHA2) compress = sha_arm;
#endif
#endif
    compress(state, v.data, v.len / 64);
    uint8_t tail[128] = {0};
    unsigned rem = v.len % 64;
    unsigned padded = rem < 56 ? 64 : 128;
    if (rem) memcpy(tail, v.data + (v.len - rem), rem);
    tail[rem] = 0x80;
    for (unsigned i = 0; i < 8; i++) tail[padded - 1 - i] = (uint8_t)((v.len * 8) >> (8 * i));
    compress(state, tail, padded / 64);

    void* out = axiom_vec_u8_with_capacity(32);
    ByteView digest = bytes(out);
    for (unsigned i = 0; i < 32; i++) digest.data[i] = (uint8_t)(state[i / 4] >> (24 - 8 * (i % 4)));
    digest.len = 32;
    memcpy(out, &digest, sizeof(digest));
    return out;
}

uint64_t axiom_vec_u8_utf8_prefix(const void* vec, uint64_t reject_nul) {
    ByteView v = bytes(vec);
    const uint8_t* p = v.data;
    uint64_t i = 0;
    while (i < v.len) {
#if defined(__aarch64__)
        while (v.len - i >= 16) {
            uint8x16_t chunk = vld1q_u8(p + i);
            if (reject_nul) chunk = vorrq_u8(chunk, vceqzq_u8(chunk));
            if (vmaxvq_u8(chunk) >= 0x80) break;
            i += 16;
        }
#else
        while (v.len - i >= 8) {
            uint64_t word;
            memcpy(&word, p + i, 8);
            const uint64_t high = UINT64_C(0x8080808080808080);
            if (word & high) break;
            if (reject_nul && ((word - UINT64_C(0x0101010101010101)) & high)) break;
            i += 8;
        }
#endif
        if (i == v.len) break;
        uint8_t lead = p[i];
        if (reject_nul && !lead) break;
        if (lead < 0x80) {
            i++;
            continue;
        }
        if (lead < 0xc2 || lead > 0xf4) break;
        unsigned width = lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4;
        if (v.len - i < width) break;
        uint8_t second = p[i + 1];
        if ((second & 0xc0) != 0x80 ||
            (lead == 0xe0 && second < 0xa0) || (lead == 0xed && second >= 0xa0) ||
            (lead == 0xf0 && second < 0x90) || (lead == 0xf4 && second >= 0x90)) break;
        if (width >= 3 && (p[i + 2] & 0xc0) != 0x80) break;
        if (width == 4 && (p[i + 3] & 0xc0) != 0x80) break;
        i += width;
    }
    return i;
}

static const uint8_t alphabet[] =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const char* axiom_vec_u8_to_base64(const void* vec) {
    ByteView v = bytes(vec);
    size_t len = (v.len + 2) / 3 * 4;
    char* out = ax_alloc_str_buf(len);
    if (!out) abort();
    uint8_t* dst = (uint8_t*)out;
    const uint8_t* p = v.data;
    uint64_t n = v.len;
#if defined(__aarch64__)
    uint8x16x4_t table = vld1q_u8_x4(alphabet);
    while (n >= 48) {
        uint8x16x3_t in = vld3q_u8(p);
        uint8x16_t a = in.val[0], b = in.val[1], c = in.val[2];
        uint8x16x4_t encoded;
        encoded.val[0] = vqtbl4q_u8(table, vshrq_n_u8(a, 2));
        encoded.val[1] = vqtbl4q_u8(table, vorrq_u8(vshlq_n_u8(vandq_u8(a, vdupq_n_u8(3)), 4), vshrq_n_u8(b, 4)));
        encoded.val[2] = vqtbl4q_u8(table, vorrq_u8(vshlq_n_u8(vandq_u8(b, vdupq_n_u8(15)), 2), vshrq_n_u8(c, 6)));
        encoded.val[3] = vqtbl4q_u8(table, vandq_u8(c, vdupq_n_u8(63)));
        vst4q_u8(dst, encoded);
        dst += 64;
        p += 48;
        n -= 48;
    }
#endif
    while (n) {
        uint32_t x = (uint32_t)p[0] << 16;
        if (n > 1) x |= (uint32_t)p[1] << 8;
        if (n > 2) x |= p[2];
        *dst++ = alphabet[x >> 18];
        *dst++ = alphabet[(x >> 12) & 63];
        *dst++ = n > 1 ? alphabet[(x >> 6) & 63] : '=';
        *dst++ = n > 2 ? alphabet[x & 63] : '=';
        if (n <= 3) break;
        p += 3;
        n -= 3;
    }
    out[len] = 0;
    ax_str_len_remember(out, len);
    return out;
}

extern uint64_t axiom_str_len(const char* s);

static const uint8_t sextet[128] = {
    64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64,
    64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64,
    64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 62, 64, 64, 64, 63,
    52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 64, 64, 64, 64, 64, 64,
    64,  0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14,
    15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 64, 64, 64, 64, 64,
    64, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40,
    41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 64, 64, 64, 64, 64,
};

void* axiom_vec_u8_from_base64(const char* text) {
    uint64_t n = axiom_str_len(text);
    const uint8_t* p = (const uint8_t*)text;
    void* out = axiom_vec_u8_with_capacity(n / 4 * 3 + 2);
    ByteView v = bytes(out);
#if defined(__aarch64__)
    uint8x16x4_t low = vld1q_u8_x4(sextet), high = vld1q_u8_x4(sextet + 64);
    while (n >= 64) {
        uint8x16x4_t in = vld4q_u8(p);
        uint8x16_t invalid = vdupq_n_u8(64), largest = vdupq_n_u8(0);
        for (unsigned i = 0; i < 4; i++) {
            uint8x16_t ch = in.val[i];
            uint8x16_t val = vqtbx4q_u8(invalid, low, ch);
            in.val[i] = vqtbx4q_u8(val, high, vsubq_u8(ch, vdupq_n_u8(64)));
            largest = vmaxq_u8(largest, in.val[i]);
        }
        // Restart this block in the scalar loop on padding or skipped bytes.
        if (vmaxvq_u8(largest) >= 64) break;
        uint8x16x3_t decoded;
        decoded.val[0] = vorrq_u8(vshlq_n_u8(in.val[0], 2), vshrq_n_u8(in.val[1], 4));
        decoded.val[1] = vorrq_u8(vshlq_n_u8(in.val[1], 4), vshrq_n_u8(in.val[2], 2));
        decoded.val[2] = vorrq_u8(vshlq_n_u8(in.val[2], 6), in.val[3]);
        vst3q_u8(v.data + v.len, decoded);
        v.len += 48;
        p += 64;
        n -= 64;
    }
#endif
    unsigned buf = 0, bits = 0;
    while (n--) {
        uint8_t ch = *p++;
        if (ch == '=') break;
        if (ch >= 128 || sextet[ch] == 64) continue;
        buf = (buf << 6) | sextet[ch];
        bits += 6;
        if (bits >= 8) {
            bits -= 8;
            v.data[v.len++] = (uint8_t)(buf >> bits);
        }
    }
    memcpy(out, &v, sizeof(v));
    return out;
}
