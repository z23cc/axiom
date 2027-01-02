// Axiom Runtime: AxTensor, Autograd/SGD, Q4_0 Quantization, GGUF v3 & KvCache
#include "axiom_core.h"
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// Proving the full extent at construction bounds every in-range row-major index.
static int ax_tensor_bytes(uint64_t rows, uint64_t cols, size_t elem, size_t* bytes) {
    size_t count;
    return !__builtin_mul_overflow(rows, cols, &count) &&
           !__builtin_mul_overflow(count, elem, bytes) && *bytes <= PTRDIFF_MAX;
}

static size_t ax_float_bytes(uint64_t rows, uint64_t cols) {
    size_t bytes;
    if (!ax_tensor_bytes(rows, cols, sizeof(float), &bytes)) axiom_fault(1);
    return bytes;
}

static int ax_align_size(size_t n, size_t alignment, size_t* out) {
    size_t sum;
    if (!alignment || (alignment & (alignment - 1)) ||
        __builtin_add_overflow(n, alignment - 1, &sum)) return 0;
    *out = sum & ~(alignment - 1);
    return 1;
}

static void* ax_tensor_buffer(size_t bytes, int arena, int zero) {
    size_t padded;
    if (!ax_align_size(bytes ? bytes : 1, AX_BUFFER_ALIGNMENT, &padded) ||
        padded > PTRDIFF_MAX) return NULL;
    if (arena) return ax_arena_alloc_aligned(padded, AX_BUFFER_ALIGNMENT);
    void* mem = NULL;
    if (posix_memalign(&mem, AX_BUFFER_ALIGNMENT, padded) != 0) return NULL;
    if (zero) memset(mem, 0, padded);
    return mem;
}

typedef struct {
    AxTensor base;
    uint32_t jit_slot;
    uint32_t shares;
    uint8_t q4_dirty;
} AxTensorBox;

static void axiom_tensor_free(void* tp);

static AxTensor* ax_tensor_alloc_impl(uint64_t rows, uint64_t cols, int zero_init) {
    size_t bytes = ax_float_bytes(rows, cols);
    AxTensorBox* box = ax_arena_alloc_aligned(sizeof(*box), _Alignof(AxTensorBox));
    int arena = box != NULL;
    if (!arena) box = calloc(1, sizeof(*box));
    if (!box) axiom_fault(1);
    AxTensor* t = &box->base;
    t->data = ax_tensor_buffer(bytes, arena, zero_init);
    if (!t->data) {
        if (!arena) free(box);
        axiom_fault(1);
    }
    t->rows = rows;
    t->cols = cols;
    t->is_arena = arena;
    if (!arena) ax_handle_open(t, &box->jit_slot, axiom_tensor_free);
    return t;
}

static int ax_tensor_has_q4(const AxTensor* t) {
    const AxTensorBox* box = (const AxTensorBox*)t;
    return t && t->q4_data && !__atomic_load_n(&box->q4_dirty, __ATOMIC_ACQUIRE);
}

static void ax_tensor_mark_q4_dirty(AxTensor* t) {
    AxTensorBox* box = (AxTensorBox*)t;
    if (t->q4_data && !__atomic_load_n(&box->q4_dirty, __ATOMIC_RELAXED)) {
        __atomic_store_n(&box->q4_dirty, 1, __ATOMIC_RELEASE);
    }
}

static void axiom_tensor_free(void* tp) {
    AxTensorBox* box = (AxTensorBox*)tp;
    free(box->base.data);
    free(box->base.q4_data);
    ax_handle_close(box, &box->jit_slot);
    free(box);
}

void axiom_tensor_retain(void* tp) {
    AxTensorBox* box = (AxTensorBox*)tp;
    if (box && !box->base.is_arena) ax_share_add(&box->shares);
}

void axiom_tensor_drop(void* tp) {
    AxTensorBox* box = (AxTensorBox*)tp;
    if (box && !box->base.is_arena && ax_share_end(&box->shares)) axiom_tensor_free(box);
}

static AxTensor* ax_tensor_alloc(uint64_t rows, uint64_t cols) {
    return ax_tensor_alloc_impl(rows, cols, 1);
}

void* axiom_tensor_zeros(uint64_t rows, uint64_t cols) {
    return ax_tensor_alloc(rows, cols);
}

void* axiom_tensor_fill(uint64_t rows, uint64_t cols, double val) {
    AxTensor* t = ax_tensor_alloc(rows, cols);
    if (!t) return NULL;
    size_t n = ax_float_bytes(rows, cols) / sizeof(float);
    float fv = (float)val;
    for (uint64_t i = 0; i < n; i++) t->data[i] = fv;
    return t;
}

void* axiom_tensor_arange(uint64_t rows, uint64_t cols) {
    AxTensor* t = ax_tensor_alloc(rows, cols);
    if (!t) return NULL;
    size_t n = ax_float_bytes(rows, cols) / sizeof(float);
    for (uint64_t i = 0; i < n; i++) t->data[i] = (float)i;
    return t;
}

uint64_t axiom_tensor_rows(void* tp) {
    AxTensor* t = (AxTensor*)tp;
    return t ? t->rows : 0;
}

uint64_t axiom_tensor_cols(void* tp) {
    AxTensor* t = (AxTensor*)tp;
    return t ? t->cols : 0;
}

double axiom_tensor_get(void* tp, uint64_t r, uint64_t c) {
    AxTensor* t = (AxTensor*)tp;
    if (!t || r >= t->rows || c >= t->cols) return 0.0;
    return (double)t->data[r * t->cols + c];
}

void axiom_tensor_set(void* tp, uint64_t r, uint64_t c, double val) {
    AxTensor* t = (AxTensor*)tp;
    if (!t || r >= t->rows || c >= t->cols) return;
    t->data[r * t->cols + c] = (float)val;
    ax_tensor_mark_q4_dirty(t);
}

double axiom_tensor_sum(void* tp) {
    AxTensor* t = (AxTensor*)tp;
    if (!t) return 0.0;
    uint64_t n = t->rows * t->cols;
    double s = 0.0;
    for (uint64_t i = 0; i < n; i++) s += (double)t->data[i];
    return s;
}

