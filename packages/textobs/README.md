# textobs

Native Axiom Ffi bindings for UTF-8, Unicode graphemes, Rust regex, JSON logging
and process-local metrics. Add `textobs = { path = "../packages/textobs" }`
under `[dependencies]` (adjust the relative path), then `import textobs as t;`.
Declare `uses { Ffi }` and handle the status of each tainted i32 result after
`sanitize(...)`. See [the executable consumer](example/src/main.ax).

## Build and verify

From this directory, with Rust/Cargo, a C compiler, Python 3 and Axiom on PATH
(or set AXIOM to its absolute path):

```sh
cargo fetch --locked   # once, if the locked crates aren't already cached
bash verify.sh         # offline, includes the native Axiom consumer
```

To link your own program, use the archive built by verify.sh:

```sh
axiom build /path/to/project --link-object target/release/libtextobs.a -o target/app
```

## API

Inputs follow the native C string ABI. Pass valid UTF-8 up to 2³¹−1 bytes,
without embedded NUL (the first NUL terminates the input). Invalid arguments
return -1. Byte offsets start at zero.

- `utf8_count(text)` counts Unicode scalar values. `grapheme_count(text)` counts
  extended grapheme clusters, so a base letter and combining accent count as one.
- Iterate from offset 0. `utf8_scalar(text, offset)` reads a code point and
  `utf8_next(text, offset)` returns the next byte offset. Both return -2 at
  the exact end and -1 for out-of-range or mid-code-point offsets. Each call
  validates the full input, so use the count functions for bulk counting.
- `regex_match(pattern, text)` returns 1 for a match anywhere and 0 otherwise.
  `regex_find(pattern, text)` returns the first match's byte offset or -2 for
  no match. Both compile the Rust regex per call and return -1 for an invalid
  pattern. Unicode matching is enabled. Lookaround and backreferences are unsupported.
- `log_json(level, message, fields)` writes one JSON line to stderr with these
  three keys. Supply a nonblank level and a JSON object encoded as a string for
  fields. Numeric tokens retain their original precision. Fields stay nested, so they cannot replace level or message.
- `counter_add(name, delta)` accumulates nonnegative increments in a checked
  i64. `gauge_set(name, value)` replaces a signed i32 reading. Use a bounded
  set of nonblank names. Each name retains its type for the process lifetime.
  `metrics_emit()` writes a snapshot to stderr, e.g.
  `{"counters":{"requests":2},"gauges":{"active":1}}`, without resetting it.
  Metric updates and snapshots are synchronized.

Logging and metric operations return 0 on success, -1 for rejected input
(including a conflicting metric type or overflow), and -2 for output or lock failure.

On POSIX, closed stderr and broken pipes return -2. Output temporarily blocks
SIGPIPE on the writing thread and preserves the caller’s signal disposition and mask.
