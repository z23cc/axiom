#!/bin/sh
# Rebuild the Axiom self-hosting compiler into native Apple Silicon ARM64 assembly
# (`--asm-arm64`) using only the checked-in seed, compiler sources, C runtime, Z3,
# and the system assembler/linker — ZERO Rust and ZERO LLVM on Stage-2/Stage-3!
set -eu
cd "$(dirname "$0")/.."
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) ;;
    *) echo "Supported host for --asm-arm64: macOS arm64 (Apple Silicon)" >&2; exit 1 ;;
esac

mkdir -p target/bootstrap
work=$(mktemp -d "$PWD/target/bootstrap/asm-build.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$work/bin"
for tool in z3 clang as cc; do
    path=$(PATH=/usr/bin:/bin:$PATH command -v "$tool") || { echo "Missing $tool" >&2; exit 1; }
    case "$path" in /*) ;; *) path=$PWD/$path ;; esac
    ln -s "$path" "$work/bin/$tool"
done
# Exclude user toolchains (including Cargo/Rust) so the rebuild is Rust-free.
export PATH="$work/bin:/usr/bin:/bin"
if command -v rustc >/dev/null || command -v cargo >/dev/null; then
    echo "System PATH exposes Rust. Use a host without system-wide Rust." >&2
    exit 1
fi
shasum -a 256 -c bootstrap/seed/SHA256SUMS

for unit in axiom_core ax_bytes_hw; do
    clang -O2 -ffunction-sections -fdata-sections -c "runtime/$unit.c" -o "$work/$unit.o"
done

link_ll() {
    clang -O0 -Wno-override-module "$work/axiom_core.o" "$work/ax_bytes_hw.o" "$1" -o "$2" -Wl,-dead_strip
}

link_asm() {
    as "$1" -o "$1.o"
    cc "$1.o" "$work/axiom_core.o" "$work/ax_bytes_hw.o" -Wl,-dead_strip -o "$2"
}

# Stage 0 (seed) -> Stage 1 (current compiler with --asm-arm64 backend).
link_ll bootstrap/seed/axiomc.ll "$work/seed"
"$work/seed" bootstrap/axiomc_self.ax "$work/first.ll"
link_ll "$work/first.ll" "$work/first"

# Stage 1 -> Stage 2 -> Stage 3 purely in native ARM64 assembly (ZERO LLVM!).
"$work/first" --asm-arm64 bootstrap/axiomc_self.ax "$work/second.s"
link_asm "$work/second.s" "$work/second"
"$work/second" --asm-arm64 bootstrap/axiomc_self.ax "$work/third.s"
cmp "$work/second.s" "$work/third.s"
shasum -a 256 "$work/second.s" "$work/third.s"

"$work/second" --verify-only bootstrap/axiomc_self.ax
sh bootstrap/check.sh "$work/second"
mv -f "$work/second" target/bootstrap/axiomc-asm
echo "ARM64 assembly fixed point verified. Compiler: target/bootstrap/axiomc-asm"