void* axiom_tensor_add(void* ap, void* bp) {
    AxTensor* a = (AxTensor*)ap;
    AxTensor* b = (AxTensor*)bp;
    if (!a || !b || a->rows != b->rows || a->cols != b->cols) return ax_tensor_alloc(0, 0);
    AxTensor* o = ax_tensor_alloc(a->rows, a->cols);
    uint64_t n = a->rows * a->cols;
#ifdef AXIOM_METAL
    if (ax_metal_add(a, b, o)) return o;
#endif
    for (uint64_t i = 0; i < n; i++) o->data[i] = a->data[i] + b->data[i];
    return o;
}

typedef struct { AxTensor *a, *b, *o; } AxMatmulJob;

static void ax_matmul_rows(uint64_t lo, uint64_t hi, void* ctx) {
    AxMatmulJob* job = ctx;
    AxTensor *a = job->a, *b = job->b, *o = job->o;
    uint64_t K = a->cols, N = b->cols;
    for (uint64_t i = lo; i < hi; i++) {
        float* orow = o->data + i * N;
        for (uint64_t k = 0; k < K; k++) {
            float av = a->data[i * K + k];
            const float* brow = b->data + k * N;
            for (uint64_t j = 0; j < N; j++) orow[j] += av * brow[j];
        }
    }
}

void* axiom_tensor_matmul(void* ap, void* bp) {
    AxTensor* a = (AxTensor*)ap;
    AxTensor* b = (AxTensor*)bp;
    if (!a || !b || a->cols != b->rows) return ax_tensor_alloc(0, 0);
    uint64_t M = a->rows, N = b->cols;
    AxTensor* o = ax_tensor_alloc_impl(M, N, 0);
    if (!o) return NULL;
#ifdef AXIOM_METAL
    if (ax_metal_matmul(a, b, o)) return o;
#endif
    memset(o->data, 0, ax_float_bytes(M, N));
    AxMatmulJob job = {a, b, o};
#ifdef AXIOM_METAL
    if (N && M * a->cols > 65535 / N) {
        ax_parallel_rows(M, ax_matmul_rows, &job);
        return o;
    }
#endif
    ax_matmul_rows(0, M, &job);
    return o;
}

void* axiom_tensor_gelu(void* ap) {
    AxTensor* a = (AxTensor*)ap;
    if (!a) return ax_tensor_alloc(0, 0);
    AxTensor* o = ax_tensor_alloc(a->rows, a->cols);
    uint64_t n = a->rows * a->cols;
#ifdef AXIOM_METAL
    if (ax_metal_gelu(a, o)) return o;
#endif
    for (uint64_t i = 0; i < n; i++) o->data[i] = cpu_gelu_fast(a->data[i]);
    return o;
}

void* axiom_tensor_softmax(void* ap) {
    AxTensor* a = (AxTensor*)ap;
    if (!a) return ax_tensor_alloc(0, 0);
    AxTensor* o = ax_tensor_alloc(a->rows, a->cols);
    for (uint64_t r = 0; r < a->rows; r++) {
        const float* inr = a->data + r * a->cols;
        float* outr = o->data + r * a->cols;
        float mx = -1e30f;
        for (uint64_t c = 0; c < a->cols; c++) if (inr[c] > mx) mx = inr[c];
        float denom = 0.0f;
        for (uint64_t c = 0; c < a->cols; c++) {
            float e = expf(inr[c] - mx);
            outr[c] = e;
            denom += e;
        }
        float inv = denom > 0.0f ? 1.0f / denom : 0.0f;
        for (uint64_t c = 0; c < a->cols; c++) outr[c] *= inv;
    }
    return o;
}

void* axiom_tensor_rmsnorm(void* ap) {
    AxTensor* a = (AxTensor*)ap;
    if (!a) return ax_tensor_alloc(0, 0);
    AxTensor* o = ax_tensor_alloc(a->rows, a->cols);
    for (uint64_t r = 0; r < a->rows; r++) {
        const float* inr = a->data + r * a->cols;
        float* outr = o->data + r * a->cols;
        float sq = 0.0f;
        for (uint64_t c = 0; c < a->cols; c++) sq += inr[c] * inr[c];
        float inv = 1.0f / sqrtf(sq / (float)(a->cols > 0 ? a->cols : 1) + 1e-5f);
        for (uint64_t c = 0; c < a->cols; c++) outr[c] = inr[c] * inv;
    }
    return o;
}

double axiom_tensor_mse_loss(void* pred_p, void* tgt_p) {
    AxTensor* p = (AxTensor*)pred_p;
    AxTensor* t = (AxTensor*)tgt_p;
    if (!p || !t || p->rows != t->rows || p->cols != t->cols) return 0.0;
    uint64_t n = p->rows * p->cols;
    if (n == 0) return 0.0;
    double acc = 0.0;
    for (uint64_t i = 0; i < n; i++) {
        double d = (double)p->data[i] - (double)t->data[i];
        acc += d * d;
    }
    return acc / (double)n;
}

void* axiom_tensor_backward_mse(void* pred_p, void* tgt_p) {
    AxTensor* p = (AxTensor*)pred_p;
    AxTensor* t = (AxTensor*)tgt_p;
    if (!p || !t || p->rows != t->rows || p->cols != t->cols) return ax_tensor_alloc(0, 0);
    uint64_t n = p->rows * p->cols;
    AxTensor* g = ax_tensor_alloc(p->rows, p->cols);
    float scale = n > 0 ? (2.0f / (float)n) : 0.0f;
    for (uint64_t i = 0; i < n; i++) g->data[i] = scale * (p->data[i] - t->data[i]);
    return g;
}

void* axiom_tensor_linear_backward_w(void* xp, void* dy_p) {
    AxTensor* x = (AxTensor*)xp;
    AxTensor* dy = (AxTensor*)dy_p;
    if (!x || !dy || x->rows != dy->rows) return ax_tensor_alloc(0, 0);
    uint64_t B = x->rows, D_in = x->cols, D_out = dy->cols;
    AxTensor* dw = ax_tensor_alloc(D_in, D_out);
    for (uint64_t b = 0; b < B; b++) {
        for (uint64_t i = 0; i < D_in; i++) {
            float xv = x->data[b * D_in + i];
            float* outr = dw->data + i * D_out;
            const float* dyr = dy->data + b * D_out;
            for (uint64_t j = 0; j < D_out; j++) outr[j] += xv * dyr[j];
        }
    }
    return dw;
}

