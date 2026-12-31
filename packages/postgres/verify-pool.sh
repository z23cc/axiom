#!/bin/sh
# Called from the package directory.
set -eu
pkg=$1
ax=${AXIOM:-axiom}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
example=example
set -- "$pkg.c"
if [ "$pkg" = postgres ]; then
    example=pooled_example
    set -- "$@" pg_scalar.c
else
    "$ax" bindgen "$pkg.h" -o "$tmp/$pkg.ax"
    cmp "src/$pkg.ax" "$tmp/$pkg.ax"
    "$ax" pkg .
    "$ax" check .
fi
"$ax" check "$example"
compile() {
    cc -std=c11 -Wall -Wextra -Werror -pedantic -pthread -Itests -I. "$@"
}
if [ "$pkg" = sqlite ]; then
    compile "$@" tests/pool.c -lsqlite3 -o "$tmp/test"
    compile -c sqlite.c -o "$tmp/sqlite.o"
    set -- --link-object "$tmp/sqlite.o" --link-lib sqlite3
else
    compile "$@" tests/pool.c -o "$tmp/test"
    for source in "$@"; do
        compile -c "$source" -o "$tmp/$source.o"
    done
    compile -Dmain=test_cases -c tests/pool.c -o "$tmp/mock.o"
    archiver=ar
    if [ "$(uname -s)" = Darwin ]; then archiver=$(xcrun --find ar); fi
    "$archiver" rcs "$tmp/adapter.a" "$tmp"/*.o
    set -- --link-object "$tmp/adapter.a"
fi
"$tmp/test"
"$ax" build "$example" "$@" -o "$tmp/consumer"
result=$("$tmp/consumer")
printf '%s\n' "$result"
test "$result" = '[Axiom Native] true'
