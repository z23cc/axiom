#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}
if ! pkg-config --exists icu-i18n && [[ -d /opt/homebrew/opt/icu4c/lib/pkgconfig ]]; then
    export PKG_CONFIG_PATH="/opt/homebrew/opt/icu4c/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
fi
read -ra flags <<< "$(pkg-config --cflags icu-i18n)"
read -ra libs <<< "$(pkg-config --libs icu-i18n)"
"$ax" bindgen temporal.h -o "$tmp/temporal.ax"
cmp src/temporal.ax "$tmp/temporal.ax"
"$ax" pkg .
"$ax" check .
"$ax" check example
cc -std=c11 -Wall -Wextra -Werror -pedantic "${flags[@]}" -c temporal.c -o "$tmp/temporal.o"
export LIBRARY_PATH="$(pkg-config --variable=libdir icu-i18n)${LIBRARY_PATH:+:$LIBRARY_PATH}"
"$ax" build example --link-object "$tmp/temporal.o" --link-lib icui18n -o "$tmp/example"
result=$("$tmp/example")
echo "$result"
test "$result" = '[Axiom Native] true'
cc -std=c11 -Wall -Wextra -Werror -pedantic -I. tests/test.c "$tmp/temporal.o" "${libs[@]}" -o "$tmp/test"
"$tmp/test"