void axiom_tensor_sgd_step(void* param_p, void* grad_p, double lr) {
    AxTensor* p = (AxTensor*)param_p;
    AxTensor* g = (AxTensor*)grad_p;
    if (!p || !g || p->rows != g->rows || p->cols != g->cols) return;
    uint64_t n = p->rows * p->cols;
    float lrf = (float)lr;
    for (uint64_t i = 0; i < n; i++) p->data[i] -= lrf * g->data[i];
    ax_tensor_mark_q4_dirty(p);
}

// === v1.9 Programmable Q4_0 Quantization, LLM Ops (Transpose/SiLU/RoPE/Argmax) & Multi-Tensor GGUF ===
#ifndef AXIOM_METAL
static uint16_t ax_f32_to_f16_rne(float f) {
    uint32_t bits;
    memcpy(&bits, &f, sizeof(bits));
    uint32_t sign = (bits >> 16) & 0x8000u;
    uint32_t exp = (bits >> 23) & 0xFFu;
    uint32_t mant = bits & 0x7FFFFFu;
    if (exp == 0xFFu) {
        return (uint16_t)(sign | (mant ? (0x7E00u | (mant >> 13)) : 0x7C00u));
    }
    int32_t e = (int32_t)exp - 112;
    if (e <= 0) {
        if (e < -10) return (uint16_t)sign;
        uint32_t sig = mant | 0x800000u;
        uint32_t shift = (uint32_t)(14 - e);
        uint32_t q = sig >> shift;
        uint32_t rem = sig & ((1u << shift) - 1u);
        uint32_t half = 1u << (shift - 1u);
        if (rem > half || (rem == half && (q & 1u))) q++;
        return (uint16_t)(sign | q);
    }
    if (e >= 31) return (uint16_t)(sign | 0x7C00u);
    uint32_t q = ((uint32_t)e << 10) | (mant >> 13);
    uint32_t rem = mant & 0x1FFFu;
    if (rem > 0x1000u || (rem == 0x1000u && (q & 1u))) q++;
    return (uint16_t)(sign | q);
}
#endif

static uint64_t ax_q4_stride(uint64_t cols) {
    return cols / 32 + (cols % 32 != 0);
}

static size_t ax_alloc_q4(AxTensor* t) {
    size_t bytes;
    t->q4_blocks_per_row = ax_q4_stride(t->cols);
    if (!ax_tensor_bytes(t->rows, t->q4_blocks_per_row, sizeof(AxQ4Block), &bytes) ||
        !(t->q4_data = ax_tensor_buffer(bytes, t->is_arena, 0))) {
        axiom_tensor_drop(t);
        axiom_fault(1);
    }
    return bytes;
}

void* axiom_tensor_quantize_q4(void* tp) {
    AxTensor* src = (AxTensor*)tp;
    if (!src || src->rows == 0 || src->cols == 0) return ax_tensor_alloc(0, 0);
    uint64_t R = src->rows, C = src->cols;
    AxTensor* out = ax_tensor_alloc(R, C);
    ax_alloc_q4(out);
    uint64_t bpr = out->q4_blocks_per_row;
    AxQ4Block* qb = out->q4_data;
    for (uint64_t r = 0; r < R; r++) {
        const float* row = src->data + r * C;
        float* drow = out->data + r * C;
        for (uint64_t b = 0; b < bpr; b++) {
            uint64_t c0 = b * 32;
            float amax = 0.0f;
            for (uint64_t k = 0; k < 32 && c0 + k < C; k++) {
                float av = fabsf(row[c0 + k]);
                if (av > amax) amax = av;
            }
            float sc = amax > 0.0f ? (amax / 7.0f) : 0.0f;
            float inv = sc > 0.0f ? (1.0f / sc) : 0.0f;
            AxQ4Block* blk = &qb[r * bpr + b];
            // Match Metal's nearest-even half conversion. The portable helper truncates.
#ifdef AXIOM_METAL
            blk->scale = ax_f32_to_f16(sc);
#else
            blk->scale = ax_f32_to_f16_rne(sc);
#endif
            float rsc = ax_f16_to_f32(blk->scale);
            for (uint64_t k = 0; k < 16; k++) {
                float v0 = (c0 + k * 2 < C) ? row[c0 + k * 2] : 0.0f;
                float v1 = (c0 + k * 2 + 1 < C) ? row[c0 + k * 2 + 1] : 0.0f;
                int q0 = (int)lrintf(v0 * inv) + 8;
                int q1 = (int)lrintf(v1 * inv) + 8;
                if (q0 < 0) q0 = 0;
                if (q0 > 15) q0 = 15;
                if (q1 < 0) q1 = 0;
                if (q1 > 15) q1 = 15;
                blk->qs[k] = (uint8_t)(((q1 & 0x0F) << 4) | (q0 & 0x0F));
                if (c0 + k * 2 < C) drow[c0 + k * 2] = (float)(q0 - 8) * rsc;
                if (c0 + k * 2 + 1 < C) drow[c0 + k * 2 + 1] = (float)(q1 - 8) * rsc;
            }
        }
    }
    return out;
}

