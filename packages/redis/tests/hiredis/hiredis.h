#ifndef AXREDIS_TEST_HIREDIS_H
#define AXREDIS_TEST_HIREDIS_H

#include <stddef.h>

enum {
    REDIS_REPLY_STRING = 1, REDIS_REPLY_INTEGER = 3, REDIS_REPLY_NIL,
    REDIS_REPLY_STATUS, REDIS_REPLY_ERROR
};

typedef struct { int err; } redisContext;
typedef struct {
    int type;
    long long integer;
    size_t len;
    char *str;
} redisReply;

redisContext *redisConnect(const char *host, int port);
void redisFree(redisContext *ctx);
void *redisCommand(redisContext *ctx, const char *format, ...);
void freeReplyObject(void *reply);

#endif
