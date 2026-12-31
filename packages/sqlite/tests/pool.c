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
    CHECK(axsqlite_close(pool) == 0 && axsqlite_close(pool) == -1);

    char path[] = "/tmp/axiom-sqlite-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0 && close(fd) == 0);
    int next = axsqlite_open(path, 2);
    CHECK(next > 0 && next != pool);
    CHECK(axsqlite_rows(pool, "SELECT 1", "") == -1 && axsqlite_close(pool) == -1);
    CHECK(axsqlite_rows(next, "CREATE TABLE t(v TEXT)", "") == 0);
    CHECK(axsqlite_rows(next, "INSERT INTO t VALUES (?)", "a") == 0);
    long long h = axsqlite_scalar(next, "SELECT v FROM t WHERE v = ?", "a");
    CHECK(h > INT_MAX);
    CHECK(h > 0 && axsqlite_close(next) == 0);
    CHECK(unlink(path) == 0);
    CHECK(axsqlite_len(h) == 1 && axsqlite_byte(h, 0) == 'a');
    CHECK(axsqlite_free(h) == 0);
    return EXIT_SUCCESS;
}