void* axiom_tensor_matmul_q4(void* wp, void* xp) {
    AxTensor* w = (AxTensor*)wp;
    AxTensor* x = (AxTensor*)xp;
    if (!w || !x || w->cols != x->cols || w->rows == 0 || x->rows == 0) return ax_tensor_alloc(0, 0);
    if (!w->cols) return ax_tensor_alloc(0, 0);
    AxTensor* tmp_q4 = NULL;
    if (!ax_tensor_has_q4(w)) {
        tmp_q4 = axiom_tensor_quantize_q4(w);
        w = tmp_q4;
    }
    uint64_t R = w->rows, K = w->cols, M = x->rows, bpr = w->q4_blocks_per_row;
    AxTensor* out = ax_tensor_alloc_impl(M, R, 0);
#ifdef AXIOM_METAL
    if (ax_metal_matmul_q4(w, x, out)) {
        axiom_tensor_drop(tmp_q4);
        return out;
    }
#endif
    for (uint64_t m = 0; m < M; m++) {
        const float* xr = x->data + m * K;
        float* yr = out->data + m * R;
        for (uint64_t r = 0; r < R; r++) {
            float acc = 0.0f;
            const AxQ4Block* row_blks = w->q4_data + r * bpr;
            for (uint64_t b = 0; b < bpr; b++) {
                float sc = ax_f16_to_f32(row_blks[b].scale);
                uint64_t c0 = b * 32;
                float bs = 0.0f;
                for (uint64_t k = 0; k < 16; k++) {
                    uint8_t byte = row_blks[b].qs[k];
                    if (c0 + k * 2 < K) bs += (float)((int)(byte & 0x0F) - 8) * xr[c0 + k * 2];
                    if (c0 + k * 2 + 1 < K) bs += (float)((int)(byte >> 4) - 8) * xr[c0 + k * 2 + 1];
                }
                acc += sc * bs;
            }
            yr[r] = acc;
        }
    }
    axiom_tensor_drop(tmp_q4);
    return out;
}

void* axiom_tensor_transpose(void* tp) {
    AxTensor* a = (AxTensor*)tp;
    if (!a) return ax_tensor_alloc(0, 0);
    AxTensor* out = ax_tensor_alloc_impl(a->cols, a->rows, 0);
    if (!out) return NULL;
    for (uint64_t r = 0; r < a->rows; r++) {
        for (uint64_t c = 0; c < a->cols; c++) {
            out->data[c * a->rows + r] = a->data[r * a->cols + c];
        }
    }
    return out;
}

void* axiom_tensor_silu(void* tp) {
    AxTensor* a = (AxTensor*)tp;
    if (!a) return ax_tensor_alloc(0, 0);
    AxTensor* out = ax_tensor_alloc_impl(a->rows, a->cols, 0);
    if (!out) return NULL;
    uint64_t n = a->rows * a->cols;
    for (uint64_t i = 0; i < n; i++) {
        float x = a->data[i];
        out->data[i] = x / (1.0f + expf(-x));
    }
    return out;
}

void* axiom_tensor_rope(void* tp, uint64_t pos) {
    AxTensor* a = (AxTensor*)tp;
    if (!a) return ax_tensor_alloc(0, 0);
    AxTensor* out = ax_tensor_alloc_impl(a->rows, a->cols, 0);
    if (!out) return NULL;
    uint64_t R = a->rows, D = a->cols;
    for (uint64_t r = 0; r < R; r++) {
        const float* src = a->data + r * D;
        float* dst = out->data + r * D;
        for (uint64_t i = 0; i + 1 < D; i += 2) {
            float freq = powf(10000.0f, -(float)i / (float)D);
            float ang = (float)pos * freq;
            float cs = cosf(ang), sn = sinf(ang);
            float x0 = src[i], x1 = src[i + 1];
            dst[i] = x0 * cs - x1 * sn;
            dst[i + 1] = x0 * sn + x1 * cs;
        }
        if ((D & 1) != 0) dst[D - 1] = src[D - 1];
    }
    return out;
}

uint64_t axiom_tensor_argmax(void* tp) {
    AxTensor* a = (AxTensor*)tp;
    if (!a) return 0;
    uint64_t n = a->rows * a->cols;
    if (n == 0) return 0;
    uint64_t best = 0;
    float best_v = a->data[0];
    for (uint64_t i = 1; i < n; i++) {
        if (a->data[i] > best_v) {
            best_v = a->data[i];
            best = i;
        }
    }
    return best;
}

static AxTensor* ax_tensor_clone(const AxTensor* src) {
    AxTensor* dst = ax_tensor_alloc_impl(src->rows, src->cols, 0);
    memcpy(dst->data, src->data, ax_float_bytes(src->rows, src->cols));
    if (ax_tensor_has_q4(src)) {
        size_t bytes = ax_alloc_q4(dst);
        memcpy(dst->q4_data, src->q4_data, bytes);
    }
    return dst;
}

typedef struct {
    float* k_data;
    float* v_data;
    uint64_t max_seq;
    uint64_t head_dim;
    uint64_t len;
    uint32_t jit_slot;
} AxKvCache;

void axiom_kv_drop(void* kvp);

void* axiom_kv_new(uint64_t max_seq, uint64_t head_dim) {
    if (!max_seq) max_seq = 1;
    if (!head_dim) head_dim = 1;
    size_t bytes = ax_float_bytes(max_seq, head_dim);
    AxKvCache* kv = calloc(1, sizeof(*kv));
    if (!kv) axiom_fault(1);
    kv->max_seq = max_seq;
    kv->head_dim = head_dim;
    kv->k_data = calloc(1, bytes);
    kv->v_data = calloc(1, bytes);
    if (!kv->k_data || !kv->v_data) {
        free(kv->k_data);
        free(kv->v_data);
        free(kv);
        axiom_fault(1);
    }
    ax_handle_open(kv, &kv->jit_slot, axiom_kv_drop);
    return kv;
}

void axiom_kv_drop(void* kvp) {
    AxKvCache* kv = (AxKvCache*)kvp;
    if (!kv) return;
    free(kv->k_data);
    free(kv->v_data);
    ax_handle_close(kv, &kv->jit_slot);
    free(kv);
}

void axiom_kv_append(void* kvp, void* kp, void* vp) {
    AxKvCache* kv = (AxKvCache*)kvp;
    AxTensor* kt = (AxTensor*)kp;
    AxTensor* vt = (AxTensor*)vp;
    if (!kv || !kt || !vt || kt->cols != kv->head_dim || vt->cols != kv->head_dim) return;
    uint64_t add = kt->rows < vt->rows ? kt->rows : vt->rows;
    if (add > kv->max_seq - kv->len) add = kv->max_seq - kv->len;
    if (!add) return;
    size_t bytes = ax_float_bytes(add, kv->head_dim);
    size_t offset = ax_float_bytes(kv->len, kv->head_dim) / sizeof(float);
    memcpy(kv->k_data + offset, kt->data, bytes);
    memcpy(kv->v_data + offset, vt->data, bytes);
    kv->len += add;
}

