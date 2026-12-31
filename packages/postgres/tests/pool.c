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
static const char pair[] = "SELECT $1::text, $2::text";
enum scenario { ROW, EMPTY, SQL_NULL, ERROR_RESULT, NO_RESULT, LOST, BAD_SECOND,
                BAD_DESCRIPTION, BAD_COMMIT };
static enum scenario scenario;
enum statement { NONE, PAIR, CREATE_TABLE, INSERT_ROW, DELETE_ROWS, READ_ROWS };
struct pg_conn {
    ConnStatusType status;
    int live, uses;
    PGTransactionStatusType tx;
    enum statement stmt;
    int prepares, executions, rows, saved;
};
struct pg_result {
    ExecStatusType status;
    int rows, columns, params;
    Oid types[4];
    char *cells[3][4];
    char text[sizeof value];
};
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
    CHECK(conn->status == CONNECTION_BAD || (conn->tx == PQTRANS_IDLE && !conn->stmt));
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
    result.columns = 1;
    memcpy(result.text, value, sizeof value);
    result.cells[0][0] = scenario == SQL_NULL ? NULL : result.text;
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
    return res->columns;
}

int PQgetisnull(const PGresult *res, int row, int column) {
    CHECK(row >= 0 && row < PQntuples(res) && column >= 0 && column < PQnfields(res));
    return !res->cells[row][column];
}

char *PQgetvalue(const PGresult *res, int row, int column) {
    CHECK(!PQgetisnull(res, row, column));
    return res->cells[row][column];
}

int PQgetlength(const PGresult *res, int row, int column) {
    return (int)strlen(PQgetvalue(res, row, column));
}

void PQclear(PGresult *res) {
    CHECK(res == &result && pending);
    memset(res, 0, sizeof *res);
    pending = 0;
}

// Each connection owns one unnamed statement and a
// transaction-local row count for the temporary table in typed_example.
static PGresult *reply(ExecStatusType status) {
    CHECK(!pending);
    pending = 1;
    result.status = status;
    return &result;
}

PGTransactionStatusType PQtransactionStatus(const PGconn *conn) {
    CHECK(conn && conn->live);
    return conn->tx;
}

PGresult *PQexec(PGconn *conn, const char *command) {
    CHECK(PQstatus(conn) == CONNECTION_OK && command);
    if (!*command) {
        CHECK(conn->stmt != NONE);
        conn->stmt = NONE;
        return reply(PGRES_EMPTY_QUERY);
    }
    CHECK(!conn->stmt);
    if (!strcmp(command, "BEGIN")) {
        CHECK(conn->tx == PQTRANS_IDLE);
        conn->tx = PQTRANS_INTRANS;
        conn->saved = conn->rows;
    } else if (!strcmp(command, "COMMIT")) {
        CHECK(conn->tx == PQTRANS_INTRANS);
        if (scenario == BAD_COMMIT) {
            conn->tx = PQTRANS_INERROR;
            return reply(PGRES_FATAL_ERROR);
        }
        conn->tx = PQTRANS_IDLE;
    } else {
        CHECK(!strcmp(command, "ROLLBACK") && conn->tx != PQTRANS_IDLE);
        conn->rows = conn->saved;
        conn->tx = PQTRANS_IDLE;
    }
    return reply(PGRES_COMMAND_OK);
}

PGresult *PQprepare(PGconn *conn, const char *name, const char *command,
                    int count, const Oid *types) {
    CHECK(PQstatus(conn) == CONNECTION_OK && name && !*name && !count && !types);
    CHECK(!conn->stmt && command);
    if (!strcmp(command, pair)) conn->stmt = PAIR;
    else if (!strcmp(command, "CREATE TEMP TABLE ax_demo(id BIGINT PRIMARY KEY, note TEXT)"))
        conn->stmt = CREATE_TABLE;
    else if (!strcmp(command, "INSERT INTO ax_demo VALUES ($1, $2)")) conn->stmt = INSERT_ROW;
    else if (!strcmp(command, "DELETE FROM ax_demo")) conn->stmt = DELETE_ROWS;
    else if (!strcmp(command, "SELECT id, note, 1.25::float8, id = 1 FROM ax_demo ORDER BY id"))
        conn->stmt = READ_ROWS;
    else {
        CHECK(!strcmp(command, "SELECT invalid"));
        return reply(PGRES_FATAL_ERROR);
    }
    conn->prepares++;
    return reply(PGRES_COMMAND_OK);
}

