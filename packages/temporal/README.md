# Native Axiom time

Use a local path dependency named `temporal` and `import temporal as t;`.
The [consumer](example/src/main.ax) shows a monotonic deadline, wall time and
zone lookup. Calls require `uses { Ffi }` and return `Tainted<i64>`. After
`sanitize`, compare results with `sanitize(t::temporal_error())` before use.
This sentinel (the smallest signed i64) indicates clock failure, overflow,
invalid zone or invalid input. Arithmetic propagates it.

- `monotonic_ns()` reads POSIX CLOCK_MONOTONIC. Compare readings from the
  same system boot only. The origin and behavior during suspend depend on
  the platform.
- `unix_ns()` reads CLOCK_REALTIME in nanoseconds since the Unix epoch.
  Wall time can jump when the system clock changes.
- `duration_seconds(n)` and `duration_millis(n)` convert signed integers to
  nanoseconds. `add_ns(start, duration)` and `difference_ns(end, start)`
  compute a sum and a signed difference. Keep both operands in the same
  time domain. A duration represents fixed elapsed time.
- `offset_seconds(zone, unix_time_ns)` returns seconds east of UTC including
  daylight saving at the supplied instant. For example, America/New_York
  at Unix epoch returns -18000. Supply an ASCII ICU system zone ID such as
  Asia/Kathmandu or UTC, up to 256 bytes, without embedded NULs. ICU's
  installed zone data determines available IDs and historical rules.
  The API maps instants to offsets only, avoiding ambiguous local-time input.

## Offline verification

Requires a native Axiom compiler, Bash, a C11 compiler with POSIX clocks,
pkg-config and ICU development files (`icu-i18n`). Point PKG_CONFIG_PATH at
the ICU pkgconfig directory if necessary. From this directory run

```sh
AXIOM=/absolute/path/to/axiom bash verify.sh
```

This compares regenerated bindings, audits and checks the package, checks
and runs the native consumer and runs the C tests. To link another consumer
with the same ICU installation, use

```sh
cc -std=c11 $(pkg-config --cflags icu-i18n) -c temporal.c -o temporal.o
LIBRARY_PATH="$(pkg-config --variable=libdir icu-i18n)${LIBRARY_PATH:+:$LIBRARY_PATH}" \
  axiom build example --link-object temporal.o --link-lib icui18n -o temporal-example
```
