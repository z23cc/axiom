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
`ax-add`. Components accept up to 16 parameters after canonical flattening
(a buffer counts as two). Exported functions must omit `uses` and `fails`.
For a browser core module use `--target wasm`. It exports `main` and every
function with `pub`.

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
| Bytes input | `const uint8_t *, uint64_t` | `list<u8>` |
| str input | `const char *, uint64_t` | `string` |
| fixed-layout struct | generated C struct | record |
| `Result<T, E>` | generated tagged struct | `result<T, E>` |

Pass scalars by value. Prefix native names to avoid collisions with other
libraries. Avoid C and C++ keywords and names reserved by `<stdint.h>`
for exported functions and fields. Multiple headers can share an identical
type declaration. If two libraries give the same type name different
fields, including both headers will produce a compiler error. Keep each
generated interface and binary together.

### Borrow a packet from a native host

The [frame checker](../examples/embedding/add.ax) takes a one-byte payload
length followed by the payload. Build it with `--emit shared` or `--emit static`
and `--export ax_frame`. With the generated `libadd.h`, a caller can write

```c
#include "libadd.h"
#include <assert.h>

int main(void) {
    const uint8_t packet[] = {2, 0, 255};
    axiom_result_u64_u64 out;
    ax_frame(packet, sizeof packet, &out);
    assert(out.is_ok && out.ok == 2);
    ax_frame(packet, 2, &out);
    assert(!out.is_ok && out.err == 2);
}
```

Lengths count bytes, including embedded zeros. Pass UTF-8 for `str` and
use `Bytes` for arbitrary binary data. Keep the entire range readable and
unchanged until the call returns. The host owns that memory. Axiom cannot
verify the size or lifetime of a foreign allocation. The native adapter
borrows the payload without copying it. A null pointer is valid only at
length zero. Within a call, two string views starting at the same address
must have the same length. Violating either rule can terminate the host.

Use ordinary read parameters. Native exports taking views also check calls
through helpers. Stick to synchronous reads such as `packet.len()`,
`packet.get(i)`, `Str.len(text)` and `Str.eq(text, literal)`. The compiler
rejects operations outside its read-only subset, including passing the
view to external code.

For a common interface across all three formats, use nonempty records
with public scalar or fixed-record fields. Native `Result` arms may be
scalars or those records. Nested results are unsupported in C. See the
[Point example](../tests/fixtures/embedding.ax) for both directions.

Pass a record or result by const pointer. For an aggregate return, pass
a final pointer to separate writable storage. Use the generated declaration
with normal C alignment, including any padding. Read `ok` only when
`is_ok` is true and `err` otherwise. Language-native enums and packed
records may have different layouts. Views are inputs only. Returning a
view or placing one inside an aggregate would need a lifetime contract.

### Call the same checker as a component

With the Wasmtime environment above, run

```sh
axiom build examples/embedding/add.ax --emit component --export ax_frame -o "$out/frame.wasm"
"$out/env/bin/python" - "$out/frame.wasm" <<'PY'
import sys
from wasmtime import Engine, Store
from wasmtime.component import Component, Linker

engine = Engine()
store = Store(engine)
instance = Linker(engine).instantiate(store, Component.from_file(engine, sys.argv[1]))
frame = instance.get_func(store, "ax-frame")
for packet, expected in [(b"\x02\0\xff", ("ok", 2)), (b"\x02\0", ("err", 2)), (b"", ("err", 0))]:
    result = frame(store, packet)
    frame.post_return(store)
    assert (result.tag, result.payload) == expected
PY
```

WIT describes values. A host binding may copy a list or encode a string
into Wasm linear memory during canonical lowering. Native pointers cannot
cross that boundary. The guest reads the lowered bytes in place. Call
`post_return` after consuming each result as required by this Wasmtime API.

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
