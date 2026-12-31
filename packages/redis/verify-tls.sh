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
cp src/redis.ax "$tmp/"
cp tests/tls.ax.in "$tmp/tls.ax"
"${AXIOM:-axiom}" build "$tmp/tls.ax" --link-object "$tmp/redis.o" \
    --link-lib hiredis_ssl --link-lib hiredis --link-lib ssl --link-lib crypto -o "$tmp/consumer"
python3 tests/tls.py "$tmp"
