#if defined(__linux__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include "redis.h"
#include "../postgres/pool.h"
#include "../postgres/result.h"
#include <arpa/inet.h>
#include <sys/socket.h>
#include <sys/time.h>
#ifndef SO_NOSIGPIPE
#include <errno.h>
#include <signal.h>
#include <time.h>
#endif
#include <hiredis/hiredis.h>
#include <hiredis/hiredis_ssl.h>
#include <openssl/ssl.h>
#include <openssl/x509v3.h>
#include <string.h>

// OpenSSL can write during the handshake and while reading a reply.
// Prefer socket-local protection, including on pooled plaintext sockets.
#ifdef SO_NOSIGPIPE
#define REDIS_IO(result, failure, call) ((result) = (call))
#else
// hiredis owns the writes, so we cannot pass MSG_NOSIGNAL to send().
// Preserve both the caller's mask and any SIGPIPE that was already pending.
typedef struct {
    sigset_t mask, previous;
    int pending;
} PipeGuard;

static int block_pipe(PipeGuard *guard) {
    sigemptyset(&guard->mask);
    sigaddset(&guard->mask, SIGPIPE);
    if (pthread_sigmask(SIG_BLOCK, &guard->mask, &guard->previous)) return -1;
    sigset_t pending;
    if (sigpending(&pending)) {
        pthread_sigmask(SIG_SETMASK, &guard->previous, NULL);
        return -1;
    }
    guard->pending = sigismember(&pending, SIGPIPE);
    return 0;
}

static void restore_pipe(PipeGuard *guard, int failed) {
    if (failed && !guard->pending) {
        int saved = errno;
        const struct timespec now = {0};
        while (sigtimedwait(&guard->mask, NULL, &now) < 0 && errno == EINTR) {}
        errno = saved;
    }
    pthread_sigmask(SIG_SETMASK, &guard->previous, NULL);
}

#define REDIS_IO(result, failure, call) do { \
    PipeGuard guard; \
    if (block_pipe(&guard)) (result) = (failure); \
    else { \
        (result) = (call); \
        restore_pipe(&guard, (result) == (failure)); \
    } \
} while (0)
#endif

typedef struct {
    const char *host;
    SSL_CTX *tls;
    const char *sni;
} Endpoint;

static int start_tls(redisContext *ctx, const Endpoint *endpoint) {
    SSL *ssl = SSL_new(endpoint->tls);
    if (!ssl) return -1;
    // hiredis takes ownership of the SSL object only on success.
    int result = -1;
    if (!endpoint->sni || SSL_set_tlsext_host_name(ssl, endpoint->sni))
        REDIS_IO(result, -1, redisInitiateSSL(ctx, ssl));
    if (result != REDIS_OK) {
        SSL_free(ssl);
        return -1;
    }
    return 0;
}

static void *connect_one(const void *options, int port) {
    const Endpoint *endpoint = options;
    const struct timeval timeout = {.tv_sec = 3};
    redisContext *ctx = endpoint->tls
        ? redisConnectWithTimeout(endpoint->host, port, timeout)
        : redisConnect(endpoint->host, port);
    if (!ctx) return NULL;
    if (ctx->err) goto fail;
#ifdef SO_NOSIGPIPE
    int yes = 1;
    if (setsockopt(ctx->fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes))) goto fail;
#endif
    if (endpoint->tls && (redisSetTimeout(ctx, timeout) != REDIS_OK ||
                          start_tls(ctx, endpoint))) goto fail;
    return ctx;
fail:
    redisFree(ctx);
    return NULL;
}

static void disconnect_one(void *ctx) { redisFree(ctx); }

int axredis_open(const char *host, int port, int size) {
    if (!host || port < 1 || port > 65535) return -1;
    const Endpoint endpoint = {.host = host};
    return pool_open(&endpoint, port, size);
}

