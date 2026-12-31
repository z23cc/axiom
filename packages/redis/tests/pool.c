#include "hiredis/hiredis.h"
#include "hiredis/hiredis_ssl.h"
#include "../redis.h"

#include <stdarg.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "redis pool line %d: %s\n", __LINE__, #expr); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

static const char host[] = "127.0.0.1";
static const char key[] = "axiom:test";
static const char value[] = "O'Reilly %s";
enum scenario { NORMAL, BAD_SECOND, SERVER_ERROR, NO_REPLY };
static enum scenario scenario;
static redisContext contexts[2];
static redisReply reply;
static char text[sizeof value];
static int connects, frees, live[2], uses[2], pending, stored;

// No plaintext call or invalid TLS configuration should reach these.
redisContext *redisConnectWithTimeout(const char *address, int port, struct timeval timeout) {
    (void)address; (void)port; (void)timeout;
    abort();
}

int redisSetTimeout(redisContext *ctx, struct timeval timeout) {
    (void)ctx; (void)timeout;
    abort();
}

int redisInitiateSSL(redisContext *ctx, struct ssl_st *ssl) {
    (void)ctx; (void)ssl;
    abort();
}

redisContext *redisConnect(const char *address, int port) {
    CHECK(address && !strcmp(address, host) && port == 6379);
    int i = connects - frees;
    CHECK(i >= 0 && i < 2 && !live[i]);
    connects++;
    live[i] = 1;
    contexts[i].err = scenario == BAD_SECOND && i == 1;
    contexts[i].fd = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(contexts[i].fd >= 0);
    return &contexts[i];
}

static int slot(redisContext *ctx) {
    int i = ctx == &contexts[0] ? 0 : 1;
    CHECK(ctx == &contexts[i] && live[i]);
    return i;
}

void redisFree(redisContext *ctx) {
    live[slot(ctx)] = 0;
    CHECK(close(ctx->fd) == 0);
    frees++;
}

void *redisCommand(redisContext *ctx, const char *format, ...) {
    CHECK(!pending && !ctx->err);
    uses[slot(ctx)]++;
    va_list args;
    va_start(args, format);
    CHECK(!strcmp(va_arg(args, const char *), key));
    if (!strcmp(format, "SET %s %s")) {
        CHECK(!strcmp(va_arg(args, const char *), value));
        reply = (redisReply){.type = REDIS_REPLY_STATUS, .str = "OK", .len = 2};
        stored = 1;
    } else if (!strcmp(format, "GET %s")) {
        memcpy(text, value, sizeof value);
        reply = (redisReply){.type = stored ? REDIS_REPLY_STRING : REDIS_REPLY_NIL,
                             .str = stored ? text : NULL, .len = stored ? strlen(value) : 0};
    } else {
        CHECK(!strcmp(format, "DEL %s"));
        reply = (redisReply){.type = REDIS_REPLY_INTEGER, .integer = stored};
        stored = 0;
    }
    va_end(args);
    if (scenario == NO_REPLY) return NULL;
    if (scenario == SERVER_ERROR) reply.type = REDIS_REPLY_ERROR;
    pending = 1;
    return &reply;
}

static const char *expected;
static int expected_slot;

static void expect(int connection, const char *name) {
    CHECK(!expected && !pending);
    expected_slot = connection;
    expected = name;
}

void *redisCommandArgv(redisContext *ctx, int argc, const char **argv, const size_t *argvlen) {
    CHECK(expected && !pending && slot(ctx) == expected_slot && !ctx->err);
    int get = !strcmp(expected, "GET");
    CHECK(argc == (get ? 2 : 1));
    for (int i = 0; i < argc; i++) {
        const char *arg = i ? key : expected;
        CHECK(argv[i] && !strcmp(argv[i], arg));
        CHECK(!argvlen || argvlen[i] == strlen(arg));
    }
    expected = NULL;
    if (scenario == NO_REPLY) return NULL;
    if (scenario == SERVER_ERROR) {
        reply = (redisReply){.type = REDIS_REPLY_ERROR, .str = "ERR rejected", .len = 12};
    } else if (get && expected_slot == 1) {
        memcpy(text, "A\0\xff", 3);
        reply = (redisReply){.type = REDIS_REPLY_STRING, .str = text, .len = 3};
    } else {
        reply = (redisReply){.type = REDIS_REPLY_STATUS, .str = get ? "QUEUED" : "OK",
                             .len = get ? 6 : 2};
    }
    pending = 1;
    return &reply;
}

void freeReplyObject(void *object) {
    CHECK(object == &reply && pending);
    memset(text, 0, sizeof text);
    pending = 0;
}

