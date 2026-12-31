#ifndef AXPG_TEST_LIBPQ_FE_H
#define AXPG_TEST_LIBPQ_FE_H

typedef unsigned int Oid;
typedef struct pg_conn PGconn;
typedef struct pg_result PGresult;
typedef enum { CONNECTION_OK, CONNECTION_BAD } ConnStatusType;
typedef enum {
    PQTRANS_IDLE, PQTRANS_ACTIVE, PQTRANS_INTRANS, PQTRANS_INERROR, PQTRANS_UNKNOWN
} PGTransactionStatusType;
typedef enum {
    PGRES_EMPTY_QUERY, PGRES_COMMAND_OK, PGRES_TUPLES_OK, PGRES_COPY_OUT,
    PGRES_COPY_IN, PGRES_FATAL_ERROR = 7, PGRES_COPY_BOTH
} ExecStatusType;

PGconn *PQconnectdb(const char *conninfo);
ConnStatusType PQstatus(const PGconn *conn);
PGTransactionStatusType PQtransactionStatus(const PGconn *conn);
PGresult *PQexec(PGconn *conn, const char *command);
PGresult *PQprepare(PGconn *conn, const char *name, const char *command,
                    int nParams, const Oid *paramTypes);
PGresult *PQdescribePrepared(PGconn *conn, const char *name);
int PQnparams(const PGresult *res);
PGresult *PQexecPrepared(PGconn *conn, const char *name, int nParams,
                         const char *const *paramValues, const int *paramLengths,
                         const int *paramFormats, int resultFormat);
Oid PQftype(const PGresult *res, int column);
PGresult *PQexecParams(PGconn *conn, const char *command, int nParams,
                       const Oid *paramTypes, const char *const *paramValues,
                       const int *paramLengths, const int *paramFormats,
                       int resultFormat);
ExecStatusType PQresultStatus(const PGresult *res);
int PQntuples(const PGresult *res);
int PQnfields(const PGresult *res);
int PQgetisnull(const PGresult *res, int row, int column);
char *PQgetvalue(const PGresult *res, int row, int column);
int PQgetlength(const PGresult *res, int row, int column);
void PQclear(PGresult *res);
void PQfinish(PGconn *conn);

#endif
