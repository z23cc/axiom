# HTTPS and WebSocket client for native Axiom

Use the LLVM native backend and allow `Ffi` in the caller's manifest. This
capability grants native code access, including networking. The adapter uses
libcurl for TLS, HTTP/2 and WebSocket framing.

Add `https = { path = "../packages/https" }` under `[dependencies]`, adjusting
the path to your checkout. Save this example as the project entry point
and adjust the endpoint for your server.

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

WebSocket is a single exchange. It skips ping/pong control frames, treats
early close as failure and sends a best-effort close after the reply.
It does not keep a session open. GET requires `https://`. An empty CA path
uses libcurl's default trust configuration. Supply a trusted PEM path for
a local CA. Peer and hostname checks stay enabled. Use trusted URLs and
paths and avoid embedded NULs in all inputs, which are C strings. Redirects
are disabled and libcurl honors proxy environment variables. Transfers
time out after 30 seconds with a separate 30 seconds for the WebSocket
exchange. Bodies and WebSocket messages are limited to 8 MiB each.

Check `error()` first. Zero means success, including HTTP 4xx and 5xx.
Nonzero is a CURLcode. On failure, status and size are zero and no partial
body is exposed. `status()` returns the HTTP code (101 for a WebSocket
upgrade), `size()` the byte count and `byte(index)` a byte from 0 to 255 or
-1 outside the body. These methods return `Tainted<i64>`. Validate network
data before using it. The wrapper drops the response automatically.
Do not manually release its handle.

## Build and verify

Use a POSIX host, Clang, pkg-config and thread-safe libcurl 8.14.1+ with
TLS 1.3, HTTP/2 and WSS enabled. On macOS select a full build such as
Homebrew curl when the system TLS backend lacks TLS 1.3 support.

```sh
axiom build /path/to/project -o example
```

The offline checks require Python 3.9+, the openssl CLI
and Node.js. They use loopback servers and temporary certificates.

```sh
AXIOM="$(command -v axiom)" bash verify.sh
```
