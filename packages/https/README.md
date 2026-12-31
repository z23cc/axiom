# HTTPS and WebSocket client for native Axiom

Use the LLVM native backend and allow `Ffi` in the caller's manifest. This
capability grants native code access, including networking. The adapter uses
libcurl for TLS, HTTP/2 and WebSocket framing.

Copy `src/https.ax` next to the importing module. Save this example as
`src/example.ax` and adjust the endpoint for your server.

```ax
module example
import https as h;

fn main() -> i64 uses { Ffi } {
    let response = h::HttpsResponse.h2("https://localhost:8443/", "");
    sanitize(response.error())
}
```

All four synchronous constructors return an owning `HttpsResponse`.

| Constructor | Operation |
| --- | --- |
| `open(url, ca_file)` | HTTPS GET with libcurl's default protocol negotiation |
| `tls13(url, ca_file)` | HTTPS GET requiring TLS 1.3 |
| `h2(url, ca_file)` | HTTPS GET requiring HTTP/2, rejecting a downgraded response |
| `websocket(url, ca_file, message)` | Connect to a `wss://` endpoint, send one UTF-8 text message, read the first complete text or binary message and disconnect |

The one-shot `HttpsResponse.websocket` sends a best-effort close after the
reply. GET requires `https://` and both WebSocket APIs require `wss://`.
An empty CA path uses libcurl's default trust configuration. Supply a
trusted PEM path for a local CA. Peer and hostname checks stay enabled.
Use trusted URLs and paths and avoid embedded NULs in all inputs, which
are C strings. Redirects are disabled and libcurl honors proxy environment
variables. These four constructors use a 30-second transfer timeout with
a separate 30 seconds for the one-shot WebSocket exchange. Bodies and
WebSocket messages are limited to 8 MiB each.

Check `error()` first. Zero means success, including HTTP 4xx and 5xx.
Nonzero is a CURLcode. On failure, status and size are zero and no partial
body is exposed. `status()` returns the HTTP code (101 for a WebSocket
upgrade), `size()` the byte count and `byte(index)` a byte from 0 to 255 or
-1 outside the body. These methods return `Tainted<i64>`. Validate network
data before using it. The wrapper drops the response automatically.
Do not manually release its handle.

## Nonblocking HTTPS GET

For a cancellable request, also copy `../reactor/src/reactor.ax` beside the
caller and allow `Net`. Use `HttpsRequest.open`, `.tls13` or `.h2` with the
same TLS and HTTP checks as the synchronous GET constructors.

```ax
module example
import https as h;
import reactor as r;

fn main() -> i64 uses { Ffi, Net } {
    let root = r::Cancellation.root();
    let scope = root.after(3000);
    let req = h::HttpsRequest.open("https://localhost:8443/", "", scope.borrow_ptr(), 5000);
    while !req.wait_for(100) {
        // Run other work between waits, or call root.cancel() to stop.
    }
    let response = req.response();
    sanitize(response.error())
}
```

- Pass only a live `Cancellation.borrow_ptr()` directly to the constructor.
  The native watch retains the scope until completion or drop. Do not save
  the borrowed pointer. Cancelling the scope or any ancestor wakes a blocked
  wait and terminates the request with CURLcode 42. A scope deadline also
  returns 42. The example inherits the earlier three-second deadline.
- The last argument is a monotonic timeout in milliseconds from construction
  (0–2,147,483,647). Zero expires immediately. An earlier request timeout
  returns 28, even across partial reads and repeated waits.
- Each request has one owner and its own libcurl multi handle. Construction
  queues the transfer. Call `poll()` to advance it without waiting for I/O.
  For concurrent requests poll each in turn. There is no background driver.
  `wait_for(ms)` advances one transfer and waits for socket activity, cancellation
  or the next deadline. Nonpositive values poll once and values above
  2,147,483,647 are capped. A false return means the transfer is pending.
  A true return means success or terminal error.
- Take `response()` once after completion and check its `error()`. An early
  call returns a separate error 81 without consuming the request. A second
  take returns 43. Dropping a pending request aborts it. A taken response
  remains valid after dropping the request.

## Persistent WebSocket sessions

Use `WebSocket.connect(url, ca_file, timeout_ms)` to keep one verified
connection open across calls. This example assumes an echo server.

```ax
module example
import https as h;

fn main() -> i64 uses { Ffi } {
    let ws = h::WebSocket.connect("wss://localhost:8443/echo", "", 5000);
    let connected = sanitize(ws.error());
    if connected != 0 { return connected; }
    let sent = sanitize(ws.send("first"));
    if sent != 0 { return sent; }
    let first = ws.receive();
    let received = sanitize(first.error());
    if received != 0 { return received; }
    let again = sanitize(ws.send("second"));
    if again != 0 { return again; }
    let second = ws.receive();
    let result = sanitize(second.error());
    if result != 0 { return result; }
    sanitize(ws.close())
}
```

- Use the session from one caller at a time. Each connect, send, receive
  and explicit close gets a fresh timeout of 1–2,147,483,647 milliseconds.
  Partial progress and control frames do not reset the deadline.
- `send(message)` sends one UTF-8 text message. `receive()` returns an
  independent `HttpsResponse` containing one complete text or binary
  message, including any continuation frames. Responses remain readable
  after the session closes. The client answers pings while reading, and
  ping/pong payloads never enter the response. There is no background reader.
- `error()`, `send()` and `close()` return a `Tainted<i64>` CURLcode.
  Check each response's own `error()` as well. A transport error or
  timeout (28) ends the session and subsequent calls report the error.
  On peer close during receive, the client replies with CLOSE and reports
  52 without exposing a partial message. Reconnect to resume.
- `close()` sends CLOSE, waits for the peer's CLOSE and releases the
  connection even on timeout. Repeated successful closes return zero.
  Sending or receiving after a successful close reports 52. Dropping an
  open session sends a best-effort CLOSE without waiting for a reply.
  Axiom owns both handles and drops them automatically.

## Build and verify

Use a POSIX host, Clang, pkg-config and thread-safe libcurl 8.14.1+ with
TLS 1.3, HTTP/2 and WSS enabled. Nonblocking requests also require
AsynchDNS (otherwise error 4) and an Axiom runtime with cancellation watches.
On macOS select a full build such as
Homebrew curl when the system TLS backend lacks TLS 1.3 support.

```sh
# On Apple Silicon with Homebrew curl
export PKG_CONFIG_PATH="/opt/homebrew/opt/curl/lib/pkgconfig:${PKG_CONFIG_PATH:-}"

# From packages/https
export LIBRARY_PATH="$(pkg-config --variable=libdir libcurl)${LIBRARY_PATH:+:$LIBRARY_PATH}"
cc -std=c11 -Wall -Wextra -Werror $(pkg-config --cflags libcurl) -c https.c -o https.o
cc -std=c11 -Wall -Wextra -Werror $(pkg-config --cflags libcurl) -c request.c -o request.o
axiom build src/example.ax --link-object https.o --link-object request.o --link-lib curl -o example
```

Use only trusted objects and libraries. The Axiom module alone does not
link the adapter. The offline checks require Python 3.9+, the openssl CLI
and Node.js. They use loopback servers and temporary certificates.

```sh
AXIOM="$(command -v axiom)" bash verify.sh
```
