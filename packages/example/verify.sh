#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
"${AXIOM:-axiom}" build . -o "$tmp/example"
result=$("$tmp/example")
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
