#include "hiredis.h"

struct ssl_st;
int redisInitiateSSL(redisContext *ctx, struct ssl_st *ssl);
