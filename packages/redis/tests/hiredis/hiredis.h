#ifndef AXREDIS_TEST_HIREDIS_H
#define AXREDIS_TEST_HIREDIS_H

#include <stddef.h>
#include <sys/time.h>

#define REDIS_OK 0
enum {
    REDIS_REPLY_STRING = 1, REDIS_REPLY_ARRAY, REDIS_REPLY_INTEGER, REDIS_REPLY_NIL,
    REDIS_REPLY_STATUS, REDIS_REPLY_ERROR
};

typedef struct { int err, fd; } redisContext;
typedef struct redisReply {
    int type;
    long long integer;
    size_t len;
    char *str;
    size_t elements;
    struct redisReply **element;
} redisReply;

redisContext *redisConnect(const char *host, int port);
redisContext *redisConnectWithTimeout(const char *host, int port, struct timeval timeout);
int redisSetTimeout(redisContext *ctx, struct timeval timeout);
void redisFree(redisContext *ctx);
void *redisCommand(redisContext *ctx, const char *format, ...);
void *redisCommandArgv(redisContext *ctx, int argc, const char **argv, const size_t *argvlen);
void freeReplyObject(void *reply);

#endif