static void transaction_failures(void) {
    long long get = axredis_prepare("GET", 1);
    CHECK(get > 0 && axredis_bind(get, 0, key) == 0);
    int pool = axredis_open(host, 6379, 2);
    CHECK(pool > 0);
    expect(0, "MULTI");
    long long tx = axredis_multi(pool);
    CHECK(tx > 0 && axredis_close(pool) == -3);
    expect(0, "GET");
    CHECK(axredis_queue(tx, get) == 0);
    // Ordinary commands must skip the pinned connection even after a full rotation.
    for (int i = 0; i < 2; i++) {
        expect(1, "GET");
        long long r = axredis_execute(pool, get);
        CHECK(r > 0 && axredis_reply_len(r) == 3);
        CHECK(axredis_reply_byte(r, 1) == 0 && axredis_reply_byte(r, 2) == 255);
        CHECK(axredis_reply_free(r) == 0);
    }
    scenario = SERVER_ERROR;
    expect(0, "GET");
    CHECK(axredis_queue(tx, get) == -2);
    scenario = NORMAL;
    expect(0, "DISCARD");
    CHECK(axredis_discard(tx) == 0);
    CHECK(!expected && !pending && axredis_close(pool) == 0);

    enum { EXECUTE, MULTI, QUEUE, EXEC, DISCARD };
    for (int failure = EXECUTE; failure <= DISCARD; failure++) {
        pool = axredis_open(host, 6379, 1);
        CHECK(pool > 0);
        if (failure >= QUEUE) {
            expect(0, "MULTI");
            tx = axredis_multi(pool);
            CHECK(tx > 0 && axredis_execute(pool, get) == -3 && axredis_multi(pool) == -3);
        }
        scenario = NO_REPLY;
        switch (failure) {
            case EXECUTE: expect(0, "GET"); CHECK(axredis_execute(pool, get) == -2); break;
            case MULTI: expect(0, "MULTI"); CHECK(axredis_multi(pool) == -2); break;
            case QUEUE: expect(0, "GET"); CHECK(axredis_queue(tx, get) == -2); break;
            case EXEC: expect(0, "EXEC"); CHECK(axredis_exec(tx) == -2); break;
            case DISCARD: expect(0, "DISCARD"); CHECK(axredis_discard(tx) == -2); break;
        }
        scenario = NORMAL;
        CHECK(!expected && !pending);
        if (failure >= QUEUE) CHECK(axredis_exec(tx) == -1 && axredis_discard(tx) == -1);
        CHECK(axredis_execute(pool, get) == -1 && axredis_close(pool) == 0);
    }
    CHECK(axredis_command_free(get) == 0 && connects == frees);
}

int main(void) {
    CHECK(axredis_open_tls(host, 6379, 1, "", host) == -1);
    CHECK(axredis_open_tls(host, 6379, 1, "ca.pem", NULL) == -1);
    CHECK(axredis_open_tls(host, 6379, 1, "ca.pem", "") == -1);
    CHECK(axredis_open_tls(host, 6379, 1, "ca.pem", ".example.org") == -1);
    CHECK(axredis_open_tls(host, 6379, 1, "ca.pem", "*.example.org") == -1);
    CHECK(axredis_open(host, 0, 1) == -1 && axredis_open(host, 65536, 1) == -1);
    CHECK(axredis_open(host, 6379, 0) == -1 && !connects);
    scenario = BAD_SECOND;
    CHECK(axredis_open(host, 6379, 2) == -1 && connects == 2 && frees == 2);
    scenario = NORMAL;
    int pool = axredis_open(host, 6379, 2);
    CHECK(pool > 0 && axredis_open(host, 6379, 1) == -3);
    CHECK(axredis_set(pool, key, value) == 0);
    CHECK(axredis_matches(pool, key, value) == 1);
    long long h = axredis_get(pool, key);
    CHECK(h > INT_MAX);
    CHECK(h > 0 && !pending);
    CHECK(axredis_matches(pool, key, "O'Reilly %d") == 0);
    CHECK(uses[0] == 2 && uses[1] == 2 && connects == 4 && frees == 2);
    CHECK(axredis_del(pool, key) == 1 && axredis_del(pool, key) == 0);
    CHECK(axredis_matches(pool, key, value) == 0 && axredis_get(pool, key) == -4);
    scenario = SERVER_ERROR;
    CHECK(axredis_get(pool, key) == -2 && !pending);
    scenario = NO_REPLY;
    CHECK(axredis_get(pool, key) == -2);
    CHECK(axredis_get(pool, key) == -1);
    CHECK(axredis_close(pool) == 0 && frees == connects && !pending);
    CHECK(axredis_close(pool) == -1);

    CHECK(axredis_len(h) == (int)strlen(value));
    for (int i = 0; i < axredis_len(h); i++) CHECK(axredis_byte(h, i) == value[i]);
    CHECK(axredis_byte(h, -1) == -2 && axredis_byte(h, axredis_len(h)) == -2);
    CHECK(axredis_free(h) == 0 && axredis_free(h) == -1);
    CHECK(axredis_len(h) == -1 && axredis_byte(h, 0) == -1);

    scenario = NORMAL;
    int next = axredis_open(host, 6379, 1);
    CHECK(next > 0 && next != pool);
    CHECK(axredis_del(pool, key) == -1 && axredis_close(pool) == -1);
    CHECK(axredis_get(next, key) == -4);
    CHECK(axredis_close(next) == 0 && frees == connects && !pending);
    transaction_failures();
    return EXIT_SUCCESS;
}
