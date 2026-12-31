#include "sqlite.h"
#define SQL(name) axsqlite_##name
#include "../postgres/sql_session.h"
#include <sqlite3.h>
#include <string.h>

static void *connect_one(const void *path, int size) {
    sqlite3 *db = NULL;
    if (sqlite3_open_v2(path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE |
                        SQLITE_OPEN_FULLMUTEX | SQLITE_OPEN_URI, NULL) != SQLITE_OK) {
        sqlite3_close(db);
        return NULL;
    }
    // URI aliases and mode=memory cannot be identified by the input path.
    const char *filename = sqlite3_db_filename(db, "main");
    if (size > 1 && (!filename || !*filename)) {
        sqlite3_close(db);
        return NULL;
    }
    return db;
}

static void disconnect_one(void *db) { sqlite3_close(db); }

int axsqlite_open(const char *path, int size) {
    if (!path || !*path) return -1;
    return pool_open(path, size, size);
}
int axsqlite_close(int pool) { return pool_close(pool); }

// Preparing a second statement could itself apply a PRAGMA.
static int comments_only(const char *tail) {
    for (;;) {
        tail += strspn(tail, " \t\n\r\f");
        if (!*tail) return 1;
        if (!strncmp(tail, "--", 2)) {
            tail += strcspn(tail, "\n");
        } else if (!strncmp(tail, "/*", 2)) {
            const char *end = strstr(tail + 2, "*/");
            if (!end) return 1;
            tail = end + 2;
        } else {
            return 0;
        }
    }
}

static long long execute(int pool, const char *sql, const char *value, int scalar) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    sqlite3 *db = slot->conn;
    sqlite3_stmt *stmt = NULL;
    const char *tail;
    long long rows = -2;
    if (sqlite3_prepare_v2(db, sql, -1, &stmt, &tail) == SQLITE_OK && stmt &&
        comments_only(tail) &&
        sqlite3_bind_parameter_count(stmt) <= 1 &&
        (!sqlite3_bind_parameter_count(stmt) ||
         sqlite3_bind_text(stmt, 1, value, -1, SQLITE_STATIC) == SQLITE_OK)) {
        if (scalar && sqlite3_stmt_readonly(stmt)) {
            int rc = sqlite3_step(stmt);
            if (rc == SQLITE_DONE) rows = -4;
            if (rc == SQLITE_ROW) {
                if (sqlite3_column_type(stmt, 0) == SQLITE_NULL) rows = -5;
                else {
                    const void *data = sqlite3_column_blob(stmt, 0);
                    int length = sqlite3_column_bytes(stmt, 0);
                    if (data || sqlite3_errcode(db) != SQLITE_NOMEM)
                        rows = copy_field(data, length);
                }
            }
        } else if (!scalar) {
            rows = 0;
            int rc;
            while ((rc = sqlite3_step(stmt)) == SQLITE_ROW && rows < INT_MAX) rows++;
            if (rc != SQLITE_DONE) rows = -2;
        }
    }
    sqlite3_finalize(stmt);
    if (!sqlite3_get_autocommit(db)) {
        sqlite3_exec(db, "ROLLBACK", NULL, NULL, NULL);
        rows = -2;
    }
    release(slot, !sqlite3_get_autocommit(db));
    return rows;
}

int axsqlite_rows(int pool, const char *sql, const char *value) { return execute(pool, sql, value, 0); }

long long axsqlite_scalar(int pool, const char *sql, const char *value) { return execute(pool, sql, value, 1); }
int axsqlite_len(long long handle) { return field_length(handle); }
int axsqlite_byte(long long handle, int index) { return field_byte(handle, index); }
int axsqlite_free(long long handle) { return field_free(handle); }

