# Axiom KV+HTTP — Pure-Axiom Formally Verified Zero-`cc` Server

A standalone HTTP/1.1 + In-Memory Key-Value + Tamper-Evident SHA-256 / CRC-32C WAL server written 100% in Axiom (`std_http` + `std_crypto` + pure-Axiom POSIX kernel syscalls).

- **Zero external toolchain**: compiles and proves contracts in `PATH="/nonexistent"` (zero Rust, zero LLVM, zero `cc`, zero `ld`, zero `libc`, zero `z3`).
- **Tiny native footprint**: ~85 KB standalone Mach-O arm64 or static ELF64 x86_64/arm64 executable.
- **Endpoints**:
  - `GET /health` — uptime, WAL sequence, chained SHA-256 head, request count
  - `PUT /kv/<key>` — stores value, chains SHA-256 WAL & Castagnoli CRC-32C checksum
  - `GET /kv/<key>` — returns stored value with `X-Axiom-CRC32C` and `X-Axiom-WAL-Hash`
  - `POST /verify/<mac>` — RFC 2104 HMAC-SHA256 + constant-time verification
  - `GET /stats` — key count, hit/miss/write telemetry

## Build & Run (Zero External Tools)

```sh
PATH="/nonexistent" ./target/bootstrap/axiomc-native build examples/axiom_kv_http/main.ax -o /tmp/axiom_kv_http
/tmp/axiom_kv_http 8080
```
