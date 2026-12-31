#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <pthread.h>
#include <stdlib.h>
#include <time.h>

extern void axiom_cancel_trigger(void *scope);

static pthread_t worker;

static void *cancel_later(void *scope) {
    struct timespec delay = {0, 100000000};
    while (nanosleep(&delay, &delay) != 0)
        if (errno != EINTR)
            abort();
    axiom_cancel_trigger(scope);
    return NULL;
}

void test_cancel_start(void *scope) {
    if (pthread_create(&worker, NULL, cancel_later, scope))
        abort();
}

void test_cancel_join(void) {
    if (pthread_join(worker, NULL))
        abort();
}
