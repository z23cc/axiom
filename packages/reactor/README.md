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
Callers need `uses { Ffi, Net }`. The package uses the native runtime linked
by the LLVM build. The C declarations are in `runtime/axiom_core.h`.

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


## HTTPS on loopback

Add both dependencies to the [example manifest](../../examples/reactor/axiom.toml)
and import both modules in your program.

```toml
[dependencies]
reactor = { path = "../../packages/reactor" }
reactor_tls = { path = "../../packages/reactor_tls" }
```

Build with `axiom build <project> -o <binary>`. This enables
the [native recipe](../reactor_tls/native.json). It requires pkg-config, OpenSSL 3.0+,
libnghttp2 1.52+ and llhttp 9+ (pkg-config name `libllhttp`). On macOS,
`brew install pkgconf openssl@3 libnghttp2 llhttp` provides these libraries.
See [the tested consumer](tests/server.ax.in) for a complete request loop.

```axiom
let server = TlsServer.listen(0, "cert.pem", "key.pem");
let root = Cancellation.root();
let scope = root.with_timeout(30000);
if server.port() == 0 { return 1; }
let version = server.wait_for(scope, 5000);
if version == 0 { return server.status(); }
if !server.reply(200, "hello") { return 1; }
if server.shutdown(1000) { 0 } else { 1 }
```

Supply a PEM certificate chain and its unencrypted private key. As with TCP,
a zero result from `port()` indicates setup failure. One owner drives a
nonblocking poll loop covering the listener, TLS handshakes, reads, writes
and the cancellation descriptor. TLS 1.2 or later is required. ALPN prefers
`h2`, then `http/1.1`. Clients without ALPN use HTTP/1.1. No plaintext
connections, upgrades or CONNECT tunnels are supported.

* `wait_for(scope, timeout_ms)` returns 1 for a complete HTTP/1.1 request,
  2 for an HTTP/2 stream or 0 for a wait status from the table above.
  Scope cancellation or expiry wakes a wait and leaves the server reusable.
  `scope.borrow_ptr()` is valid only during the call borrowing it. Native
  adapters retaining the scope must first create a child or a watch.
* `method()`, `path()` (including any query) and `body()` return borrowed
  tainted text. Validate before use. Embedded NULs are rejected. Call
  `reply(status, text)` once per request. It copies a plain-text response
  with status 200–599 and ends the borrow. A false result closes that peer.
  Subsequent waits or `shutdown(timeout_ms)` drive queued output. Shutdown
  stops acceptance and drains responses under one monotonic deadline.
* llhttp handles HTTP/1.1 framing, chunked bodies and connection reuse.
  nghttp2 manages HTTP/2 streams, header compression and flow control.
  Multiple streams may arrive concurrently. Application handlers run
  sequentially, so slow handlers delay all clients.
* Limits are 128 clients, 10 seconds per handshake, 30 seconds idle,
  16 HTTP/2 streams per connection, 8 KiB paths, 31-byte methods and
  a 32 KiB header budget per request. Request bodies and responses are
  text only, each up to 1 MiB. HTTP/2 shares that byte budget across
  buffered stream bodies and queued replies on the connection.
  Protocol errors and excess input close the affected peer or reset a stream.

From the repository root, with Node.js and the OpenSSL CLI installed, run

```sh
AXIOM="$PWD/target/debug/axiom" bash packages/reactor/verify.sh
```

The check uses an ephemeral certificate, a stalled handshake, a reused
HTTP/1.1 connection and interleaved HTTP/2 streams. A large echo exercises
flow control in both directions.
