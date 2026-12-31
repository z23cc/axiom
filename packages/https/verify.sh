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
build_client() {
    local name=$1 output=$2
    shift 2
    mkdir "$tmp/$name"
    cp "$name.ax.in" "$tmp/$name/$name.ax"
    cat > "$tmp/$name/axiom.toml" <<EOF
[package]
name = "$name"
entry = "$name.ax"
[dependencies]
https = { path = "$PWD" }
EOF
    if [[ $name == test_request ]]; then
        printf 'reactor = { path = "%s/../reactor" }\n' "$PWD" >> "$tmp/$name/axiom.toml"
    fi
    "$ax" build "$tmp/$name" "$@" -o "$tmp/$output"
}
build_client test_native client
build_client test_request request --link-object "$tmp/test_cancel.o" --link-lib pthread
python3 -B -c 'import sys; from pathlib import Path; from test_offline import certificate; certificate(Path(sys.argv[1]))' "$tmp"
node test_native.mjs "$tmp"
node test_request.mjs "$tmp"
