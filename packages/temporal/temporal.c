#define _POSIX_C_SOURCE 200809L
#include "temporal.h"
#include <limits.h>
#include <time.h>
#include <unicode/ucal.h>
#include <stdint.h>

_Static_assert(LLONG_MAX == INT64_MAX, "Axiom i64 required");
#define ERROR_NS LLONG_MIN
#define SECOND_NS 1000000000LL

long long temporal_error(void) {
    return ERROR_NS;
}

static long long scale(long long value, long long factor) {
    if (value < -LLONG_MAX / factor || value > LLONG_MAX / factor)
        return ERROR_NS;
    return value * factor;
}

long long duration_seconds(long long seconds) {
    return scale(seconds, SECOND_NS);
}

long long duration_millis(long long millis) {
    return scale(millis, 1000000);
}

long long add_ns(long long start, long long duration) {
    if (start == ERROR_NS || duration == ERROR_NS ||
        (duration > 0 && start > LLONG_MAX - duration) ||
        (duration < 0 && start < -LLONG_MAX - duration))
        return ERROR_NS;
    return start + duration;
}

long long difference_ns(long long end, long long start) {
    return start == ERROR_NS ? ERROR_NS : add_ns(end, -start);
}

static long long read_clock(clockid_t clock) {
    struct timespec ts;
    if (clock_gettime(clock, &ts) != 0)
        return ERROR_NS;
    // Normalize toward zero before scaling so the lowest partial second fits.
    if (ts.tv_sec < 0 && ts.tv_nsec != 0) {
        ts.tv_sec++;
        ts.tv_nsec -= SECOND_NS;
    }
    return add_ns(duration_seconds(ts.tv_sec), ts.tv_nsec);
}

long long monotonic_ns(void) {
    return read_clock(CLOCK_MONOTONIC);
}

long long unix_ns(void) {
    return read_clock(CLOCK_REALTIME);
}

long long offset_seconds(const char *zone, long long unix_time_ns) {
    if (!zone || !*zone || unix_time_ns == ERROR_NS)
        return ERROR_NS;
    UErrorCode status = U_ZERO_ERROR;
    UChar id[256], canonical[256];
    int32_t length = 0;
    while (zone[length]) {
        if (length == 256 || (unsigned char)zone[length] > 127)
            return ERROR_NS;
        id[length] = (UChar)zone[length];
        length++;
    }
    // ucal_open silently substitutes GMT for unknown names.
    UBool system_id = 0;
    int32_t n = ucal_getCanonicalTimeZoneID(id, length, canonical, 256, &system_id, &status);
    if (U_FAILURE(status) || !system_id)
        return ERROR_NS;
    UCalendar *calendar = ucal_open(canonical, n, "en_US_POSIX", UCAL_GREGORIAN, &status);
    if (!calendar)
        return ERROR_NS;
    // ICU uses milliseconds. Floor before converting to double at transitions.
    long long ms = unix_time_ns / 1000000 - (unix_time_ns % 1000000 < 0);
    ucal_setMillis(calendar, (UDate)ms, &status);
    int32_t base = ucal_get(calendar, UCAL_ZONE_OFFSET, &status);
    int32_t dst = ucal_get(calendar, UCAL_DST_OFFSET, &status);
    ucal_close(calendar);
    return U_FAILURE(status) ? ERROR_NS : (base + dst) / 1000;
}
