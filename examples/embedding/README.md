# Call Axiom from Python, Rust, Go and Node.js

[add.ax](add.ax) has two entry points and no `main`. Each host checks both.

- `ax_frame(Bytes) -> Result<u64, u64>` checks a frame whose first byte gives
  the payload length. The packet `02 00 ff` yields `Ok(2)`. A truncated packet
  `02 00` yields `Err(2)`, the total number of bytes received. An empty packet
  yields `Err(0)`. Check the tag even when the payloads are identical.
- `ax_add(i64, i64) -> i64` returns `42` and `-9007199254740993` in the two
  test cases. The second catches truncated returns and JavaScript precision
  loss. Overflow in this checked addition can terminate the host.

See the [embedding guide](../../docs/embedding.md) for buffer lifetimes,
the C layout and a Wasmtime call.

## Run all four hosts

On macOS or Linux, install the [Axiom build prerequisites](../../README.md),
Python 3, Go 1.20+ with cgo, and Node.js 22+ with its C headers. The examples use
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
axiom build examples/embedding/add.ax --emit shared --export ax_add --export ax_frame -o "$out/shared/libadd.$ext"
axiom build examples/embedding/add.ax --emit static --export ax_add --export ax_frame -o "$out/static/libadd.a"
python3 examples/embedding/host.py "$out/shared/libadd.$ext"
```

Each build writes a sibling `libadd.h` by replacing the output extension.
Separate directories keep the static linker from choosing the shared library.

Each host borrows a buffer for one synchronous call and provides storage
for the result. Only the field selected by `is_ok` is meaningful.

- [Python](host.py) passes a `bytes` object and its explicit length via
  `ctypes`. The output is a `ctypes.Structure` matching the generated header.
- [Rust](host.rs) passes a slice pointer and length. Its output type uses
  `#[repr(C)]`. The archive is linked using `rustc -L "native=$out/static"`.
- [Go](host.go) passes `unsafe.SliceData` through cgo. The input contains
  only bytes and the library does not retain the Go pointer.
- [Node.js](host.cjs) uses a [Node-API addon](addon.c) to read the address
  and size of a Buffer. Both result branches carry a JavaScript `BigInt`.
