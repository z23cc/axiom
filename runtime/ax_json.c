// Axiom Runtime: Zero-Malloc JSON Fast Scanner & Single-Pass RFC-8259 JsonDoc
#include "axiom_core.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// === High-Speed Zero-Malloc JSON Scanner + Full Single-Pass RFC-8259 `Json.parse` Document ===
// Lazily heap-allocated per-thread 256 KB slab (only 16 bytes in static TLS so Linux glibc
// thread stacks are never inflated!).
static __thread char* g_ax_json_slab = NULL;
static __thread size_t g_ax_json_slab_pos = 0;
#define AX_JSON_SLAB_BYTES 262144u

static inline char* ax_json_alloc_str(size_t n) {
    if (n + 1 <= 4096) {
        if (__builtin_expect(!g_ax_json_slab, 0)) {
            g_ax_json_slab = (char*)malloc(AX_JSON_SLAB_BYTES);
            if (!g_ax_json_slab) return NULL;
        }
        if (g_ax_json_slab_pos + n + 1 > AX_JSON_SLAB_BYTES) {
            g_ax_json_slab_pos = 0;
        }
        char* p = g_ax_json_slab + g_ax_json_slab_pos;
        g_ax_json_slab_pos += n + 1;
        ax_str_len_forget(p, n + 1);
        return p;
    }
    return (char*)malloc(n + 1);
}

static inline const char* ax_json_find_val(const char* json, const char* key) {
    if (!json || !key) return NULL;
    size_t klen = strlen(key);
    if (klen == 0) return NULL;
    const char* p = json;
    while ((p = strstr(p, key)) != NULL) {
        if (p > json && p[-1] == '"' && p[klen] == '"') {
            const char* q = p + klen + 1;
            while (*q == ' ' || *q == '\t' || *q == '\n' || *q == '\r') q++;
            if (*q == ':') {
                q++;
                while (*q == ' ' || *q == '\t' || *q == '\n' || *q == '\r') q++;
                return q;
            }
        }
        p += klen;
    }
    return NULL;
}

uint64_t axiom_json_get_u64(const char* json, const char* key) {
    const char* q = ax_json_find_val(json, key);
    if (!q) return 0;
    uint64_t v = 0;
    while ((unsigned char)(*q - '0') <= 9u) {
        v = v * 10ULL + (uint64_t)(*q - '0');
        q++;
    }
    return v;
}

const char* axiom_json_get_str(const char* json, const char* key) {
    const char* q = ax_json_find_val(json, key);
    if (!q || *q != '"') return "";
    q++;
    const char* end = strchr(q, '"');
    if (!end) return "";
    size_t n = (size_t)(end - q);
    char* out = ax_json_alloc_str(n);
    if (!out) return "";
    memcpy(out, q, n);
    out[n] = '\0';
    return out;
}

typedef struct {
    char* key;
    uint32_t key_len;
    uint8_t kind;
    uint64_t num_val;
    char* str_val;
} AxJsonField;

typedef struct {
    AxJsonField* fields;
    uint64_t count;
    uint64_t cap;
    uint8_t valid;
} AxJsonDoc;

static inline const char* ax_json_skip_ws(const char* p) {
    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r') p++;
    return p;
}

static const char* ax_json_skip_value(const char* p, int depth);

static const char* ax_json_skip_string(const char* p) {
    if (*p != '"') return NULL;
    p++;
    while (*p) {
        unsigned char c = (unsigned char)*p;
        if (c == '"') return p + 1;
        if (c < 0x20) return NULL;
        if (c == '\\') {
            p++;
            if (!*p) return NULL;
            if (*p == 'u') {
                for (int i = 1; i <= 4; i++) {
                    char h = p[i];
                    if (!((h >= '0' && h <= '9') || (h >= 'a' && h <= 'f') || (h >= 'A' && h <= 'F'))) return NULL;
                }
                p += 5;
                continue;
            }
            if (!(*p == '"' || *p == '\\' || *p == '/' || *p == 'b' || *p == 'f' || *p == 'n' || *p == 'r' || *p == 't')) return NULL;
        }
        p++;
    }
    return NULL;
}

static const char* ax_json_skip_value(const char* p, int depth) {
    if (depth > 64) return NULL;
    p = ax_json_skip_ws(p);
    if (*p == '"') return ax_json_skip_string(p);
    if (*p == '{') {
        p = ax_json_skip_ws(p + 1);
        if (*p == '}') return p + 1;
        for (;;) {
            p = ax_json_skip_string(p);
            if (!p) return NULL;
            p = ax_json_skip_ws(p);
            if (*p != ':') return NULL;
            p = ax_json_skip_value(p + 1, depth + 1);
            if (!p) return NULL;
            p = ax_json_skip_ws(p);
            if (*p == '}') return p + 1;
            if (*p != ',') return NULL;
            p = ax_json_skip_ws(p + 1);
        }
    }
    if (*p == '[') {
        p = ax_json_skip_ws(p + 1);
        if (*p == ']') return p + 1;
        for (;;) {
            p = ax_json_skip_value(p, depth + 1);
            if (!p) return NULL;
            p = ax_json_skip_ws(p);
            if (*p == ']') return p + 1;
            if (*p != ',') return NULL;
            p = ax_json_skip_ws(p + 1);
        }
    }
    if (strncmp(p, "true", 4) == 0) return p + 4;
    if (strncmp(p, "false", 5) == 0) return p + 5;
    if (strncmp(p, "null", 4) == 0) return p + 4;
    if (*p == '-' || ((unsigned char)(*p - '0') <= 9u)) {
        if (*p == '-') p++;
        if (!((unsigned char)(*p - '0') <= 9u)) return NULL;
        while ((unsigned char)(*p - '0') <= 9u) p++;
        if (*p == '.') {
            p++;
            if (!((unsigned char)(*p - '0') <= 9u)) return NULL;
            while ((unsigned char)(*p - '0') <= 9u) p++;
        }
        if (*p == 'e' || *p == 'E') {
            p++;
            if (*p == '+' || *p == '-') p++;
            if (!((unsigned char)(*p - '0') <= 9u)) return NULL;
            while ((unsigned char)(*p - '0') <= 9u) p++;
        }
        return p;
    }
    return NULL;
}

