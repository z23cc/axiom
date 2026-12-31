#!/bin/sh
set -eu

if [ "$#" -ne 2 ]; then
    echo "Usage: $0 /path/to/rust-built/axiom /path/to/target/bootstrap/axiomc" >&2
    exit 2
fi
for tool do
    case "$tool" in
        /*) [ -f "$tool" ] && [ -x "$tool" ] && continue ;;
    esac
    echo "Expected an absolute path to an executable file: $tool" >&2
    exit 2
done

CDPATH='' cd "$(dirname "$0")/.."
src=bootstrap/axiomc_self.ax
tmp=$(mktemp -d "${TMPDIR:-/tmp}/axiom-compare-seed.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT

# Build stage 1 directly from source, independently of the bootstrap seed.
"$1" build "$src" --target native --no-cache -o "$tmp/stage1"
"$tmp/stage1" --llvm "$src" "$tmp/stage1.ll"
"$2" --llvm "$src" "$tmp/bootstrap.ll"

for ir in "$tmp/stage1.ll" "$tmp/bootstrap.ll"; do
    if [ ! -s "$ir" ]; then
        echo "Missing or empty LLVM IR: $ir" >&2
        exit 1
    fi
done
cmp "$tmp/stage1.ll" "$tmp/bootstrap.ll"
echo "Stage 1 and bootstrap axiomc emitted byte-identical LLVM IR for $src"
