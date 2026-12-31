# Call Axiom from Python, Rust, Go and Node.js

[add.ax](add.ax) defines `ax_add(i64, i64) -> i64`. It has no `main`.
The build exports only the function named by `--export ax_add`. Each host
calls it twice and checks both results, `42` and `-9007199254740993`.
The second result catches truncated returns and JavaScript precision loss.
Both sums fit in `i64`. This example uses checked addition, so an overflowing
sum can terminate the host. See the [embedding guide](../../docs/embedding.md)
for export restrictions and the separate [WebAssembly host](component.py).

## Run all four hosts

On macOS or Linux, install the [Axiom build prerequisites](../../README.md),
Python 3, Go with cgo, and Node.js 22+ with its C headers. The examples use
standard libraries and Node-API. No packages from language registries are
needed for the hosts.

From the repository root, run

```sh
cargo build --locked --bin axiom
AXIOM=target/debug/axiom examples/embedding/smoke.sh
```

[smoke.sh](smoke.sh) defaults to `axiom` on PATH. If Node headers are installed
separately, set `NODE_INCLUDE` to the directory containing `node_api.h`.
The script builds in a temporary directory, exits on the first failure and
removes its outputs on exit.

## How the hosts link

The script uses these two builds. To keep the outputs for inspection, run
the commands from the repository root with `axiom` on PATH.

```sh
out=$(mktemp -d)
mkdir "$out/shared" "$out/static"
ext=so
if [ "$(uname -s)" = Darwin ]; then ext=dylib; fi
axiom build examples/embedding/add.ax --emit shared --export ax_add -o "$out/shared/libadd.$ext"
axiom build examples/embedding/add.ax --emit static --export ax_add -o "$out/static/libadd.a"
python3 examples/embedding/host.py "$out/shared/libadd.$ext"
```

Each build writes a sibling `libadd.h` by replacing the output extension.
Separate directories keep the static linker from choosing the shared library.

- [Python](host.py) loads the shared library with `ctypes.CDLL` and declares
  both arguments and the return value as `c_int64`.
- [Rust](host.rs) declares the C signature in an `unsafe extern "C"` block.
  `rustc -L "native=$out/static"` locates the archive named by `#[link]`.
- [Go](host.go) includes the generated header through cgo. `CGO_CFLAGS` and
  `CGO_LDFLAGS` point to the directory containing the header and archive.
- [Node.js](host.cjs) loads a [Node-API addon](addon.c) linked to the archive.
  Pass JavaScript `BigInt` values so the full signed 64-bit result survives.
