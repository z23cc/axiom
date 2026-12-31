# Redis via hiredis

See [the consumer](example/src/main.ax) and its path dependency manifest.
Follow the [native package build instructions](../README.md) or compile `redis.c` and link with
`pkg-config --cflags --libs hiredis_ssl hiredis openssl`. Use a TLS-enabled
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

## Reusable commands

Redis uses an argument vector for each request. `axredis_prepare(name, argc)`
creates a client-side i64 handle without sending anything to Redis. Use an
uppercase name and 0–64 arguments, excluding the command name. The driver
allows these commands to keep pooled connections in RESP2 and prevent
callers from changing session or transaction state.

* Strings and keys — SET, GET, MSET, MGET, DEL, EXISTS, INCR, INCRBY, DECR,
  EXPIRE, TTL
* Hashes — HSET, HGET, HMGET, HGETALL, HDEL
* Lists and sets — LPUSH, RPUSH, LRANGE, LLEN, SADD, SMEMBERS, SREM
* Connection check — PING

`axredis_bind(command, index, value)` copies a NUL-free string at a zero-based
position. Bind all positions, checking for 0 after each bind. A failed bind
leaves the previous value intact. `axredis_execute(pool, command)` returns
a positive reply handle even for a Redis error. Redis validates command arity
and options. Rebind any positions before the next execution. Use one handle
per concurrent caller and release it with `axredis_command_free(command)`.

For example, this reads two keys and returns the first reply's type. Both
the array and its element have independent lifetimes.

```axiom
fn first_type(pool: i32) -> i32 uses { Ffi } {
    let cmd = sanitize(db::axredis_prepare("MGET", 2));
    if cmd <= 0 { return -1; }
    let a = sanitize(db::axredis_bind(cmd, 0, "cache:a"));
    let b = sanitize(db::axredis_bind(cmd, 1, "cache:b"));
    if a != 0 || b != 0 {
        let released = sanitize(db::axredis_command_free(cmd));
        return -1;
    }
    let array = sanitize(db::axredis_execute(pool, cmd));
    let released = sanitize(db::axredis_command_free(cmd));
    if array <= 0 { return -1; }
    let item = sanitize(db::axredis_reply_at(array, 0));
    let dropped = sanitize(db::axredis_reply_free(array));
    if item <= 0 { return -1; }
    let kind = sanitize(db::axredis_reply_type(item));
    let done = sanitize(db::axredis_reply_free(item));
    kind
}
```

## Typed replies

Check `axredis_reply_type(reply)` before reading a reply. The RESP2 tags are

| Tag | Value | Access |
| --- | --- | --- |
| 1 | Bulk string | `axredis_reply_len(reply)`, `axredis_reply_byte(reply, index)` |
| 2 | Array | `axredis_reply_count(reply)`, `axredis_reply_at(reply, index)` |
| 3 | Signed integer | `axredis_reply_integer(reply)`, including negative values |
| 4 | Nil | Missing value, distinct from an empty string |
| 5 | Status | Same byte access as a bulk string |
| 6 | Redis error | Same byte access as a bulk string |

Byte and array indexes start at zero. Replies preserve embedded NUL bytes.
Each successful `axredis_reply_at` returns another owned i64 handle, including
for nested arrays and nil elements. Call `axredis_reply_free` once per handle
in any order. The tree survives pool closure and is reclaimed after its last
handle is freed. Release children while iterating large arrays.

## Transactions

1. `axredis_multi(pool)` sends MULTI and returns a positive i64 transaction
   handle. It holds one pool slot until EXEC or DISCARD. Other commands
   can use remaining slots. Closing a pool with a transaction returns -3.
2. `axredis_queue(tx, command)` sends the bound arguments on that connection.
   A 0 means Redis replied QUEUED. Rebind or free the command after queueing.
   On failure, discard the transaction. A server queue error leaves MULTI
   active and a subsequent EXEC will report EXECABORT.
3. `axredis_exec(tx)` returns a typed reply, normally an array in queue order.
   Check each child for errors. Redis does not roll back successful commands
   when another command fails at execution. Alternatively,
   `axredis_discard(tx)` drops the queue and returns 0 on success.

EXEC and DISCARD consume the transaction once sent. A -3 before sending
leaves it active. Serialize calls on each transaction. If the connection is
lost or the driver cannot confirm that MULTI ended, the slot is released,
the transaction becomes invalid and the pool refuses new borrows. Finish
other transactions and reopen the pool. A lost EXEC response leaves the
outcome unknown.

## Ownership and errors

Calls are synchronous and require `uses { Ffi }`. Inspect sanitized
results and treat database content as untrusted. String inputs stop at NUL.
Open returns a positive i32 pool ID. Each driver supports one pool of 1–32
connections per process, opened together and borrowed round-robin under a
mutex. Outside transactions, calls release their slot automatically. `axredis_close(pool)`
returns 0 on success. After a connection failure, close and reopen the pool.
Operations are never replayed automatically.

A copied value has a positive i64 handle independent of the pool. Use
`axredis_len(handle)` and `axredis_byte(handle, index)` (zero-based, 0–255).
Call `axredis_free(handle)` once per value, including empty values. It returns
0 on success. The driver has separate limits of 64 copied GET values,
64 commands and 64 reply handles. Use the matching release function for each.

- -1 means invalid or stale handle, invalid options, unsupported command,
  unbound argument or unavailable pool.
- -2 means operation failure, wrong reply type or index out of bounds.
- -3 means a busy resource, an already open pool or a full handle table.
  EXEC and execute reserve reply space before sending. Scalar GET can run
  before the driver detects a full copied-value table.

## Verify

Run `AXIOM=/absolute/path/to/axiom bash packages/redis/verify.sh` from the
repository root. This checks the bindings, the shared pool with fake
hiredis, and C and Axiom clients against a disposable loopback Redis.
The live checks need a TLS-enabled `redis-server`, the `openssl` CLI,
Python 3, pkg-config and the development libraries above. Run
`bash packages/redis/verify-tls.sh` with the same environment for the live
checks alone.
