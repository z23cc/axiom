// Axiom Runtime: AxTensor, Autograd/SGD, Q4_0 Quantization, GGUF v3 & KvCache
#include "axiom_core.h"
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static AxTensor* ax_tensor_alloc_impl(uint64_t rows, uint64_t cols, int zero_init) {
    size_t n = (size_t)(rows * cols);
    size_t bytes = ax_buffer_size(n * sizeof(float));
    AxTensor* t = (AxTensor*)ax_arena_alloc_aligned(sizeof(AxTensor), 8);
    if (t) {
        t->rows = rows;
        t->cols = cols;
        t->q4_data = NULL;
        t->q4_blocks_per_row = 0;
        t->is_arena = 1;
        void* amem = ax_arena_alloc_aligned(bytes, AX_BUFFER_ALIGNMENT);
        if (amem) {
            t->data = (float*)amem;
            return t;
        }
        t->is_arena = 0;
        ax_mem_track_alloc();
    } else {
        t = (AxTensor*)calloc(1, sizeof(AxTensor));
        if (!t) return NULL;
        t->rows = rows;
        t->cols = cols;
        t->is_arena = 0;
        ax_mem_track_alloc();
    }
    void* mem = NULL;
    if (posix_memalign(&mem, AX_BUFFER_ALIGNMENT, bytes) != 0) {
        mem = zero_init ? calloc(n > 0 ? n : 1, sizeof(float)) : malloc((n > 0 ? n : 1) * sizeof(float));
    } else if (zero_init) {
        memset(mem, 0, bytes);
    }
    t->data = (float*)mem;
    return t;
}

void axiom_tensor_drop(void* tp) {
    AxTensor* t = (AxTensor*)tp;
    if (!t || t->is_arena) return;
    free(t->data);
    free(t->q4_data);
    free(t);
    ax_mem_track_free();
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
    uint64_t n = rows * cols;
    float fv = (float)val;
    for (uint64_t i = 0; i < n; i++) t->data[i] = fv;
    return t;
}

