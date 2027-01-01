#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/invariants.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-invariants.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

check() {
    name=$1
    clause=$2
    expected=$3
    diagnostic=$4
    cat > "$out/counting.ax" <<AX
module counting
fn count(n: u64) -> u64
    requires { n <= 100 }
    ensures |r| { r == n }
{
    let mut i: u64 = 0;
    while i < n
        $clause
    {
        i += 1;
    }
    i
}
fn main() -> u64 { 0 }
AX
    status=0
    "$compiler" --verify-only "$out/counting.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$name" "$expected" "$diagnostic" "$status" >&2
        cat "$out/counting.ax" "$out/log" >&2
        exit 1
    fi
}

check inferred '' 0 'Z3 Formal Verification: PROVEN functions: 1'
check valid 'invariant { i <= n }' 0 'Z3 Formal Verification: PROVEN functions: 1'

# Only the invariant changes. Each variant invalidates one proof obligation.
failed="Proof FAILED (counterexample found) for \`count\`"
# Initially i = 0, but every iteration produces a positive i.
check base 'invariant { 0 < i && i <= n }' 5 "$failed"
# The first step succeeds. The step from i = 1 to i = 2 breaks the invariant.
check preservation 'invariant { i <= n && i != 2 }' 5 "$failed"
# At exit the weaker bound admits i = n + 1, even though the loop never overshoots.
check exit 'invariant { i <= n + 1 }' 5 "$failed"
