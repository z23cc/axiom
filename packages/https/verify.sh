#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}

if [[ $(uname -s) == Darwin && -d /opt/homebrew/opt/curl/lib/pkgconfig ]]; then
    export PKG_CONFIG_PATH="/opt/homebrew/opt/curl/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
fi
pkg-config --print-errors --atleast-version=8.14.1 libcurl
export C_INCLUDE_PATH="$(pkg-config --variable=includedir libcurl)${C_INCLUDE_PATH:+:$C_INCLUDE_PATH}"
export LIBRARY_PATH="$(pkg-config --variable=libdir libcurl)${LIBRARY_PATH:+:$LIBRARY_PATH}"
export NO_PROXY='*' no_proxy='*'

"$ax" pkg .
"$ax" check .
python3 test_offline.py
cc -std=c11 -Wall -Wextra -Werror -c https.c -o "$tmp/https.o"
cc -std=c11 -Wall -Wextra -Werror -c request.c -o "$tmp/request.o"
cc -std=c11 -Wall -Wextra -Werror -pthread -c test_cancel.c -o "$tmp/test_cancel.o"
# Keep the consumer's Io and Console effects outside the package audit.
cp src/https.ax ../reactor/src/reactor.ax "$tmp/"
build_client() {
    cp "$1.ax.in" "$tmp/$1.ax"
    "$ax" build "$tmp/$1.ax" --link-object "$tmp/https.o" --link-object "$tmp/request.o" --link-lib curl "${@:3}" -o "$tmp/$2"
}
build_client test_native client
build_client test_request request --link-object "$tmp/test_cancel.o" --link-lib pthread
python3 -B -c 'import sys; from pathlib import Path; from test_offline import certificate; certificate(Path(sys.argv[1]))' "$tmp"
node test_native.mjs "$tmp"
node test_request.mjs "$tmp"
