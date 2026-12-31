# SQLite via sqlite3

Use [axsqlite_prepare and axsqlite_begin](../postgres/typed-rows.md) for reusable
parameterized statements, typed multi-row results and explicit transactions.
See the [native Axiom example](typed_example/src/main.ax).

## Single-call queries

See [the consumer](example/src/main.ax) and its path dependency manifest.
Install SQLite development headers and run `axiom build example` from this
directory. Run `AXIOM=/absolute/path/to/axiom bash packages/sqlite/verify.sh` from
the repository root for binding, package, C and native consumer checks
against real SQLite. The adapter shares the pool, statement and result headers with postgres.

`axsqlite_open(path, size)` opens or creates a read/write database. Use
size 1 for memory and temporary databases, including SQLite file URIs.
Multi-slot pools require a nonempty filename after opening. Trailing SQL
comments are allowed after a single statement.
`axsqlite_rows(pool, sql, value)` executes one statement and counts returned
rows (zero on ordinary INSERT, UPDATE or DDL). `axsqlite_scalar(pool, sql, value)`
reads the first column of the first row of a read-only statement as SQLite
blob bytes, including embedded zeros. Missing rows return -4 and SQL NULL
returns -5. Use trusted, stateless SQL with zero or one bound text argument
(?1), passing "" if unused. Avoid session settings and explicit transactions.
An open transaction is rolled back before returning the connection. Database
lock errors return -2 without retry.

## Ownership and errors

Calls are synchronous and require `uses { Ffi }`. Inspect sanitized
results and treat database content as untrusted. String inputs stop at NUL.
Open returns a positive i32 pool ID. Each driver supports one pool of 1–32
connections per process, opened together and borrowed round-robin under a
mutex. The rows and scalar calls release their slot automatically. `axsqlite_close(pool)`
returns 0 on success. After a connection failure, close and reopen the pool.
Operations are never replayed automatically.

A copied value has a positive i64 handle independent of the pool. Use
`axsqlite_len(handle)` and `axsqlite_byte(handle, index)` (zero-based, 0–255).
Call `axsqlite_free(handle)` once per value, including empty values. It returns
0 on success. Up to 64 values can be outstanding per driver. Keep pool IDs
and value handles separate.

- -1 means invalid or stale handle, invalid open options or unavailable pool.
- -2 means operation failure or byte index out of bounds.
- -3 means pool already open, all slots busy, close during use, or no free
  value handles. Free values promptly because an operation can execute
  before the driver detects a full result table.
