# PostgreSQL via libpq

Use [axpg_prepare and axpg_begin](typed-rows.md) for reusable
parameterized statements, typed multi-row results and explicit transactions.
See the [native Axiom example](typed_example/src/main.ax).

## Single-call queries

This Axiom path dependency exposes a synchronous, one-parameter query. The
generated module binds a small C adapter so that libpq owns its handles and
the parameter array stays on the C stack. See `example/axiom.toml` and
`example/src/main.ax` for a consumer.

`axpg_query(conninfo, sql, value)` opens one connection, calls
`PQexecParams` with one text value and returns the number of rows in a
tuple result. It returns -1 for a connection failure and -2 for a missing
result or any other result status. A command can change data even if its
status maps to -2. Use a trusted query returning rows, with `$1` for data.
Never interpolate values or accept SQL or connection options from an
untrusted source. Inputs are NUL-terminated strings. Binary data, embedded
NUL, SQL NULL, multiple parameters and reading individual fields are outside
this API. The call blocks and buffers the result. Callers need `Ffi` and
must handle the tainted i32. The example checks for exactly one row.

## Offline verification

From the repository root with Rust dependencies cached, Clang, cc and Z3
available, run

```sh
cargo build --offline --bin axiom
AXIOM="$PWD/target/debug/axiom" packages/postgres/verify.sh
```

This regenerates the binding into a temporary file, compares it byte for
byte, audits the package, checks the Axiom examples, runs C tests
and runs the native consumers against a fake libpq. The mock checks the
unchanged SQL and value separately, and counts cleanup calls. No installed
libpq or database is needed. To refresh after changing the C interface,
run `axiom bindgen postgres.h -o src/postgres.ax` in this directory.

## Native build with installed libpq

Install the libpq development headers and library visible to pkg-config.
With `axiom` on PATH, run `packages/postgres/example/build.sh` from the
repository root. It builds the trusted adapter with the local libpq headers
and uses `axiom build example --link-object postgres.o --link-lib pq` to
link `target/pg-example` without executing it. Running this binary opens
a real connection using libpq defaults (empty conninfo), executes
`SELECT $1::text`, and prints whether the result contained one row.

To run the typed consumer against a disposable PostgreSQL database, set
the usual libpq environment variables (PGHOST, PGPORT, PGUSER, PGDATABASE)
and run these commands from the repository root with `axiom` on PATH.

```sh
mkdir -p target
cc -std=c11 -pthread -I"$(pkg-config --variable=includedir libpq)" \
    -c packages/postgres/pg_scalar.c -o target/pg_scalar.o
LIBRARY_PATH="$(pkg-config --variable=libdir libpq)${LIBRARY_PATH:+:$LIBRARY_PATH}" \
    axiom build packages/postgres/typed_example --link-object "$PWD/target/pg_scalar.o" \
    --link-lib pq -o target/pg-typed
target/pg-typed
```

## Pooled queries

See [the pooled consumer](pooled_example/src/main.ax). Compile both
`postgres.c` and `pg_scalar.c` with libpq headers and link libpq for the
full package. The original single-call example only needs postgres.c.
verify.sh also runs the pool tests and pooled consumer with fake libpq.

Use `axpg_open(conninfo, size)` and pass the returned pool ID to
`axpg_rows(pool, sql, value)` or `axpg_scalar(pool, sql, value)`.
Both bind one text argument with PQexecParams. Use trusted, stateless,
tuple-returning statements with $1. Avoid COPY, transactions and changes to
session state. A command can take effect even when the return value is -2.
Rows returns the tuple count. Scalar copies the first column of the first
row in libpq text format, returning -4 for no field and -5 for SQL NULL.

## Ownership and errors

Calls are synchronous and require `uses { Ffi }`. Inspect sanitized
results and treat database content as untrusted. String inputs stop at NUL.
Open returns a positive i32 pool ID. Each driver supports one pool of 1–32
connections per process, opened together and borrowed round-robin under a
mutex. The rows and scalar calls release their slot automatically. `axpg_close(pool)`
returns 0 on success. After a connection failure, close and reopen the pool.
Operations are never replayed automatically.

A copied value has a positive i64 handle independent of the pool. Use
`axpg_len(handle)` and `axpg_byte(handle, index)` (zero-based, 0–255).
Call `axpg_free(handle)` once per value, including empty values. It returns
0 on success. Up to 64 values can be outstanding per driver. Keep pool IDs
and value handles separate.

- -1 means invalid or stale handle, invalid open options or unavailable pool.
- -2 means operation failure or byte index out of bounds.
- -3 means pool already open, all slots busy, close during use, or no free
  value handles. Free values promptly because an operation can execute
  before the driver detects a full result table.
