#define _POSIX_C_SOURCE 200809L
#include "../temporal.h"
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#define CHECK(expr) do {                                                      \
    if (!(expr)) {                                                            \
        fprintf(stderr, "line %d: %s\n", __LINE__, #expr);                    \
        exit(EXIT_FAILURE);                                                   \
    }                                                                         \
} while (0)

static long long reference_ns(clockid_t clock) {
    struct timespec ts;
    CHECK(clock_gettime(clock, &ts) == 0);
    return ts.tv_sec * 1000000000LL + ts.tv_nsec;
}

static void test_clocks(void) {
    long long before = reference_ns(CLOCK_MONOTONIC);
    long long first = monotonic_ns();
    long long second = monotonic_ns();
    CHECK(before <= first && first <= second);
    CHECK(second <= reference_ns(CLOCK_MONOTONIC));

    before = reference_ns(CLOCK_REALTIME);
    long long now = unix_ns();
    CHECK(before <= now && now <= reference_ns(CLOCK_REALTIME));
}

static void test_scale(long long (*convert)(long long), long long factor) {
    long long limit = LLONG_MAX / factor;
    CHECK(convert(0) == 0);
    CHECK(convert(limit) == limit * factor);
    CHECK(convert(-limit) == -limit * factor);
    CHECK(convert(limit + 1) == LLONG_MIN);
    CHECK(convert(-limit - 1) == LLONG_MIN);
    CHECK(convert(LLONG_MIN) == LLONG_MIN);
}

static void test_arithmetic(void) {
    CHECK(temporal_error() == LLONG_MIN);
    test_scale(duration_seconds, 1000000000LL);
    test_scale(duration_millis, 1000000LL);

    CHECK(add_ns(3, -5) == -2);
    CHECK(add_ns(LLONG_MAX - 1, 1) == LLONG_MAX);
    CHECK(add_ns(-LLONG_MAX + 1, -1) == -LLONG_MAX);
    CHECK(add_ns(LLONG_MAX, 1) == LLONG_MIN);
    CHECK(add_ns(-LLONG_MAX, -1) == LLONG_MIN);
    CHECK(add_ns(-LLONG_MAX, -2) == LLONG_MIN);
    CHECK(add_ns(LLONG_MIN, 1) == LLONG_MIN);
    CHECK(add_ns(1, LLONG_MIN) == LLONG_MIN);

    CHECK(difference_ns(-2, 3) == -5);
    CHECK(difference_ns(0, -LLONG_MAX) == LLONG_MAX);
    CHECK(difference_ns(0, LLONG_MAX) == -LLONG_MAX);
    CHECK(difference_ns(LLONG_MAX, -1) == LLONG_MIN);
    CHECK(difference_ns(-LLONG_MAX, 1) == LLONG_MIN);
    CHECK(difference_ns(-LLONG_MAX, 2) == LLONG_MIN);
    CHECK(difference_ns(LLONG_MIN, -1) == LLONG_MIN);
    CHECK(difference_ns(-1, LLONG_MIN) == LLONG_MIN);
}

static void test_offsets(void) {
    const char *ny = "America/New_York";
    const long long spring = 1710054000LL * 1000000000LL;
    const long long fall = 1730613600LL * 1000000000LL;
    const long long spring_1969 = -21488400LL * 1000000000LL;
    CHECK(offset_seconds("UTC", 0) == 0);
    CHECK(offset_seconds("Asia/Kathmandu", spring) == 20700);
    CHECK(offset_seconds(ny, spring - 1) == -18000);
    CHECK(offset_seconds(ny, spring) == -14400);
    CHECK(offset_seconds(ny, fall - 1) == -14400);
    CHECK(offset_seconds(ny, fall) == -18000);
    CHECK(offset_seconds(ny, spring_1969 - 1) == -18000);
    CHECK(offset_seconds(ny, spring_1969) == -14400);

    CHECK(offset_seconds("UTC", LLONG_MIN) == LLONG_MIN);
    CHECK(offset_seconds(NULL, 0) == LLONG_MIN);
    CHECK(offset_seconds("", 0) == LLONG_MIN);
    CHECK(offset_seconds("America/No_Such_City", 0) == LLONG_MIN);
    CHECK(offset_seconds("GMT+05:30", 0) == LLONG_MIN);
    CHECK(offset_seconds("\xff", 0) == LLONG_MIN);
}

int main(void) {
    test_clocks();
    test_arithmetic();
    test_offsets();
    return EXIT_SUCCESS;
}
