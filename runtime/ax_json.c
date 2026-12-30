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
    if (!((unsigned char)(*q - '0') <= 9u)) return 0;
    if (*q == '0' && ((unsigned char)(q[1] - '0') <= 9u)) return 0;
    uint64_t v = 0;
    while ((unsigned char)(*q - '0') <= 9u) {
        uint64_t d = (uint64_t)(*q - '0');
        if (v > (UINT64_MAX - d) / 10ULL) return 0;
        v = v * 10ULL + d;
        q++;
    }
    if (*q == '.' || *q == 'e' || *q == 'E') return 0;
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
    size_t key_len;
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

static inline int ax_json_hex_val(char h) {
    if (h >= '0' && h <= '9') return h - '0';
    if (h >= 'a' && h <= 'f') return 10 + (h - 'a');
    if (h >= 'A' && h <= 'F') return 10 + (h - 'A');
    return -1;
}

static int ax_json_parse_hex4(const char* p, uint32_t* out) {
    uint32_t v = 0;
    for (int i = 0; i < 4; i++) {
        int d = ax_json_hex_val(p[i]);
        if (d < 0) return 0;
        v = (v << 4) | (uint32_t)d;
    }
    *out = v;
    return 1;
}

static size_t ax_json_encode_utf8(uint32_t cp, char* dst) {
    if (cp <= 0x7Fu) {
        dst[0] = (char)cp;
        return 1;
    }
    if (cp <= 0x7FFu) {
        dst[0] = (char)(0xC0u | (cp >> 6));
        dst[1] = (char)(0x80u | (cp & 0x3Fu));
        return 2;
    }
    if (cp <= 0xFFFFu) {
        dst[0] = (char)(0xE0u | (cp >> 12));
        dst[1] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
        dst[2] = (char)(0x80u | (cp & 0x3Fu));
        return 3;
    }
    dst[0] = (char)(0xF0u | (cp >> 18));
    dst[1] = (char)(0x80u | ((cp >> 12) & 0x3Fu));
    dst[2] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
    dst[3] = (char)(0x80u | (cp & 0x3Fu));
    return 4;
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
                uint32_t cp = 0;
                if (!ax_json_parse_hex4(p + 1, &cp)) return NULL;
                p += 5;
                if (cp >= 0xD800u && cp <= 0xDBFFu) {
                    if (p[0] != '\\' || p[1] != 'u') return NULL;
                    uint32_t lo = 0;
                    if (!ax_json_parse_hex4(p + 2, &lo)) return NULL;
                    if (lo < 0xDC00u || lo > 0xDFFFu) return NULL;
                    p += 6;
                } else if (cp >= 0xDC00u && cp <= 0xDFFFu) {
                    return NULL;
                }
                continue;
            }
            if (!(*p == '"' || *p == '\\' || *p == '/' || *p == 'b' || *p == 'f' || *p == 'n' || *p == 'r' || *p == 't')) return NULL;
        }
        p++;
    }
    return NULL;
}

// Decodes a validated JSON string literal `[start..end)` (where `start` points to the opening `"`
// and `end` points one past the closing `"`) into a newly heap-allocated UTF-8 string.
static char* ax_json_decode_string(const char* start, const char* end, size_t* out_len) {
    if (!start || !end || end < start + 2 || *start != '"' || end[-1] != '"') return NULL;
    const char* p = start + 1;
    const char* limit = end - 1;
    size_t raw_len = (size_t)(limit - p);
    char* buf = (char*)malloc(raw_len + 1);
    if (!buf) return NULL;
    size_t w = 0;
    while (p < limit) {
        unsigned char c = (unsigned char)*p;
        if (c != '\\') {
            buf[w++] = (char)c;
            p++;
            continue;
        }
        p++;
        if (p >= limit) {
            free(buf);
            return NULL;
        }
        switch (*p) {
            case '"':  buf[w++] = '"';  p++; break;
            case '\\': buf[w++] = '\\'; p++; break;
            case '/':  buf[w++] = '/';  p++; break;
            case 'b':  buf[w++] = '\b'; p++; break;
            case 'f':  buf[w++] = '\f'; p++; break;
            case 'n':  buf[w++] = '\n'; p++; break;
            case 'r':  buf[w++] = '\r'; p++; break;
            case 't':  buf[w++] = '\t'; p++; break;
            case 'u': {
                uint32_t cp = 0;
                if (p + 5 > limit || !ax_json_parse_hex4(p + 1, &cp)) {
                    free(buf);
                    return NULL;
                }
                p += 5;
                if (cp >= 0xD800u && cp <= 0xDBFFu) {
                    uint32_t lo = 0;
                    if (p + 6 > limit || p[0] != '\\' || p[1] != 'u' || !ax_json_parse_hex4(p + 2, &lo) || lo < 0xDC00u || lo > 0xDFFFu) {
                        free(buf);
                        return NULL;
                    }
                    p += 6;
                    cp = 0x10000u + (((cp - 0xD800u) << 10) | (lo - 0xDC00u));
                } else if (cp >= 0xDC00u && cp <= 0xDFFFu) {
                    free(buf);
                    return NULL;
                }
                w += ax_json_encode_utf8(cp, buf + w);
                break;
            }
            default:
                free(buf);
                return NULL;
        }
    }
    buf[w] = '\0';
    if (out_len) *out_len = w;
    return buf;
}

