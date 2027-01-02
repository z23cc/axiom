#!/bin/sh
# Rebuild the subset compiler using only the seed, compiler sources and C runtime.
set -eu
cd "$(dirname "$0")/.."
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) platform=mac ;;
    Linux-x86_64) platform=linux ;;
    *) echo "Supported hosts: macOS arm64 and Linux x86_64" >&2; exit 1 ;;
esac

mkdir -p target/bootstrap
work=$(mktemp -d "$PWD/target/bootstrap/build.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$work/bin"
for tool in z3 clang; do
    path=$(PATH=/usr/bin:/bin:$PATH command -v "$tool") || { echo "Missing $tool" >&2; exit 1; }
    case "$path" in /*) ;; *) path=$PWD/$path ;; esac
    ln -s "$path" "$work/bin/$tool"
done
# Keep the system linker and SDK tools, excluding user toolchains.
export PATH="$work/bin:/usr/bin:/bin"
if command -v rustc >/dev/null || command -v cargo >/dev/null; then
    echo "System PATH exposes Rust. Use a host without system-wide Rust." >&2
    exit 1
fi
if [ "$platform" = mac ]; then
    shasum -a 256 -c bootstrap/seed/SHA256SUMS
else
    sha256sum -c bootstrap/seed/SHA256SUMS
fi

link() {
    if [ "$platform" = mac ]; then
        set -- "$1" -o "$2" -Wl,-dead_strip
    else
        set -- "$1" -o "$2" -Wl,--gc-sections -lm -pthread
    fi
    clang -O0 -Wno-override-module "$work/axiom_core.o" "$work/ax_bytes_hw.o" "$work/ax_tensor.o" "$@"
}
for unit in axiom_core ax_bytes_hw ax_tensor; do
    clang -O0 -ffunction-sections -fdata-sections -c "runtime/$unit.c" -o "$work/$unit.o"
done

# The seed can be older than the sources. Only compare generations built by
# the current compiler, so a change in code generation can converge too.
link bootstrap/seed/axiomc.ll "$work/seed"
"$work/seed" bootstrap/axiomc_self.ax "$work/first.ll"
link "$work/first.ll" "$work/first"
"$work/first" bootstrap/axiomc_self.ax "$work/second.ll"
link "$work/second.ll" "$work/second"
"$work/second" bootstrap/axiomc_self.ax "$work/third.ll"
cmp "$work/second.ll" "$work/third.ll"
"$work/second" --verify-only bootstrap/axiomc_self.ax
sh bootstrap/check.sh "$work/second"
mv -f "$work/second" target/bootstrap/axiomc
echo "Fixed point verified. Compiler: target/bootstrap/axiomc"