int axredis_open_tls(const char *host, int port, int size, const char *ca_file, const char *server_name) {
    if (!host || !*host || port < 1 || port > 65535 || size < 1 || size > MAX_CONNECTIONS ||
        !ca_file || !*ca_file || !server_name || !*server_name ||
        *server_name == '.' || strchr(server_name, '*')) return -1;

    SSL_CTX *tls = SSL_CTX_new(TLS_client_method());
    if (!tls) return -1;
    int result = -1;
    SSL_CTX_set_verify(tls, SSL_VERIFY_PEER, NULL);
    if (!SSL_CTX_set_min_proto_version(tls, TLS1_2_VERSION) ||
        !SSL_CTX_load_verify_locations(tls, ca_file, NULL)) goto done;

    Endpoint endpoint = {.host = host, .tls = tls};
    X509_VERIFY_PARAM *param = SSL_CTX_get0_param(tls);
    unsigned char ip[16];
    if (inet_pton(AF_INET, server_name, ip) == 1) {
        if (!X509_VERIFY_PARAM_set1_ip(param, ip, 4)) goto done;
    } else if (inet_pton(AF_INET6, server_name, ip) == 1) {
        if (!X509_VERIFY_PARAM_set1_ip(param, ip, 16)) goto done;
    } else {
        X509_VERIFY_PARAM_set_hostflags(param, X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS |
                                             X509_CHECK_FLAG_NEVER_CHECK_SUBJECT);
        if (!X509_VERIFY_PARAM_set1_host(param, server_name, 0)) goto done;
        endpoint.sni = server_name;
    }
    result = pool_open(&endpoint, port, size);
done:
    // Each successfully attached SSL retains its own reference.
    SSL_CTX_free(tls);
    return result;
}

int axredis_close(int pool) { return pool_close(pool); }

enum Operation { SET_VALUE, GET_VALUE, MATCH_VALUE, DELETE_KEY };

static long long run(int pool, enum Operation op, const char *key, const char *value) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    redisReply *reply;
    if (op == SET_VALUE)
        REDIS_IO(reply, NULL, redisCommand(slot->conn, "SET %s %s", key, value));
    else if (op == MATCH_VALUE || op == GET_VALUE)
        REDIS_IO(reply, NULL, redisCommand(slot->conn, "GET %s", key));
    else
        REDIS_IO(reply, NULL, redisCommand(slot->conn, "DEL %s", key));
    long long result = -2;
    int failed = !reply;
    if (reply) {
        if (op == SET_VALUE && reply->type == REDIS_REPLY_STATUS &&
            !strcmp(reply->str, "OK")) result = 0;
        if (op == GET_VALUE && reply->type == REDIS_REPLY_NIL) result = -4;
        if (op == GET_VALUE && reply->type == REDIS_REPLY_STRING)
            result = copy_field(reply->str, reply->len);
        if (op == MATCH_VALUE && reply->type == REDIS_REPLY_NIL) result = 0;
        if (op == MATCH_VALUE && reply->type == REDIS_REPLY_STRING)
            result = reply->len == strlen(value) && !memcmp(reply->str, value, reply->len);
        if (op == DELETE_KEY && reply->type == REDIS_REPLY_INTEGER)
            result = reply->integer == 1;
        freeReplyObject(reply);
    }
    release(slot, failed);
    return result;
}

int axredis_set(int pool, const char *key, const char *value) {
    return run(pool, SET_VALUE, key, value);
}
int axredis_matches(int pool, const char *key, const char *value) {
    return run(pool, MATCH_VALUE, key, value);
}
int axredis_del(int pool, const char *key) {
    return run(pool, DELETE_KEY, key, NULL);
}

long long axredis_get(int pool, const char *key) { return run(pool, GET_VALUE, key, NULL); }
int axredis_len(long long handle) { return field_length(handle); }
int axredis_byte(long long handle, int index) { return field_byte(handle, index); }
int axredis_free(long long handle) { return field_free(handle); }

