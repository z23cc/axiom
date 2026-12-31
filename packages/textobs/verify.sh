#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}
"$ax" bindgen textobs.h -o "$tmp/textobs.ax"
cmp src/textobs.ax "$tmp/textobs.ax"
"$ax" pkg .
"$ax" check .
"$ax" check example
export CARGO_NET_OFFLINE=true
cargo build --release --locked --offline --target-dir ../../target/adapters/textobs
lib=../../target/adapters/textobs/release/libtextobs.a
set --
if [[ $(uname -s) == Linux ]]; then set -- -lpthread -ldl -lm; fi
cc -std=c11 -Wall -Wextra -Werror -pedantic -I. tests/test.c "$lib" "$@" -o "$tmp/test"
cc -std=c11 -Wall -Wextra -Werror -pedantic -I. tests/output.c "$lib" "$@" -o "$tmp/output"
"$tmp/output"
"$tmp/output" pipe
"$ax" build example -o "$tmp/example"
python3 tests/check.py "$tmp/test" "$tmp/example"
