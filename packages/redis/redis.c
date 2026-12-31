#include "redis.h"
#include "../postgres/pool.h"
#include "../postgres/result.h"
#include <hiredis/hiredis.h>
#include <string.h>

static void *connect_one(const char *host, int port) {
    redisContext *ctx = redisConnect(host, port);
    if (ctx && ctx->err) {
        redisFree(ctx);
        return NULL;
    }
    return ctx;
}

static void disconnect_one(void *ctx) { redisFree(ctx); }

int axredis_open(const char *host, int port, int size) {
    if (port < 1 || port > 65535) return -1;
    return pool_open(host, port, size);
}

int axredis_close(int pool) { return pool_close(pool); }

enum Operation { SET_VALUE, GET_VALUE, MATCH_VALUE, DELETE_KEY };

static long long run(int pool, enum Operation op, const char *key, const char *value) {
    Slot *slot;
    int status = acquire(pool, &slot);
    if (status) return status;
    redisReply *reply;
    if (op == SET_VALUE) reply = redisCommand(slot->conn, "SET %s %s", key, value);
    else if (op == MATCH_VALUE || op == GET_VALUE) reply = redisCommand(slot->conn, "GET %s", key);
    else reply = redisCommand(slot->conn, "DEL %s", key);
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
