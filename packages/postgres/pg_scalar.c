#include "postgres.h"
#include <libpq-fe.h>
#include "pool.h"
#include "result.h"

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