// Share result.h's field_lock and monotonic last_id with scalar GET, so
// handles cannot alias across kinds. Never hold this lock across Redis I/O.
enum { MAX_ARGS = 64, MAX_COMMANDS = 64, MAX_REPLIES = 64 };
typedef struct {
    long long id;
    int argc, busy;
    const char *argv[MAX_ARGS + 1];
} Command;

typedef struct {
    long long id;
    redisReply *root, *node;
} Reply;

typedef struct {
    long long id;
    Slot *slot;
    int busy;
} Transaction;

static Command commands[MAX_COMMANDS];
static Reply replies[MAX_REPLIES];
static Transaction transactions[MAX_CONNECTIONS];

static Command *find_command(long long id) {
    if (id > 0)
        for (int i = 0; i < MAX_COMMANDS; i++)
            if (commands[i].id == id) return &commands[i];
    return NULL;
}

long long axredis_prepare(const char *name, int argc) {
    // Only data commands: caller-controlled session state could escape to
    // another borrower or end a pinned transaction behind the driver's back.
    static const char *const names[] = {
        "SET", "GET", "MSET", "MGET", "DEL", "EXISTS", "INCR", "INCRBY", "DECR",
        "EXPIRE", "TTL", "HSET", "HGET", "HMGET", "HGETALL", "HDEL",
        "LPUSH", "RPUSH", "LRANGE", "LLEN", "SADD", "SMEMBERS", "SREM", "PING", NULL
    };
    if (!name || argc < 0 || argc > MAX_ARGS) return -1;
    int n = 0;
    while (names[n] && strcmp(names[n], name)) n++;
    if (!names[n]) return -1;

    pthread_mutex_lock(&field_lock);
    long long result = -3;
    for (int i = 0; i < MAX_COMMANDS && last_id < LLONG_MAX; i++) {
        if (commands[i].id) continue;
        result = ++last_id;
        commands[i] = (Command){.id = result, .argc = argc + 1, .argv = {names[n]}};
        break;
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}

int axredis_bind(long long command, int index, const char *value) {
    if (!value) return -1;
    pthread_mutex_lock(&field_lock);
    Command *cmd = find_command(command);
    int result = -1;
    if (cmd && cmd->busy) result = -3;
    else if (cmd) {
        result = -2;
        if (index >= 0 && index < cmd->argc - 1) {
            size_t size = strlen(value) + 1;
            char *copy = malloc(size);
            if (copy) {
                memcpy(copy, value, size);
                free((void *)cmd->argv[index + 1]);
                cmd->argv[index + 1] = copy;
                result = 0;
            }
        }
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}

int axredis_command_free(long long command) {
    pthread_mutex_lock(&field_lock);
    Command *cmd = find_command(command);
    int result = -1;
    if (cmd && cmd->busy) result = -3;
    else if (cmd) {
        for (int i = 1; i < cmd->argc; i++) free((void *)cmd->argv[i]);
        *cmd = (Command){0};
        result = 0;
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}

static int claim_command(long long id, Command **out) {
    Command *cmd = find_command(id);
    if (!cmd) return -1;
    if (cmd->busy) return -3;
    for (int i = 1; i < cmd->argc; i++)
        if (!cmd->argv[i]) return -1;
    cmd->busy = 1;
    *out = cmd;
    return 0;
}

// Reserve before sending a possibly mutating command. A reserved handle
// isn't readable until its reply is published.
static Reply *reserve_reply(void) {
    for (int i = 0; i < MAX_REPLIES && last_id < LLONG_MAX; i++) {
        if (replies[i].id) continue;
        replies[i].id = ++last_id;
        return &replies[i];
    }
    return NULL;
}

static long long publish(Reply *out, redisReply *root) {
    if (!root) {
        *out = (Reply){0};
        return -2;
    }
    out->root = out->node = root;
    return out->id;
}

static redisReply *send_command(Slot *slot, Command *cmd) {
    redisReply *reply;
    REDIS_IO(reply, NULL, redisCommandArgv(slot->conn, cmd->argc, cmd->argv, NULL));
    return reply;
}

long long axredis_execute(int pool, long long command) {
    pthread_mutex_lock(&field_lock);
    Command *cmd;
    int status = claim_command(command, &cmd);
    Reply *out = NULL;
    if (!status && !(out = reserve_reply())) {
        cmd->busy = 0;
        status = -3;
    }
    pthread_mutex_unlock(&field_lock);
    if (status) return status;

    Slot *slot;
    status = acquire(pool, &slot);
    redisReply *reply = NULL;
    if (!status) {
        reply = send_command(slot, cmd);
        release(slot, !reply);
    }
    pthread_mutex_lock(&field_lock);
    cmd->busy = 0;
    long long result = publish(out, reply);
    pthread_mutex_unlock(&field_lock);
    return status ? status : result;
}

static Reply *find_reply(long long id) {
    if (id > 0)
        for (int i = 0; i < MAX_REPLIES; i++)
            if (replies[i].id == id && replies[i].node) return &replies[i];
    return NULL;
}

long long axredis_reply_at(long long reply, int index) {
    pthread_mutex_lock(&field_lock);
    Reply *parent = find_reply(reply);
    long long result = -1;
    if (parent) {
        redisReply *node = parent->node;
        result = -2;
        if (node->type == REDIS_REPLY_ARRAY && index >= 0 && (size_t)index < node->elements) {
            Reply *child = reserve_reply();
            result = -3;
            if (child) {
                child->root = parent->root;
                child->node = node->element[index];
                result = child->id;
            }
        }
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}

enum Property { TYPE, COUNT, INTEGER, LENGTH, BYTE };

static long long read_reply(long long id, enum Property property, int index) {
    pthread_mutex_lock(&field_lock);
    Reply *reply = find_reply(id);
    long long result = -1;
    if (reply) {
        redisReply *node = reply->node;
        result = -2;
        if (property == TYPE) result = node->type;
        else if (property == COUNT && node->type == REDIS_REPLY_ARRAY && node->elements <= INT_MAX)
            result = (int)node->elements;
        else if (property == INTEGER && node->type == REDIS_REPLY_INTEGER) result = node->integer;
        else if (node->type == REDIS_REPLY_STRING || node->type == REDIS_REPLY_STATUS ||
                 node->type == REDIS_REPLY_ERROR) {
            if (property == LENGTH && node->len <= INT_MAX) result = (int)node->len;
            if (property == BYTE && index >= 0 && (size_t)index < node->len)
                result = (unsigned char)node->str[index];
        }
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}

int axredis_reply_type(long long reply) { return (int)read_reply(reply, TYPE, 0); }
int axredis_reply_count(long long reply) { return (int)read_reply(reply, COUNT, 0); }
long long axredis_reply_integer(long long reply) { return read_reply(reply, INTEGER, 0); }
int axredis_reply_len(long long reply) { return (int)read_reply(reply, LENGTH, 0); }
int axredis_reply_byte(long long reply, int index) { return (int)read_reply(reply, BYTE, index); }

int axredis_reply_free(long long reply) {
    pthread_mutex_lock(&field_lock);
    Reply *entry = find_reply(reply);
    redisReply *root = NULL;
    if (entry) {
        root = entry->root;
        *entry = (Reply){0};
        // Each child retains the hiredis tree even after its parent is freed.
        for (int i = 0; i < MAX_REPLIES; i++)
            if (replies[i].root == root) { root = NULL; break; }
    }
    pthread_mutex_unlock(&field_lock);
    if (root) freeReplyObject(root);
    return entry ? 0 : -1;
}

static redisReply *control(Slot *slot, const char *name) {
    redisReply *reply;
    REDIS_IO(reply, NULL, redisCommandArgv(slot->conn, 1, &name, NULL));
    return reply;
}

static int status_is(redisReply *reply, const char *expected) {
    return reply && reply->type == REDIS_REPLY_STATUS && reply->len == strlen(expected) &&
           !memcmp(reply->str, expected, reply->len);
}

long long axredis_multi(int pool) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    pthread_mutex_lock(&field_lock);
    long long id = last_id < LLONG_MAX ? ++last_id : -3;
    pthread_mutex_unlock(&field_lock);
    if (id < 0) {
        release(slot, 0);
        return id;
    }

    redisReply *reply = control(slot, "MULTI");
    int ok = status_is(reply, "OK");
    int failed = !ok && (!reply || reply->type != REDIS_REPLY_ERROR);
    if (reply) freeReplyObject(reply);
    if (!ok) {
        release(slot, failed);
        return -2;
    }

    // One entry per slot. The pool keeps the slot busy until termination.
    pthread_mutex_lock(&field_lock);
    transactions[slot - slots] = (Transaction){.id = id, .slot = slot};
    pthread_mutex_unlock(&field_lock);
    return id;
}

static Transaction *find_transaction(long long id) {
    if (id > 0)
        for (int i = 0; i < MAX_CONNECTIONS; i++)
            if (transactions[i].id == id) return &transactions[i];
    return NULL;
}

int axredis_queue(long long tx, long long command) {
    pthread_mutex_lock(&field_lock);
    Transaction *transaction = find_transaction(tx);
    Command *cmd;
    int status = !transaction ? -1 : transaction->busy ? -3 : claim_command(command, &cmd);
    if (!status) transaction->busy = 1;
    pthread_mutex_unlock(&field_lock);
    if (status) return status;

    Slot *slot = transaction->slot;
    redisReply *reply = send_command(slot, cmd);
    int queued = status_is(reply, "QUEUED");
    // A Redis queue error leaves MULTI active. Let the caller DISCARD or
    // obtain the server's EXECABORT. Never reuse a slot of unknown state.
    int failed = !queued && (!reply || reply->type != REDIS_REPLY_ERROR);
    if (reply) freeReplyObject(reply);
    pthread_mutex_lock(&field_lock);
    cmd->busy = 0;
    if (failed) *transaction = (Transaction){0};
    else transaction->busy = 0;
    pthread_mutex_unlock(&field_lock);
    if (failed) release(slot, 1);
    return queued ? 0 : -2;
}

static long long finish_transaction(long long tx, int execute) {
    pthread_mutex_lock(&field_lock);
    Transaction *transaction = find_transaction(tx);
    Reply *out = NULL;
    int status = !transaction ? -1 : transaction->busy ? -3 : 0;
    if (!status && execute && !(out = reserve_reply())) status = -3;
    if (!status) transaction->busy = 1;
    pthread_mutex_unlock(&field_lock);
    if (status) return status;

    Slot *slot = transaction->slot;
    redisReply *reply = control(slot, execute ? "EXEC" : "DISCARD");
    // A rejected control command (e.g. ACL denial) may leave MULTI active.
    int ended = execute
        ? reply && (reply->type == REDIS_REPLY_ARRAY || reply->type == REDIS_REPLY_NIL ||
                    (reply->type == REDIS_REPLY_ERROR && !strncmp(reply->str, "EXECABORT ", 10)))
        : status_is(reply, "OK");

    pthread_mutex_lock(&field_lock);
    *transaction = (Transaction){0};
    long long result = execute ? publish(out, reply) : ended ? 0 : -2;
    pthread_mutex_unlock(&field_lock);
    if (!execute && reply) freeReplyObject(reply);
    release(slot, !ended);
    return result;
}

long long axredis_exec(long long tx) { return finish_transaction(tx, 1); }
int axredis_discard(long long tx) { return (int)finish_transaction(tx, 0); }