static int driver_end(Session *s, int commit) {
    sqlite3 *db = s->slot->conn;
    // ON CONFLICT ROLLBACK can already have ended this transaction.
    if (sqlite3_get_autocommit(db)) return !commit;
    int rc = sqlite3_exec(db, commit ? "COMMIT" : "ROLLBACK", NULL, NULL, NULL);
    if (commit && !sqlite3_get_autocommit(db))
        sqlite3_exec(db, "ROLLBACK", NULL, NULL, NULL);
    s->broken = !sqlite3_get_autocommit(db);
    return rc == SQLITE_OK && !s->broken;
}

static int driver_begin(Session *s) {
    sqlite3 *db = s->slot->conn;
    if (sqlite3_exec(db, "BEGIN", NULL, NULL, NULL) == SQLITE_OK)
        return !sqlite3_get_autocommit(db);
    driver_end(s, 0);
    return 0;
}

static int guard_transaction(void *ctx, int action, const char *a, const char *b,
                             const char *db, const char *trigger) {
    (void)ctx; (void)a; (void)b; (void)db; (void)trigger;
    return action == SQLITE_TRANSACTION || action == SQLITE_SAVEPOINT ? SQLITE_DENY : SQLITE_OK;
}

static int driver_prepare(Session *s, const char *sql) {
    sqlite3 *db = s->slot->conn;
    sqlite3_stmt *stmt = NULL;
    const char *tail;
    if (sqlite3_set_authorizer(db, guard_transaction, NULL) != SQLITE_OK) return 0;
    int rc = sqlite3_prepare_v2(db, sql, -1, &stmt, &tail);
    if (rc != SQLITE_OK || !stmt || !comments_only(tail)) {
        sqlite3_finalize(stmt);
        sqlite3_set_authorizer(db, NULL, NULL);
        return 0;
    }
    s->statement = stmt;
    s->count = sqlite3_bind_parameter_count(stmt);
    return 1;
}

static int sqlite_cell(sqlite3_stmt *stmt, int col, Cell *cell) {
    int type = sqlite3_column_type(stmt, col);
    switch (type) {
    case SQLITE_NULL: return 1;
    case SQLITE_INTEGER:
        cell->kind = SQL_INTEGER;
        cell->number.integer = sqlite3_column_int64(stmt, col);
        break;
    case SQLITE_FLOAT:
        cell->kind = SQL_REAL;
        cell->number.real = sqlite3_column_double(stmt, col);
        break;
    case SQLITE_BLOB: cell->kind = SQL_BLOB; break;
    default: cell->kind = SQL_TEXT; break;
    }
    const void *bytes = sqlite3_column_blob(stmt, col);
    int length = sqlite3_column_bytes(stmt, col);
    if (!bytes && sqlite3_errcode(sqlite3_db_handle(stmt)) == SQLITE_NOMEM) return 0;
    return set_bytes(cell, bytes, length);
}

static int driver_execute(Session *s, Rows *rows) {
    sqlite3_stmt *stmt = s->statement;
    int rc = SQLITE_OK;
    for (int i = 0; i < s->count && rc == SQLITE_OK; i++)
        rc = sqlite3_bind_text(stmt, i + 1, s->values[i], -1, SQLITE_STATIC);
    if (rc == SQLITE_OK) {
        rc = sqlite3_step(stmt);
        rows->columns = sqlite3_column_count(stmt);
        while (rc == SQLITE_ROW) {
            Cell *row = append_row(rows);
            if (!row) break;
            int col = 0;
            while (col < rows->columns && sqlite_cell(stmt, col, &row[col])) col++;
            if (col != rows->columns) break;
            rc = sqlite3_step(stmt);
        }
    }
    int reset = sqlite3_reset(stmt);
    sqlite3_clear_bindings(stmt);
    return rc == SQLITE_DONE && reset == SQLITE_OK;
}

static int driver_finalize(Session *s) {
    int rc = sqlite3_finalize(s->statement);
    sqlite3_set_authorizer(s->slot->conn, NULL, NULL);
    return rc == SQLITE_OK;
}
