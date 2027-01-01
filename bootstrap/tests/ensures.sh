#!/bin/sh
set -eu

case ${1-} in
    /*) compiler=$1 ;;
    *) echo "usage: $0 ABS_COMPILER" >&2; exit 1 ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

check() {
    name=$1
    expected=$2
    main='{ 0 }'
    proven=1
    if [ "$#" -eq 4 ]; then
        main=$4
        proven=2
    fi
    cat > t.ax <<EOF
module t
fn f(x: u64) -> u64 requires { x < 9 }
    ensures $3
{ x + 1 }
fn main() -> u64 $main
EOF
    case $expected in
        0) diagnostic="PROVEN functions: $proven" ;;
        5) diagnostic="Proof FAILED (counterexample found) for \`f\`" ;;
    esac
    code=0
    "$compiler" --verify-only t.ax >log 2>&1 || code=$?
    if [ "$code" -ne "$expected" ] || ! grep -Fq "$diagnostic" log; then
        echo "$name: expected exit $expected and '$diagnostic', got exit $code" >&2
        cat t.ax log >&2
        exit 1
    fi
}

# The caller needs the upper bound from the second condition.
check named 0 '|r| { r > x, r <= 9 }' 'ensures |n| { n <= 9 } { f(8) }'
check anonymous 0 '{ x < 9, x < 10 }'

# Keep one condition true and falsify the other at x = 8.
check named_first 5 '|r| { r < 9, r <= 9 }'
check named_second 5 '|r| { r > x, r <= 8 }'
check anonymous_first 5 '{ x < 8, x < 10 }'
check anonymous_second 5 '{ x < 9, x < 8 }'
