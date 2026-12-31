// Included once per SQL adapter. Use the same ID allocator as scalar fields.
#include <stdint.h>
#include "result.h"

#ifndef SQL
#define SQL(name) axpg_##name
#endif

static long long sql_id(void) {
    pthread_mutex_lock(&field_lock);
    long long id = last_id < LLONG_MAX ? ++last_id : -3;
    pthread_mutex_unlock(&field_lock);
    return id;
}

enum { SQL_NULL, SQL_INTEGER, SQL_REAL, SQL_TEXT, SQL_BLOB, SQL_BOOLEAN };
typedef struct {
    int kind, length;
    unsigned char *data;
    union { long long integer; double real; } number;
} Cell;

typedef struct {
    long long id;
    int rows, columns;
    size_t capacity;
    Cell *cells;
} Rows;

static Rows results[64];
static pthread_mutex_t rows_lock = PTHREAD_MUTEX_INITIALIZER;

// Reserve before executing a write. A negative ID hides an unfinished result.
static Rows *reserve_rows(void) {
    pthread_mutex_lock(&rows_lock);
    Rows *out = NULL;
    for (size_t i = 0; i < sizeof results / sizeof *results; i++) {
        if (!results[i].id) {
            out = &results[i];
            out->id = -1;
            break;
        }
    }
    pthread_mutex_unlock(&rows_lock);
    return out;
}

static Cell *append_row(Rows *r) {
    if (r->rows == INT_MAX || r->columns <= 0) return NULL;
    if ((size_t)r->rows == r->capacity) {
        size_t count = r->capacity ? r->capacity * 2 : 4;
        if (count > SIZE_MAX / sizeof(Cell) / r->columns) return NULL;
        Cell *cells = (Cell *)realloc(r->cells, count * r->columns * sizeof(Cell));
        if (!cells) return NULL;
        r->cells = cells;
        r->capacity = count;
    }
    Cell *row = r->cells + (size_t)r->rows++ * r->columns;
    memset(row, 0, sizeof(Cell) * r->columns);
    return row;
}

static int set_bytes(Cell *cell, const void *data, int length) {
    if (!length) return 1;
    if (!data || length < 0) return 0;
    cell->data = (unsigned char *)malloc((size_t)length);
    if (!cell->data) return 0;
    memcpy(cell->data, data, (size_t)length);
    cell->length = length;
    return 1;
}

static void discard_rows(Rows *r) {
    for (size_t i = 0; i < (size_t)r->rows * r->columns; i++) free(r->cells[i].data);
    free(r->cells);
    pthread_mutex_lock(&rows_lock);
    *r = (Rows){0};
    pthread_mutex_unlock(&rows_lock);
}

static Rows *find_rows(long long id) {
    if (id > 0)
        for (size_t i = 0; i < sizeof results / sizeof *results; i++)
            if (results[i].id == id) return &results[i];
    return NULL;
}

int SQL(result_free)(long long id) {
    pthread_mutex_lock(&rows_lock);
    Rows *r = find_rows(id);
    if (r) r->id = -1;
    pthread_mutex_unlock(&rows_lock);
    if (!r) return -1;
    discard_rows(r);
    return 0;
}

int SQL(row_count)(long long id) {
    pthread_mutex_lock(&rows_lock);
    Rows *r = find_rows(id);
    int count = r ? r->rows : -1;
    pthread_mutex_unlock(&rows_lock);
    return count;
}

int SQL(column_count)(long long id) {
    pthread_mutex_lock(&rows_lock);
    Rows *r = find_rows(id);
    int count = r ? r->columns : -1;
    pthread_mutex_unlock(&rows_lock);
    return count;
}

// Copy only scalar metadata out of the lock. Byte reads also happen under it.
static Cell read_cell(long long id, int row, int col, int index, int *byte) {
    pthread_mutex_lock(&rows_lock);
    Rows *r = find_rows(id);
    Cell cell = {.kind = r ? -2 : -1};
    if (r && row >= 0 && row < r->rows && col >= 0 && col < r->columns) {
        cell = r->cells[(size_t)row * r->columns + col];
        if (byte && index >= 0 && index < cell.length) *byte = cell.data[index];
        cell.data = NULL;
    }
    pthread_mutex_unlock(&rows_lock);
    return cell;
}

int SQL(kind)(long long id, int row, int col) {
    return read_cell(id, row, col, 0, NULL).kind;
}

long long SQL(integer)(long long id, int row, int col) {
    Cell cell = read_cell(id, row, col, 0, NULL);
    return cell.kind == SQL_INTEGER || cell.kind == SQL_BOOLEAN ? cell.number.integer : 0;
}

double SQL(real)(long long id, int row, int col) {
    Cell cell = read_cell(id, row, col, 0, NULL);
    return cell.kind == SQL_REAL ? cell.number.real : 0;
}

int SQL(cell_len)(long long id, int row, int col) {
    Cell cell = read_cell(id, row, col, 0, NULL);
    if (cell.kind < 0) return cell.kind;
    return cell.kind == SQL_NULL ? -5 : cell.length;
}

int SQL(cell_byte)(long long id, int row, int col, int index) {
    int byte = -2;
    Cell cell = read_cell(id, row, col, index, &byte);
    if (cell.kind < 0) return cell.kind;
    return cell.kind == SQL_NULL ? -5 : byte;
}
