# Prepared statements, transactions and typed rows

The [SQLite consumer](../sqlite/typed_example/src/main.ax) and
[PostgreSQL consumer](typed_example/src/main.ax) use the same calls.
Prefix each name below with `axsqlite_` or `axpg_`. Calls are synchronous,
require `uses { Ffi }` and return tainted values. Sanitize and check each
status before using a handle. Keep handles private to one driver and one
logical caller. Concurrent calls on a busy statement or transaction return
-3. Separate bind calls from different callers can still interleave.

## Running a statement

1. Call `prepare(pool, sql)` to pin one pool connection and compile a
   single trusted statement. A positive i64 is the statement handle.
   Use `?1`, `?2`, … in SQLite and `$1`, `$2`, … in PostgreSQL. Use
   contiguous parameter numbers and cast PostgreSQL parameters when the
   server cannot infer their type.
2. Bind **every** parameter by its one-based index using
   `bind_text(stmt, index, value)` or `bind_null(stmt, index)`. Both return
   0 on success. Text is copied up to the first NUL. An empty string and
   SQL NULL are distinct. Never interpolate data into SQL.
3. Call `execute(stmt)`. Every successful call returns a positive i64 result
   handle, including commands with zero rows. Each execution attempt clears
   bindings, even on missing arguments. Repeat steps 2 and 3 on the same
   statement to reuse its compiled plan.
4. Call `finalize(stmt)` once, including after errors. This closes the
   statement and releases its slot unless a transaction owns it.
5. Call `result_free(result)` once for **each** result, including empty
   results. The copied rows survive statement reuse, rollback, finalization
   and pool closure. Freeing rows does not finalize their statement.

The SQLite driver uses sqlite3 statements and preserves BLOB bytes. The
PostgreSQL driver uses the connection's unnamed prepared statement and
libpq text parameters. Start PostgreSQL SQL with SELECT, VALUES, TABLE,
WITH, INSERT, UPDATE, DELETE, MERGE, CREATE, ALTER, DROP, TRUNCATE, EXPLAIN
or SHOW, without a leading comment. Transaction control belongs to the
calls below. Avoid COPY and changes to session state.

## Reading a result

`row_count(result)` and `column_count(result)` report the shape of the
returned rows. Use RETURNING for writes that should produce rows. Counts
do not measure affected rows. Rows, columns and byte offsets start at zero.
Call `kind(result, row, col)` before reading each cell. SQLite columns
can change type between rows.

| Kind | Value | Read with |
| --- | --- | --- |
| 0 | SQL NULL | No payload |
| 1 | SQLite integer or PostgreSQL int2/int4/int8 | `integer(result, row, col)` as i64 |
| 2 | SQLite float or PostgreSQL float4/float8 | `real(result, row, col)` as f64 |
| 3 | Text, including PostgreSQL numeric, bytea and other types in server text format | Byte accessors |
| 4 | SQLite BLOB | Byte accessors |
| 5 | PostgreSQL boolean | `integer(result, row, col)` as 0 or 1 |

`cell_len(result, row, col)` gives the byte count, including any embedded
zeros. `cell_byte(result, row, col, index)` returns 0–255. Both return -5
for NULL. An empty value has length 0. Numeric accessors return 0 for the
wrong kind or invalid coordinates, so check the kind and retain ownership
of the result through the read.

## Explicit transactions

`begin(pool)` reserves a connection and returns a positive i64 transaction
handle. Use `tx_prepare(tx, sql)` for every statement in that transaction.
Finalize one statement before preparing the next. Calls that take a pool
ID borrow independently and never join an open transaction.

Finish with `commit(tx)` or `rollback(tx)`. Either returns -3 and leaves
the transaction live while a statement is open or an operation is busy.
After a database prepare or execution error, finalize any live statement
and roll back. A commit attempt on a failed transaction rolls back and
returns -2. End calls consume the transaction even on a database error.
An interrupted commit can have an unknown outcome. Never replay it blindly.

## Limits and errors

Only one statement can occupy a slot at a time. Closing a pool with any
live transaction or statement returns -3. Keep at most 64 copied result
sets per driver, separate from the 64 scalar values. Results are fully
buffered, so bound large reads in SQL. A full result table rejects an
execution before sending it to the database. Other failures, including
allocation errors during copying, can occur after a write takes effect.
Use an explicit transaction if rollback is required.

- -1 indicates an invalid or stale handle or an unavailable pool.
- -2 indicates an invalid index, missing binding, failed operation or
  failed transaction.
- -3 indicates a busy resource or exhausted capacity.

After connection loss, finalize outstanding statements, end transactions,
close the pool and reopen it. Use `result_free` for result sets and the
existing `free` call for scalar values.