uint64_t axiom_kv_len(void* kvp) {
    AxKvCache* kv = (AxKvCache*)kvp;
    return kv ? kv->len : 0;
}

void* axiom_kv_attend(void* kvp, void* qp) {
    AxKvCache* kv = (AxKvCache*)kvp;
    AxTensor* q = (AxTensor*)qp;
    if (!kv || !q || kv->len == 0 || q->cols != kv->head_dim) return ax_tensor_alloc(0, 0);
    uint64_t Q = q->rows, S = kv->len, D = kv->head_dim;
    AxTensor* out = ax_tensor_alloc(Q, D);
    float inv_sqrt_d = 1.0f / sqrtf((float)D);
    float* scores = (float*)malloc(ax_float_bytes(S, 1));
    if (!scores) {
        axiom_tensor_drop(out);
        axiom_fault(1);
    }
    for (uint64_t qi = 0; qi < Q; qi++) {
        const float* qr = q->data + qi * D;
        float mx = -1e30f;
        for (uint64_t si = 0; si < S; si++) {
            const float* kr = kv->k_data + si * D;
            float dot = 0.0f;
            for (uint64_t d = 0; d < D; d++) dot += qr[d] * kr[d];
            float sc = dot * inv_sqrt_d;
            scores[si] = sc;
            if (sc > mx) mx = sc;
        }
        float denom = 0.0f;
        for (uint64_t si = 0; si < S; si++) {
            scores[si] = expf(scores[si] - mx);
            denom += scores[si];
        }
        float inv_den = denom > 0.0f ? 1.0f / denom : 0.0f;
        float* orow = out->data + qi * D;
        for (uint64_t si = 0; si < S; si++) {
            float w = scores[si] * inv_den;
            const float* vr = kv->v_data + si * D;
            for (uint64_t d = 0; d < D; d++) orow[d] += w * vr[d];
        }
    }
    free(scores);
    return out;
}

double axiom_gpu_gemv_q4_f16(uint64_t rows, uint64_t cols) {
    if (rows == 0 || cols < 32) return 0.0;
    uint64_t blocks_per_row = cols / 32;
#ifdef AXIOM_METAL
    double result;
    if (ax_metal_gemv_q4(rows, cols, &result)) return result;
#endif
    double total = 0.0;
    for (uint64_t r = 0; r < rows; r++) {
        for (uint64_t b = 0; b < blocks_per_row; b++) {
            double w0 = (double)(((r + b) % 7) + 1);
            double w1 = (double)(((r + b + 2) % 7) + 1);
            double bsum = 0.0;
            for (uint64_t k = 0; k < 16; k++) {
                double x0 = (double)(((b * 32 + k * 2) % 9) + 1) * 0.125;
                double x1 = (double)(((b * 32 + k * 2 + 1) % 9) + 1) * 0.125;
                bsum += w0 * x0 + w1 * x1;
            }
            total += 0.125 * bsum;
        }
    }
    return total;
}

typedef struct {
    char* name;
    AxTensor* tensor;
    int q4;
} AxGgufEntry;

typedef struct {
    char* key;
    uint64_t value;
} AxGgufMeta;

typedef struct {
    AxGgufEntry* entries;
    AxGgufMeta* meta;
    size_t* meta_index;
    size_t count, capacity, meta_count, meta_capacity, meta_buckets;
    FILE* open_file;
    void* open_spans;
    uint32_t jit_slot;
} AxGguf;

void axiom_gguf_drop(void* gp);

static uint64_t ax_gguf_hash(const char* s) {
    uint64_t h = 14695981039346656037ULL;
    for (const unsigned char* p = (const unsigned char*)s; *p; p++) {
        h ^= (uint64_t)*p;
        h *= 1099511628211ULL;
    }
    return h;
}

static size_t* ax_gguf_meta_slot(AxGguf* g, const char* key) {
    size_t mask = g->meta_buckets - 1;
    size_t pos = (size_t)ax_gguf_hash(key) & mask;
    while (g->meta_index[pos]) {
        size_t idx = g->meta_index[pos] - 1;
        if (!strcmp(g->meta[idx].key, key)) return &g->meta_index[pos];
        pos = (pos + 1) & mask;
    }
    return &g->meta_index[pos];
}

static int ax_gguf_rehash_meta(AxGguf* g) {
    size_t next = 16, bytes;
    if ((g->meta_buckets && __builtin_mul_overflow(g->meta_buckets, 2, &next)) ||
        !ax_tensor_bytes(next, 1, sizeof(*g->meta_index), &bytes)) return 0;
    size_t* table = calloc(next, sizeof(*table));
    if (!table) return 0;
    size_t mask = next - 1;
    for (size_t i = 0; i < g->meta_count; i++) {
        size_t pos = (size_t)ax_gguf_hash(g->meta[i].key) & mask;
        while (table[pos]) pos = (pos + 1) & mask;
        table[pos] = i + 1;
    }
    free(g->meta_index);
    g->meta_index = table;
    g->meta_buckets = next;
    return 1;
}

static void* ax_gguf_grow(void* array, size_t* capacity, size_t elem) {
    size_t next = 8, bytes;
    if ((*capacity && __builtin_mul_overflow(*capacity, 2, &next)) ||
        !ax_tensor_bytes(next, 1, elem, &bytes)) axiom_fault(1);
    void* p = realloc(array, bytes);
    if (!p) axiom_fault(1);
    *capacity = next;
    return p;
}

static AxGgufEntry* ax_gguf_entry(AxGguf* g, const char* name) {
    if (g->count == g->capacity)
        g->entries = ax_gguf_grow(g->entries, &g->capacity, sizeof(*g->entries));
    char* copy = ax_strdup(name);
    if (!copy) axiom_fault(1);
    AxGgufEntry* e = &g->entries[g->count++];
    *e = (AxGgufEntry){.name = copy};
    return e;
}

void* axiom_gguf_new(void) {
    AxGguf* g = calloc(1, sizeof(*g));
    if (!g) axiom_fault(1);
    ax_handle_open(g, &g->jit_slot, axiom_gguf_drop);
    return g;
}

