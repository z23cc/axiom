#!/bin/sh
# Rebuild the Axiom self-hosting compiler cleanly from the checked-in pure assembly
# seed with ZERO external compiler, linker, C runtime, or SMT solver at Stage 1-3:
#   - ZERO Rust
#   - ZERO LLVM IR / ZERO Clang
#   - ZERO C runtime files linked into the compiler (100% pure-Axiom `boot_rt.ax`!)
#   - ZERO `cc` / ZERO `as` / ZERO `ld` at Stage 1 -> Stage 2 -> Stage 3 (`--exe-arm64` / `--exe-x86_64`)
#   - ZERO external `z3` at Stage 1 -> Stage 2 -> Stage 3 (pure-Axiom `boot_smt.ax`!)
#
# Supported hosts:
#   - Darwin-arm64 (Apple Silicon): bootstrap/seed/axiomc-darwin-arm64.s + `--exe-arm64`
#   - Linux-x86_64:                 bootstrap/seed/axiomc-linux-x86_64.s + `--exe-x86_64`
#   - Linux-aarch64 / Linux-arm64:  bootstrap/seed/axiomc-linux-arm64.s  + `--exe-linux-arm64`
#
# Pass `--fast` to verify the full 3-stage bit-for-bit executable fixed point (`second == third`)
# + `--verify-only` (in an empty PATH!) + `numbers.awk` without running `bootstrap/check.sh`.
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
        exe_mode="--exe-arm64"
        ;;
    Linux-x86_64)
        seed="bootstrap/seed/axiomc-linux-x86_64.s"
        exe_mode="--exe-x86_64"
        ;;
    Linux-aarch64|Linux-arm64)
        seed="bootstrap/seed/axiomc-linux-arm64.s"
        exe_mode="--exe-linux-arm64"
        ;;
    *)
        echo "Supported hosts: Darwin-arm64, Linux-x86_64, Linux-aarch64; got $host" >&2
        exit 1
        ;;
esac

if [ "$FAST" -eq 0 ]; then
    need_tools="z3 cc"
else
    need_tools="cc"
fi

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

# Stage 0: assemble the checked-in pure assembly seed with ZERO C files!
case "$host" in
    Darwin-arm64)
        cc "$seed" -Wl,-dead_strip -o "$work/seed"
        ;;
    Linux-x86_64)
        cc "$seed" -Wl,--gc-sections -o "$work/seed"
        ;;
esac

# Stage 0 -> Stage 1 -> Stage 2 -> Stage 3 in an EMPTY PATH:
#   ZERO cc, ZERO as, ZERO ld, ZERO clang, ZERO z3, ZERO C files, ZERO Rust!
PATH="/nonexistent" "$work/seed" "$exe_mode" bootstrap/axiomc_self.ax "$work/first"
PATH="/nonexistent" "$work/first" "$exe_mode" bootstrap/axiomc_self.ax "$work/second"
PATH="/nonexistent" "$work/second" "$exe_mode" bootstrap/axiomc_self.ax "$work/third"
cmp "$work/second" "$work/third"
if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$work/second" "$work/third"
else
    sha256sum "$work/second" "$work/third"
fi

# Self-verify all 8 compiler contracts in an EMPTY PATH (pure-Axiom `boot_smt.ax`, ZERO external z3!).
PATH="/nonexistent" "$work/second" --verify-only bootstrap/axiomc_self.ax

# Prebuild user-program runtime `.o` units for `./axiom build` / `./axiom run`.
for unit in axiom_core ax_bytes_hw ax_tensor; do
    cc -O2 -ffunction-sections -fdata-sections -c "runtime/$unit.c" -o "$work/$unit.o"
done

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
echo "Pure zero-Rust/zero-LLVM/zero-cc/zero-z3 self-hosting executable fixed point ($exe_mode) verified. Compiler: target/bootstrap/axiomc-native"