static int params(const PGconn *conn) {
    return conn->stmt == PAIR || conn->stmt == INSERT_ROW ? 2 : 0;
}

PGresult *PQdescribePrepared(PGconn *conn, const char *name) {
    CHECK(PQstatus(conn) == CONNECTION_OK && conn->stmt && name && !*name);
    if (scenario == BAD_DESCRIPTION) return reply(PGRES_FATAL_ERROR);
    result.params = params(conn);
    return reply(PGRES_COMMAND_OK);
}

int PQnparams(const PGresult *res) {
    CHECK(PQresultStatus(res) == PGRES_COMMAND_OK);
    return res->params;
}

Oid PQftype(const PGresult *res, int column) {
    CHECK(column >= 0 && column < PQnfields(res));
    return res->types[column];
}

PGresult *PQexecPrepared(PGconn *conn, const char *name, int count,
                         const char *const *values, const int *lengths,
                         const int *formats, int format) {
    CHECK(PQstatus(conn) == CONNECTION_OK && conn->stmt && name && !*name);
    CHECK(count == params(conn) && (!count || values) && !lengths && !formats && !format);
    conn->executions++;
    if (scenario == ERROR_RESULT) {
        CHECK(conn->tx == PQTRANS_INTRANS);
        conn->tx = PQTRANS_INERROR;
        return reply(PGRES_FATAL_ERROR);
    }
    if (conn->stmt == PAIR) {
        result.rows = 1;
        result.columns = 2;
        for (int i = 0; i < count; i++) {
            result.types[i] = 25;
            result.cells[0][i] = (char *)values[i];
        }
        return reply(PGRES_TUPLES_OK);
    }

    static char *ids[] = {"1", "2", "3"};
    static char *notes[] = {NULL, "", "O'Reilly"};
    if (conn->stmt == READ_ROWS) {
        CHECK(conn->tx == PQTRANS_IDLE);
        result.rows = conn->rows;
        result.columns = 4;
        result.types[0] = 20;
        result.types[1] = 25;
        result.types[2] = 701;
        result.types[3] = 16;
        for (int i = 0; i < result.rows; i++) {
            result.cells[i][0] = ids[i];
            result.cells[i][1] = notes[i];
            result.cells[i][2] = "1.25";
            result.cells[i][3] = i == 0 ? "t" : "f";
        }
        return reply(PGRES_TUPLES_OK);
    }
    CHECK(conn->tx == PQTRANS_INTRANS);
    if (conn->stmt == INSERT_ROW) {
        int i = conn->rows++;
        CHECK(i < 3 && values[0] && !strcmp(values[0], ids[i]));
        CHECK(notes[i] ? values[1] && !strcmp(values[1], notes[i]) : !values[1]);
    } else if (conn->stmt == DELETE_ROWS) {
        CHECK(conn->rows == 3);
        conn->rows = 0;
    } else CHECK(conn->stmt == CREATE_TABLE);
    return reply(PGRES_COMMAND_OK);
}

