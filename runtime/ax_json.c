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
    uint64_t* buckets;
    uint64_t bucket_cap;
    uint64_t hash_seed;
    uint32_t jit_slot;
    uint8_t valid;
} AxJsonDoc;

static inline uint64_t ax_json_mix64(uint64_t x) {
    x ^= x >> 30;
    x *= 0xBF58476D1CE4E5B9ULL;
    x ^= x >> 27;
    x *= 0x94D049BB133111EBULL;
    x ^= x >> 31;
    return x;
}

static inline uint64_t ax_json_hash_key(const char* key, size_t len, uint64_t seed) {
    uint64_t h = seed ^ ((uint64_t)len * 0x9E3779B97F4A7C15ULL);
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)(unsigned char)key[i];
        h *= 0x100000001B3ULL;
    }
    return ax_json_mix64(h);
}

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
                if (!ax_json_parse_hex4(p + 1, &cp) || cp == 0u) return NULL;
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
                if (p + 5 > limit || !ax_json_parse_hex4(p + 1, &cp) || cp == 0u) {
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

static int ax_json_doc_rehash(AxJsonDoc* doc, uint64_t new_cap) {
    if (new_cap == 0 || new_cap > SIZE_MAX / sizeof(uint64_t)) return 0;
    uint64_t* nb = (uint64_t*)calloc((size_t)new_cap, sizeof(uint64_t));
    if (!nb) return 0;
    uint64_t mask = new_cap - 1;
    for (uint64_t i = 0; i < doc->count; i++) {
        uint64_t slot = ax_json_hash_key(doc->fields[i].key, doc->fields[i].key_len, doc->hash_seed) & mask;
        while (nb[slot] != 0) slot = (slot + 1) & mask;
        nb[slot] = i + 1;
    }
    free(doc->buckets);
    doc->buckets = nb;
    doc->bucket_cap = new_cap;
    return 1;
}

// Takes ownership of heap-allocated `key` and optional `str_val`. Overwrites in place on
// duplicate keys (last-wins, deduplicated `len()`). Frees both buffers on allocation failure.
static int ax_json_doc_set(AxJsonDoc* doc, char* key, size_t klen, uint8_t kind, uint64_t num, char* str_val) {
    uint64_t hash = ax_json_hash_key(key, klen, doc->hash_seed);
    if (doc->bucket_cap > 0) {
        uint64_t mask = doc->bucket_cap - 1;
        uint64_t slot = hash & mask;
        while (doc->buckets[slot] != 0) {
            uint64_t idx = doc->buckets[slot] - 1;
            if (doc->fields[idx].key_len == klen && memcmp(doc->fields[idx].key, key, klen) == 0) {
                free(key);
                free(doc->fields[idx].str_val);
                doc->fields[idx].kind = kind;
                doc->fields[idx].num_val = num;
                doc->fields[idx].str_val = str_val;
                return 1;
            }
            slot = (slot + 1) & mask;
        }
    }
    if ((doc->count + 1) * 2 > doc->bucket_cap) {
        uint64_t nbcap = doc->bucket_cap == 0 ? 32 : doc->bucket_cap * 2;
        if (nbcap <= doc->bucket_cap || !ax_json_doc_rehash(doc, nbcap)) {
            free(key);
            free(str_val);
            return 0;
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
    uint64_t idx = doc->count++;
    AxJsonField* f = &doc->fields[idx];
    f->key = key;
    f->key_len = klen;
    f->kind = kind;
    f->num_val = num;
    f->str_val = str_val;

    uint64_t mask = doc->bucket_cap - 1;
    uint64_t slot = hash & mask;
    while (doc->buckets[slot] != 0) slot = (slot + 1) & mask;
    doc->buckets[slot] = idx + 1;
    return 1;
}

void axiom_json_doc_drop(void* dp);

// A copied JsonDoc can outlive its vector slot. Give the opaque handle a generation
// so that allocator reuse never makes a borrow refer to a different document.
// The language guarantees exclusive ownership at drop, including across tasks.
typedef struct {
    AxJsonDoc* doc;
    uint32_t generation, next;
} AxDocSlot;

static pthread_mutex_t ax_doc_lock = PTHREAD_MUTEX_INITIALIZER;
static AxDocSlot* ax_docs;
static uint32_t ax_doc_capacity, ax_doc_free;

static void* ax_doc_register(AxJsonDoc* doc) {
    pthread_mutex_lock(&ax_doc_lock);
    if (!ax_doc_free) {
        uint32_t n = ax_doc_capacity ? ax_doc_capacity * 2 : 64;
        AxDocSlot* slots = n ? realloc(ax_docs, (size_t)n * sizeof(*slots)) : NULL;
        if (!slots) {
            pthread_mutex_unlock(&ax_doc_lock);
            return NULL;
        }
        ax_docs = slots;
        for (uint32_t i = ax_doc_capacity; i < n; ++i) {
            slots[i] = (AxDocSlot){ .next = ax_doc_free };
            ax_doc_free = i + 1;
        }
        ax_doc_capacity = n;
    }
    uint32_t id = ax_doc_free;
    AxDocSlot* slot = &ax_docs[id - 1];
    ax_doc_free = slot->next;
    slot->doc = doc;
    uintptr_t handle = ((uint64_t)++slot->generation << 32) | id;
    pthread_mutex_unlock(&ax_doc_lock);
    return (void*)handle;
}

static AxJsonDoc* ax_doc_lookup(void* handle, int take) {
    if (!handle) return NULL;
    uint64_t key = (uintptr_t)handle;
    uint32_t id = (uint32_t)key;
    pthread_mutex_lock(&ax_doc_lock);
    AxDocSlot* slot = id && id <= ax_doc_capacity ? &ax_docs[id - 1] : NULL;
    AxJsonDoc* doc = slot && slot->generation == key >> 32 ? slot->doc : NULL;
    if (doc && take) {
        slot->doc = NULL;
        if (slot->generation != UINT32_MAX) {
            slot->next = ax_doc_free;
            ax_doc_free = id;
        }
    }
    pthread_mutex_unlock(&ax_doc_lock);
    if (!doc) axiom_fault(9);
    return doc;
}

static void ax_doc_parse(AxJsonDoc* doc, const char* json) {
    // No JSON has a NUL in it.
    if (!json || ax_str_size(json) != strlen(json)) return;
    const char* p = ax_json_skip_ws(json);
    if (*p != '{') {
        const char* end = ax_json_skip_value(p, 0);
        if (end && *ax_json_skip_ws(end) == '\0') doc->valid = 1;
        return;
    }
    p = ax_json_skip_ws(p + 1);
    if (*p == '}') {
        if (*ax_json_skip_ws(p + 1) == '\0') doc->valid = 1;
        return;
    }
    for (;;) {
        if (*p != '"') return;
        const char* ke = ax_json_skip_string(p);
        if (!ke) return;
        size_t klen = 0;
        char* key = ax_json_decode_string(p, ke, &klen);
        if (!key) return;
        p = ax_json_skip_ws(ke);
        if (*p != ':') {
            free(key);
            return;
        }
        p = ax_json_skip_ws(p + 1);
        if (*p == '"') {
            const char* ve = ax_json_skip_string(p);
            if (!ve) {
                free(key);
                return;
            }
            char* sval = ax_json_decode_string(p, ve, NULL);
            if (!sval) {
                free(key);
                return;
            }
            if (!ax_json_doc_set(doc, key, klen, 2, 0, sval)) return;
            p = ve;
        } else if (strncmp(p, "true", 4) == 0) {
            if (!ax_json_doc_set(doc, key, klen, 3, 1, NULL)) return;
            p += 4;
        } else if (strncmp(p, "false", 5) == 0) {
            if (!ax_json_doc_set(doc, key, klen, 3, 0, NULL)) return;
            p += 5;
        } else if (strncmp(p, "null", 4) == 0) {
            if (!ax_json_doc_set(doc, key, klen, 4, 0, NULL)) return;
            p += 4;
        } else if (*p == '-' || ((unsigned char)(*p - '0') <= 9u)) {
            const char* ve = ax_json_skip_number(p);
            if (!ve) {
                free(key);
                return;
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
            if (!ax_json_doc_set(doc, key, klen, is_u64 ? 1 : 5, is_u64 ? v : 0, NULL)) return;
            p = ve;
        } else {
            const char* ve = ax_json_skip_value(p, 0);
            if (!ve) {
                free(key);
                return;
            }
            if (!ax_json_doc_set(doc, key, klen, 5, 0, NULL)) return;
            p = ve;
        }
        p = ax_json_skip_ws(p);
        if (*p == '}') {
            if (*ax_json_skip_ws(p + 1) == '\0') doc->valid = 1;
            return;
        }
        if (*p != ',') return;
        p = ax_json_skip_ws(p + 1);
    }
}

void* axiom_json_parse(const char* json) {
    AxJsonDoc* doc = calloc(1, sizeof(*doc));
    if (!doc) return NULL;
    void* handle = ax_doc_register(doc);
    if (!handle) {
        free(doc);
        return NULL;
    }
    ax_handle_open(handle, &doc->jit_slot, axiom_json_doc_drop);
    doc->hash_seed = ax_json_mix64((uintptr_t)doc ^ ax_platform_timer_us() ^ 0x9E3779B97F4A7C15ULL);
    ax_doc_parse(doc, json);
    return handle;
}

void axiom_json_doc_drop(void* dp) {
    AxJsonDoc* doc = ax_doc_lookup(dp, 1);
    if (!doc) return;
    for (uint64_t i = 0; i < doc->count; i++) {
        free(doc->fields[i].key);
        free(doc->fields[i].str_val);
    }
    free(doc->fields);
    free(doc->buckets);
    ax_handle_close(dp, &doc->jit_slot);
    free(doc);
}

static const AxJsonField* ax_json_doc_find(const AxJsonDoc* doc, const char* key) {
    if (!doc || !doc->valid || !key || doc->bucket_cap == 0) return NULL;
    size_t klen = ax_str_size(key);
    uint64_t mask = doc->bucket_cap - 1;
    uint64_t slot = ax_json_hash_key(key, klen, doc->hash_seed) & mask;
    while (doc->buckets[slot] != 0) {
        uint64_t idx = doc->buckets[slot] - 1;
        if (doc->fields[idx].key_len == klen && memcmp(doc->fields[idx].key, key, klen) == 0) {
            return &doc->fields[idx];
        }
        slot = (slot + 1) & mask;
    }
    return NULL;
}

uint64_t axiom_json_doc_is_valid(void* dp) {
    AxJsonDoc* doc = ax_doc_lookup(dp, 0);
    return doc ? (uint64_t)(doc->valid != 0) : 0;
}

uint64_t axiom_json_doc_len(void* dp) {
    AxJsonDoc* doc = ax_doc_lookup(dp, 0);
    return (doc && doc->valid) ? doc->count : 0;
}

uint64_t axiom_json_doc_has(void* dp, const char* key) {
    return ax_json_doc_find(ax_doc_lookup(dp, 0), key) != NULL ? 1 : 0;
}

uint64_t axiom_json_doc_get_u64(void* dp, const char* key) {
    const AxJsonField* f = ax_json_doc_find(ax_doc_lookup(dp, 0), key);
    return (f && f->kind == 1) ? f->num_val : 0;
}

const char* ax_json_doc_borrow_str(void* dp, const char* key) {
    const AxJsonField* f = ax_json_doc_find(ax_doc_lookup(dp, 0), key);
    return (f && f->kind == 2 && f->str_val) ? f->str_val : "";
}

const char* axiom_json_doc_get_str(void* dp, const char* key) {
    // An Axiom str may outlive its document, even across a function return.
    const char* value = ax_json_doc_borrow_str(dp, key);
    return axiom_str_slice(value, 0, strlen(value));
}

uint64_t axiom_json_doc_get_bool(void* dp, const char* key) {
    const AxJsonField* f = ax_json_doc_find(ax_doc_lookup(dp, 0), key);
    return (f && f->kind == 3 && f->num_val != 0) ? 1 : 0;
}

