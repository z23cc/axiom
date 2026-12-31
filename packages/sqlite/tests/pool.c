#define _POSIX_C_SOURCE 200809L
#include "../sqlite.h"

#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

#define CHECK(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "sqlite pool line %d: %s\n", __LINE__, #expr); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

static void check_fields(int pool) {
    CHECK(axsqlite_scalar(pool, "SELECT NULL", "") == -5);
    CHECK(axsqlite_scalar(pool, "SELECT 1 WHERE 0", "") == -4);
    long long h = axsqlite_scalar(pool, "SELECT X'6100ff', 1 UNION ALL SELECT 2, 3", "");
    CHECK(h > INT_MAX);
    CHECK(h > 0 && axsqlite_len(h) == 3);
    CHECK(axsqlite_byte(h, 0) == 'a' && axsqlite_byte(h, 1) == 0);
    CHECK(axsqlite_byte(h, 2) == 255);
    CHECK(axsqlite_byte(h, -1) == -2 && axsqlite_byte(h, 3) == -2);
    CHECK(axsqlite_free(h) == 0 && axsqlite_free(h) == -1);
    long long empty = axsqlite_scalar(pool, "SELECT X''", "");
    CHECK(empty > 0 && empty != h && axsqlite_len(empty) == 0);
    CHECK(axsqlite_byte(empty, 0) == -2 && axsqlite_free(empty) == 0);
    CHECK(axsqlite_len(h) == -1 && axsqlite_byte(h, 0) == -1);
}

static void check_limit(int pool) {
    long long handles[64];
    for (int i = 0; i < 64; i++) {
        handles[i] = axsqlite_scalar(pool, "SELECT 1", "");
        CHECK(handles[i] > 0);
    }
    CHECK(axsqlite_scalar(pool, "SELECT 1", "") == -3);
    for (int i = 0; i < 64; i++) CHECK(axsqlite_free(handles[i]) == 0);
}

static void check_statement(int pool) {
    CHECK(axsqlite_prepare(pool, "SELECT 1; SELECT 2") == -2);
    long long s = axsqlite_prepare(pool,
        "SELECT ?1, ?2, 4294967297, -1.25, X'6100ff' UNION ALL SELECT ?2, ?1, 0, 0.0, X''");
    CHECK(s > INT_MAX && axsqlite_close(pool) == -3 && axsqlite_begin(pool) == -3);
    CHECK(axsqlite_bind_text(s, 0, "x") == -2 && axsqlite_bind_null(s, 3) == -2);
    char text[] = "abc";
    CHECK(axsqlite_bind_text(s, 1, text) == 0 && axsqlite_bind_null(s, 2) == 0);
    text[0] = 'x';
    long long a = axsqlite_execute(s);
    CHECK(a > INT_MAX && axsqlite_row_count(a) == 2 && axsqlite_column_count(a) == 5);
    CHECK(axsqlite_bind_text(s, 2, "new") == 0 && axsqlite_execute(s) == -2);
    CHECK(axsqlite_bind_text(s, 1, "") == 0 && axsqlite_execute(s) == -2);
    CHECK(axsqlite_bind_text(s, 1, "") == 0 && axsqlite_bind_text(s, 2, "new") == 0);
    long long b = axsqlite_execute(s);
    CHECK(b > 0 && b != a && axsqlite_finalize(s) == 0);
    CHECK(axsqlite_execute(s) == -1 && axsqlite_finalize(s) == -1);
    CHECK(axsqlite_bind_null(s, 1) == -1 && axsqlite_result_free(s) == -1);
    CHECK(axsqlite_cell_byte(a, 0, 0, 0) == 'a' && axsqlite_cell_len(a, 1, 1) == 3);
    CHECK(axsqlite_kind(a, 1, 0) == 0 && axsqlite_cell_len(a, 1, 0) == -5);
    CHECK(axsqlite_kind(a, 0, 2) == 1 && axsqlite_integer(a, 0, 2) == 4294967297LL);
    CHECK(axsqlite_kind(a, 0, 3) == 2 && axsqlite_real(a, 0, 3) == -1.25);
    CHECK(axsqlite_kind(a, 0, 4) == 4 && axsqlite_cell_len(a, 0, 4) == 3);
    CHECK(axsqlite_cell_byte(a, 0, 4, 1) == 0 && axsqlite_cell_byte(a, 0, 4, 2) == 255);
    CHECK(axsqlite_kind(a, 1, 4) == 4 && axsqlite_cell_len(a, 1, 4) == 0);
    CHECK(axsqlite_kind(a, -1, 0) == -2 && axsqlite_kind(a, 0, 5) == -2);
    CHECK(axsqlite_cell_byte(a, 0, 4, -1) == -2 && axsqlite_cell_byte(a, 0, 4, 3) == -2);
    CHECK(axsqlite_result_free(a) == 0 && axsqlite_result_free(a) == -1);
    CHECK(axsqlite_kind(a, 0, 0) == -1 && axsqlite_row_count(a) == -1);
    CHECK(axsqlite_kind(b, 0, 0) == 3 && axsqlite_cell_len(b, 0, 0) == 0);
    CHECK(axsqlite_cell_byte(b, 1, 0, 0) == 'n' && axsqlite_result_free(b) == 0);
}