static void ax_json_doc_push(AxJsonDoc* doc, const char* k, size_t klen, uint8_t kind, uint64_t num, const char* s, size_t slen) {
    if (doc->count == doc->cap) {
        uint64_t nc = doc->cap == 0 ? 16 : doc->cap * 2;
        doc->fields = (AxJsonField*)realloc(doc->fields, (size_t)nc * sizeof(AxJsonField));
        doc->cap = nc;
    }
    AxJsonField* f = &doc->fields[doc->count++];
    f->key = (char*)malloc(klen + 1);
    memcpy(f->key, k, klen);
    f->key[klen] = '\0';
    f->key_len = (uint32_t)klen;
    f->kind = kind;
    f->num_val = num;
    if (s) {
        f->str_val = (char*)malloc(slen + 1);
        memcpy(f->str_val, s, slen);
        f->str_val[slen] = '\0';
    } else {
        f->str_val = NULL;
    }
}


void* axiom_json_parse(const char* json) {
    AxJsonDoc* doc = (AxJsonDoc*)calloc(1, sizeof(AxJsonDoc));
    if (doc) ax_mem_track_alloc();
    if (!doc || !json) return doc;
    const char* p = ax_json_skip_ws(json);
    if (*p != '{') {
        const char* end = ax_json_skip_value(p, 0);
        if (end && *ax_json_skip_ws(end) == '\0') doc->valid = 1;
        return doc;
    }
    p = ax_json_skip_ws(p + 1);
    if (*p == '}') {
        if (*ax_json_skip_ws(p + 1) == '\0') doc->valid = 1;
        return doc;
    }
    for (;;) {
        if (*p != '"') return doc;
        const char* ks = p + 1;
        const char* ke = ax_json_skip_string(p);
        if (!ke) return doc;
        size_t klen = (size_t)((ke - 1) - ks);
        p = ax_json_skip_ws(ke);
        if (*p != ':') return doc;
        p = ax_json_skip_ws(p + 1);
        if (*p == '"') {
            const char* vs = p + 1;
            const char* ve = ax_json_skip_string(p);
            if (!ve) return doc;
            ax_json_doc_push(doc, ks, klen, 2, 0, vs, (size_t)((ve - 1) - vs));
            p = ve;
        } else if (strncmp(p, "true", 4) == 0) {
            ax_json_doc_push(doc, ks, klen, 3, 1, NULL, 0);
            p += 4;
        } else if (strncmp(p, "false", 5) == 0) {
            ax_json_doc_push(doc, ks, klen, 3, 0, NULL, 0);
            p += 5;
        } else if (strncmp(p, "null", 4) == 0) {
            ax_json_doc_push(doc, ks, klen, 4, 0, NULL, 0);
            p += 4;
        } else if ((unsigned char)(*p - '0') <= 9u) {
            uint64_t v = 0;
            const char* np = p;
            while ((unsigned char)(*np - '0') <= 9u) {
                v = v * 10ULL + (uint64_t)(*np - '0');
                np++;
            }
            const char* ve = ax_json_skip_value(p, 0);
            if (!ve) return doc;
            ax_json_doc_push(doc, ks, klen, 1, v, NULL, 0);
            p = ve;
        } else {
            const char* ve = ax_json_skip_value(p, 0);
            if (!ve) return doc;
            ax_json_doc_push(doc, ks, klen, 5, 0, NULL, 0);
            p = ve;
        }
        p = ax_json_skip_ws(p);
        if (*p == '}') {
            if (*ax_json_skip_ws(p + 1) == '\0') doc->valid = 1;
            return doc;
        }
        if (*p != ',') return doc;
        p = ax_json_skip_ws(p + 1);
    }
}

void axiom_json_doc_drop(void* dp) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc) return;
    for (uint64_t i = 0; i < doc->count; i++) {
        free(doc->fields[i].key);
        free(doc->fields[i].str_val);
    }
    free(doc->fields);
    free(doc);
    ax_mem_track_free();
}

uint64_t axiom_json_doc_is_valid(void* dp) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    return doc ? (uint64_t)(doc->valid != 0) : 0;
}

uint64_t axiom_json_doc_len(void* dp) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    return doc ? doc->count : 0;
}

uint64_t axiom_json_doc_has(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !key) return 0;
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) return 1;
    }
    return 0;
}

uint64_t axiom_json_doc_get_u64(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !key) return 0;
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            return doc->fields[i].num_val;
        }
    }
    return 0;
}

const char* ax_json_doc_borrow_str(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !key) return "";
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            return doc->fields[i].str_val ? doc->fields[i].str_val : "";
        }
    }
    return "";
}

const char* axiom_json_doc_get_str(void* dp, const char* key) {
    // An Axiom str may outlive its document, even across a function return.
    const char* value = ax_json_doc_borrow_str(dp, key);
    return axiom_str_slice(value, 0, strlen(value));
}

uint64_t axiom_json_doc_get_bool(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !key) return 0;
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            return doc->fields[i].num_val != 0 ? 1 : 0;
        }
    }
    return 0;
}

