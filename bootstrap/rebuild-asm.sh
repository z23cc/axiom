#!/bin/sh
# Rebuild the Axiom self-hosting compiler cleanly from the checked-in pure assembly
# seed, compiler sources, C runtime, Z3, and the system linker:
#   - ZERO Rust
#   - ZERO LLVM IR (even at Stage 0!)
#   - ZERO `/usr/bin/as` on Stage-1 / Stage-2 / Stage-3 via `--obj-arm64` / `--obj-x86_64`
#
# Supported hosts:
#   - Darwin-arm64 (Apple Silicon): bootstrap/seed/axiomc-darwin-arm64.s + `--obj-arm64`
#   - Linux-x86_64:                 bootstrap/seed/axiomc-linux-x86_64.s + `--obj-x86_64`
#
# Pass `--fast` to verify the full 3-stage bit-for-bit fixed point + `--verify-only`
# + `numbers.awk` without running the full 65+ suite `bootstrap/check.sh`.
set -eu
cd "$(dirname "$0")/.."

FAST=0
if [ "${1:-}" = "--fast" ]; then
    FAST=1
fi

host="$(uname -s)-$(uname -m)"
case "$host" in
    Darwin-arm64)
        seed="bootstrap/seed/axiomc-darwin-arm64.s"
        mode="--obj-arm64"
        need_tools="z3 cc"
        ;;
    Linux-x86_64)
        seed="bootstrap/seed/axiomc-linux-x86_64.s"
        mode="--obj-x86_64"
        need_tools="z3 cc"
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
if command -v rustc >/dev/null 2>&1 || command -v cargo >/dev/null 2>&1; then
    echo "System PATH exposes Rust. Use a host without system-wide Rust." >&2
    exit 1
fi

if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 -c bootstrap/seed/SHA256SUMS
else
    sha256sum -c bootstrap/seed/SHA256SUMS
fi

for unit in axiom_core ax_bytes_hw ax_tensor; do
    cc -O2 -ffunction-sections -fdata-sections -c "runtime/$unit.c" -o "$work/$unit.o"
done

link_stage() {
    case "$host" in
        Darwin-arm64)
            cc "$1" "$work/axiom_core.o" -Wl,-dead_strip -o "$2"
            ;;
        Linux-x86_64)
            cc "$1" "$work/axiom_core.o" -Wl,--gc-sections -pthread -lm -o "$2"
            ;;
    esac
}

# Stage 0: assemble pure assembly seed directly with system `cc` (ZERO Rust, ZERO LLVM).
link_stage "$seed" "$work/seed"

# Stage 0 -> Stage 1 -> Stage 2 -> Stage 3 purely via self-hosted direct `.o` backend!
"$work/seed" "$mode" bootstrap/axiomc_self.ax "$work/first.o"
link_stage "$work/first.o" "$work/first"
"$work/first" "$mode" bootstrap/axiomc_self.ax "$work/second.o"
link_stage "$work/second.o" "$work/second"
"$work/second" "$mode" bootstrap/axiomc_self.ax "$work/third.o"
cmp "$work/second.o" "$work/third.o"
if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$work/second.o" "$work/third.o"
else
    sha256sum "$work/second.o" "$work/third.o"
fi

"$work/second" --verify-only bootstrap/axiomc_self.ax
if [ "$FAST" -eq 0 ]; then
    sh bootstrap/check.sh "$work/second"
else
    sh bootstrap/tests/numbers.sh
fi

cp -f "$work/axiom_core.o" target/bootstrap/runtime/axiom_core.o
cp -f "$work/ax_bytes_hw.o" target/bootstrap/runtime/ax_bytes_hw.o
cp -f "$work/ax_tensor.o" target/bootstrap/runtime/ax_tensor.o
cp -f "$work/second" target/bootstrap/axiomc-native
cp -f "$work/second" target/bootstrap/axiomc
mv -f "$work/second" target/bootstrap/axiomc-asm
echo "Pure-assembly zero-Rust self-hosting fixed point ($mode) verified. Compiler: target/bootstrap/axiomc-native"
