# HTTPS client for native Axiom

This package exposes a synchronous HTTPS GET through the host's TLS-enabled
libcurl (7.85+ with thread-safe global initialization). The C adapter keeps
libcurl's variadic options and callbacks behind fixed signatures for bindgen.
It implements no TLS or cryptography. Use the LLVM native backend and allow
`Ffi` in the calling package. This capability grants native code access,
including networking.

Put the generated `src/https.ax` next to the importing module. For example,
save this as `src/example.ax` in a local copy of this package.

```ax
module example
import https as h;

fn main() -> i64 uses { Ffi } {
    let response = h::HttpsResponse.open("https://localhost:8443/", "");
    sanitize(response.error())
}
```

An empty second argument uses libcurl's default trust configuration. Pass a
trusted local PEM CA file path to select a CA bundle. Peer and hostname
verification stay enabled. Pass trusted URLs and paths without embedded NULs
(the C interface uses NUL-terminated strings). The client accepts only HTTPS,
does not follow redirects and honors libcurl's proxy environment. The transfer
timeout is 30 seconds and the body limit is 8 MiB.

Check `error()` first. Zero means the transfer completed, including for HTTP
4xx and 5xx. Nonzero is a CURLcode. On failure, status and size are zero and
no partial body is exposed. `status()` returns the HTTP code, `size()` the
byte count and `byte(index)` a byte from 0 to 255 or -1 outside the body.
These methods return `Tainted<i64>`. Validate network data before using it.
The generated wrapper owns its response and drops it automatically. Do not
manually release a wrapper's handle.

## Build and verify

From this directory, with the repository's freshly built axiom on PATH,
Clang, libcurl development files, Python 3.9+ and the openssl CLI installed:

```sh
axiom bindgen https.h --module https -o generated.tmp
sed '/^$/{$d;}' generated.tmp > src/https.ax
axiom pkg .
python3 test_offline.py
cc -std=c11 -Wall -Wextra -Werror -c https.c -o https.o
axiom build src/example.ax --link-object https.o --link-lib curl -o example
```

Use only trusted objects and libraries. The default native backend links the
adapter and libcurl directly. The generated module
alone does not link the adapter. The example requires a trusted local TLS
server to return zero. The Python tests start their own loopback servers,
generate a temporary certificate and bypass proxies without changing the
machine trust store.
