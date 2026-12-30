// Direct backends pass scalar bits (including f64 and borrowed string pointers)
// as 64-bit words. Only insert and fill_seq need a variable-width argument.
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint64_t len, capacity, width;
    uint64_t** columns;
} AxTable;

typedef struct AxTables {
    size_t count;
    AxTable tables[];
} AxTables;

extern AxTables** axiom_table_slot(void);
extern _Noreturn void axiom_integer_fault(int);

// Keep a row operation atomic with respect to concurrent growth, even when a
// different table forces the registry itself to move.
static pthread_mutex_t tables_lock = PTHREAD_MUTEX_INITIALIZER;

static _Noreturn void fail(int code) {
    pthread_mutex_unlock(&tables_lock);
    axiom_integer_fault(code);
}

static AxTable* acquire(uint64_t id, uint64_t width) {
    pthread_mutex_lock(&tables_lock);
    AxTables** slot = axiom_table_slot();
    AxTables* set = *slot;
    if (!set || id >= set->count) {
        if (id >= (SIZE_MAX - sizeof(AxTables)) / sizeof(AxTable)) fail(5);
        size_t old = set ? set->count : 0;
        set = realloc(set, sizeof(AxTables) + (id + 1) * sizeof(AxTable));
        if (!set) fail(5);
        memset(set->tables + old, 0, (id + 1 - old) * sizeof(AxTable));
        set->count = id + 1;
        *slot = set;
    }
    AxTable* t = &set->tables[id];
    if (!t->columns) {
        t->columns = calloc(width ? width : 1, sizeof(uint64_t*));
        if (!t->columns) fail(5);
        t->width = width;
    }
    if (t->width != width) fail(4);
    return t;
}

void axiom_tables_drop(AxTables* set) {
    for (size_t i = 0; i < set->count; i++) {
        AxTable* t = &set->tables[i];
        for (size_t c = 0; c < t->width; c++) free(t->columns[c]);
        free(t->columns);
    }
    free(set);
}

static void reserve(AxTable* t, uint64_t n) {
    if (n <= t->capacity) return;
    if (n > SIZE_MAX / sizeof(uint64_t)) fail(5);
    for (size_t c = 0; c < t->width; c++) {
        uint64_t* data = realloc(t->columns[c], n * sizeof(uint64_t));
        if (!data) fail(5);
        t->columns[c] = data;
    }
    t->capacity = n;
}

uint64_t axiom_table_insert(uint64_t id, uint64_t width, const uint64_t* row) {
    AxTable* t = acquire(id, width);
    if (t->len == t->capacity) reserve(t, t->capacity ? t->capacity * 2 : 1024);
    uint64_t key = t->len++;
    for (size_t c = 0; c < width; c++) t->columns[c][key] = row[c];
    pthread_mutex_unlock(&tables_lock);
    return key;
}

uint64_t axiom_table_load(uint64_t id, uint64_t width, uint64_t col, uint64_t key) {
    AxTable* t = acquire(id, width);
    if (col >= width || key >= t->len) fail(4);
    uint64_t value = t->columns[col][key];
    pthread_mutex_unlock(&tables_lock);
    return value;
}

void axiom_table_store(uint64_t id, uint64_t width, uint64_t col, uint64_t key, uint64_t value) {
    AxTable* t = acquire(id, width);
    if (col >= width || key >= t->len) fail(4);
    t->columns[col][key] = value;
    pthread_mutex_unlock(&tables_lock);
}

uint64_t axiom_table_len(uint64_t id, uint64_t width) {
    uint64_t len = acquire(id, width)->len;
    pthread_mutex_unlock(&tables_lock);
    return len;
}

void axiom_table_clear(uint64_t id, uint64_t width) {
    acquire(id, width)->len = 0;
    pthread_mutex_unlock(&tables_lock);
}

void axiom_table_reserve(uint64_t id, uint64_t width, uint64_t n) {
    reserve(acquire(id, width), n);
    pthread_mutex_unlock(&tables_lock);
}

void axiom_table_fill_seq(uint64_t id, uint64_t width, uint64_t n, uint64_t start,
                          const uint64_t* kinds) {
    AxTable* t = acquire(id, width);
    reserve(t, n);
    for (size_t c = 0; c < width; c++) {
        uint64_t* data = t->columns[c];
        // LLVM overwrites only integer columns. Initialize other columns only
        // for newly exposed rows, so no read sees uninitialized bits.
        if (kinds[c] == 0) {
            for (size_t i = 0; i < n; i++) data[i] = start + i;
        } else {
            uint64_t value = kinds[c] == 1 ? (uintptr_t)"" : 0;
            for (size_t i = t->len; i < n; i++) data[i] = value;
        }
    }
    t->len = n;
    pthread_mutex_unlock(&tables_lock);
}

uint64_t axiom_table_sum(uint64_t id, uint64_t width, uint64_t col) {
    AxTable* t = acquire(id, width);
    if (col >= width) fail(4);
    uint64_t sum = 0;
    for (size_t i = 0; i < t->len; i++) sum += t->columns[col][i];
    pthread_mutex_unlock(&tables_lock);
    return sum;
}

void axiom_table_add_all(uint64_t id, uint64_t width, uint64_t col, uint64_t delta) {
    AxTable* t = acquire(id, width);
    if (col >= width) fail(4);
    for (size_t i = 0; i < t->len; i++) t->columns[col][i] += delta;
    pthread_mutex_unlock(&tables_lock);
}