static AxTensor* ax_gguf_own(AxGgufEntry* e, AxTensor* t) {
    ax_handle_give(t, &((AxTensorBox*)t)->jit_slot);
    return e->tensor = t;
}

void axiom_gguf_drop(void* gp) {
    AxGguf* g = gp;
    if (!g) return;
    for (size_t i = 0; i < g->count; i++) {
        free(g->entries[i].name);
        axiom_tensor_drop(g->entries[i].tensor);
    }
    for (size_t i = 0; i < g->meta_count; i++) free(g->meta[i].key);
    free(g->entries);
    free(g->meta);
    free(g->meta_index);
    if (g->open_file) fclose(g->open_file);
    free(g->open_spans);
    ax_handle_close(g, &g->jit_slot);
    free(g);
}

static AxGgufMeta* ax_gguf_meta(AxGguf* g, const char* key) {
    if (!g || !key || !g->meta_buckets) return NULL;
    size_t slot = *ax_gguf_meta_slot(g, key);
    return slot ? &g->meta[slot - 1] : NULL;
}

static int ax_gguf_set_meta(AxGguf* g, const char* key, uint64_t value) {
    if (!g || !key) return 1;
    AxGgufMeta* m = ax_gguf_meta(g, key);
    if (m) {
        m->value = value;
        return 1;
    }
    if (g->meta_count >= g->meta_buckets / 2 && !ax_gguf_rehash_meta(g)) return 0;
    if (g->meta_count == g->meta_capacity) {
        size_t next = 8, bytes;
        if ((g->meta_capacity && __builtin_mul_overflow(g->meta_capacity, 2, &next)) ||
            !ax_tensor_bytes(next, 1, sizeof(*g->meta), &bytes)) return 0;
        AxGgufMeta* p = realloc(g->meta, bytes);
        if (!p) return 0;
        g->meta = p;
        g->meta_capacity = next;
    }
    char* copy = ax_strdup(key);
    if (!copy) return 0;
    size_t idx = g->meta_count++;
    g->meta[idx] = (AxGgufMeta){copy, value};
    *ax_gguf_meta_slot(g, copy) = idx + 1;
    return 1;
}

void axiom_gguf_set_meta_u64(void* gp, const char* key, uint64_t value) {
    if (!ax_gguf_set_meta(gp, key, value)) axiom_fault(1);
}

uint64_t axiom_gguf_get_meta_u64(void* gp, const char* key) {
    AxGgufMeta* m = ax_gguf_meta(gp, key);
    return m ? m->value : 0;
}

static void ax_gguf_add(AxGguf* g, const char* name, AxTensor* t, int q4) {
    if (!g || !name || !t) return;
    AxGgufEntry* e = ax_gguf_entry(g, name);
    void* arena = ax_arena_leave();
    ax_gguf_own(e, q4 && !ax_tensor_has_q4(t) ? axiom_tensor_quantize_q4(t) : ax_tensor_clone(t));
    ax_arena_return(arena);
    e->q4 = q4 && ax_tensor_has_q4(e->tensor);
}

void axiom_gguf_add_tensor(void* gp, const char* name, void* tp) {
    ax_gguf_add(gp, name, tp, 0);
}

void axiom_gguf_add_q4_tensor(void* gp, const char* name, void* tp) {
    ax_gguf_add(gp, name, tp, 1);
}

uint64_t axiom_gguf_count(void* gp) {
    AxGguf* g = gp;
    return g ? g->count : 0;
}

void* axiom_gguf_get_tensor(void* gp, const char* name) {
    AxGguf* g = gp;
    if (g && name)
        for (size_t i = 0; i < g->count; i++)
            if (!strcmp(g->entries[i].name, name)) return ax_tensor_clone(g->entries[i].tensor);
    return ax_tensor_alloc(0, 0);
}

static size_t ax_gguf_alignment(AxGguf* g) {
    AxGgufMeta* m = ax_gguf_meta(g, "general.alignment");
    uint64_t a = m ? m->value : 32;
    return a && a <= UINT32_MAX && !(a & (a - 1)) ? (size_t)a : 0;
}

static int ax_gguf_bytes(uint64_t rows, uint64_t cols, int q4, size_t* bytes) {
    if (!ax_tensor_bytes(rows, cols, sizeof(float), bytes)) return 0;
    return !q4 || ax_tensor_bytes(rows, ax_q4_stride(cols), sizeof(AxQ4Block), bytes);
}

static int ax_gguf_pad(FILE* f, size_t alignment) {
    long pos = ftell(f);
    size_t end;
    if (pos < 0 || !ax_align_size(pos, alignment, &end)) return 0;
    static const char zeros[4096] = {0};
    for (size_t left = end - pos; left;) {
        size_t n = left < sizeof(zeros) ? left : sizeof(zeros);
        if (fwrite(zeros, 1, n, f) != n) return 0;
        left -= n;
    }
    return 1;
}

static int ax_gguf_write_name(FILE* f, const char* name) {
    uint64_t len = strlen(name);
    return len <= 4096 && fwrite(&len, 8, 1, f) && fwrite(name, 1, len, f) == len;
}

static int ax_gguf_validate(AxGguf* g, size_t alignment) {
    for (size_t i = 0; i < g->meta_count; i++) {
        if (!g->meta[i].key || strlen(g->meta[i].key) > 4096) return 0;
    }
    uint64_t offset = 0;
    for (size_t i = 0; i < g->count; i++) {
        AxGgufEntry* e = &g->entries[i];
        AxTensor* t = e->tensor;
        if (!e->name || strlen(e->name) > 4096 || !t) return 0;
        int use_q4 = e->q4 && ax_tensor_has_q4(t);
        const void* data = use_q4 ? (const void*)t->q4_data : (const void*)t->data;
        size_t bytes, padded;
        if (!data || !ax_gguf_bytes(t->rows, t->cols, use_q4, &bytes) ||
            !ax_align_size(bytes, alignment, &padded) ||
            __builtin_add_overflow(offset, padded, &offset)) return 0;
    }
    return 1;
}

