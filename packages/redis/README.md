# Redis via hiredis

See [the consumer](example/src/main.ax) and its path dependency manifest.
Run [`axiom build example`](../README.md) from this directory. Check dependencies
with `pkg-config --cflags --libs hiredis_ssl hiredis openssl`. Use a TLS-enabled
hiredis build and the same OpenSSL ABI it links against, even for plaintext
consumers. On Debian trixie the development packages are `libhiredis-dev`
and `libssl-dev`.

## Open a pool

`axredis_open_tls(host, port, size, ca_file, server_name)` requires TLS 1.2+
on every connection. For example, with `import redis as db;` in an Axiom
consumer, connect to an IP address and verify a DNS name like this

```axiom
let pool = sanitize(db::axredis_open_tls("127.0.0.1", 6380, 2, "/etc/redis/ca.pem", "cache.example.org"));
```

Check that `pool` is positive before issuing commands. Provide a trusted
PEM CA file and the expected server identity. DNS names are sent as SNI and
checked against DNS subject alternative names. Bare IPv4 and IPv6 addresses
are checked against IP subject alternative names without SNI. The driver
does not accept a common name alone. Failure on any connection closes the
partial pool and returns -1. There is no plaintext retry.

TLS connections use a three-second TCP connect timeout and three-second
socket read and write timeouts, including during the handshake. These apply
per blocking operation. DNS lookup, multiple reads and opening all slots
can take longer in total. Both entry points assume a server that requires
neither Redis AUTH nor a client certificate.

`axredis_open(host, port, size)` uses plaintext TCP. Use it only with a
trusted network and server. Run the example against a disposable instance
because it overwrites and deletes `axiom:test`.

## Commands

Keys and values are separate arguments.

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

## Verify

Run `AXIOM=/absolute/path/to/axiom bash packages/redis/verify.sh` from the
repository root. This checks the bindings, the shared pool with fake
hiredis, and C and Axiom clients against a disposable loopback Redis.
The live checks need a TLS-enabled `redis-server`, the `openssl` CLI,
Python 3, pkg-config and the development libraries above. Run
`bash packages/redis/verify-tls.sh` with the same environment for the live
checks alone.
