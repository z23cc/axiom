#include <stddef.h>
#include "postgres.h"
#include <libpq-fe.h>

int axpg_query(const char *conninfo, const char *sql, const char *value) {
    PGconn *conn = PQconnectdb(conninfo);
    if (!conn) return -1;

    int rows = -1;
    if (PQstatus(conn) == CONNECTION_OK) {
        const char *params[] = {value};
        PGresult *result = PQexecParams(conn, sql, 1, NULL, params, NULL, NULL, 0);
        rows = -2;
        if (result) {
            if (PQresultStatus(result) == PGRES_TUPLES_OK)
                rows = PQntuples(result);
            PQclear(result);
        }
    }
    PQfinish(conn);
    return rows;
}
