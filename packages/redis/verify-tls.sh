#!/usr/bin/env bash
# Run against a disposable loopback Redis with real hiredis and OpenSSL.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

modules=(hiredis_ssl hiredis openssl)
pkg-config --print-errors --exists "${modules[@]}"
read -r -a cflags <<< "$(pkg-config --cflags "${modules[@]}")"
read -r -a libs <<< "$(pkg-config --libs "${modules[@]}")"
cc -std=c11 -Wall -Wextra -Werror -pthread "${cflags[@]}" -c redis.c -o "$tmp/redis.o"
cc -std=c11 -Wall -Wextra -Werror -pthread "${cflags[@]}" tests/tls.c "$tmp/redis.o" \
    "${libs[@]}" -o "$tmp/test"

for module in "${modules[@]}"; do
    directory=$(pkg-config --variable=libdir "$module")
    export LIBRARY_PATH="$directory${LIBRARY_PATH:+:$LIBRARY_PATH}"
    export LD_LIBRARY_PATH="$directory${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
done
cat > "$tmp/axiom.toml" <<EOF
[package]
name = "tls"
entry = "tls.ax"
[dependencies]
redis = { path = "$PWD" }
EOF
cp tests/tls.ax.in "$tmp/tls.ax"
"${AXIOM:-axiom}" build "$tmp" -o "$tmp/consumer"
python3 tests/tls.py "$tmp"
