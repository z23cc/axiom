#include "pool.h"
#include "sql_rows.h"

// A transaction or standalone statement owns a pool slot until explicitly
// closed. The registry lock protects the IDs and checkout flag only. The
// checked-out caller has exclusive use of the driver and parameter buffers.
typedef struct {
    Slot *slot;
    void *statement;
    int count, failed, broken;
    char **values;
    unsigned char *bound;
} Session;

typedef struct {
    long long tx, stmt;
    int working;
    Session session;
} Lease;

static Lease leases[MAX_CONNECTIONS];
static pthread_mutex_t lease_lock = PTHREAD_MUTEX_INITIALIZER;

static int driver_begin(Session *s);
static int driver_end(Session *s, int commit);
static int driver_prepare(Session *s, const char *sql);
static int driver_execute(Session *s, Rows *rows);
static int driver_finalize(Session *s);

static int checkout(long long id, int transaction, Lease **out) {
    if (id <= 0) return -1;
    int status = -1;
    pthread_mutex_lock(&lease_lock);
    for (int i = 0; i < MAX_CONNECTIONS; i++) {
        Lease *lease = &leases[i];
        if ((transaction ? lease->tx : lease->stmt) != id) continue;
        if (lease->working || (transaction && lease->stmt)) status = -3;
        else {
            *out = lease;
            lease->working = 1;
            status = 0;
        }
        break;
    }
    pthread_mutex_unlock(&lease_lock);
    return status;
}

static int borrow(int pool, Lease **out) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    Lease *lease = &leases[slot - slots];
    lease->session = (Session){.slot = slot};
    *out = lease;
    return 0;
}

static void publish(Lease *lease, long long tx, long long stmt) {
    pthread_mutex_lock(&lease_lock);
    lease->tx = tx;
    lease->stmt = stmt;
    lease->working = 0;
    pthread_mutex_unlock(&lease_lock);
    if (!tx && !stmt) release(lease->session.slot, lease->session.broken);
}

long long SQL(begin)(int pool) {
    Lease *lease;
    int status = borrow(pool, &lease);
    if (status) return status;
    long long id = sql_id();
    if (id > 0 && !driver_begin(&lease->session)) id = -2;
    publish(lease, id > 0 ? id : 0, 0);
    return id;
}

static int end_transaction(long long tx, int commit) {
    Lease *lease;
    int status = checkout(tx, 1, &lease);
    if (status) return status;
    Session *s = &lease->session;
    int rejected = commit && s->failed;
    int ok = driver_end(s, commit && !rejected);
    publish(lease, 0, 0);
    return ok && !rejected ? 0 : -2;
}

int SQL(commit)(long long tx) { return end_transaction(tx, 1); }
int SQL(rollback)(long long tx) { return end_transaction(tx, 0); }

static long long prepare_statement(Lease *lease, const char *sql) {
    Session *s = &lease->session;
    long long id = sql_id();
    if (id > 0) {
        if (!sql || s->failed || !driver_prepare(s, sql)) id = -2;
        else if (s->count) {
            s->values = (char **)calloc((size_t)s->count, sizeof *s->values);
            s->bound = (unsigned char *)calloc((size_t)s->count, sizeof *s->bound);
            if (!s->values || !s->bound) {
                free(s->values);
                free(s->bound);
                driver_finalize(s);
                id = -2;
            }
        }
    }
    if (id < 0) s->failed = 1;
    publish(lease, lease->tx, id > 0 ? id : 0);
    return id;
}

long long SQL(prepare)(int pool, const char *sql) {
    Lease *lease;
    int status = borrow(pool, &lease);
    return status ? status : prepare_statement(lease, sql);
}

long long SQL(tx_prepare)(long long tx, const char *sql) {
    Lease *lease;
    int status = checkout(tx, 1, &lease);
    return status ? status : prepare_statement(lease, sql);
}

static void reset_params(Session *s) {
    for (int i = 0; i < s->count; i++) {
        free(s->values[i]);
        s->values[i] = NULL;
        s->bound[i] = 0;
    }
}

static int bind_param(long long stmt, int index, const char *value) {
    Lease *lease;
    int status = checkout(stmt, 0, &lease);
    if (status) return status;
    Session *s = &lease->session;
    if (index < 1 || index > s->count || s->failed) status = -2;
    else {
        int i = index - 1;
        free(s->values[i]);
        s->values[i] = NULL;
        if (value) {
            size_t size = strlen(value) + 1;
            s->values[i] = (char *)malloc(size);
            if (s->values[i]) memcpy(s->values[i], value, size);
            else status = -2;
        }
        s->bound[i] = !status;
    }
    publish(lease, lease->tx, stmt);
    return status;
}

int SQL(bind_text)(long long stmt, int index, const char *value) {
    return value ? bind_param(stmt, index, value) : -2;
}

int SQL(bind_null)(long long stmt, int index) { return bind_param(stmt, index, NULL); }

long long SQL(execute)(long long stmt) {
    Lease *lease;
    int status = checkout(stmt, 0, &lease);
    if (status) return status;
    Session *s = &lease->session;
    long long id = -2;
    int ready = !s->failed && !s->broken;
    for (int i = 0; i < s->count; i++) ready &= s->bound[i];
    if (ready) {
        Rows *rows = reserve_rows();
        id = rows ? sql_id() : -3;
        if (rows) {
            if (id > 0 && !driver_execute(s, rows)) {
                id = -2;
                if (lease->tx) s->failed = 1;
            }
            if (id < 0) discard_rows(rows);
            else {
                pthread_mutex_lock(&rows_lock);
                rows->id = id;
                pthread_mutex_unlock(&rows_lock);
            }
        }
    }
    reset_params(s);
    publish(lease, lease->tx, stmt);
    return id;
}

int SQL(finalize)(long long stmt) {
    Lease *lease;
    int status = checkout(stmt, 0, &lease);
    if (status) return status;
    Session *s = &lease->session;
    reset_params(s);
    free(s->values);
    free(s->bound);
    s->values = NULL;
    s->bound = NULL;
    if (!driver_finalize(s)) {
        s->failed = 1;
        status = -2;
    }
    publish(lease, lease->tx, 0);
    return status;
}
