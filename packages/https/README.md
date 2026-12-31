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
# On Apple Silicon with Homebrew curl
export PKG_CONFIG_PATH="/opt/homebrew/opt/curl/lib/pkgconfig:${PKG_CONFIG_PATH:-}"

# From packages/https
export LIBRARY_PATH="$(pkg-config --variable=libdir libcurl)${LIBRARY_PATH:+:$LIBRARY_PATH}"
cc -std=c11 -Wall -Wextra -Werror $(pkg-config --cflags libcurl) -c https.c -o https.o
axiom build src/example.ax --link-object https.o --link-lib curl -o example
```

Use only trusted objects and libraries. The Axiom module alone does not
link the adapter. The offline checks require Python 3.9+, the openssl CLI
and Node.js. They use loopback servers and temporary certificates.

```sh
AXIOM="$(command -v axiom)" bash verify.sh
```
