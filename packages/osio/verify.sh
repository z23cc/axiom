#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}

# Keep raw declarations only. The two handle kinds have different destructors.
"$ax" bindgen osio.h -o "$tmp/osio.ax" >/dev/null
sed -n '/^pub extern fn /p' "$tmp/osio.ax" > "$tmp/generated"
sed -n '/^pub extern fn /p' src/osio.ax > "$tmp/checked"
cmp "$tmp/generated" "$tmp/checked"
"$ax" pkg .
"$ax" check .
"$ax" check example
cc -std=c11 -Wall -Wextra -Werror -pedantic -c osio.c -o "$tmp/osio.o"
cc -std=c11 -Wall -Wextra -Werror -pedantic -I. tests/test.c "$tmp/osio.o" -o "$tmp/test"
"$ax" build example --link-object "$tmp/osio.o" -o "$tmp/consumer"
mkdir "$tmp/native" "$tmp/axiom"
(cd "$tmp/native" && ../test)
result=$(cd "$tmp/axiom" && ../consumer)
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
