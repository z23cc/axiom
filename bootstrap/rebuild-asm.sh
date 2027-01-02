#!/bin/sh
# Rebuild the Axiom self-hosting compiler cleanly from the checked-in LLVM seed,
# compiler sources, C runtime, Z3, and the system linker — ZERO Rust and ZERO LLVM
# on Stage-2/Stage-3 (and ZERO `/usr/bin/as` on macOS Apple Silicon via `--obj-arm64`)!
#
# Supported hosts:
#   - Darwin-arm64 (Apple Silicon): `--obj-arm64` (direct in-memory AArch64 Mach-O `.o`)
#   - Linux-x86_64:                 `--obj-x86_64` (direct in-memory x86_64 ELF64 `.o`)
set -eu
cd "$(dirname "$0")/.."
host="$(uname -s)-$(uname -m)"
case "$host" in
    Darwin-arm64)
        mode="--obj-arm64"
        ext="o"
        need_tools="z3 clang cc"
        ;;
    Linux-x86_64)
        mode="--obj-x86_64"
        ext="o"
        need_tools="z3 clang cc"
        ;;
    *)
        echo "Supported hosts: Darwin-arm64 (--obj-arm64) and Linux-x86_64 (--obj-x86_64); got $host" >&2
        exit 1
        ;;
esac

mkdir -p target/bootstrap/runtime
work=$(mktemp -d "$PWD/target/bootstrap/native-build.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$work/bin"
for tool in $need_tools; do
    path=$(PATH=/usr/bin:/bin:$PATH command -v "$tool") || { echo "Missing $tool" >&2; exit 1; }
    case "$path" in /*) ;; *) path=$PWD/$path ;; esac
    ln -s "$path" "$work/bin/$tool"
done
# Exclude user toolchains (including Cargo/Rust) so the rebuild is 100% Rust-free.
export PATH="$work/bin:/usr/bin:/bin"
if command -v rustc >/dev/null || command -v cargo >/dev/null; then
    echo "System PATH exposes Rust. Use a host without system-wide Rust." >&2
    exit 1
fi
shasum -a 256 -c bootstrap/seed/SHA256SUMS

for unit in axiom_core ax_bytes_hw ax_tensor; do
    clang -O2 -ffunction-sections -fdata-sections -c "runtime/$unit.c" -o "$work/$unit.o"
done

link_ll() {
    case "$host" in
        Darwin-arm64)
            clang -O0 -Wno-override-module "$work/axiom_core.o" "$work/ax_bytes_hw.o" "$work/ax_tensor.o" "$1" -o "$2" -Wl,-dead_strip
            ;;
        Linux-x86_64)
            clang -O0 -Wno-override-module "$work/axiom_core.o" "$work/ax_bytes_hw.o" "$work/ax_tensor.o" "$1" -o "$2" -Wl,--gc-sections -pthread -lm
            ;;
    esac
}

link_stage() {
    case "$host" in
        Darwin-arm64)
            # ZERO LLVM, ZERO `/usr/bin/as`: direct Mach-O .o straight to system linker!
            cc "$1" "$work/axiom_core.o" "$work/ax_bytes_hw.o" "$work/ax_tensor.o" -Wl,-dead_strip -o "$2"
            ;;
        Linux-x86_64)
            # ZERO LLVM, ZERO `/usr/bin/as`: direct ELF64 .o straight to system linker!
            cc "$1" "$work/axiom_core.o" "$work/ax_bytes_hw.o" "$work/ax_tensor.o" -Wl,--gc-sections -pthread -lm -o "$2"
            ;;
    esac
}

# Stage 0 (seed) -> Stage 1 (current compiler with native backends).
link_ll bootstrap/seed/axiomc.ll "$work/seed"
"$work/seed" bootstrap/axiomc_self.ax "$work/first.ll"
link_ll "$work/first.ll" "$work/first"

# Stage 1 -> Stage 2 -> Stage 3 purely via self-hosted native backend (ZERO LLVM!).
"$work/first" "$mode" bootstrap/axiomc_self.ax "$work/second.$ext"
link_stage "$work/second.$ext" "$work/second"
"$work/second" "$mode" bootstrap/axiomc_self.ax "$work/third.$ext"
cmp "$work/second.$ext" "$work/third.$ext"
shasum -a 256 "$work/second.$ext" "$work/third.$ext"

"$work/second" --verify-only bootstrap/axiomc_self.ax
sh bootstrap/check.sh "$work/second"

cp -f "$work/axiom_core.o" target/bootstrap/runtime/axiom_core.o
cp -f "$work/ax_bytes_hw.o" target/bootstrap/runtime/ax_bytes_hw.o
cp -f "$work/ax_tensor.o" target/bootstrap/runtime/ax_tensor.o
cp -f "$work/second" target/bootstrap/axiomc-native
mv -f "$work/second" target/bootstrap/axiomc-asm
echo "Native self-hosting fixed point ($mode) verified. Compiler: target/bootstrap/axiomc-native"
