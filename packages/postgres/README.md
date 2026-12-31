# PostgreSQL via libpq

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
byte, audits the package, checks both Axiom modules, runs seven C cases
and runs the native example against a fake libpq. The mock checks the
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
