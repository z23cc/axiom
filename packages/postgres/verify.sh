#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}
"$ax" bindgen postgres.h -o "$tmp/postgres.ax"
cmp src/postgres.ax "$tmp/postgres.ax"
"$ax" pkg .
"$ax" check .
"$ax" check example
cc -std=c11 -Wall -Wextra -Werror -pedantic -Itests -I. postgres.c tests/test.c -o "$tmp/test"
"$tmp/test"
./example/build.sh --mock
sh verify-pool.sh postgres
