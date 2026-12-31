#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
ax=${AXIOM:-axiom}
case "${1:-}" in
--mock)
    cc -Itests -I. -Dmain=test_cases -c tests/test.c -o "$tmp/mock.o"
    cc -Itests -c postgres.c -o "$tmp/postgres.o"
    # GNU ar on macOS can misalign Mach-O members.
    archiver=ar
    if [ "$(uname -s)" = Darwin ]; then archiver=$(xcrun --find ar); fi
    "$archiver" rcs "$tmp/adapter.a" "$tmp/postgres.o" "$tmp/mock.o"
    "$ax" build example --no-native --link-object "$tmp/adapter.a" -o "$tmp/pg-mock"
    result=$("$tmp/pg-mock")
    printf '%s\n' "$result"
    test "$result" = '[Axiom Native] true'
    ;;
"")
    "$ax" build example -o ../../target/pg-example
    ;;
*) exit 2 ;;
esac
