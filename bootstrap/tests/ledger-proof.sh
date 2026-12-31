#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/ledger-proof.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-ledger-proof.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM
example=examples/ledger

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

prove() {
    count=$1
    shift
    expect 0 "Z3 Formal Verification: PROVEN functions: $count$" "$compiler" "$@"
    if grep -q 'UNPROVEN' "$out/log"; then
        cat "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*replay#' "$AXIOM" check "$example/replay.ax"
    for fn in debit credit apply; do
        grep -q "Proven .*ledger__${fn}#" "$out/log" || { cat "$out/log" >&2; exit 1; }
    done
    expect 0 ' => 42$' "$AXIOM" run "$example/replay.ax"
fi

prove 3 --verify-only "$example/ledger.ax"
prove 4 --verify-only "$example/replay.ax"
grep -q 'VERIFY OK | modules: 2 ' "$out/log" || { cat "$out/log" >&2; exit 1; }
prove 4 --llvm "$example/replay.ax" "$out/replay.ll"
set -- "$out/replay.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/replay"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/replay"

# Keep each mutated module next to its own unmodified dependency or caller.
reject() {
    dir=$out/$1
    mkdir "$dir"
    cp "$example/ledger.ax" "$example/replay.ax" "$dir/"
    sed "$3" "$example/$2.ax" > "$dir/$2.ax"
    if [ -n "${AXIOM:-}" ]; then
        expect 2 "${4:-postcondition_violated}" "$AXIOM" check "$dir/replay.ax"
    fi
    case $2 in
        ledger) fn=apply ;;
        replay) fn=replay ;;
    esac
    failure="UNPROVEN \`$fn\`: the contracts of the functions that it calls do not imply it|Proof FAILED .*counterexample found.*\`$fn\`"
    expect 5 "$failure" "$compiler" --verify-only "$dir/replay.ax"
    expect 5 "$failure" "$compiler" --llvm "$dir/replay.ax" "$dir/rejected.ll"
    test ! -e "$dir/rejected.ll"
}

# The successful replay never takes the overflow path. The proof must still cover it.
reject code ledger 's/return reject(6)/return reject(5)/'
reject limit ledger '/return reject(6)/d' callee_precondition_violated
reject direction ledger 's/left: if forward { remaining } else { received },/left: remaining,/'
reject event ledger 's/amount: command\.amount };/amount: command.id };/'
reject retry ledger 's/event: None/event: Some(new Event { id: command.id, from: command.from, amount: command.amount })/'
reject propagate replay 's/amount: 12/amount: 51/'
reject post replay 's/left == 42/left == 43/'

echo 'PASS ledger contracts, replay execution and invalid transfers'