void* axiom_tensor_arange(uint64_t rows, uint64_t cols) {
    AxTensor* t = ax_tensor_alloc(rows, cols);
    if (!t) return NULL;
    uint64_t n = rows * cols;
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
    memset(o->data, 0, (size_t)(M * N) * sizeof(float));
    AxMatmulJob job = {a, b, o};
#ifdef AXIOM_METAL
    if (M * a->cols * N >= 65536) {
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
}

// === v1.9 Programmable Q4_0 Quantization, LLM Ops (Transpose/SiLU/RoPE/Argmax) & Multi-Tensor GGUF ===
void* axiom_tensor_quantize_q4(void* tp) {
    AxTensor* src = (AxTensor*)tp;
    if (!src || src->rows == 0 || src->cols == 0) return ax_tensor_alloc(0, 0);
    uint64_t R = src->rows, C = src->cols;
    uint64_t bpr = (C + 31) / 32;
    AxTensor* out = ax_tensor_alloc(R, C);
    if (!out) return NULL;
    size_t qbytes = ax_buffer_size((size_t)(R * bpr) * sizeof(AxQ4Block));
    void* qmem = ax_arena_alloc_aligned(qbytes, AX_BUFFER_ALIGNMENT);
    if (!qmem) {
        if (posix_memalign(&qmem, AX_BUFFER_ALIGNMENT, qbytes) != 0) qmem = calloc((size_t)(R * bpr), sizeof(AxQ4Block));
    }
    AxQ4Block* qb = (AxQ4Block*)qmem;
    out->q4_data = qb;
    out->q4_blocks_per_row = bpr;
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
            blk->scale = ax_f32_to_f16(sc);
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
    if (!w->q4_data) w = (AxTensor*)axiom_tensor_quantize_q4(w);
    uint64_t R = w->rows, K = w->cols, M = x->rows, bpr = w->q4_blocks_per_row;
    AxTensor* out = ax_tensor_alloc_impl(M, R, 0);
    if (!out) return NULL;
#ifdef AXIOM_METAL
    if (ax_metal_matmul_q4(w, x, out)) return out;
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

typedef struct {
    char* names[64];
    AxTensor* tensors[64];
    uint8_t is_q4[64];
    uint8_t owns_tensor[64];
    uint64_t count;
    char* meta_keys[32];
    uint64_t meta_vals[32];
    uint64_t meta_count;
} AxGguf;

static AxTensor* ax_tensor_clone(const AxTensor* src) {
    if (!src) return ax_tensor_alloc(0, 0);
    AxTensor* dst = ax_tensor_alloc_impl(src->rows, src->cols, 0);
    if (!dst) return NULL;
    size_t n = (size_t)(src->rows * src->cols);
    if (n > 0 && src->data) memcpy(dst->data, src->data, n * sizeof(float));
    if (src->q4_data && src->q4_blocks_per_row > 0) {
        size_t qbytes = ax_buffer_size((size_t)(src->rows * src->q4_blocks_per_row) * sizeof(AxQ4Block));
        void* qmem = NULL;
        if (posix_memalign(&qmem, AX_BUFFER_ALIGNMENT, qbytes) != 0) {
            qmem = malloc((size_t)(src->rows * src->q4_blocks_per_row) * sizeof(AxQ4Block));
        }
        if (qmem) {
            memcpy(qmem, src->q4_data, (size_t)(src->rows * src->q4_blocks_per_row) * sizeof(AxQ4Block));
            dst->q4_data = (AxQ4Block*)qmem;
            dst->q4_blocks_per_row = src->q4_blocks_per_row;
        }
    }
    return dst;
}

void* axiom_gguf_new(void) {
    AxGguf* g = (AxGguf*)calloc(1, sizeof(AxGguf));
    if (g) ax_mem_track_alloc();
    return g;
}

void axiom_gguf_drop(void* gp) {
    AxGguf* g = (AxGguf*)gp;
    if (!g) return;
    for (uint64_t i = 0; i < g->count; i++) {
        free(g->names[i]);
        if (g->owns_tensor[i] && g->tensors[i]) axiom_tensor_drop(g->tensors[i]);
    }
    for (uint64_t i = 0; i < g->meta_count; i++) free(g->meta_keys[i]);
    free(g);
    ax_mem_track_free();
}

void axiom_gguf_set_meta_u64(void* gp, const char* key, uint64_t val) {
    AxGguf* g = (AxGguf*)gp;
    if (!g || !key) return;
    for (uint64_t i = 0; i < g->meta_count; i++) {
        if (g->meta_keys[i] && strcmp(g->meta_keys[i], key) == 0) {
            g->meta_vals[i] = val;
            return;
        }
    }
    if (g->meta_count >= 32) return;
    g->meta_keys[g->meta_count] = ax_strdup(key);
    g->meta_vals[g->meta_count] = val;
    g->meta_count++;
}

uint64_t axiom_gguf_get_meta_u64(void* gp, const char* key) {
    AxGguf* g = (AxGguf*)gp;
    if (!g || !key) return 0;
    for (uint64_t i = 0; i < g->meta_count; i++) {
        if (g->meta_keys[i] && strcmp(g->meta_keys[i], key) == 0) return g->meta_vals[i];
    }
    return 0;
}

void axiom_gguf_add_tensor(void* gp, const char* name, void* tp) {
    AxGguf* g = (AxGguf*)gp;
    AxTensor* t = (AxTensor*)tp;
    if (!g || !name || !t || g->count >= 64) return;
    void* arena = ax_arena_leave();
    g->tensors[g->count] = ax_tensor_clone(t);
    ax_arena_return(arena);
    g->names[g->count] = ax_strdup(name);
    g->is_q4[g->count] = 0;
    g->owns_tensor[g->count] = 1;
    g->count++;
}

void axiom_gguf_add_q4_tensor(void* gp, const char* name, void* tp) {
    AxGguf* g = (AxGguf*)gp;
    AxTensor* t = (AxTensor*)tp;
    if (!g || !name || !t || g->count >= 64) return;
    void* arena = ax_arena_leave();
    AxTensor* qt = t->q4_data ? ax_tensor_clone(t) : (AxTensor*)axiom_tensor_quantize_q4(t);
    ax_arena_return(arena);
    g->names[g->count] = ax_strdup(name);
    g->tensors[g->count] = qt;
    g->is_q4[g->count] = 1;
    g->owns_tensor[g->count] = 1;
    g->count++;
}

uint64_t axiom_gguf_count(void* gp) {
    AxGguf* g = (AxGguf*)gp;
    return g ? g->count : 0;
}

void* axiom_gguf_get_tensor(void* gp, const char* name) {
    AxGguf* g = (AxGguf*)gp;
    if (!g || !name) return ax_tensor_alloc(0, 0);
    for (uint64_t i = 0; i < g->count; i++) {
        if (g->names[i] && strcmp(g->names[i], name) == 0) return ax_tensor_clone(g->tensors[i]);
    }
    return ax_tensor_alloc(0, 0);
}

static void ax_gguf_skip_kv_value(FILE* f, uint32_t vtype) {
    uint64_t slen = 0;
    switch (vtype) {
        case 0: case 1: case 7: fseek(f, 1, SEEK_CUR); break;
        case 2: case 3: fseek(f, 2, SEEK_CUR); break;
        case 4: case 5: case 6: fseek(f, 4, SEEK_CUR); break;
        case 10: case 11: case 12: fseek(f, 8, SEEK_CUR); break;
        case 8:
            if (fread(&slen, sizeof(uint64_t), 1, f) == 1) fseek(f, (long)slen, SEEK_CUR);
            break;
        case 9: {
            uint32_t etype = 0;
            uint64_t arr_len = 0;
            if (fread(&etype, sizeof(uint32_t), 1, f) == 1 &&
                fread(&arr_len, sizeof(uint64_t), 1, f) == 1) {
                for (uint64_t k = 0; k < arr_len; k++) ax_gguf_skip_kv_value(f, etype);
            }
            break;
        }
        default: break;
    }
}

uint64_t axiom_gguf_save(void* gp, const char* path) {
    AxGguf* g = (AxGguf*)gp;
    if (!g || !path) return 0;
    FILE* f = fopen(path, "wb");
    if (!f) return 0;
    const char magic[4] = {'G', 'G', 'U', 'F'};
    uint32_t version = 3;
    uint64_t tensor_cnt = g->count;
    uint64_t kv_cnt = g->meta_count;
    int ok = 1;
    ok &= fwrite(magic, 1, 4, f) == 4;
    ok &= fwrite(&version, sizeof(uint32_t), 1, f) == 1;
    ok &= fwrite(&tensor_cnt, sizeof(uint64_t), 1, f) == 1;
    ok &= fwrite(&kv_cnt, sizeof(uint64_t), 1, f) == 1;
    for (uint64_t m = 0; m < g->meta_count; m++) {
        uint64_t klen = (uint64_t)strlen(g->meta_keys[m]);
        uint32_t vtype = 10; // GGUF_TYPE_UINT64
        ok &= fwrite(&klen, sizeof(uint64_t), 1, f) == 1;
        ok &= fwrite(g->meta_keys[m], 1, (size_t)klen, f) == (size_t)klen;
        ok &= fwrite(&vtype, sizeof(uint32_t), 1, f) == 1;
        ok &= fwrite(&g->meta_vals[m], sizeof(uint64_t), 1, f) == 1;
    }
    uint64_t cur_off = 0;
    for (uint64_t i = 0; i < g->count; i++) {
        AxTensor* t = g->tensors[i];
        uint64_t nlen = (uint64_t)strlen(g->names[i]);
        uint32_t ndims = 2;
        uint64_t d0 = t->cols, d1 = t->rows;
        uint32_t dtype = (g->is_q4[i] && t->q4_data) ? 2u : 0u; // 2=GGML_TYPE_Q4_0, 0=F32
        ok &= fwrite(&nlen, sizeof(uint64_t), 1, f) == 1;
        ok &= fwrite(g->names[i], 1, (size_t)nlen, f) == (size_t)nlen;
        ok &= fwrite(&ndims, sizeof(uint32_t), 1, f) == 1;
        ok &= fwrite(&d0, sizeof(uint64_t), 1, f) == 1;
        ok &= fwrite(&d1, sizeof(uint64_t), 1, f) == 1;
        ok &= fwrite(&dtype, sizeof(uint32_t), 1, f) == 1;
        ok &= fwrite(&cur_off, sizeof(uint64_t), 1, f) == 1;
        uint64_t bytes = (dtype == 2u)
            ? (t->rows * t->q4_blocks_per_row * sizeof(AxQ4Block))
            : (t->rows * t->cols * sizeof(float));
        cur_off += (bytes + 31) & ~31ULL;
    }
    uint8_t zeros[32];
    memset(zeros, 0, sizeof(zeros));
    long pos = ftell(f);
    size_t pad = (pos >= 0 && (pos % 32) != 0) ? (size_t)(32 - (pos % 32)) : 0;
    if (pad > 0) ok &= fwrite(zeros, 1, pad, f) == pad;
    for (uint64_t i = 0; i < g->count; i++) {
        AxTensor* t = g->tensors[i];
        size_t b = 0;
        if (g->is_q4[i] && t->q4_data) {
            size_t blks = (size_t)(t->rows * t->q4_blocks_per_row);
            if (blks > 0) ok &= fwrite(t->q4_data, sizeof(AxQ4Block), blks, f) == blks;
            b = blks * sizeof(AxQ4Block);
        } else {
            size_t n = (size_t)(t->rows * t->cols);
            if (n > 0) ok &= fwrite(t->data, sizeof(float), n, f) == n;
            b = n * sizeof(float);
        }
        size_t tp = (b % 32) ? (32 - (b % 32)) : 0;
        if (tp > 0) ok &= fwrite(zeros, 1, tp, f) == tp;
    }
    fclose(f);
    return ok ? 1 : 0;
}

void* axiom_gguf_open(const char* path) {
    AxGguf* g = (AxGguf*)axiom_gguf_new();
    if (!g || !path) return g;
    FILE* f = fopen(path, "rb");
    if (!f) return g;
    char magic[4];
    uint32_t version = 0;
    uint64_t tensor_cnt = 0, kv_cnt = 0;
    if (fread(magic, 1, 4, f) != 4 || memcmp(magic, "GGUF", 4) != 0 ||
        fread(&version, sizeof(uint32_t), 1, f) != 1 || version < 2 ||
        fread(&tensor_cnt, sizeof(uint64_t), 1, f) != 1 ||
        fread(&kv_cnt, sizeof(uint64_t), 1, f) != 1) {
        fclose(f);
        return g;
    }
    for (uint64_t m = 0; m < kv_cnt; m++) {
        uint64_t klen = 0;
        if (fread(&klen, sizeof(uint64_t), 1, f) != 1 || klen > 4096) break;
        char* kbuf = (char*)malloc((size_t)klen + 1);
        if (!kbuf || fread(kbuf, 1, (size_t)klen, f) != (size_t)klen) { free(kbuf); break; }
        kbuf[klen] = '\0';
        uint32_t vtype = 0;
        if (fread(&vtype, sizeof(uint32_t), 1, f) != 1) { free(kbuf); break; }
        if (vtype == 10) {
            uint64_t uv = 0;
            if (fread(&uv, sizeof(uint64_t), 1, f) == 1) axiom_gguf_set_meta_u64(g, kbuf, uv);
        } else if (vtype == 4) {
            uint32_t uv = 0;
            if (fread(&uv, sizeof(uint32_t), 1, f) == 1) axiom_gguf_set_meta_u64(g, kbuf, (uint64_t)uv);
        } else {
            ax_gguf_skip_kv_value(f, vtype);
        }
        free(kbuf);
    }
    if (tensor_cnt > 64) tensor_cnt = 64;
    uint64_t rows_a[64], cols_a[64], offs_a[64];
    uint32_t dtypes_a[64];
    char* names_a[64];
    uint64_t parsed = 0;
    for (uint64_t i = 0; i < tensor_cnt; i++) {
        uint64_t nlen = 0;
        if (fread(&nlen, sizeof(uint64_t), 1, f) != 1 || nlen > 4096) break;
        char* nm = (char*)malloc((size_t)nlen + 1);
        if (!nm || fread(nm, 1, (size_t)nlen, f) != (size_t)nlen) { free(nm); break; }
        nm[nlen] = '\0';
        uint32_t ndims = 0;
        if (fread(&ndims, sizeof(uint32_t), 1, f) != 1 || ndims == 0 || ndims > 4) { free(nm); break; }
        uint64_t dims[4] = {1, 1, 1, 1};
        if (fread(dims, sizeof(uint64_t), ndims, f) != ndims) { free(nm); break; }
        uint32_t dtype = 0;
        uint64_t off = 0;
        if (fread(&dtype, sizeof(uint32_t), 1, f) != 1 || fread(&off, sizeof(uint64_t), 1, f) != 1) { free(nm); break; }
        names_a[parsed] = nm;
        cols_a[parsed] = dims[0];
        rows_a[parsed] = ndims >= 2 ? dims[1] : 1;
        offs_a[parsed] = off;
        dtypes_a[parsed] = dtype;
        parsed++;
    }
    long pos = ftell(f);
    long data_start = (pos >= 0) ? ((pos + 31) & ~31L) : 0;
    for (uint64_t i = 0; i < parsed; i++) {
        fseek(f, data_start + (long)offs_a[i], SEEK_SET);
        AxTensor* t = ax_tensor_alloc(rows_a[i], cols_a[i]);
        if (dtypes_a[i] == 2u && t) {
            uint64_t bpr = (cols_a[i] + 31) / 32;
            size_t blks = (size_t)(rows_a[i] * bpr);
            size_t qbytes = ax_buffer_size(blks * sizeof(AxQ4Block));
            void* qmem = NULL;
            if (posix_memalign(&qmem, AX_BUFFER_ALIGNMENT, qbytes) != 0) qmem = calloc(blks > 0 ? blks : 1, sizeof(AxQ4Block));
            if (qmem && blks > 0) {
                size_t got = fread(qmem, sizeof(AxQ4Block), blks, f);
                (void)got;
                t->q4_data = (AxQ4Block*)qmem;
                t->q4_blocks_per_row = bpr;
                for (uint64_t r = 0; r < rows_a[i]; r++) {
                    for (uint64_t b = 0; b < bpr; b++) {
                        const AxQ4Block* blk = &t->q4_data[r * bpr + b];
                        float sc = ax_f16_to_f32(blk->scale);
                        uint64_t c0 = b * 32;
                        for (uint64_t k = 0; k < 16; k++) {
                            if (c0 + k * 2 < cols_a[i]) t->data[r * cols_a[i] + c0 + k * 2] = (float)((int)(blk->qs[k] & 0x0F) - 8) * sc;
                            if (c0 + k * 2 + 1 < cols_a[i]) t->data[r * cols_a[i] + c0 + k * 2 + 1] = (float)((int)(blk->qs[k] >> 4) - 8) * sc;
                        }
                    }
                }
            }
            g->is_q4[g->count] = 1;
        } else if (t) {
            size_t n = (size_t)(rows_a[i] * cols_a[i]);
            if (n > 0) {
                size_t got = fread(t->data, sizeof(float), n, f);
                (void)got;
            }
            g->is_q4[g->count] = 0;
        }
        g->names[g->count] = names_a[i];
        g->tensors[g->count] = t;
        g->owns_tensor[g->count] = 1;
        g->count++;
    }
    fclose(f);
    return g;
}

// Tokenizer is now implemented in 100% pure Axiom (`src/stdlib/std_tokenizer.ax`).

// === v1.8 Native GGUF v3 Binary Model Save/Load & Autoregressive KvCache ===
uint64_t axiom_tensor_save_gguf(void* tp, const char* path) {
    AxTensor* t = (AxTensor*)tp;
    if (!t || !path) return 0;
    FILE* f = fopen(path, "wb");
    if (!f) return 0;
    const char magic[4] = {'G', 'G', 'U', 'F'};
    uint32_t version = 3;
    uint64_t tensor_cnt = 1;
    uint64_t kv_cnt = 0;
    const char* tname = "weight";
    uint64_t name_len = 6;
    uint32_t n_dims = 2;
    uint64_t dim0 = t->cols;
    uint64_t dim1 = t->rows;
    uint32_t ggml_type_f32 = 0;
    uint64_t offset = 0;
    int ok = 1;
    ok &= fwrite(magic, 1, 4, f) == 4;
    ok &= fwrite(&version, sizeof(uint32_t), 1, f) == 1;
    ok &= fwrite(&tensor_cnt, sizeof(uint64_t), 1, f) == 1;
    ok &= fwrite(&kv_cnt, sizeof(uint64_t), 1, f) == 1;
    ok &= fwrite(&name_len, sizeof(uint64_t), 1, f) == 1;
    ok &= fwrite(tname, 1, (size_t)name_len, f) == (size_t)name_len;
    ok &= fwrite(&n_dims, sizeof(uint32_t), 1, f) == 1;
    ok &= fwrite(&dim0, sizeof(uint64_t), 1, f) == 1;
    ok &= fwrite(&dim1, sizeof(uint64_t), 1, f) == 1;
    ok &= fwrite(&ggml_type_f32, sizeof(uint32_t), 1, f) == 1;
    ok &= fwrite(&offset, sizeof(uint64_t), 1, f) == 1;
    long pos = ftell(f);
    size_t pad = (pos >= 0 && (pos % 32) != 0) ? (size_t)(32 - (pos % 32)) : 0;
    uint8_t zeros[32];
    memset(zeros, 0, sizeof(zeros));
    if (pad > 0) ok &= fwrite(zeros, 1, pad, f) == pad;
    size_t n = (size_t)(t->rows * t->cols);
    if (n > 0) ok &= fwrite(t->data, sizeof(float), n, f) == n;
    fclose(f);
    return ok ? 1 : 0;
}

void* axiom_tensor_load_gguf(const char* path) {
    if (!path) return ax_tensor_alloc(0, 0);
    FILE* f = fopen(path, "rb");
    if (!f) return ax_tensor_alloc(0, 0);
    char magic[4];
    uint32_t version = 0;
    uint64_t tensor_cnt = 0, kv_cnt = 0;
    if (fread(magic, 1, 4, f) != 4 || memcmp(magic, "GGUF", 4) != 0 ||
        fread(&version, sizeof(uint32_t), 1, f) != 1 || version < 2 ||
        fread(&tensor_cnt, sizeof(uint64_t), 1, f) != 1 || tensor_cnt == 0 ||
        fread(&kv_cnt, sizeof(uint64_t), 1, f) != 1 || kv_cnt != 0) {
        fclose(f);
        return ax_tensor_alloc(0, 0);
    }
    uint64_t name_len = 0;
    if (fread(&name_len, sizeof(uint64_t), 1, f) != 1 || name_len > 4096) {
        fclose(f);
        return ax_tensor_alloc(0, 0);
    }
    fseek(f, (long)name_len, SEEK_CUR);
    uint32_t n_dims = 0;
    if (fread(&n_dims, sizeof(uint32_t), 1, f) != 1 || n_dims == 0 || n_dims > 4) {
        fclose(f);
        return ax_tensor_alloc(0, 0);
    }
    uint64_t dims[4] = {1, 1, 1, 1};
    if (fread(dims, sizeof(uint64_t), n_dims, f) != n_dims) {
        fclose(f);
        return ax_tensor_alloc(0, 0);
    }
    uint32_t ggml_type = 0;
    uint64_t offset = 0;
    if (fread(&ggml_type, sizeof(uint32_t), 1, f) != 1 ||
        fread(&offset, sizeof(uint64_t), 1, f) != 1 || ggml_type != 0) {
        fclose(f);
        return ax_tensor_alloc(0, 0);
    }
    long pos = ftell(f);
    long data_start = (pos >= 0) ? ((pos + 31) & ~31L) : 0;
    fseek(f, data_start + (long)offset, SEEK_SET);
    uint64_t cols = dims[0];
    uint64_t rows = n_dims >= 2 ? dims[1] : 1;
    AxTensor* t = ax_tensor_alloc(rows, cols);
    size_t n = (size_t)(rows * cols);
    if (t && n > 0) {
        size_t got = fread(t->data, sizeof(float), n, f);
        (void)got;
    }
    fclose(f);
    return t;
}

typedef struct {
    float* k_data;
    float* v_data;
    uint64_t max_seq;
    uint64_t head_dim;
    uint64_t len;
} AxKvCache;

void* axiom_kv_new(uint64_t max_seq, uint64_t head_dim) {
    AxKvCache* kv = (AxKvCache*)calloc(1, sizeof(AxKvCache));
    if (!kv) return NULL;
    kv->max_seq = max_seq > 0 ? max_seq : 1;
    kv->head_dim = head_dim > 0 ? head_dim : 1;
    size_t n = (size_t)(kv->max_seq * kv->head_dim);
    kv->k_data = (float*)calloc(n, sizeof(float));
    kv->v_data = (float*)calloc(n, sizeof(float));
    kv->len = 0;
    ax_mem_track_alloc();
    return kv;
}

void axiom_kv_drop(void* kvp) {
    AxKvCache* kv = (AxKvCache*)kvp;
    if (!kv) return;
    free(kv->k_data);
    free(kv->v_data);
    free(kv);
    ax_mem_track_free();
}

void axiom_kv_append(void* kvp, void* kp, void* vp) {
    AxKvCache* kv = (AxKvCache*)kvp;
    AxTensor* kt = (AxTensor*)kp;
    AxTensor* vt = (AxTensor*)vp;
    if (!kv || !kt || !vt || kt->cols != kv->head_dim || vt->cols != kv->head_dim) return;
    uint64_t add = kt->rows < vt->rows ? kt->rows : vt->rows;
    if (kv->len + add > kv->max_seq) add = kv->max_seq - kv->len;
    if (add == 0) return;
    size_t floats = (size_t)(add * kv->head_dim);
    memcpy(kv->k_data + kv->len * kv->head_dim, kt->data, floats * sizeof(float));
    memcpy(kv->v_data + kv->len * kv->head_dim, vt->data, floats * sizeof(float));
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
    float* scores = (float*)malloc((size_t)S * sizeof(float));
    if (!scores) return out;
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

