# Native TCP reactor

Build the text echo example from the repository root with the Axiom CLI on PATH.

```sh
axiom build packages/reactor/src/echo.ax --target native -o /tmp/axiom-echo
/tmp/axiom-echo
```

Send a short line with `nc 127.0.0.1 PORT` using the printed port. The example
echoes the first available chunk and closes that connection. It exits on a
30-second idle timeout or a stop signal. Pass a total lifetime in milliseconds
(e.g. `/tmp/axiom-echo 5000`) to bound the entire loop even under load. TCP can split a line over many reads.

Put `src/reactor.ax` beside the importing module and use `import reactor;`.
Callers need `uses { Ffi, Net }`. The package uses the native runtime linked
by the LLVM build. The C declarations are in `runtime/axiom_core.h`.

## Serving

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
3. Call `wait_for(scope, timeout_ms)` with a live `Cancellation.root()` or
   child. Zero polls once. `U64.MAX` waits indefinitely. The timeout is for
   this wait, measured with a monotonic clock. A positive result counts
   unread bytes. On zero, check `status()` before another operation.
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
| 1 | Deadline elapsed |
| 2 | Scope cancelled |
| 3 | Server stopped |
| 4 | Peer exceeded a buffer limit |
| 5 | Invalid operation or I/O error |

`scope.after(ms)` creates a child with a monotonic deadline. The earlier of
the inherited and requested deadlines wins. Zero cancels the child immediately.
`U64.MAX` inherits the parent deadline unchanged. Expiry returns the same
status as cancellation. An earlier per-wait timeout leaves the scope live.

Cancellation is permanent. A child retains its parent. Calling `cancel()`
wakes waits in the scope and its descendants, leaving ancestors and siblings
alone. Subsequent waits can use another live scope on the same server.
At the C boundary, another thread may trigger cancellation while the owner
waits. Keep each handle alive through all calls that use it. Only the owner
may shut down or close a server.
