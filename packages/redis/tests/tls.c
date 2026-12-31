#define _POSIX_C_SOURCE 200809L
#include "../redis.h"
#include <hiredis/hiredis.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "redis TLS line %d: %s\n", __LINE__, #expr); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

static const char host[] = "127.0.0.1";
static const char key[] = "axiom:tls";
static const char value[] = "O'Reilly %s";

static void round_trip(int pool, int observe_port) {
    CHECK(pool > 0);
    CHECK(axredis_set(pool, key, value) == 0);
    CHECK(axredis_matches(pool, key, value) == 1);
    if (observe_port) {
        // Each client has just one last command. Both must still be connected.
        redisContext *observer = redisConnect(host, observe_port);
        CHECK(observer && !observer->err);
        redisReply *clients = redisCommand(observer, "CLIENT LIST");
        CHECK(clients && clients->type == REDIS_REPLY_STRING);
        CHECK(strstr(clients->str, " cmd=set") && strstr(clients->str, " cmd=get"));
        freeReplyObject(clients);
        redisFree(observer);
    }
    long long field = axredis_get(pool, key);
    CHECK(field > 0 && axredis_len(field) == (int)strlen(value));
    for (int i = 0; i < axredis_len(field); i++) CHECK(axredis_byte(field, i) == value[i]);
    CHECK(axredis_free(field) == 0);
    CHECK(axredis_del(pool, key) == 1 && axredis_get(pool, key) == -4);
    CHECK(axredis_close(pool) == 0);
}

static void check_signals(int blocked, int pending) {
    sigset_t mask, signals;
    struct sigaction action;
    CHECK(sigaction(SIGPIPE, NULL, &action) == 0 && action.sa_handler == SIG_DFL);
    CHECK(pthread_sigmask(SIG_BLOCK, NULL, &mask) == 0);
    CHECK(sigismember(&mask, SIGUSR1) == 1 && sigismember(&mask, SIGPIPE) == blocked);
    CHECK(sigpending(&signals) == 0 && sigismember(&signals, SIGPIPE) == pending);
}

static void disconnects(int port) {
    sigset_t mask;
    CHECK(signal(SIGPIPE, SIG_DFL) != SIG_ERR);
    CHECK(sigemptyset(&mask) == 0 && sigaddset(&mask, SIGUSR1) == 0);
    CHECK(pthread_sigmask(SIG_SETMASK, &mask, NULL) == 0);
    for (int i = 0; i < 3; i++) {
        if (i == 1) {
            CHECK(sigaddset(&mask, SIGPIPE) == 0);
            CHECK(pthread_sigmask(SIG_BLOCK, &mask, NULL) == 0);
        }
        if (i == 2) CHECK(raise(SIGPIPE) == 0);
        CHECK(axredis_open_tls(host, port, 1, "ca.pem", "redis.test") == -1);
        check_signals(i >= 1, i == 2);
        int pool = axredis_open_tls(host, port, 1, "ca.pem", "redis.test");
        CHECK(pool > 0);
        CHECK(axredis_get(pool, key) == -2);
        CHECK(axredis_close(pool) == 0);
        check_signals(i >= 1, i == 2);
    }
}

int main(int argc, char **argv) {
    CHECK(argc == 2 || argc == 3);
    int tls = atoi(argv[1]);
    if (argc == 3 && !strcmp(argv[2], "disconnect")) {
        disconnects(tls);
        return 0;
    }
    if (argc == 2) {
        // The probe rejects slot two, accepts an IP reopen, then stalls.
        CHECK(axredis_open_tls(host, tls, 2, "ca.pem", "redis.test") == -1);
        int pool = axredis_open_tls(host, tls, 1, "ca.pem", "192.0.2.1");
        CHECK(pool > 0 && axredis_close(pool) == 0);
        CHECK(axredis_open_tls(host, tls, 1, "ca.pem", "redis.test") == -1);
        return 0;
    }
    int plain = atoi(argv[2]);
    int first = axredis_open_tls(host, tls, 2, "ca.pem", "redis.test");
    round_trip(first, plain);

    CHECK(axredis_open_tls(host, tls, 1, "ca.pem", "other.test") == -1);
    CHECK(axredis_open_tls(host, tls, 1, "ca.pem", host) == -1);
    CHECK(axredis_open_tls(host, tls, 1, "wrong.pem", "redis.test") == -1);
    CHECK(axredis_open_tls(host, tls, 1, "", "redis.test") == -1);
    CHECK(axredis_open_tls(host, tls, 1, "ca.pem", "") == -1);
    CHECK(axredis_open_tls(host, plain, 1, "ca.pem", "redis.test") == -1);

    round_trip(axredis_open(host, plain, 2), 0);
    int next = axredis_open_tls(host, tls, 2, "ca.pem", "192.0.2.1");
    CHECK(next > 0 && next != first && axredis_close(first) == -1);
    round_trip(next, 0);
    return 0;
}
