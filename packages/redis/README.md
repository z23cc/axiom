# Redis via hiredis

See [the consumer](example/src/main.ax) and its path dependency manifest.
Compile redis.c with hiredis headers and link hiredis. Run
`AXIOM=/absolute/path/to/axiom bash packages/redis/verify.sh` from the
repository root for binding, package, C and native consumer checks with
a fake hiredis. The adapter shares pool.h and result.h with postgres.

`axredis_open(host, port, size)` connects over plain TCP without authentication
to a trusted server. Use a disposable instance for the live example because
it overwrites and deletes axiom:test. Keys and values are separate arguments.

- `axredis_set(pool, key, value)` returns 0 on success.
- `axredis_get(pool, key)` copies the string bytes or returns -4 if absent.
- `axredis_matches(pool, key, value)` returns 1 for equality, 0 for a missing
  key or different value.
- `axredis_del(pool, key)` returns 1 for deletion or 0 for absence.

## Ownership and errors

Calls are synchronous and require `uses { Ffi }`. Inspect sanitized
results and treat database content as untrusted. String inputs stop at NUL.
Open returns a positive i32 pool ID. Each driver supports one pool of 1–32
connections per process, opened together and borrowed round-robin under a
mutex. Operations release their slot automatically. `axredis_close(pool)`
returns 0 on success. After a connection failure, close and reopen the pool.
Operations are never replayed automatically.

A copied value has a positive i64 handle independent of the pool. Use
`axredis_len(handle)` and `axredis_byte(handle, index)` (zero-based, 0–255).
Call `axredis_free(handle)` once per value, including empty values. It returns
0 on success. Up to 64 values can be outstanding per driver. Keep pool IDs
and value handles separate.

- -1 means invalid or stale handle, invalid open options or unavailable pool.
- -2 means operation failure or byte index out of bounds.
- -3 means pool already open, all slots busy, close during use, or no free
  value handles. Free values promptly because an operation can execute
  before the driver detects a full result table.
