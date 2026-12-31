#include "libpq-fe.h"
#include "../postgres.h"

#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "postgres pool line %d: %s\n", __LINE__, #expr); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

static const char sql[] = "SELECT $1::text";
static const char value[] = "O'Reilly $1; sample";
enum scenario { ROW, EMPTY, SQL_NULL, ERROR_RESULT, NO_RESULT, LOST, BAD_SECOND };
static enum scenario scenario;
struct pg_conn { ConnStatusType status; int live, uses; };
struct pg_result { ExecStatusType status; int rows; char text[sizeof value]; };
static PGconn connections[2];
static PGresult result;
static int connects, finishes, pending, busy_pool;

PGconn *PQconnectdb(const char *info) {
    CHECK(info && !strcmp(info, ""));
    int i = connects - finishes;
    CHECK(i >= 0 && i < 2 && !connections[i].live);
    connects++;
    connections[i] = (PGconn){.live = 1, .status =
        scenario == BAD_SECOND && i == 1 ? CONNECTION_BAD : CONNECTION_OK};
    return &connections[i];
}

ConnStatusType PQstatus(const PGconn *conn) {
    CHECK(conn && conn->live);
    return conn->status;
}

void PQfinish(PGconn *conn) {
    CHECK(conn && conn->live);
    conn->live = 0;
    finishes++;
}

PGresult *PQexecParams(PGconn *conn, const char *command, int count,
                       const Oid *types, const char *const *values,
                       const int *lengths, const int *formats, int format) {
    CHECK(PQstatus(conn) == CONNECTION_OK && !pending);
    CHECK(command && !strcmp(command, sql));
    CHECK(count == 1 && values && values[0] && !strcmp(values[0], value));
    CHECK(!types && !lengths && (!formats || !formats[0]) && !format);
    conn->uses++;
    if (busy_pool) {
        // Probe the only slot while its query is still in flight.
        int pool = busy_pool;
        busy_pool = 0;
        CHECK(axpg_rows(pool, sql, value) == -3);
        CHECK(axpg_close(pool) == -3);
    }
    if (scenario == NO_RESULT) return NULL;
    if (scenario == LOST) conn->status = CONNECTION_BAD;
    pending = 1;
    result.status = scenario == ERROR_RESULT || scenario == LOST
                    ? PGRES_FATAL_ERROR : PGRES_TUPLES_OK;
    result.rows = scenario == EMPTY ? 0 : 1;
    memcpy(result.text, value, sizeof value);
    return &result;
}

ExecStatusType PQresultStatus(const PGresult *res) {
    CHECK(res == &result && pending);
    return res->status;
}

int PQntuples(const PGresult *res) {
    CHECK(PQresultStatus(res) == PGRES_TUPLES_OK);
    return res->rows;
}

int PQnfields(const PGresult *res) {
    CHECK(PQresultStatus(res) == PGRES_TUPLES_OK);
    return 1;
}

int PQgetisnull(const PGresult *res, int row, int column) {
    CHECK(row == 0 && column == 0 && PQntuples(res) == 1);
    return scenario == SQL_NULL;
}

char *PQgetvalue(const PGresult *res, int row, int column) {
    CHECK(!PQgetisnull(res, row, column));
    return result.text;
}

int PQgetlength(const PGresult *res, int row, int column) {
    return (int)strlen(PQgetvalue(res, row, column));
}

void PQclear(PGresult *res) {
    CHECK(res == &result && pending);
    memset(res, 0, sizeof *res);
    pending = 0;
}

int main(void) {
    CHECK(axpg_open("", 0) == -1 && axpg_open("", 33) == -1 && !connects);
    scenario = BAD_SECOND;
    CHECK(axpg_open("", 2) == -1 && connects == 2 && finishes == 2);
    scenario = ROW;
    int pool = axpg_open("", 2);
    CHECK(pool > 0 && axpg_open("", 1) == -3);
    CHECK(axpg_rows(pool, sql, value) == 1);
    CHECK(axpg_rows(pool, sql, value) == 1);
    long long h = axpg_scalar(pool, sql, value);
    CHECK(h > INT_MAX);
    CHECK(h > 0 && !pending && connects == 4 && finishes == 2);
    CHECK(connections[0].uses == 2 && connections[1].uses == 1);
    scenario = EMPTY;
    CHECK(axpg_rows(pool, sql, value) == 0);
    CHECK(axpg_scalar(pool, sql, value) == -4);
    scenario = SQL_NULL;
    CHECK(axpg_scalar(pool, sql, value) == -5);
    scenario = ERROR_RESULT;
    CHECK(axpg_scalar(pool, sql, value) == -2);
    scenario = LOST;
    CHECK(axpg_rows(pool, sql, value) == -2 && !pending);
    CHECK(axpg_rows(pool, sql, value) == -1);
    CHECK(axpg_close(pool) == 0 && finishes == connects);
    CHECK(axpg_close(pool) == -1);
    CHECK(axpg_len(h) == (int)strlen(value));
    for (int i = 0; i < axpg_len(h); i++) CHECK(axpg_byte(h, i) == value[i]);
    CHECK(axpg_byte(h, -1) == -2 && axpg_byte(h, axpg_len(h)) == -2);
    CHECK(axpg_free(h) == 0 && axpg_free(h) == -1);
    CHECK(axpg_len(h) == -1 && axpg_byte(h, 0) == -1);

    scenario = ROW;
    int next = axpg_open("", 1);
    CHECK(next > 0 && next != pool);
    CHECK(axpg_rows(pool, sql, value) == -1 && axpg_close(pool) == -1);
    busy_pool = next;
    CHECK(axpg_rows(next, sql, value) == 1 && !busy_pool);
    scenario = NO_RESULT;
    CHECK(axpg_scalar(next, sql, value) == -2);
    CHECK(axpg_rows(next, sql, value) == -1);
    CHECK(axpg_close(next) == 0 && finishes == connects && !pending);
    return EXIT_SUCCESS;
}
