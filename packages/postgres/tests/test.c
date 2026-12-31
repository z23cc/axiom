#include "libpq-fe.h"
#include "../postgres.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char conninfo[] = "";
static const char sql[] = "SELECT $1::text";
static const char value[] = "O'Reilly $1; sample";

struct pg_conn { ConnStatusType status; };
struct pg_result { ExecStatusType status; int rows; };

enum scenario { ROWS, EMPTY, NO_CONNECTION, BAD_CONNECTION, NO_RESULT, ERROR_RESULT, COMMAND };
static enum scenario current;
static struct pg_conn connection;
static struct pg_result result;
static int connects, queries, clears, finishes;

#define CHECK(expr) do {                                                      \
    if (!(expr)) {                                                            \
        fprintf(stderr, "case %d, line %d: %s\n", current, __LINE__, #expr);   \
        exit(EXIT_FAILURE);                                                   \
    }                                                                         \
} while (0)

PGconn *PQconnectdb(const char *info) {
    CHECK(++connects == 1);
    CHECK(info && strcmp(info, conninfo) == 0);
    connection.status = current == BAD_CONNECTION ? CONNECTION_BAD : CONNECTION_OK;
    return current == NO_CONNECTION ? NULL : &connection;
}

ConnStatusType PQstatus(const PGconn *conn) {
    if (!conn) return CONNECTION_BAD;
    CHECK(conn == &connection && !finishes);
    return conn->status;
}

PGresult *PQexecParams(PGconn *conn, const char *command, int count,
                       const Oid *types, const char *const *values,
                       const int *lengths, const int *formats, int result_format) {
    (void)types;
    (void)lengths;
    (void)result_format;
    CHECK(++queries == 1);
    CHECK(conn == &connection && !finishes && conn->status == CONNECTION_OK);
    CHECK(command && strcmp(command, sql) == 0);
    CHECK(count == 1 && values && values[0] && strcmp(values[0], value) == 0);
    CHECK(!formats || formats[0] == 0);
    if (current == NO_RESULT) return NULL;
    result.status = PGRES_TUPLES_OK;
    if (current == ERROR_RESULT) result.status = PGRES_FATAL_ERROR;
    if (current == COMMAND) result.status = PGRES_COMMAND_OK;
    result.rows = current == EMPTY ? 0 : 1;
    return &result;
}

ExecStatusType PQresultStatus(const PGresult *res) {
    if (!res) return PGRES_FATAL_ERROR;
    CHECK(res == &result && !clears);
    return res->status;
}

int PQntuples(const PGresult *res) {
    CHECK(res == &result && !clears && res->status == PGRES_TUPLES_OK);
    return res->rows;
}

void PQclear(PGresult *res) {
    if (!res) return;
    CHECK(res == &result && ++clears == 1);
}

void PQfinish(PGconn *conn) {
    if (!conn) return;
    CHECK(conn == &connection && ++finishes == 1);
}

static void run(enum scenario scenario, int expected) {
    current = scenario;
    connects = queries = clears = finishes = 0;
    CHECK(axpg_query(conninfo, sql, value) == expected);
    CHECK(connects == 1);
    CHECK(queries == (scenario != NO_CONNECTION && scenario != BAD_CONNECTION));
    CHECK(clears == (queries && scenario != NO_RESULT));
    CHECK(finishes == (scenario != NO_CONNECTION));
}

int main(void) {
    run(ROWS, 1);
    run(EMPTY, 0);
    run(NO_CONNECTION, -1);
    run(BAD_CONNECTION, -1);
    run(NO_RESULT, -2);
    run(ERROR_RESULT, -2);
    run(COMMAND, -2);
    return EXIT_SUCCESS;
}
