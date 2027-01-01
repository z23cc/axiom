#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
# `assert` and `assert_eq` in functions: a check when the program runs, and nothing for a proof.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/assert.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-assert.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

clang -O1 -ffunction-sections -c runtime/axiom_core.c -o "$out/core.o"
clang -O1 -ffunction-sections -c runtime/ax_bytes_hw.c -o "$out/bytes.o"

# run BODY EXIT MESSAGE RUST : `n` is 2 and `i` is -2, and the compiler does not know it.
run() {
    printf 'module sample\nenum E { A, B }\nstruct S { n: u64 }\nimpl S { fn get(self, most: u64) -> u64 { assert(self.n <= most); self.n } }\nfn f(n: u64, i: i64, e: E, s: S) -> u64 { %s }\nfn main() -> u64 { f(2, -2, E.B, new S { n: 2 }) }\n' "$1" > "$out/run.ax"
    "$compiler" --llvm "$out/run.ax" "$out/run.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    set -- "$@" "$out/run.ll" "$out/core.o" "$out/bytes.o" -o "$out/run"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -Wl,--gc-sections -pthread -lm ;;
    esac
    body=$1 want=$2 message=$3 rust=$4
    shift 4
    clang -O1 -Wno-override-module "$@"
    status=0
    "$out/run" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$want" ] || ! grep -Fq "$message" "$out/log"; then
        echo "expected exit $want and '$message', got exit $status: $body" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$out/run.ax" > "$out/log" 2>&1 || true
        if ! grep -Fq "$rust" "$out/log"; then
            echo "expected '$rust' from Rust: $body" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
}
run 'assert(n == 2); assert(i < 0 && !(n > 2)); s.get(2)' 0 'Native] 2' '=> 2'
run 'assert_eq(n, 2); assert_eq(i, -2); assert_eq(f"a{n}", "a2"); assert_eq(n == 2, true); assert_eq(e, E.B); 7' 0 'Native] 7' '=> 7'
for body in 'assert(n != 2); 7' 's.get(1)' 'let mut k = n; while k < 9 { assert(k < 8); k += 1; } k' 'if i < 0 { assert(false); } 7' \
    'assert_eq(n, 3); 7' 'assert_eq(i, 2 - 5); 7' 'assert_eq("a", f"a{n}"); 7' 'assert_eq(e, E.A); 7'; do
    run "$body" 102 '[Axiom Panic] assertion failed' 'assertion failed'
done

# refused EXIT MESSAGE SOURCE : Rust does not prove it either.
refused() {
    printf 'module sample\n%s\nfn main() -> u64 { 0 }\n' "$3" > "$out/bad.ax"
    status=0
    "$compiler" --verify-only "$out/bad.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$1" ] || ! grep -Fq "$2" "$out/log"; then
        echo "expected exit $1 and '$2', got exit $status: $3" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ] && "$AXIOM" check "$out/bad.ax" > "$out/log" 2>&1; then
        echo "Rust accepts it: $3" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
# What an assertion says is no fact, and a proof does not show that it holds.
for body in 'ensures |r| { r < 5 } { assert(n < 5); n }' 'ensures |r| { r == n } { assert(n < 5); n }' \
    'ensures |r| { false } { assert(false); n }' 'requires { n < 5 } ensures |r| { r == n } { assert(n < 5); n }' \
    'ensures |r| { r == n } { assert_eq(n, 5); n }' 'ensures |r| { r == n } { let _x = g(n); n }'; do
    refused 5 'the self-hosted prover cannot use `assert`' "fn g(n: u64) -> u64 { assert(n < 5); n }
fn f(n: u64) -> u64 $body"
done
refused 3 'a call in a contract' 'fn f(n: u64) -> u64 requires { assert(n < 5) } { n }'
refused 3 'a call in a contract' 'fn f(n: u64) -> u64 ensures |r| { assert(r < 5) } { n }'
refused 3 'a call in a contract' 'fn f(n: u64) -> u64 { let mut i = n; while i > 0 invariant { assert_eq(i, i) } { i -= 1; } i }'
refused 3 'expected bool, found u64' 'fn f(n: u64) { assert(n); }'
refused 3 'expected str, found u64' 'fn f(n: u64) { assert_eq("a", n); }'
refused 3 'undefined function `assert`' 'fn f(n: u64) { assert(n == 1, "one"); }'

echo 'PASS assertions in functions, which are no facts for a proof'
