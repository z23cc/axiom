#!/bin/sh
set -eu
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/target"
cargo build --offline --locked
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
"${AXIOM:-axiom}" build example --link-object "$CARGO_TARGET_DIR/debug/libaxiom_crypto.a" -o "$tmp/consumer"
result=$("$tmp/consumer")
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
cargo test --offline --locked
