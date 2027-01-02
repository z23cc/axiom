# Native TCP and TLS servers

Build the text echo example from the repository root with the Axiom CLI on PATH.

```sh
axiom build examples/reactor --target native -o /tmp/axiom-echo
/tmp/axiom-echo
```

Send a short line with `nc 127.0.0.1 PORT` using the printed port. The example
echoes the first available chunk and closes that connection. It exits on a
30-second idle timeout or a stop signal. An optional first argument sets a
total lifetime in milliseconds. For example, `/tmp/axiom-echo 5000` stops
after five seconds even when clients continuously send data. TCP can split a
line over many reads.

For TCP alone, depend on `reactor` and use `import reactor;`.
Callers need `uses { Ffi, Net }`. The package is 100% pure Axiom backed
directly by `bootstrap/boot_rt.ax` kernel syscalls (zero C source files).

## Raw TCP

One owner drives each server. A single wait multiplexes nonblocking clients
using kqueue on macOS or epoll on Linux. Waiting yields scheduler capacity to
other tasks. Handlers run on the caller, so a long computation there delays
other clients. The API does not change how outbound HTTP requests run.

1. Call `TcpServer.listen(port)`. Use 0 for an ephemeral loopback port.
   A returned `port()` of zero indicates failure.
2. Before the first wait, optionally call `limits(clients, input_bytes, output_bytes)`.
   The defaults are 1024 clients and 8 MiB in each direction per client.
   All limits must be positive. Admission pauses at capacity and resumes
   when a client leaves. A slow writer cannot build an unlimited queue.
3. Call `next_event(scope, timeout_ms)` with a live cancellation scope.
   Match `TcpEvent.Readable` for its `bytes` count, or handle `Timeout`,
   `Cancelled`, `Stopped` and `Error`. The lower-level `wait_for` returns the
   byte count or zero. On zero, read `status()` before another operation.
   Zero milliseconds polls once. `U64.MAX` removes the per-wait timeout.
4. For each positive result, finish with one `reply(used, text)` or
   `hangup(text)`. The tainted text returned by `input()` borrows the current
   buffer only until that call. Check lengths for embedded NULs. Consuming
   zero requests more input. At the input limit that closes the peer.
   An oversized reply also closes just that peer. Check status after reply.
5. Call `shutdown(timeout_ms)` to stop accepting and drain queued writes
   under one deadline. Unhandled input is discarded. On timeout or error
   it closes remaining connections and returns false. Drain means the
   kernel accepted the bytes, with no guarantee of remote processing.
   Drop closes the server and releases its descriptors.

| Status | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Wait or shutdown timed out |
| 2 | Scope cancelled explicitly or by its deadline |
| 3 | Server stopped |
| 4 | Peer exceeded a buffer limit |
| 5 | Invalid operation or I/O error |

Cancellation is permanent. A child retains its parent. Calling `cancel()`
wakes waits in the scope and its descendants, leaving ancestors and siblings
alone. Subsequent waits can use another live scope on the same server.
At the C boundary, another thread may trigger cancellation while the owner
waits. Keep each handle alive through all calls that use it. Only the owner
may shut down or close a server.

## Sharing a time budget

```ax
let root = Cancellation.root();
let batch = root.with_timeout(5000);
let request = batch.with_timeout(250);
let event = server.next_event(request, 50);
```

A timed child starts its clock at creation. Its effective deadline is the
earlier of its own deadline and its parent's. A plain `child()` inherits the
parent deadline. `with_timeout(0)` cancels immediately and
`with_timeout(U64.MAX)` adds no deadline. The runtime uses a monotonic clock.

In this example a 50 ms wait timeout lets the caller retry with the same
request. Those retries share the original 250 ms budget. Once that budget
expires, waits return `Cancelled` until the caller switches scopes. Other
requests can still use the rest of the batch's five seconds. An infinite
wait observes scope cancellation too.


## Pure-Axiom TLS 1.3

TLS 1.3 (`TLS_CHACHA20_POLY1305_SHA256` with X25519 and compile-time linear `typestate` handshakes) is built directly into the pure-Axiom standard library (`stdlib/std_tls13.ax`) with zero OpenSSL or C FFI dependencies. Verify the reactor TCP echo example and live TLS 1.3 suite with:

```sh
sh bootstrap/tests/echo.sh "$PWD/target/bootstrap/axiomc-native"
sh bootstrap/tests/tls13_live.sh "$PWD/target/bootstrap/axiomc-native"
```