static const char* ax_json_skip_number(const char* p) {
    if (*p == '-') p++;
    if (*p == '0') {
        p++;
    } else if (*p >= '1' && *p <= '9') {
        while ((unsigned char)(*p - '0') <= 9u) p++;
    } else {
        return NULL;
    }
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
        return ax_json_skip_number(p);
    }
    return NULL;
}

// Takes ownership of heap-allocated `key` and optional `str_val`. Overwrites in place on
// duplicate keys (last-wins, deduplicated `len()`). Frees both buffers on allocation failure.
static int ax_json_doc_set(AxJsonDoc* doc, char* key, size_t klen, uint8_t kind, uint64_t num, char* str_val) {
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            free(key);
            free(doc->fields[i].str_val);
            doc->fields[i].kind = kind;
            doc->fields[i].num_val = num;
            doc->fields[i].str_val = str_val;
            return 1;
        }
    }
    if (doc->count == doc->cap) {
        uint64_t nc = doc->cap == 0 ? 16 : doc->cap * 2;
        if (nc < doc->cap || nc > SIZE_MAX / sizeof(AxJsonField)) {
            free(key);
            free(str_val);
            return 0;
        }
        AxJsonField* nf = (AxJsonField*)realloc(doc->fields, (size_t)nc * sizeof(AxJsonField));
        if (!nf) {
            free(key);
            free(str_val);
            return 0;
        }
        doc->fields = nf;
        doc->cap = nc;
    }
    AxJsonField* f = &doc->fields[doc->count++];
    f->key = key;
    f->key_len = klen;
    f->kind = kind;
    f->num_val = num;
    f->str_val = str_val;
    return 1;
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
        const char* ke = ax_json_skip_string(p);
        if (!ke) return doc;
        size_t klen = 0;
        char* key = ax_json_decode_string(p, ke, &klen);
        if (!key) return doc;
        p = ax_json_skip_ws(ke);
        if (*p != ':') {
            free(key);
            return doc;
        }
        p = ax_json_skip_ws(p + 1);
        if (*p == '"') {
            const char* ve = ax_json_skip_string(p);
            if (!ve) {
                free(key);
                return doc;
            }
            char* sval = ax_json_decode_string(p, ve, NULL);
            if (!sval) {
                free(key);
                return doc;
            }
            if (!ax_json_doc_set(doc, key, klen, 2, 0, sval)) return doc;
            p = ve;
        } else if (strncmp(p, "true", 4) == 0) {
            if (!ax_json_doc_set(doc, key, klen, 3, 1, NULL)) return doc;
            p += 4;
        } else if (strncmp(p, "false", 5) == 0) {
            if (!ax_json_doc_set(doc, key, klen, 3, 0, NULL)) return doc;
            p += 5;
        } else if (strncmp(p, "null", 4) == 0) {
            if (!ax_json_doc_set(doc, key, klen, 4, 0, NULL)) return doc;
            p += 4;
        } else if (*p == '-' || ((unsigned char)(*p - '0') <= 9u)) {
            const char* ve = ax_json_skip_number(p);
            if (!ve) {
                free(key);
                return doc;
            }
            int is_u64 = (*p != '-');
            uint64_t v = 0;
            if (is_u64) {
                for (const char* np = p; np < ve; np++) {
                    unsigned char ch = (unsigned char)*np;
                    if (ch < '0' || ch > '9') {
                        is_u64 = 0;
                        break;
                    }
                    uint64_t d = (uint64_t)(ch - '0');
                    if (v > (UINT64_MAX - d) / 10ULL) {
                        is_u64 = 0;
                        break;
                    }
                    v = v * 10ULL + d;
                }
            }
            if (!ax_json_doc_set(doc, key, klen, is_u64 ? 1 : 5, is_u64 ? v : 0, NULL)) return doc;
            p = ve;
        } else {
            const char* ve = ax_json_skip_value(p, 0);
            if (!ve) {
                free(key);
                return doc;
            }
            if (!ax_json_doc_set(doc, key, klen, 5, 0, NULL)) return doc;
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
    return (doc && doc->valid) ? doc->count : 0;
}

uint64_t axiom_json_doc_has(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !doc->valid || !key) return 0;
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) return 1;
    }
    return 0;
}

uint64_t axiom_json_doc_get_u64(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !doc->valid || !key) return 0;
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            return doc->fields[i].kind == 1 ? doc->fields[i].num_val : 0;
        }
    }
    return 0;
}

const char* ax_json_doc_borrow_str(void* dp, const char* key) {
    AxJsonDoc* doc = (AxJsonDoc*)dp;
    if (!doc || !doc->valid || !key) return "";
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            return (doc->fields[i].kind == 2 && doc->fields[i].str_val) ? doc->fields[i].str_val : "";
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
    if (!doc || !doc->valid || !key) return 0;
    size_t klen = strlen(key);
    for (uint64_t i = 0; i < doc->count; i++) {
        if (doc->fields[i].key_len == klen && memcmp(doc->fields[i].key, key, klen) == 0) {
            return (doc->fields[i].kind == 3 && doc->fields[i].num_val != 0) ? 1 : 0;
        }
    }
    return 0;
}