static void check_result_limit(int pool) {
    long long s = axsqlite_prepare(pool, "SELECT 1, 2 WHERE 0");
    long long results[64];
    for (int i = 0; i < 64; i++) {
        results[i] = axsqlite_execute(s);
        CHECK(results[i] > 0 && axsqlite_row_count(results[i]) == 0);
        CHECK(axsqlite_column_count(results[i]) == 2);
    }
    CHECK(axsqlite_finalize(s) == 0);
    // Result exhaustion must be detected before the write takes effect.
    s = axsqlite_prepare(pool, "INSERT INTO t VALUES ('full')");
    CHECK(axsqlite_execute(s) == -3 && axsqlite_finalize(s) == 0);
    for (int i = 0; i < 64; i++) CHECK(axsqlite_result_free(results[i]) == 0);
    CHECK(axsqlite_rows(pool, "SELECT 1 FROM t WHERE v = 'full'", "") == 0);
}

static void run_write(long long tx, const char *sql) {
    long long s = axsqlite_tx_prepare(tx, sql);
    CHECK(s > 0 && axsqlite_tx_prepare(tx, "SELECT 1") == -3);
    CHECK(axsqlite_rollback(tx) == -3 && axsqlite_commit(tx) == -3);
    long long r = axsqlite_execute(s);
    CHECK(r > 0 && axsqlite_row_count(r) == 0 && axsqlite_column_count(r) == 0);
    CHECK(axsqlite_finalize(s) == 0 && axsqlite_result_free(r) == 0);
}

static void check_transactions(int pool) {
    // A second connection cannot see the uncommitted row.
    long long tx = axsqlite_begin(pool);
    CHECK(tx > INT_MAX && axsqlite_close(pool) == -3);
    run_write(tx, "INSERT INTO t VALUES ('b')");
    CHECK(axsqlite_rows(pool, "SELECT v FROM t", "") == 1);
    long long s = axsqlite_tx_prepare(tx, "SELECT v FROM t");
    long long r = axsqlite_execute(s);
    CHECK(axsqlite_row_count(r) == 2 && axsqlite_finalize(s) == 0);
    CHECK(axsqlite_rollback(tx) == 0 && axsqlite_commit(tx) == -1);
    CHECK(axsqlite_rows(pool, "SELECT v FROM t", "") == 1);
    CHECK(axsqlite_row_count(r) == 2 && axsqlite_result_free(r) == 0);
    long long next = axsqlite_begin(pool);
    CHECK(next > 0 && next != tx && axsqlite_tx_prepare(tx, "SELECT 1") == -1);
    run_write(next, "INSERT INTO t VALUES ('c')");
    CHECK(axsqlite_commit(next) == 0 && axsqlite_rollback(next) == -1);
    CHECK(axsqlite_rows(pool, "SELECT v FROM t", "") == 2);
}

