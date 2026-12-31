# Native builds with the built-in linker

An installed Axiom compiler on Apple Silicon macOS or x86-64 Linux can
produce a native program without looking up a C compiler, linker or signing
tool. This example exercises both a vector and a map, so it needs the
Axiom runtime.

```sh
cat > lookup.ax <<'AX'
module lookup
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(40);
    let mut m = Map.new();
    m.set(7, v.get(0));
    m.get(7) + 2
}
AX
PATH=/nonexistent ./target/release/axiom build lookup.ax --fast -o lookup --run
```

The final line reads `[Axiom Native] 42`. Leave off `--run` to build only.
On macOS you can independently check the ordinary output with
`codesign --verify --strict ./lookup`. The compiler writes the ad-hoc
SHA-256 signature itself. This signature supplies no developer identity.

## Targets

| CLI option | Output | Runtime availability |
| --- | --- | --- |
| `--fast` | Mach-O on Apple Silicon macOS, ELF64 on x86-64 Linux | Included on these hosts |
| `--target arm64-fast` | macOS ARM64 Mach-O | Apple Silicon macOS build |
| `--target x86_64-fast` | Linux x86-64 ELF64 | x86-64 Linux build or optional cross bundle |

Programs supported by the freestanding emitters can still be built for
either target without a runtime bundle. For programs needing the runtime,
a missing bundle or an unresolved call stops the build before replacing the
output. The bundled C entry points are `abs`, `labs`, `llabs`, `malloc`,
`free`, `strlen` and `strstr`.

## External libraries on the host

When a [native package](../packages/README.md) supplies an adapter or you pass
linker inputs, `--fast` emits a native object and invokes the system linker
through `cc`. Axiom skips LLVM IR generation. Install the development libraries
for the selected packages and keep `cc` on `PATH`. For example, from the
repository root with SQLite and pkg-config installed, run

```sh
target/release/axiom build packages/sqlite/example --fast -o target/sqlite-demo
target/sqlite-demo
```

For your own FFI declarations, repeat `--link-object` for objects or archives
and `--link-lib` for library names, for example
`axiom build app.ax --fast --link-object a.o --link-object b.a --link-lib m --link-lib z`.
This path requires the host target. Cross-compilation, `--cert` and
`--emit-ssa` do not support external link inputs.

## Building the compiler

The Cargo build still uses the platform C toolchain and SDK. It prelinks
runtime templates, including startup, TLS and system imports. The Rust compiler
embeds those images in Axiom. A normal Linux build uses the host's system
libraries and produces PIE executables. macOS programs use the platform
dynamic loader and system frameworks.

To package a macOS compiler that also emits Linux programs using the
runtime, make Zig available during the Cargo build and run the following.

```sh
AXIOM_BUNDLE_LINUX_X86_64=1 cargo build --locked --release
PATH=/nonexistent ./target/release/axiom build lookup.ax --target x86_64-fast -o lookup-linux
```

This cross bundle uses static musl. The packaged compiler no longer needs
Zig. Verification requirements such as Z3 for contracts are independent
of linking. The example above has no contracts. The default LLVM pipeline
keeps its existing toolchain requirements.

## What the built-in linker accepts

The linker reads the single code section, symbols and call relocations
emitted by Axiom. It resolves ARM64 `BRANCH26` and x86-64 `PLT32` calls
in memory, checking offsets and branch range before publication. Its input
format is limited to these Axiom objects.

- Mach-O reserves a separate executable segment for the program. Growing
  that segment moves the link-edit tables. The linker updates their offsets
  and signs the finished image in 4 KiB hash pages.
- ELF64 maps the program in a final read-execute segment, keeping the
  runtime's existing virtual addresses and segment alignment.
- The linker checks the required symbols against the compact runtime.
  Mach-O tries a smaller basic vector template first. Calls outside the
  available compact exports fall back to the full runtime.
- The linker can reuse an identical, singly linked executable owned by
  the current user with mode 0755. Otherwise it publishes a complete new
  file by renaming a sibling. It writes no intermediate object files or
  persistent linker cache.

## Measuring repeated builds

Run the same command twice to compare verification and code generation.

```sh
AXIOM_BUILD_TIMINGS=1 axiom build lookup.ax --fast -o lookup
```

The compiler reports elapsed microseconds on stderr. `workspace_us` covers
loading and merging the inputs, and `verify_us` includes proof cache I/O.
`direct_us` measures the freestanding build attempt. When that attempt
falls back, `linked_us` measures the entire second build including code
generation and publication. These measurements exclude process startup
and execution of the result.

Ordinary builds still check the module. When all proof entries are
unchanged, the CLI leaves the proof cache file in place. `--no-cache`
bypasses the proof cache and can still reuse compiled functions.
