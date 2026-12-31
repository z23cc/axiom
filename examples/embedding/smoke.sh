#!/bin/sh
set -eu

src=$(CDPATH='' cd "$(dirname "$0")" && pwd)
axiom=${AXIOM:-axiom}
case $(uname -s) in
    Darwin) suffix=dylib ;;
    Linux)  suffix=so ;;
    *) echo "This smoke test supports macOS and Linux." >&2; exit 1 ;;
esac

out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-embedding.XXXXXXXX")
trap 'rm -rf "$out"' EXIT
mkdir "$out/shared" "$out/static"

"$axiom" build "$src/add.ax" --emit shared --export ax_add --export ax_frame -o "$out/shared/libadd.$suffix"
test -s "$out/shared/libadd.h"
python3 "$src/host.py" "$out/shared/libadd.$suffix"

"$axiom" build "$src/add.ax" --emit static --export ax_add --export ax_frame -o "$out/static/libadd.a"
test -s "$out/static/libadd.h"
rustc --edition 2024 "$src/host.rs" -L "native=$out/static" -o "$out/rust-host"
"$out/rust-host"

CGO_ENABLED=1 CGO_CFLAGS="\"-I$out/static\"" CGO_LDFLAGS="\"-L$out/static\"" \
    go run "$src/host.go"

node_include=${NODE_INCLUDE:-$(node -p 'require("node:path").resolve(process.execPath, "../../include/node")')}
if [ ! -f "$node_include/node_api.h" ]; then
    echo "Set NODE_INCLUDE to the directory containing node_api.h." >&2
    exit 1
fi
case $suffix in
    dylib) set -- -bundle -undefined dynamic_lookup ;;
    so)    set -- -shared -lpthread -ldl ;;
esac
"${CC:-cc}" -fPIC -I"$node_include" -I"$out/static" "$src/addon.c" \
    "$out/static/libadd.a" "$@" -lm -o "$out/add.node"
node "$src/host.cjs" "$out/add.node"