static int ax_gguf_write(FILE* f, AxGguf* g, size_t alignment) {
    uint32_t version = 3;
    uint64_t count = g->count, meta_count = g->meta_count;
    if (!fwrite("GGUF", 4, 1, f) || !fwrite(&version, 4, 1, f) ||
        !fwrite(&count, 8, 1, f) || !fwrite(&meta_count, 8, 1, f)) return 0;
    for (size_t i = 0; i < g->meta_count; i++) {
        AxGgufMeta* m = &g->meta[i];
        uint32_t type = !strcmp(m->key, "general.alignment") ? 4 : 10;
        if (!ax_gguf_write_name(f, m->key) || !fwrite(&type, 4, 1, f) ||
            !fwrite(&m->value, type == 4 ? 4 : 8, 1, f)) return 0;
    }
    uint64_t offset = 0;
    for (size_t i = 0; i < g->count; i++) {
        AxGgufEntry* e = &g->entries[i];
        AxTensor* t = e->tensor;
        int use_q4 = e->q4 && ax_tensor_has_q4(t);
        uint32_t rank = 2, dtype = use_q4 ? 2 : 0;
        size_t bytes, padded;
        if (!ax_gguf_write_name(f, e->name) || !fwrite(&rank, 4, 1, f) ||
            !fwrite(&t->cols, 8, 1, f) || !fwrite(&t->rows, 8, 1, f) ||
            !fwrite(&dtype, 4, 1, f) || !fwrite(&offset, 8, 1, f) ||
            !ax_gguf_bytes(t->rows, t->cols, use_q4, &bytes) ||
            !ax_align_size(bytes, alignment, &padded) ||
            __builtin_add_overflow(offset, padded, &offset)) return 0;
    }
    if (!ax_gguf_pad(f, alignment)) return 0;
    for (size_t i = 0; i < g->count; i++) {
        AxGgufEntry* e = &g->entries[i];
        AxTensor* t = e->tensor;
        int use_q4 = e->q4 && ax_tensor_has_q4(t);
        const void* data = use_q4 ? (const void*)t->q4_data : (const void*)t->data;
        size_t bytes;
        if (!data || !ax_gguf_bytes(t->rows, t->cols, use_q4, &bytes) ||
            (bytes && fwrite(data, 1, bytes, f) != bytes) || !ax_gguf_pad(f, alignment)) return 0;
    }
    return 1;
}

uint64_t axiom_gguf_save(void* gp, const char* path) {
    if (!gp || !path) return 0;
    size_t alignment = ax_gguf_alignment(gp);
    if (!alignment || !ax_gguf_validate(gp, alignment)) return 0;
    FILE* f = fopen(path, "wb");
    if (!f) return 0;
    int ok = ax_gguf_write(f, gp, alignment);
    return fclose(f) == 0 && ok;
}

uint64_t axiom_tensor_save_gguf(void* tp, const char* path) {
    if (!tp) return 0;
    AxGgufEntry entry = {.name = "weight", .tensor = tp};
    AxGguf g = {.entries = &entry, .count = 1};
    return axiom_gguf_save(&g, path);
}

typedef struct {
    FILE* file;
    size_t size, pos;
} AxGgufReader;

static int ax_read(AxGgufReader* r, void* dst, size_t n) {
    if (!n) return 1;
    if (n > r->size - r->pos || fread(dst, 1, n, r->file) != n) return 0;
    r->pos += n;
    return 1;
}

static int ax_skip(AxGgufReader* r, uint64_t n) {
    if (!n) return 1;
    if (n > r->size - r->pos || fseek(r->file, (long)n, SEEK_CUR)) return 0;
    r->pos += n;
    return 1;
}

static int ax_read_name(AxGgufReader* r, char name[4097]) {
    uint64_t len;
    if (!ax_read(r, &len, 8) || len > 4096 || !ax_read(r, name, len) ||
        memchr(name, 0, len)) return 0;
    name[len] = 0;
    return 1;
}

static int ax_skip_values(AxGgufReader* r, uint32_t type, uint64_t count, unsigned depth) {
    static const uint8_t widths[] = {1,1,2,2,4,4,4,1,0,0,8,8,8};
    if (depth > 16 || type >= sizeof(widths)) return 0;
    if (widths[type]) {
        size_t bytes;
        return ax_tensor_bytes(count, 1, widths[type], &bytes) && ax_skip(r, bytes);
    }
    if (count > (r->size - r->pos) / (type == 8 ? 8 : 12)) return 0;
    for (uint64_t i = 0; i < count; i++) {
        uint64_t len;
        uint32_t inner;
        if (type == 8) {
            if (!ax_read(r, &len, 8) || !ax_skip(r, len)) return 0;
        } else if (!ax_read(r, &inner, 4) || !ax_read(r, &len, 8) ||
                   !ax_skip_values(r, inner, len, depth + 1)) return 0;
    }
    return 1;
}

static int ax_read_meta(AxGgufReader* r, AxGguf* g) {
    char key[4097];
    uint32_t type;
    if (!ax_read_name(r, key) || !ax_read(r, &type, 4)) return 0;
    if (type == 4 || type == 10) {
        uint64_t value = 0;
        if (!ax_read(r, &value, type == 4 ? 4 : 8)) return 0;
        return ax_gguf_set_meta(g, key, value);
    }
    return strcmp(key, "general.alignment") && ax_skip_values(r, type, 1, 0);
}

typedef struct {
    uint64_t rows, cols, offset;
    size_t bytes, index;
} AxGgufSpan;

static int ax_span_order(const void* a, const void* b) {
    const AxGgufSpan *x = a, *y = b;
    if (x->offset != y->offset) return (x->offset > y->offset) - (x->offset < y->offset);
    if (x->bytes != y->bytes) return (x->bytes > y->bytes) - (x->bytes < y->bytes);
    return (x->index > y->index) - (x->index < y->index);
}

static void ax_q4_decode(AxTensor* t) {
    for (uint64_t r = 0; r < t->rows; r++) {
        const AxQ4Block* row = t->q4_data + r * t->q4_blocks_per_row;
        for (uint64_t c = 0; c < t->cols; c++) {
            const AxQ4Block* block = &row[c / 32];
            int q = (block->qs[c % 32 / 2] >> (4 * (c % 2))) & 15;
            t->data[r * t->cols + c] = (q - 8) * ax_f16_to_f32(block->scale);
        }
    }
}