static void check_prepared(void) {
    scenario = ROW;
    int pool = axpg_open("", 1);
    CHECK(pool > 0 && axpg_prepare(pool, "SELECT invalid") == -2);
    CHECK(axpg_prepare(pool, "COPY t FROM STDIN") == -2 && axpg_prepare(pool, "BEGIN") == -2);
    scenario = BAD_DESCRIPTION;
    CHECK(axpg_prepare(pool, pair) == -2 && !connections[0].stmt);
    scenario = ROW;
    long long s = axpg_prepare(pool, pair);
    CHECK(s > INT_MAX && axpg_close(pool) == -3 && axpg_begin(pool) == -3);
    CHECK(axpg_bind_null(s, 0) == -2 && axpg_bind_text(s, 3, value) == -2);
    char text[] = "O'Reilly";
    CHECK(axpg_bind_text(s, 1, text) == 0 && axpg_bind_null(s, 2) == 0);
    text[0] = 'x';
    long long a = axpg_execute(s);
    CHECK(a > INT_MAX && axpg_bind_text(s, 2, "second") == 0 && axpg_execute(s) == -2);
    CHECK(axpg_bind_text(s, 1, "") == 0 && axpg_execute(s) == -2);
    CHECK(axpg_bind_text(s, 1, "") == 0 && axpg_bind_text(s, 2, "new") == 0);
    long long b = axpg_execute(s);
    CHECK(b > 0 && a != b && connections[0].prepares == 2 && connections[0].executions == 2);
    CHECK(axpg_finalize(s) == 0 && axpg_finalize(s) == -1 && axpg_execute(s) == -1);
    CHECK(axpg_close(pool) == 0 && axpg_prepare(pool, pair) == -1);
    CHECK(axpg_cell_byte(a, 0, 0, 0) == 'O' && axpg_cell_len(a, 0, 0) == 8);
    CHECK(axpg_kind(a, 0, 1) == 0 && axpg_cell_len(a, 0, 1) == -5);
    CHECK(axpg_kind(a, 1, 0) == -2 && axpg_kind(a, 0, -1) == -2);
    CHECK(axpg_result_free(a) == 0 && axpg_result_free(a) == -1 && axpg_kind(a, 0, 0) == -1);
    CHECK(axpg_kind(b, 0, 0) == 3 && axpg_cell_len(b, 0, 0) == 0);
    CHECK(axpg_cell_byte(b, 0, 1, 0) == 'n' && axpg_cell_byte(b, 0, 1, 3) == -2);
    CHECK(axpg_result_free(b) == 0);
}

static void check_transactions(void) {
    int pool = axpg_open("", 2);
    long long tx = axpg_begin(pool);
    CHECK(tx > INT_MAX && connections[0].tx == PQTRANS_INTRANS);
    CHECK(axpg_rows(pool, sql, value) == 1 && connections[1].uses == 1);
    long long s = axpg_tx_prepare(tx, pair);
    CHECK(s > 0 && connections[0].stmt == PAIR && axpg_tx_prepare(tx, pair) == -3);
    CHECK(axpg_commit(tx) == -3 && axpg_rollback(tx) == -3 && axpg_close(pool) == -3);
    CHECK(axpg_bind_text(s, 1, value) == 0 && axpg_bind_null(s, 2) == 0);
    scenario = ERROR_RESULT;
    CHECK(axpg_execute(s) == -2 && connections[0].tx == PQTRANS_INERROR);
    CHECK(axpg_finalize(s) == 0 && axpg_rollback(tx) == 0 && axpg_rollback(tx) == -1);
    CHECK(connections[0].tx == PQTRANS_IDLE && axpg_tx_prepare(tx, pair) == -1);

    scenario = BAD_COMMIT;
    tx = axpg_begin(pool);
    CHECK(tx > 0 && axpg_commit(tx) == -2 && axpg_rollback(tx) == -1);
    CHECK(connections[0].tx == PQTRANS_IDLE && connections[1].tx == PQTRANS_IDLE);
    scenario = ROW;
    long long first = axpg_begin(pool), second = axpg_begin(pool);
    CHECK(first > 0 && second > 0 && first != second && axpg_begin(pool) == -3);
    CHECK(axpg_rollback(first) == 0 && axpg_commit(second) == 0 && axpg_close(pool) == 0);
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
    check_prepared();
    check_transactions();
    CHECK(finishes == connects && !pending);
    return EXIT_SUCCESS;
}
