#ifndef AXIOM_TEMPORAL_H
#define AXIOM_TEMPORAL_H

long long monotonic_ns(void);
long long unix_ns(void);
long long duration_seconds(long long seconds);
long long duration_millis(long long millis);
long long add_ns(long long start, long long duration);
long long difference_ns(long long end, long long start);
long long offset_seconds(const char *zone, long long unix_time_ns);
long long temporal_error(void);

#endif
