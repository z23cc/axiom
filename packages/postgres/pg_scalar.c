#include "postgres.h"
#include <libpq-fe.h>
#include "sql_session.h"
#include <strings.h>

static void *connect_one(const void *endpoint, int port) {
    (void)port;
    PGconn *conn = PQconnectdb(endpoint);
    if (conn && PQstatus(conn) != CONNECTION_OK) {
        PQfinish(conn);
        return NULL;
    }
    return conn;
}

static void disconnect_one(void *conn) { PQfinish(conn); }

int axpg_open(const char *conninfo, int size) { return pool_open(conninfo, 0, size); }
int axpg_close(int pool) { return pool_close(pool); }

static long long execute(int pool, const char *sql, const char *value, int scalar) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    const char *params[] = {value};
    PGresult *result = PQexecParams(slot->conn, sql, 1, NULL, params, NULL, NULL, 0);
    long long rows = -2;
    int failed = !result;
    if (result) {
        if (PQresultStatus(result) == PGRES_TUPLES_OK) {
            rows = PQntuples(result);
            if (scalar) {
                if (!rows || !PQnfields(result)) rows = -4;
                else if (PQgetisnull(result, 0, 0)) rows = -5;
                else rows = copy_field(PQgetvalue(result, 0, 0), PQgetlength(result, 0, 0));
            }
        }
        PQclear(result);
    }
    release(slot, PQstatus(slot->conn) != CONNECTION_OK || failed);
    return rows;
}

int axpg_rows(int pool, const char *sql, const char *value) { return execute(pool, sql, value, 0); }

long long axpg_scalar(int pool, const char *sql, const char *value) { return execute(pool, sql, value, 1); }
int axpg_len(long long handle) { return field_length(handle); }
int axpg_byte(long long handle, int index) { return field_byte(handle, index); }
int axpg_free(long long handle) { return field_free(handle); }

static int pg_command(PGconn *conn, const char *sql) {
    PGresult *result = PQexec(conn, sql);
    if (!result) return 0;
    int ok = PQresultStatus(result) == (*sql ? PGRES_COMMAND_OK : PGRES_EMPTY_QUERY);
    PQclear(result);
    return ok;
}

static int driver_end(Session *s, int commit) {
    PGconn *conn = s->slot->conn;
    int ok = 0;
    if (commit && PQtransactionStatus(conn) == PQTRANS_INTRANS)
        ok = pg_command(conn, "COMMIT");
    if (PQtransactionStatus(conn) != PQTRANS_IDLE) {
        int rolled_back = pg_command(conn, "ROLLBACK");
        ok = !commit && rolled_back;
    }
    s->broken |= PQstatus(conn) != CONNECTION_OK || PQtransactionStatus(conn) != PQTRANS_IDLE;
    return ok && !s->broken;
}

static int driver_begin(Session *s) {
    PGconn *conn = s->slot->conn;
    if (pg_command(conn, "BEGIN") && PQtransactionStatus(conn) == PQTRANS_INTRANS) return 1;
    driver_end(s, 0);
    return 0;
}

// Extended queries allow a single command. Keep transaction control, COPY,
// and session management out of the prepared statement interface.
static int supported_command(const char *sql) {
    static const char *const commands[] = {
        "SELECT", "VALUES", "TABLE", "WITH", "INSERT", "UPDATE", "DELETE",
        "MERGE", "CREATE", "ALTER", "DROP", "TRUNCATE", "EXPLAIN", "SHOW"
    };
    sql += strspn(sql, " \t\n\r\f");
    for (size_t i = 0; i < sizeof commands / sizeof *commands; i++) {
        size_t n = strlen(commands[i]);
        if (!strncasecmp(sql, commands[i], n) &&
            (!sql[n] || strchr(" \t\n\r\f(*", sql[n]))) return 1;
    }
    return 0;
}

static int driver_finalize(Session *s) {
    // A simple Query message drops the unnamed prepared statement. This also
    // works in an aborted transaction, without running DEALLOCATE in it.
    PGconn *conn = s->slot->conn;
    if (!pg_command(conn, "") || PQstatus(conn) != CONNECTION_OK) s->broken = 1;
    return !s->broken;
}

static int driver_prepare(Session *s, const char *sql) {
    if (!supported_command(sql)) return 0;
    PGconn *conn = s->slot->conn;
    PGresult *result = PQprepare(conn, "", sql, 0, NULL);
    int prepared = result && PQresultStatus(result) == PGRES_COMMAND_OK;
    if (result) PQclear(result);
    if (prepared) {
        result = PQdescribePrepared(conn, "");
        int described = result && PQresultStatus(result) == PGRES_COMMAND_OK;
        if (described) s->count = PQnparams(result);
        if (result) PQclear(result);
        if (described) return 1;
        driver_finalize(s);
    }
    s->broken |= PQstatus(conn) != CONNECTION_OK;
    return 0;
}

static int pg_cell(PGresult *result, int row, int col, Cell *cell) {
    if (PQgetisnull(result, row, col)) return 1;
    const char *text = PQgetvalue(result, row, col);
    int length = PQgetlength(result, row, col);
    // Built-in type OIDs from pg_type. Preserve numeric/decimal and unknown
    // types as exact libpq text rather than narrowing them to a double.
    switch (PQftype(result, col)) {
    case 16:
        cell->kind = SQL_BOOLEAN;
        cell->number.integer = *text == 't';
        break;
    case 20: case 21: case 23:
        cell->kind = SQL_INTEGER;
        cell->number.integer = strtoll(text, NULL, 10);
        break;
    case 700: case 701:
        cell->kind = SQL_REAL;
        cell->number.real = strtod(text, NULL);
        break;
    default: cell->kind = SQL_TEXT; break;
    }
    return set_bytes(cell, text, length);
}

static int driver_execute(Session *s, Rows *rows) {
    PGconn *conn = s->slot->conn;
    PGresult *result = PQexecPrepared(conn, "", s->count, (const char *const *)s->values,
                                      NULL, NULL, 0);
    if (!result) {
        s->broken = 1;
        return 0;
    }
    ExecStatusType status = PQresultStatus(result);
    int ok = status == PGRES_COMMAND_OK;
    if (status == PGRES_TUPLES_OK) {
        ok = 1;
        rows->columns = PQnfields(result);
        int count = PQntuples(result);
        if (!rows->columns) rows->rows = count;
        else {
            for (int i = 0; ok && i < count; i++) {
                Cell *row = append_row(rows);
                ok = row != NULL;
                for (int j = 0; ok && j < rows->columns; j++)
                    ok = pg_cell(result, i, j, &row[j]);
            }
        }
    }
    PQclear(result);
    s->broken |= PQstatus(conn) != CONNECTION_OK;
    return ok && !s->broken;
}
