# Embed a verified function in an existing application

Keep storage, networking and the application lifecycle in the host. Start with a
function that accepts every value of its input types. For example,
[remaining](../examples/pure_core.ax) either reserves the entire requested
quantity or leaves stock unchanged. Its postconditions cover both branches.

## Build a native library

Run from the checkout with the built `axiom` on PATH and Clang installed.

```sh
out=$(mktemp -d)
ext=so
if [ "$(uname -s)" = Darwin ]; then ext=dylib; fi
axiom build examples/pure_core.ax --emit shared --export remaining -o "$out/libstock.$ext"
axiom build examples/pure_core.ax --emit static --export remaining -o "$out/libstock.a"
cat "$out/libstock.h"
```

Shared builds target the host OS. Both builds replace the output extension
with `.h` for the C interface. Use different base names or directories for
different interfaces. The archive includes runtime objects. Link system
dependencies at the final link, including math and pthreads on Linux.
For complete, executable Python, Rust, Go and Node.js integrations, see
[the host examples](../examples/embedding/README.md).

## Build a WebAssembly component

```sh
out=$(mktemp -d)
axiom build examples/pure_core.ax --emit component --export remaining -o "$out/stock.wasm"
cat "$out/stock.wit"
python3 -m venv "$out/env"
"$out/env/bin/pip" install wasmtime==51.0.0
"$out/env/bin/python" examples/embedding/component.py "$out/stock.wasm"
```

The [host](../examples/embedding/component.py) instantiates the component
with no imports and checks four calls including the maximum unsigned input.
Use the generated WIT world for host bindings. Axiom `ax_add` becomes
`ax-add`. Components accept up to 16 scalar parameters and require functions
without `uses` or `fails`. For a browser core module use `--target wasm`.

## Choose an interface

Repeat `--export NAME` for each entry point. The module goes through the
usual verification gate. A library needs no `main`. A present `main` stays
internal. Private functions, generics and functions with `requires` cannot
be exported directly. Check preconditions inside a wrapper before calling
a constrained helper. Choose a return value for rejected inputs. Native
traps can terminate the host process.

| Axiom | C | WIT |
| --- | --- | --- |
| i64 | int64_t | s64 |
| u64 | uint64_t | u64 |
| f64 | double | f64 |
| bool | bool | bool |
| unit result | void | no result |

Use scalar arguments by value. Strings, pointers, records and collections
are outside this export ABI. Prefix native names to avoid collisions with
other libraries. Keep the generated interface and binary together.

## Call existing C code from Axiom

Generate declarations from the same header configuration as the C build.

```sh
axiom bindgen vendor.h --module vendor -o vendor.ax --json -- -Iinclude -DFEATURE=1
```

Review skipped declarations and the generated signatures. Import `vendor`
from a sibling module, declare `uses { Ffi }` and validate untrusted results.
A shared build accepts repeated `--link-object vendor.o` and `--link-lib name`.
Compile objects with `-fPIC`. For static archives, supply external dependencies
at the host link. The [round-trip test](../tests/embedding_cli.rs) builds
a C object, generates its bindings, builds an Axiom wrapper and calls it
from a C executable. See [bindgen](bindgen.md) for flag details.
