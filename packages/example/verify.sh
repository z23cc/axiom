#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
python3 ../native.py build . -o "$tmp/example"
result=$("$tmp/example")
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
