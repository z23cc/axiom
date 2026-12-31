#!/bin/sh
set -eu
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/../../target/adapters/crypto"
export CARGO_NET_OFFLINE=true
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
"${AXIOM:-axiom}" build example -o "$tmp/consumer"
result=$("$tmp/consumer")
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
cargo test --offline --locked
