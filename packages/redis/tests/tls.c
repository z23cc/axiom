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

static void check_text(long long r, int type, const char *expected) {
    int len = (int)strlen(expected);
    CHECK(r > 0 && axredis_reply_type(r) == type && axredis_reply_len(r) == len);
    for (int i = 0; i < len; i++) CHECK(axredis_reply_byte(r, i) == (unsigned char)expected[i]);
    CHECK(axredis_reply_byte(r, -1) == -2 && axredis_reply_byte(r, len) == -2);
    CHECK(axredis_reply_integer(r) == -2 && axredis_reply_at(r, 0) == -2);
    CHECK(axredis_reply_free(r) == 0 && axredis_reply_type(r) == -1);
}

static void check_mget(long long r, const char *expected) {
    CHECK(r > 0 && axredis_reply_type(r) == REDIS_REPLY_ARRAY && axredis_reply_count(r) == 2);
    CHECK(axredis_reply_at(r, -1) == -2 && axredis_reply_at(r, 2) == -2);
    long long found = axredis_reply_at(r, 0);
    long long missing = axredis_reply_at(r, 1);
    CHECK(axredis_reply_free(r) == 0 && axredis_reply_at(r, 0) == -1);
    CHECK(axredis_reply_type(missing) == REDIS_REPLY_NIL && axredis_reply_len(missing) == -2);
    CHECK(axredis_reply_free(missing) == 0 && axredis_reply_free(missing) == -1);
    check_text(found, REDIS_REPLY_STRING, expected);
}

static void prepared_commands(int pool) {
    CHECK(axredis_prepare("MULTI", 0) == -1 && axredis_prepare("SELECT", 1) == -1);
    CHECK(axredis_prepare("get", 1) == -1 && axredis_prepare("GET key", 0) == -1);
    CHECK(axredis_prepare("GET", -1) == -1 && axredis_prepare("GET", 65) == -1);
    long long set = axredis_prepare("SET", 2);
    long long mget = axredis_prepare("MGET", 2);
    long long incr = axredis_prepare("INCR", 1);
    CHECK(set > 0 && mget > 0 && incr > 0);
    CHECK(axredis_bind(set, -1, key) == -2 && axredis_bind(set, 2, key) == -2);
    CHECK(axredis_bind(set, 0, key) == 0 && axredis_execute(pool, set) == -1);
    CHECK(axredis_bind(mget, 0, key) == 0 && axredis_bind(mget, 1, "axiom:missing") == 0);
    CHECK(axredis_bind(incr, 0, key) == 0);
    char buffer[sizeof value];
    memcpy(buffer, value, sizeof value);
    CHECK(axredis_bind(set, 1, buffer) == 0);
    buffer[0] = 'X';
    check_text(axredis_execute(pool, set), REDIS_REPLY_STATUS, "OK");
    check_mget(axredis_execute(pool, mget), value);
    long long error = axredis_execute(pool, incr);
    CHECK(error > 0 && axredis_reply_type(error) == REDIS_REPLY_ERROR);
    CHECK(axredis_reply_len(error) > 0 && axredis_reply_free(error) == 0);

    long long tx = axredis_multi(pool);
    CHECK(tx > 0 && axredis_close(pool) == -3);
    CHECK(axredis_bind(set, 1, "") == 0 && axredis_queue(tx, set) == 0);
    CHECK(axredis_bind(set, 1, "discarded") == 0);
    CHECK(axredis_queue(tx, mget) == 0 && axredis_queue(tx, incr) == 0);
    CHECK(axredis_matches(pool, key, value) == 1);
    long long results = axredis_exec(tx);
    CHECK(results > 0 && axredis_reply_count(results) == 3);
    CHECK(axredis_exec(tx) == -1 && axredis_queue(tx, set) == -1 && axredis_discard(tx) == -1);
    check_text(axredis_reply_at(results, 0), REDIS_REPLY_STATUS, "OK");
    long long nested = axredis_reply_at(results, 1);
    error = axredis_reply_at(results, 2);
    CHECK(axredis_reply_free(results) == 0);
    CHECK(axredis_reply_type(error) == REDIS_REPLY_ERROR && axredis_reply_free(error) == 0);
    check_mget(nested, "");

    long long cancel = axredis_multi(pool);
    CHECK(cancel > 0 && cancel != tx && axredis_queue(cancel, set) == 0);
    CHECK(axredis_discard(cancel) == 0 && axredis_exec(cancel) == -1);
    CHECK(axredis_discard(cancel) == -1 && axredis_matches(pool, key, "") == 1);

    // An arity error occurs at queue time, so even earlier writes must be aborted.
    long long malformed = axredis_prepare("GET", 0);
    tx = axredis_multi(pool);
    CHECK(malformed > 0 && tx > 0 && axredis_queue(tx, set) == 0);
    CHECK(axredis_queue(tx, malformed) == -2);
    error = axredis_exec(tx);
    CHECK(error > 0 && axredis_reply_type(error) == REDIS_REPLY_ERROR);
    CHECK(axredis_reply_free(error) == 0 && axredis_matches(pool, key, "") == 1);
    CHECK(axredis_bind(set, 1, "4294967295") == 0);
    check_text(axredis_execute(pool, set), REDIS_REPLY_STATUS, "OK");
    CHECK(axredis_command_free(malformed) == 0 && axredis_command_free(set) == 0);
    CHECK(axredis_bind(set, 0, key) == -1 && axredis_command_free(set) == -1);
    CHECK(axredis_execute(pool, set) == -1 && axredis_command_free(mget) == 0);
    long long number = axredis_execute(pool, incr);
    CHECK(axredis_command_free(incr) == 0 && axredis_del(pool, key) == 1);
    CHECK(axredis_reply_type(number) == REDIS_REPLY_INTEGER && axredis_reply_integer(number) == 4294967296LL);
    CHECK(axredis_reply_count(number) == -2 && axredis_reply_byte(number, 0) == -2);
    CHECK(axredis_reply_free(number) == 0 && axredis_reply_integer(number) == -1);
}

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
    prepared_commands(pool);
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
