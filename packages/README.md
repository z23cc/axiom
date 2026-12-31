# Native packages for Axiom

These are opt-in path dependencies for the LLVM native backend. Each package
exposes an Axiom module and ships its adapter sources. A project that only uses
the built-in standard library can still build without these dependencies.

| Package | Operations | Build dependency |
| --- | --- | --- |
| [osio](osio/README.md) | Directory walks, file byte streams, atomic text replacement, permissions, POSIX paths | libc with fts |
| [proc](proc/README.md) | Environment, CLI options, spawn, standard streams, child signals and exit status | POSIX libc |
| [temporal](temporal/README.md) | Monotonic and Unix clocks, checked nanosecond durations, IANA zone offsets | ICU (icu-i18n) |
| [crypto](crypto/README.md) | OS randomness, AES-256-GCM, HMAC-SHA256, Ed25519, HS256 JWT | Cargo, ring and jsonwebtoken |
| [https](https/README.md) | HTTPS GET, strict TLS 1.3 and HTTP/2 modes, single exchanges and persistent WSS sessions | libcurl 8.14.1+ with TLS 1.3, HTTP/2 and WSS |
| [postgres](postgres/README.md) | Pooled parameterized queries, row counts and first scalar | libpq |
| [sqlite](sqlite/README.md) | Pooled SQLite statements, row counts and first scalar | sqlite3 |
| [redis](redis/README.md) | Pooled SET, GET, comparison and DEL over verified TLS or plain TCP | hiredis, hiredis_ssl and OpenSSL |
| [textobs](textobs/README.md) | UTF-8 scalar iteration, grapheme counts, regex, structured stderr logs, counters and gauges | Cargo, regex, unicode-segmentation and serde_json |

## Build a consumer

From the checkout root, use Python 3.11+, Cargo, a C compiler, pkg-config and
the development libraries for the selected packages. The [example](example/src/main.ax)
checks a file, pipes a time zone through a child and looks up its UTC offset.

```sh
cargo build --locked
python3 packages/native.py build packages/example -o target/native-example
target/native-example
```

Copy the [manifest pattern](example/axiom.toml) into your own project. Declare
each adapter directly under `[dependencies]` with its original name and a path
relative to your manifest. Call functions from a scope with `uses { Ffi }`.
Native code has the privileges of the calling process. Check tainted results
against each package's documented error values before trusting the data.
Most C adapters require NUL-free strings. Follow each module's handle ownership
rules, including explicit close and result release where required.

The helper matches direct paths to this checkout's packages and reads their
`native.json` recipes. It builds C objects in a temporary directory and caches
Rust archives under `target/adapters`. It passes one `--link-object` per
object or archive and one `--link-lib` per library. Both options may repeat.
Set `AXIOM` to use another compiler. Set `PKG_CONFIG_PATH` for nonstandard
prefixes. On macOS the helper also checks Homebrew after those paths.
Use the same OpenSSL major version as the installed hiredis TLS library.

## Verify

Populate the Cargo cache once for the offline Rust tests. The network checks
also need Node.js, the openssl CLI and a TLS-enabled redis-server. Tests use
temporary files, loopback servers and real SQLite. The driver tests include
stand-ins for libpq and hiredis plus a separate live Redis TLS check.
The last check runs the combined example. To check a subset, append package
names.

```sh
cargo fetch --locked --manifest-path packages/crypto/Cargo.toml
cargo fetch --locked --manifest-path packages/textobs/Cargo.toml
python3 packages/native.py verify
python3 packages/native.py verify proc osio
```

To reproduce the Linux x86-64 CI job from the checkout root, run
`bash packages/linux/verify.sh` with Docker. The image build needs network
access for dependencies. The test container runs with external networking
disabled and uses loopback for service tests.

For live checks, build [the PostgreSQL example](postgres/pooled_example/src/main.ax)
or [the Redis example](redis/example/src/main.ax) with the same helper.
PostgreSQL uses libpq connection defaults. Run the Redis example only against
a disposable local server because it writes and deletes a fixed key.
Each database driver supports one synchronous pool per process. See the
individual READMEs for limits, timeouts and result lifetimes.

### Check all adapters in one binary

When all development libraries are present, the [combined consumer](all_native/src/main.ax)
exercises all nine modules together. It opens an in-memory SQLite database,
tests invalid pool IDs, checks that the HTTPS and WSS clients reject plaintext
URLs, and checks that Redis TLS rejects a missing CA path. It needs no running
network services.

```sh
python3 packages/native.py build packages/all_native -o target/all-native
target/all-native
```

The expected output is `[Axiom Native] true`.
