# Native C & Runtime Packages for Axiom

These are opt-in C FFI and runtime integration packages. Each package exposes an
Axiom module (`src/*.ax`) and its C adapter sources (where applicable). A project
that only uses the built-in standard library needs none of these dependencies.

| Package | Operations | Native dependency |
| --- | --- | --- |
| [reactor](reactor/README.md) | TCP waits, cancellation and deadlines (used by `examples/reactor/echo.ax`) | Built-in `runtime/ax_net.c` |
| [reactor_tls](reactor/README.md#https-on-loopback) | TLS and HTTP serving | OpenSSL ≥3.0, libnghttp2 ≥1.52, llhttp ≥9 |
| [osio](osio/README.md) | Directory walks, file byte streams, atomic text replacement, permissions, POSIX paths | libc with fts |
| [proc](proc/README.md) | Environment, CLI options, spawn, standard streams, child signals and exit status | POSIX libc |
| [temporal](temporal/README.md) | Monotonic and Unix clocks, checked nanosecond durations, IANA zone offsets | ICU (`icu-i18n`) |
| [https](https/README.md) | Nonblocking HTTPS GET, strict TLS 1.3 and HTTP/2 modes, persistent WSS connections | libcurl 8.14.1+ |
| [postgres](postgres/README.md) | Pooled parameterized queries, multi-row results, prepared statements and explicit transactions | libpq |
| [sqlite](sqlite/README.md) | Pooled queries, multi-row results, prepared statements and explicit transactions | sqlite3 |
| [redis](redis/README.md) | TLS, typed RESP2 replies, reusable commands and MULTI/EXEC/DISCARD | hiredis with TLS and OpenSSL |

## Usage

Declare a path dependency under `[dependencies]` in your project's `axiom.toml`
(see [`examples/reactor/axiom.toml`](../examples/reactor/axiom.toml)) and import
the module in Axiom source. Call foreign functions from scopes declaring `uses { Ffi }`,
and link the package's C sources alongside the generated object file when building
with C FFI adapters.
