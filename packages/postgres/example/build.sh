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
    "$ax" build example --link-object "$tmp/adapter.a" -o "$tmp/pg-mock"
    result=$("$tmp/pg-mock")
    printf '%s\n' "$result"
    test "$result" = '[Axiom Native] true'
    ;;
"")
    cc -I"$(pkg-config --variable=includedir libpq)" -c postgres.c -o "$tmp/postgres.o"
    LIBRARY_PATH="$(pkg-config --variable=libdir libpq)${LIBRARY_PATH:+:$LIBRARY_PATH}" \
        "$ax" build example --link-object "$tmp/postgres.o" --link-lib pq -o ../../target/pg-example
    ;;
*) exit 2 ;;
esac