static void check_failed_transaction(int pool) {
    long long tx = axsqlite_begin(pool);
    run_write(tx, "INSERT INTO t VALUES ('rollback')");
    long long s = axsqlite_tx_prepare(tx, "INSERT INTO t VALUES ('rollback')");
    CHECK(s > 0 && axsqlite_execute(s) == -2 && axsqlite_rollback(tx) == -3);
    CHECK(axsqlite_finalize(s) == 0 && axsqlite_rollback(tx) == 0);
    CHECK(axsqlite_rows(pool, "SELECT v FROM t", "") == 2);

    CHECK(axsqlite_rows(pool, "PRAGMA foreign_keys = ON", "") == 0);
    CHECK(axsqlite_rows(pool, "CREATE TABLE child(v REFERENCES t(v) DEFERRABLE INITIALLY DEFERRED)", "") == 0);
    tx = axsqlite_begin(pool);
    run_write(tx, "INSERT INTO child VALUES ('missing')");
    CHECK(axsqlite_commit(tx) == -2 && axsqlite_rollback(tx) == -1);
    CHECK(axsqlite_rows(pool, "SELECT v FROM child", "") == 0);
}

int main(void) {
    CHECK(axsqlite_open("", 1) == -1 && axsqlite_open(":memory:", 2) == -1);
    CHECK(axsqlite_open(":memory:", 0) == -1);
    CHECK(axsqlite_open("file::memory:", 2) == -1);
    CHECK(axsqlite_open("file:demo?mode=memory", 2) == -1);
    CHECK(axsqlite_open("file:", 2) == -1);
    int pool = axsqlite_open(":memory:", 1);
    CHECK(pool > 0 && axsqlite_open(":memory:", 1) == -3);
    CHECK(axsqlite_rows(pool, "CREATE TABLE t(v TEXT UNIQUE)", "") == 0);
    CHECK(axsqlite_rows(pool, "INSERT INTO t VALUES (?1)", "O'Reilly") == 0);
    CHECK(axsqlite_rows(pool, "INSERT INTO t VALUES (?1)", "O'Reilly") == -2);
    CHECK(axsqlite_rows(pool, "SELECT 1; -- ok", "") == 1);
    CHECK(axsqlite_rows(pool, "SELECT 1; /* ; */ -- comment\n /* ok */", "") == 1);
    CHECK(axsqlite_rows(pool, "DELETE FROM t; -- hidden\n /* ok */ SELECT 1", "") == -2);
    CHECK(axsqlite_rows(pool, "DELETE FROM t; SELECT 1", "") == -2);
    CHECK(axsqlite_scalar(pool, "DELETE FROM t", "") == -2);
    CHECK(axsqlite_rows(pool, "SELECT ?, ?", "") == -2);
    CHECK(axsqlite_rows(pool, "INVALID", "") == -2);
    CHECK(axsqlite_rows(pool, "BEGIN", "") == -2);
    CHECK(axsqlite_rows(pool, "INSERT INTO t VALUES (?)", "second") == 0);
    CHECK(axsqlite_rows(pool, "SELECT v FROM t; \n", "") == 2);
    CHECK(axsqlite_rows(pool, "SELECT v FROM t WHERE v = ?", "O'Reilly") == 1);
    CHECK(axsqlite_rows(pool, "SELECT v FROM t WHERE v = ?", "' OR 1=1 --") == 0);
    check_fields(pool);
    check_limit(pool);
    check_statement(pool);
    check_result_limit(pool);
    check_failed_transaction(pool);
    CHECK(axsqlite_close(pool) == 0 && axsqlite_close(pool) == -1);

    char path[] = "/tmp/axiom-sqlite-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0 && close(fd) == 0);
    int next = axsqlite_open(path, 2);
    CHECK(next > 0 && next != pool);
    CHECK(axsqlite_rows(pool, "SELECT 1", "") == -1 && axsqlite_close(pool) == -1);
    CHECK(axsqlite_rows(next, "CREATE TABLE t(v TEXT)", "") == 0);
    CHECK(axsqlite_rows(next, "INSERT INTO t VALUES (?)", "a") == 0);
    check_transactions(next);
    long long h = axsqlite_scalar(next, "SELECT v FROM t WHERE v = ?", "a");
    CHECK(h > INT_MAX);
    CHECK(h > 0 && axsqlite_close(next) == 0);
    CHECK(unlink(path) == 0);
    CHECK(axsqlite_len(h) == 1 && axsqlite_byte(h, 0) == 'a');
    CHECK(axsqlite_free(h) == 0);
    return EXIT_SUCCESS;
}
