#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}
"$ax" bindgen proc.h -o "$tmp/raw.ax" >/dev/null
sed '/^$/{$d;}' "$tmp/raw.ax" > "$tmp/proc.ax"
cmp src/proc.ax "$tmp/proc.ax"
"$ax" pkg .
"$ax" check .
"$ax" check example
cc -std=c11 -Wall -Wextra -Werror -pedantic -c proc.c -o "$tmp/proc.o"
cc -std=c11 -Wall -Wextra -Werror -pedantic -I. "$tmp/proc.o" tests/test.c -o "$tmp/test"
"$tmp/test"
"$ax" build example --link-object "$tmp/proc.o" -o "$tmp/example"
result=$(AX_PROC_TEST=yes "$tmp/example" --message=hello)
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
