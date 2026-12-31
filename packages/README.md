# Native packages for Axiom

These are opt-in dependencies for LLVM native and host `--fast` builds. Each package
exposes an Axiom module and ships its adapter sources. A project that only uses
the built-in standard library can still build without these dependencies.

| Package | Operations | Build dependency |
| --- | --- | --- |
| [osio](osio/README.md) | Directory walks, file byte streams, atomic text replacement, permissions, POSIX paths | libc with fts |
| [proc](proc/README.md) | Environment, CLI options, spawn, standard streams, child signals and exit status | POSIX libc |
| [temporal](temporal/README.md) | Monotonic and Unix clocks, checked nanosecond durations, IANA zone offsets | ICU (icu-i18n) |
| [crypto](crypto/README.md) | OS randomness, AES-256-GCM, HMAC-SHA256, Ed25519, HS256 JWT | Cargo, ring and jsonwebtoken |
| [https](https/README.md) | Nonblocking HTTPS GET, strict TLS 1.3 and HTTP/2 modes, persistent WSS connections | libcurl 8.14.1+ with TLS 1.3, HTTP/2 and WSS |
| [postgres](postgres/README.md) | Pooled parameterized queries, multi-row results, prepared statements and explicit transactions | libpq |
| [sqlite](sqlite/README.md) | Pooled queries, multi-row results, prepared statements and explicit transactions | sqlite3 |
| [redis](redis/README.md) | TLS, typed RESP2 replies, reusable commands and MULTI/EXEC/DISCARD | hiredis with TLS and matching OpenSSL |
| [reactor](reactor/README.md) | TCP waits, cancellation and deadlines | Built-in runtime |
| [reactor_tls](reactor/README.md#https-on-loopback) | TLS and HTTP serving | OpenSSL ≥3.0, libnghttp2 ≥1.52, llhttp ≥9 |
| [textobs](textobs/README.md) | UTF-8 scalar iteration, grapheme counts, regex, structured stderr logs, counters and gauges | Cargo, regex, unicode-segmentation and serde_json |

## Build a consumer

From the checkout root, use Cargo, a C compiler, pkg-config and
the development libraries for the selected packages. The [example](example/src/main.ax)
checks a file, pipes a time zone through a child and looks up its UTC offset.

```sh
cargo build --locked
target/debug/axiom build packages/example -o target/native-example
target/native-example
```

Copy the [manifest pattern](example/axiom.toml) into your own project. Declare
each bundled adapter under `[dependencies]` with its original name and a path
relative to your manifest. Axiom also follows transitive dependencies.
Call functions from a scope with `uses { Ffi }`.
Native code has the privileges of the calling process. Check tainted results
against each package's documented error values before trusting the data.
Most C adapters require NUL-free strings. Follow each module's handle ownership
rules, including explicit close and result release where required.

### Trust and compilation

`axiom build` on the LLVM native or host `--fast` target and `axiom pkg native` look for
`native.json` in resolved dependencies. A package's own recipe is used by its
consumers. Host `--fast` emits an object and invokes `cc` for the final link.
A plain `axiom pkg` audit, dependency resolution, non-native targets
and SSA emission do not run adapters.

Only bundled path dependencies at their original locations in the compiler
checkout are trusted automatically. Use `--trust-native NAME` for Git and registry adapters and for
other local paths, including copies with the same name. Review the
[resolved source and lockfile](../docs/package-resolution.md), including any
build scripts, before granting trust.
A grant applies only to this invocation. Repeat the option for each adapter.
For example, for a reviewed dependency named `driver`, run

```sh
axiom pkg native ./app --locked --trust-native driver
axiom build ./app --locked --trust-native driver -o target/app
```

The first command checks that the adapters compile and lists their names
(`--json` for machine-readable output). It does not link the application.
The second command builds and links the application. Both run native tools as
the current user. The capability audit does not sandbox C code or Cargo builds.

Recipes list C `sources`, optional `cflags`, `pkg_config` requirements and
`libraries`, or a Rust `cargo_staticlib` crate name. See [temporal](temporal/native.json)
and [crypto](crypto/native.json). C objects are temporary. Cargo builds with
`--release --locked --lib`.

### Adapter cache

Builds reuse static archives under `~/.cache/axiom/adapters` across projects
that resolve the same adapter at the same path. Trust checks still apply on
each invocation. The cache key accounts for the recipe, host, build tools
and flags. C builds record source and header dependencies. Rust builds hash
the package contents, including `Cargo.lock`. When the lockfile lists
additional local packages, Axiom bypasses the Rust archive cache because
those dependencies can change outside the adapter directory. Keep build
script inputs inside the package. Arbitrary external files read by a build
script are not tracked. A cache miss rebuilds the adapter. If the cache
cannot be written, the current build can still use its temporary output.

Pass `--offline` to keep both Axiom and Cargo offline.
Set `CC` or `PKG_CONFIG_PATH` to select a compiler or development libraries.
On macOS, Axiom also searches Homebrew prefixes. Use `--no-native` when
supplying a replacement adapter such as a test double via `--link-object`
and `--link-lib`. Both link options may repeat. Native linker inputs cannot be
certified with `--cert`.

## Verify

Populate the Cargo cache once for the offline Rust tests. The checks also
need Python 3, Node.js, the openssl CLI and a TLS-enabled redis-server.
They use temporary files, loopback servers, SQLite, a disposable Redis TLS
instance and test doubles for libpq and hiredis. To check a subset, shorten the package list.

```sh
cargo fetch --locked --manifest-path packages/crypto/Cargo.toml
cargo fetch --locked --manifest-path packages/textobs/Cargo.toml
export AXIOM="$PWD/target/debug/axiom"
for pkg in proc osio temporal crypto https reactor postgres sqlite redis textobs example; do
    bash "packages/$pkg/verify.sh" || exit 1
done
```

To reproduce the Linux x86-64 CI job from the checkout root, run
`bash packages/linux/verify.sh` with Docker. The image build needs network
access for dependencies. The test container runs with external networking
disabled and uses loopback for service tests.

For live checks, build [the PostgreSQL example](postgres/pooled_example/src/main.ax)
or [the Redis example](redis/example/src/main.ax) with `axiom build`.
PostgreSQL uses libpq connection defaults. Run the Redis example only against
a disposable local server because it writes and deletes a fixed key.
See the individual READMEs for pool limits, timeouts and result lifetimes.

### Check the nine client and utility adapters in one binary

When all development libraries are present, the [combined consumer](all_native/src/main.ax)
exercises the nine client and utility adapters together. It opens an in-memory SQLite database,
tests the PostgreSQL and Redis drivers with invalid pool IDs, and checks that
the TLS client refuses an HTTP URL. It needs no running network services.

```sh
target/debug/axiom build packages/all_native -o target/all-native
target/all-native
```

The expected output is `[Axiom Native] true`.
