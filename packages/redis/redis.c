#define _POSIX_C_SOURCE 200809L
#include "redis.h"
#include "../postgres/pool.h"
#include "../postgres/result.h"
#include <arpa/inet.h>
#include <errno.h>
#include <signal.h>
#include <sys/time.h>
#include <hiredis/hiredis.h>
#include <hiredis/hiredis_ssl.h>
#include <openssl/ssl.h>
#include <openssl/x509v3.h>
#include <string.h>
#include <time.h>

// OpenSSL can write even while reading or failing a handshake. Its socket
// BIO does not expose MSG_NOSIGNAL. Never change the process disposition.
typedef struct {
    sigset_t pipe, previous;
    int pending;
} PipeGuard;

static int block_pipe(PipeGuard *guard) {
    sigset_t pending;
    sigemptyset(&guard->pipe);
    sigaddset(&guard->pipe, SIGPIPE);
    if (pthread_sigmask(SIG_BLOCK, &guard->pipe, &guard->previous)) return -1;
    if (sigpending(&pending)) {
        pthread_sigmask(SIG_SETMASK, &guard->previous, NULL);
        return -1;
    }
    guard->pending = sigismember(&pending, SIGPIPE);
    return 0;
}

static void restore_pipe(const PipeGuard *guard) {
    int saved = errno;
    sigset_t pending;
    if (!guard->pending && !sigpending(&pending) && sigismember(&pending, SIGPIPE)) {
#ifdef __APPLE__
        int signal_number;
        sigwait(&guard->pipe, &signal_number);
#else
        const struct timespec now = {0};
        while (sigtimedwait(&guard->pipe, NULL, &now) < 0 && errno == EINTR) {}
#endif
    }
    pthread_sigmask(SIG_SETMASK, &guard->previous, NULL);
    errno = saved;
}

typedef struct {
    const char *host;
    SSL_CTX *tls;
    const char *sni;
} Endpoint;

static int start_tls(redisContext *ctx, const Endpoint *endpoint) {
    SSL *ssl = SSL_new(endpoint->tls);
    if (!ssl) return -1;
    // hiredis takes ownership of the SSL object only on success.
    if ((endpoint->sni && !SSL_set_tlsext_host_name(ssl, endpoint->sni)) ||
        redisInitiateSSL(ctx, ssl) != REDIS_OK) {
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
    if (ctx->err || (endpoint->tls &&
        (redisSetTimeout(ctx, timeout) != REDIS_OK || start_tls(ctx, endpoint)))) {
        redisFree(ctx);
        return NULL;
    }
    return ctx;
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
    PipeGuard guard;
    if (block_pipe(&guard)) goto done;
    result = pool_open(&endpoint, port, size);
    restore_pipe(&guard);
done:
    // Each successfully attached SSL retains its own reference.
    SSL_CTX_free(tls);
    return result;
}

int axredis_close(int pool) {
    PipeGuard guard;
    if (block_pipe(&guard)) return -1;
    int result = pool_close(pool);
    restore_pipe(&guard);
    return result;
}

enum Operation { SET_VALUE, GET_VALUE, MATCH_VALUE, DELETE_KEY };

static long long run(int pool, enum Operation op, const char *key, const char *value) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    PipeGuard guard;
    if (block_pipe(&guard)) {
        release(slot, 0);
        return -2;
    }
    redisReply *reply;
    if (op == SET_VALUE) reply = redisCommand(slot->conn, "SET %s %s", key, value);
    else if (op == MATCH_VALUE || op == GET_VALUE) reply = redisCommand(slot->conn, "GET %s", key);
    else reply = redisCommand(slot->conn, "DEL %s", key);
    restore_pipe(&guard);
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