static int ax_read_entries(AxGgufReader* r, AxGguf* g, AxGgufSpan* spans,
                           size_t count, size_t alignment) {
    for (size_t i = 0; i < count; i++) {
        char name[4097];
        uint32_t rank, dtype;
        AxGgufSpan* s = &spans[i];
        s->rows = 1;
        s->index = i;
        if (!ax_read_name(r, name) || !ax_read(r, &rank, 4) || rank < 1 || rank > 2 ||
            !ax_read(r, &s->cols, 8) || (rank == 2 && !ax_read(r, &s->rows, 8)) ||
            !ax_read(r, &dtype, 4) || (dtype != 0 && dtype != 2) ||
            !ax_read(r, &s->offset, 8) || s->offset % alignment ||
            !ax_gguf_bytes(s->rows, s->cols, dtype == 2, &s->bytes)) return 0;
        ax_gguf_entry(g, name)->q4 = dtype == 2;
    }

    // Check all extents before allocating weights. File order need not match name order.
    size_t start, end = 0;
    if (!ax_align_size(r->pos, alignment, &start)) return 0;
    qsort(spans, count, sizeof(*spans), ax_span_order);
    for (size_t i = 0; i < count; i++) {
        AxGgufSpan* s = &spans[i];
        if (__builtin_add_overflow(start, s->offset, &s->offset) || s->offset < end ||
            __builtin_add_overflow(s->offset, s->bytes, &end) || end > r->size) return 0;
    }
    for (size_t i = 0; i < count; i++) {
        AxGgufSpan* s = &spans[i];
        AxGgufEntry* e = &g->entries[s->index];
        if (!ax_skip(r, s->offset - r->pos)) return 0;
        AxTensor* t = ax_tensor_alloc_impl(s->rows, s->cols, 0);
        // It frees the tensor when it fails, so the container must not own the tensor yet.
        if (e->q4) ax_alloc_q4(t);
        ax_gguf_own(e, t);
        if (!ax_read(r, e->q4 ? (void*)t->q4_data : t->data, s->bytes)) return 0;
        if (e->q4) ax_q4_decode(t);
    }
    return 1;
}

static int ax_gguf_read(FILE* f, AxGguf* g) {
    if (fseek(f, 0, SEEK_END)) return 0;
    long size = ftell(f);
    if (size < 0 || fseek(f, 0, SEEK_SET)) return 0;
    AxGgufReader r = {f, (size_t)size, 0};
    char magic[4];
    uint32_t version;
    uint64_t count, meta;
    if (!ax_read(&r, magic, 4) || memcmp(magic, "GGUF", 4) ||
        !ax_read(&r, &version, 4) || (version != 2 && version != 3) ||
        !ax_read(&r, &count, 8) || !ax_read(&r, &meta, 8)) return 0;
    for (uint64_t i = 0; i < meta; i++) if (!ax_read_meta(&r, g)) return 0;
    size_t alignment = ax_gguf_alignment(g), bytes;
    if (!alignment || count > (r.size - r.pos) / 32 ||
        !ax_tensor_bytes(count, 1, sizeof(AxGgufSpan), &bytes)) return 0;
    if (!count) return 1;
    AxGgufSpan* spans = malloc(bytes);
    if (!spans) return 0;
    g->open_spans = spans;
    int ok = ax_read_entries(&r, g, spans, count, alignment);
    g->open_spans = NULL;
    free(spans);
    return ok;
}

void* axiom_gguf_open(const char* path) {
    AxGguf* g = axiom_gguf_new();
    FILE* f = path ? fopen(path, "rb") : NULL;
    if (!f) return g;
    g->open_file = f;
    void* arena = ax_arena_leave();
    int ok = ax_gguf_read(f, g);
    ax_arena_return(arena);
    g->open_file = NULL;
    fclose(f);
    if (ok) return g;
    axiom_gguf_drop(g);
    return axiom_gguf_new();
}

void* axiom_tensor_load_gguf(const char* path) {
    AxGguf* g = axiom_gguf_open(path);
    AxTensor* t = NULL;
    if (g->count) {
        void* arena = ax_arena_leave();
        ax_arena_return(arena);
        if (arena) {
            t = ax_tensor_clone(g->entries[0].tensor);
        } else {
            t = g->entries[0].tensor;
            g->entries[0].tensor = NULL;
            ax_handle_keep(t, &((AxTensorBox*)t)->jit_slot, axiom_tensor_free);
        }
    }
    axiom_gguf_drop(g);
    return t ? t : ax_tensor_alloc(0, 0);
}

static inline double ax_tensor_bits_to_f64(uint64_t b) {
    double d;
    memcpy(&d, &b, sizeof(d));
    return d;
}

static inline uint64_t ax_tensor_f64_to_bits(double d) {
    uint64_t b;
    memcpy(&b, &d, sizeof(b));
    return b;
}

void* axiom_tensor_fill_bits(uint64_t rows, uint64_t cols, uint64_t bits) {
    return axiom_tensor_fill(rows, cols, ax_tensor_bits_to_f64(bits));
}

uint64_t axiom_tensor_get_bits(void* tp, uint64_t r, uint64_t c) {
    return ax_tensor_f64_to_bits(axiom_tensor_get(tp, r, c));
}

void axiom_tensor_set_bits(void* tp, uint64_t r, uint64_t c, uint64_t bits) {
    axiom_tensor_set(tp, r, c, ax_tensor_bits_to_f64(bits));
}

uint64_t axiom_tensor_sum_bits(void* tp) {
    return ax_tensor_f64_to_bits(axiom_tensor_sum(tp));
}

uint64_t axiom_tensor_mse_loss_bits(void* pred_p, void* tgt_p) {
    return ax_tensor_f64_to_bits(axiom_tensor_mse_loss(pred_p, tgt_p));
}

void axiom_tensor_sgd_step_bits(void* param_p, void* grad_p, uint64_t bits) {
    axiom_tensor_sgd_step(param_p, grad_p, ax_tensor_bits_to_f64(bits));
}
