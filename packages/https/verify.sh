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
# Keep the consumer's Io and Console effects outside the package audit.
cat > "$tmp/axiom.toml" <<EOF
[package]
name = "test_native"
entry = "test_native.ax"
[dependencies]
https = { path = "$PWD" }
EOF
cp test_native.ax.in "$tmp/test_native.ax"
"$ax" build "$tmp" -o "$tmp/client"
python3 -B -c 'import sys; from pathlib import Path; from test_offline import certificate; certificate(Path(sys.argv[1]))' "$tmp"
node test_native.mjs "$tmp"
