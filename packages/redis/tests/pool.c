#include "hiredis/hiredis.h"
#include "hiredis/hiredis_ssl.h"
#include "../redis.h"

#include <stdarg.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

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
    return &contexts[i];
}

static int slot(redisContext *ctx) {
    int i = ctx == &contexts[0] ? 0 : 1;
    CHECK(ctx == &contexts[i] && live[i]);
    return i;
}

void redisFree(redisContext *ctx) {
    live[slot(ctx)] = 0;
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

void freeReplyObject(void *object) {
    CHECK(object == &reply && pending);
    memset(text, 0, sizeof text);
    pending = 0;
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
    return EXIT_SUCCESS;
}
